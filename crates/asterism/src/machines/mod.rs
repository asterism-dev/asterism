pub mod conn;
pub mod install;
mod lifecycle;
mod link;
pub mod provider;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use asterism_proto::client::Client;
use asterism_proto::rpc::ErrorKind;
use asterism_proto::types::{
    method, Event, Machine, MachineForgetResult, MachineProvider, MachineSessionRef, MachineState,
    MachineStatus, MachineTestResult, MachineUpdatePreview, Session, SessionListParams,
    SessionStatus, Task, TaskListParams,
};
use serde::de::DeserializeOwned;
use serde::Serialize;
use tokio::sync::broadcast::error::RecvError;
use tokio::task::JoinHandle;

use crate::daemon::Daemon;
use crate::error::{Error, Result};
use crate::lock;
use crate::store::{StoredMachine, StoredProvider};
use conn::{Settings, Shared};

/// How long a newly provided VM may take to accept ssh and finish the machine install.
pub const PROVISION_READY_TIMEOUT: Duration = Duration::from_secs(10 * 60);

struct Live {
    shared: Arc<Shared>,
    task: JoinHandle<()>,
}

/// Registered machines and one supervised connection task per machine.
pub struct Machines {
    daemon: Weak<Daemon>,
    settings: Arc<Settings>,
    live: Mutex<HashMap<i64, Live>>,
    lifecycle: Mutex<HashMap<i64, Arc<tokio::sync::Mutex<()>>>>,
}

impl Machines {
    pub(crate) fn new(daemon: Weak<Daemon>, settings: Settings) -> Self {
        Self {
            daemon,
            settings: Arc::new(settings),
            live: Mutex::new(HashMap::new()),
            lifecycle: Mutex::new(HashMap::new()),
        }
    }

    fn daemon(&self) -> Result<Arc<Daemon>> {
        self.daemon
            .upgrade()
            .ok_or_else(|| Error::new(ErrorKind::Internal, "the daemon is shutting down"))
    }

    pub fn list(&self) -> Result<Vec<Machine>> {
        let stored = self.daemon()?.store().machines()?;
        let live = lock(&self.live);
        Ok(stored
            .into_iter()
            .map(|m| match live.get(&m.id) {
                Some(l) => l.shared.machine(),
                None => machine(m),
            })
            .collect())
    }

    pub fn add(&self, name: &str, destination: &str) -> Result<Machine> {
        self.insert(name, destination, None)
    }

    pub fn add_provided(
        &self,
        name: &str,
        destination: &str,
        p: StoredProvider,
    ) -> Result<Machine> {
        self.insert(name, destination, Some(p))
    }

    fn insert(
        &self,
        name: &str,
        destination: &str,
        provider: Option<StoredProvider>,
    ) -> Result<Machine> {
        let name = name.trim();
        if name.is_empty() {
            return Err(Error::new(ErrorKind::InvalidParams, "name is empty"));
        }
        check_destination(destination)?;
        let stored = {
            let daemon = self.daemon()?;
            let store = daemon.store();
            if store.machines()?.iter().any(|m| m.name == name) {
                return Err(Error::new(
                    ErrorKind::InvalidParams,
                    format!("a machine named {name} already exists"),
                ));
            }
            match &provider {
                Some(p) => store.add_provided_machine(name, destination, p)?,
                None => store.add_machine(name, destination)?,
            }
        };
        Ok(self.connect(stored))
    }

    pub fn start_stored(&self) -> Result<()> {
        let stored = self.daemon()?.store().machines()?;
        for m in stored {
            self.connect(m);
        }
        Ok(())
    }

    pub fn set_delete_with_tasks(&self, id: i64, on: bool) -> Result<Machine> {
        let daemon = self.daemon()?;
        let store = daemon.store();
        let owned = store
            .machine(id)?
            .ok_or_else(|| Error::new(ErrorKind::NotFound, format!("no machine with id {id}")))?
            .provider
            .is_some_and(|p| p.owned);
        if !owned {
            return Err(Error::new(
                ErrorKind::InvalidParams,
                "only machines created by a provider can be deleted with their tasks",
            ));
        }
        store.set_machine_delete_with_tasks(id, on)?;
        match lock(&self.live).get(&id) {
            Some(live) => Ok(live.shared.set_delete_with_tasks(on)),
            None => Err(Error::new(
                ErrorKind::NotFound,
                format!("no connection for machine {id}"),
            )),
        }
    }

    fn connect(&self, stored: StoredMachine) -> Machine {
        let hibernated = stored.provider.as_ref().is_some_and(|p| p.hibernated);
        let home = stored.home.clone();
        let mut initial = machine(stored);
        if hibernated {
            initial.status.state = MachineState::Hibernated;
        }
        let shared = Arc::new(Shared::new(self.settings.clone(), initial, home));
        shared.publish();
        let task = if hibernated {
            tokio::spawn(std::future::pending())
        } else {
            tokio::spawn(conn::run(shared.clone()))
        };
        let m = shared.machine();
        if let Some(old) = lock(&self.live).insert(m.id, Live { shared, task }) {
            old.shared.close();
            old.task.abort();
        }
        m
    }

    fn remove_row_and_connection(&self, id: i64) -> Result<()> {
        if !self.daemon()?.store().remove_machine(id)? {
            return Err(Error::new(
                ErrorKind::NotFound,
                format!("no machine with id {id}"),
            ));
        }
        // Aborting drops the task's ssh children, which are killed on drop.
        if let Some(live) = lock(&self.live).remove(&id) {
            live.shared.close();
            live.task.abort();
        }
        Ok(())
    }

    /// Refuses while the machine's own server still has active tasks; a hibernated VM has none by construction.
    pub async fn remove(&self, id: i64) -> Result<()> {
        let lifecycle = self.lifecycle(id);
        let _held = lifecycle.lock().await;
        let stored =
            self.daemon()?.store().machine(id)?.ok_or_else(|| {
                Error::new(ErrorKind::NotFound, format!("no machine with id {id}"))
            })?;
        if !stored.provider.is_some_and(|p| p.hibernated) {
            let active = self
                .managed_tasks(id, false)
                .await
                .map_err(|e| Error::new(ErrorKind::MachineOffline, e.message))?;
            if !active.is_empty() {
                return Err(Error::new(
                    ErrorKind::InvalidParams,
                    format!(
                        "machine {} still has {} active tasks",
                        stored.name,
                        active.len()
                    ),
                ));
            }
        }
        self.remove_row_and_connection(id)?;
        let _ = self
            .settings
            .events
            .send(Event::MachineRemoved { machine_id: id });
        Ok(())
    }

    /// Removes a machine that is gone for good, without contacting it.
    pub async fn forget(&self, id: i64) -> Result<MachineForgetResult> {
        {
            let lifecycle = self.lifecycle(id);
            let _held = lifecycle.lock().await;
            self.remove_row_and_connection(id)?;
        }
        let _ = self
            .settings
            .events
            .send(Event::MachineRemoved { machine_id: id });
        Ok(MachineForgetResult {
            archived_task_ids: Vec::new(),
        })
    }

    pub async fn retry(&self, id: i64) -> Result<()> {
        self.wake(id).await?;
        match lock(&self.live).get(&id) {
            Some(live) => {
                live.shared.retry();
                Ok(())
            }
            None => Err(Error::new(
                ErrorKind::NotFound,
                format!("no connection for machine {id}"),
            )),
        }
    }

    pub async fn test(&self, destination: &str) -> Result<MachineTestResult> {
        check_destination(destination)?;
        let platform = conn::test(&self.settings, destination)
            .await
            .map_err(|failure| Error::new(ErrorKind::Internal, failure.message()))?;
        Ok(MachineTestResult { platform })
    }

    /// Which of the machine's running sessions an update resumes and which it ends.
    pub async fn update_preview(&self, id: i64) -> Result<MachineUpdatePreview> {
        self.wake(id).await?;
        let shared = self.shared(id)?;
        let sessions: Vec<Session> = self
            .call_or_without_hello(
                &shared,
                id,
                method::SESSION_LIST,
                SessionListParams { task_id: None },
            )
            .await
            .ok_or_else(|| {
                Error::new(
                    ErrorKind::MachineOffline,
                    format!("machine {} is offline", shared.machine().name),
                )
            })?;
        let tasks: Vec<Task> = self
            .call_or_without_hello(
                &shared,
                id,
                method::TASK_LIST,
                TaskListParams {
                    project_id: None,
                    include_archived: true,
                },
            )
            .await
            .unwrap_or_default();
        let entries = sessions
            .into_iter()
            .filter(|session| running(session.status))
            .map(|session| {
                let task_title = tasks
                    .iter()
                    .find(|t| t.id == session.task_id)
                    .map(|t| t.title.clone())
                    .unwrap_or_default();
                let entry = MachineSessionRef {
                    session_id: session.id,
                    task_id: session.task_id,
                    task_title,
                    kind: session.kind,
                };
                (entry, session.resumable)
            })
            .collect();
        Ok(split_preview(entries))
    }

    /// Falls back to a connection without `hello`, which a blocked machine daemon still answers.
    async fn call_or_without_hello<P: Serialize + Clone, T: DeserializeOwned>(
        &self,
        shared: &Shared,
        id: i64,
        method: &str,
        params: P,
    ) -> Option<T> {
        match self.call(id, method, params.clone()).await {
            Ok(result) => Some(result),
            Err(_) => conn::call_without_hello(shared, method, params).await,
        }
    }

    /// Restarts the machine daemon on the current build; returns once the machine is ready on it.
    pub async fn update(&self, id: i64) -> Result<()> {
        self.wake(id).await?;
        self.shared(id)?.request_update().await
    }

    /// Returns once the machine is `Ready`; fails when it is blocked, removed or `timeout` passes.
    pub async fn wait_ready(&self, id: i64, timeout: Duration) -> Result<()> {
        let mut events = self.settings.events.subscribe();
        let wait = async {
            let mut machine = self.shared(id)?.machine();
            loop {
                match machine.status.state {
                    MachineState::Ready => return Ok(()),
                    MachineState::Blocked => {
                        return Err(Error::new(
                            ErrorKind::MachineOffline,
                            machine
                                .status
                                .error
                                .unwrap_or_else(|| format!("machine {} is blocked", machine.name)),
                        ))
                    }
                    _ => {}
                }
                machine = match events.recv().await {
                    Ok(Event::MachineChanged(m)) if m.id == id => m,
                    Ok(Event::MachineRemoved { machine_id }) if machine_id == id => {
                        return Err(Error::new(
                            ErrorKind::NotFound,
                            format!("machine {id} was removed"),
                        ))
                    }
                    Ok(_) => continue,
                    Err(RecvError::Lagged(_)) => self.shared(id)?.machine(),
                    Err(RecvError::Closed) => {
                        return Err(Error::new(
                            ErrorKind::Internal,
                            "the daemon is shutting down",
                        ))
                    }
                };
            }
        };
        tokio::time::timeout(timeout, wait).await.map_err(|_| {
            Error::new(
                ErrorKind::Timeout,
                format!(
                    "machine {id} did not connect within {} s",
                    timeout.as_secs()
                ),
            )
        })?
    }

    /// The machine's connection while it is ready.
    pub fn client(&self, id: i64) -> Option<Arc<Client>> {
        lock(&self.live).get(&id)?.shared.client()
    }
}

/// A hibernated session is not running, so a restart neither resumes nor ends it.
fn running(status: SessionStatus) -> bool {
    !matches!(status, SessionStatus::Exited | SessionStatus::Hibernated)
}

/// Sessions of unknown resumability are listed under `end`, which makes the preview inexact.
fn split_preview(entries: Vec<(MachineSessionRef, Option<bool>)>) -> MachineUpdatePreview {
    let mut preview = MachineUpdatePreview {
        exact: true,
        ..Default::default()
    };
    for (entry, resumable) in entries {
        match resumable {
            Some(true) => preview.resume.push(entry),
            Some(false) => preview.end.push(entry),
            None => {
                preview.exact = false;
                preview.end.push(entry);
            }
        }
    }
    preview
}

fn machine(stored: StoredMachine) -> Machine {
    Machine {
        id: stored.id,
        name: stored.name,
        destination: stored.destination,
        created_at: stored.created_at,
        status: MachineStatus::default(),
        provider: stored.provider.map(|p| MachineProvider {
            provider: p.provider,
            owned: p.owned,
            delete_with_tasks: p.delete_with_tasks,
        }),
    }
}

/// ssh would read a leading `-` as an option, e.g. `-oProxyCommand=…`.
pub(crate) fn check_destination(destination: &str) -> Result<()> {
    if destination.is_empty()
        || destination.starts_with('-')
        || destination
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(Error::new(
            ErrorKind::InvalidParams,
            format!("invalid ssh destination {destination:?}"),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use asterism_proto::types::{MachineSessionRef, SessionKind};

    use super::split_preview;

    fn entry(session_id: i64) -> MachineSessionRef {
        MachineSessionRef {
            session_id,
            task_id: 1,
            task_title: "t".into(),
            kind: SessionKind::Agent {
                name: "claude".into(),
            },
        }
    }

    #[test]
    fn unknown_resumability_ends_and_is_not_exact() {
        let preview = split_preview(vec![
            (entry(1), Some(true)),
            (entry(2), None),
            (entry(3), Some(false)),
        ]);
        assert_eq!(preview.resume, vec![entry(1)]);
        assert_eq!(preview.end, vec![entry(2), entry(3)]);
        assert!(!preview.exact);
        let known = split_preview(vec![(entry(1), Some(true)), (entry(3), Some(false))]);
        assert!(known.exact);
    }
}
