use std::sync::Arc;
use std::time::Duration;

use asterism_proto::client::{Client, ClientError};
use asterism_proto::rpc::ErrorKind;
use asterism_proto::types::{method, MachineState, Task, TaskListParams};
use serde::de::DeserializeOwned;
use serde::Serialize;

use super::conn::Shared;
use super::Machines;
use crate::error::{Error, Result};
use crate::lock;

/// Views that fail on a hibernated machine instead of waking it, e.g. selecting an archived task.
const READ_ONLY: &[&str] = &[
    method::TASK_DIFF,
    method::TASK_DIFF_STAT,
    method::TASK_FILE,
    method::TASK_LIST_DIR,
    method::SESSION_READ,
    method::SESSION_SUBAGENTS,
    method::REVIEW_COMMITS,
    method::REVIEW_COMMIT_DIFF,
    method::REVIEW_FILE_CONTENTS,
];

impl Machines {
    pub(super) fn shared(&self, machine_id: i64) -> Result<Arc<Shared>> {
        lock(&self.live)
            .get(&machine_id)
            .map(|live| live.shared.clone())
            .ok_or_else(|| {
                Error::new(
                    ErrorKind::NotFound,
                    format!("no machine with id {machine_id}"),
                )
            })
    }

    /// Forwards one call to a ready machine, waking it first unless the call is read-only, bounded by `machine_call_timeout`.
    pub async fn call<P: Serialize, T: DeserializeOwned>(
        &self,
        machine_id: i64,
        method: &str,
        params: P,
    ) -> Result<T> {
        let timeout = self.shared(machine_id)?.settings.call_timeout;
        self.call_with_timeout(machine_id, timeout, method, params)
            .await
    }

    /// Like `call`, for work such as a first clone that can outlast `machine_call_timeout`.
    pub async fn call_with_timeout<P: Serialize, T: DeserializeOwned>(
        &self,
        machine_id: i64,
        timeout: Duration,
        method: &str,
        params: P,
    ) -> Result<T> {
        if !READ_ONLY.contains(&method) {
            self.wake(machine_id).await?;
        }
        self.call_awake(machine_id, timeout, method, params).await
    }

    /// The managed server's tasks; never wakes the machine, so it may run under the lifecycle lock.
    pub(super) async fn managed_tasks(
        &self,
        machine_id: i64,
        include_archived: bool,
    ) -> Result<Vec<Task>> {
        let timeout = self.shared(machine_id)?.settings.call_timeout;
        let params = TaskListParams {
            project_id: None,
            include_archived,
        };
        self.call_awake(machine_id, timeout, method::TASK_LIST, params)
            .await
    }

    pub(super) async fn call_awake<P: Serialize, T: DeserializeOwned>(
        &self,
        machine_id: i64,
        timeout: Duration,
        method: &str,
        params: P,
    ) -> Result<T> {
        let shared = self.shared(machine_id)?;
        let machine = shared.machine();
        let name = machine.name;
        let client = shared.client().ok_or_else(|| {
            if machine.status.state == MachineState::Hibernated {
                Error::new(
                    ErrorKind::MachineOffline,
                    format!("machine {name} is hibernated"),
                )
            } else {
                offline(&name)
            }
        })?;
        call(&client, &name, timeout, method, params).await
    }
}

fn offline(name: &str) -> Error {
    Error::new(
        ErrorKind::MachineOffline,
        format!("machine {name} is offline"),
    )
}

async fn call<P: Serialize, T: DeserializeOwned>(
    client: &Client,
    name: &str,
    timeout: Duration,
    method: &str,
    params: P,
) -> Result<T> {
    match tokio::time::timeout(timeout, client.call(method, params)).await {
        Ok(Ok(result)) => Ok(result),
        Ok(Err(ClientError::Rpc(e))) => Err(Error::new(e.kind(), e.message)),
        Ok(Err(ClientError::Closed | ClientError::Io(_))) => Err(offline(name)),
        Ok(Err(e)) => Err(Error::new(
            ErrorKind::Internal,
            format!("machine {name}: {e}"),
        )),
        Err(_) => Err(Error::new(
            ErrorKind::Timeout,
            format!("machine {name} did not answer {method} within {timeout:?}"),
        )),
    }
}
