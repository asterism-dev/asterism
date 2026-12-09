use std::sync::Arc;

use asterism_proto::rpc::ErrorKind;
use asterism_proto::types::Event;

use super::{check_destination, install, Machines, PROVISION_READY_TIMEOUT};
use crate::error::{Error, Result};
use crate::lock;
use crate::store::{StoredMachine, StoredProvider};

impl Machines {
    /// Serialises hibernating, waking and deleting one machine's VM.
    pub(super) fn lifecycle(&self, id: i64) -> Arc<tokio::sync::Mutex<()>> {
        lock(&self.lifecycle).entry(id).or_default().clone()
    }

    /// Hibernates an owned VM once no active task is left on it.
    pub async fn hibernate_if_idle(&self, id: i64) -> Result<()> {
        let lifecycle = self.lifecycle(id);
        let _held = lifecycle.lock().await;
        self.hibernate_locked(id, true).await
    }

    /// With `recount`, an active task on the managed server keeps the VM running.
    async fn hibernate_locked(&self, id: i64, recount: bool) -> Result<()> {
        let daemon = self.daemon()?;
        let (stored, p) = {
            let store = daemon.store();
            let Some(stored) = store.machine(id)? else {
                return Ok(());
            };
            let Some(p) = stored.provider.clone().filter(|p| p.owned && !p.hibernated) else {
                return Ok(());
            };
            (stored, p)
        };
        if recount && !self.managed_tasks(id, false).await?.is_empty() {
            return Ok(());
        }
        daemon.hibernate_vm(&p.provider, &p.vm_ref).await?;
        daemon.store().set_machine_hibernated(id, true)?;
        // Replaces the live connection with an idle entry shown as `Hibernated`.
        self.connect(
            StoredMachine {
                provider: Some(StoredProvider {
                    hibernated: true,
                    ..p
                }),
                ..stored
            },
            false,
        );
        Ok(())
    }

    /// Hibernates an idle owned VM; with `delete`, one without any task left is deleted if it is set to go with its tasks.
    pub(super) async fn recount(&self, id: i64, delete: bool) -> Result<()> {
        let lifecycle = self.lifecycle(id);
        let _held = lifecycle.lock().await;
        let Some(p) = self
            .daemon()?
            .store()
            .machine(id)?
            .and_then(|m| m.provider)
            .filter(|p| p.owned && !p.hibernated)
        else {
            return Ok(());
        };
        let tasks = self.managed_tasks(id, true).await?;
        if tasks.iter().any(|t| !t.archived) {
            return Ok(());
        }
        if delete && tasks.is_empty() && p.delete_with_tasks {
            return self.delete_locked(id).await;
        }
        self.hibernate_locked(id, false).await
    }

    /// Resumes a hibernated VM and returns once its machine is ready again.
    pub async fn wake(&self, id: i64) -> Result<()> {
        let lifecycle = self.lifecycle(id);
        let _held = lifecycle.lock().await;
        let daemon = self.daemon()?;
        let Some(stored) = daemon.store().machine(id)? else {
            return Ok(());
        };
        let Some(p) = stored.provider.clone().filter(|p| p.hibernated) else {
            return Ok(());
        };
        // Not NotFound: callers read that as "the machine is gone" and drop the task.
        let offline = |e: Error| {
            Error::new(
                ErrorKind::MachineOffline,
                format!("waking machine {}: {}", stored.name, e.message),
            )
        };
        let resumed = daemon
            .resume_vm(&p.provider, &p.vm_ref)
            .await
            .map_err(offline)?;
        if resumed != stored.destination {
            check_destination(&resumed).map_err(offline)?;
            // Trusted before it is stored, so a failure here retries the trust on the next wake.
            install::trust_host_key(&self.settings.ssh_bin, &resumed, PROVISION_READY_TIMEOUT)
                .await
                .map_err(|e| Error::new(ErrorKind::MachineOffline, e.to_string()))?;
            daemon.store().set_machine_destination(id, &resumed)?;
        }
        daemon.store().set_machine_hibernated(id, false)?;
        self.connect(
            StoredMachine {
                destination: resumed,
                provider: Some(StoredProvider {
                    hibernated: false,
                    ..p
                }),
                ..stored
            },
            true,
        );
        self.wait_ready(id, PROVISION_READY_TIMEOUT).await
    }

    /// Deletes an owned VM, its `known_hosts` entry and its machine row; a task left, or a server that cannot be asked, only hibernates it.
    pub async fn delete_vm(&self, id: i64) -> Result<()> {
        let lifecycle = self.lifecycle(id);
        let _held = lifecycle.lock().await;
        match self.managed_tasks(id, true).await {
            Ok(tasks) if tasks.is_empty() => self.delete_locked(id).await,
            Ok(_) => self.hibernate_locked(id, true).await,
            Err(_) => self.hibernate_locked(id, false).await,
        }
    }

    /// Deletes an owned VM whose managed server has no task at all; anything else is refused.
    pub async fn discard(&self, id: i64) -> Result<()> {
        let lifecycle = self.lifecycle(id);
        let _held = lifecycle.lock().await;
        let tasks = self.managed_tasks(id, true).await?;
        if !tasks.is_empty() {
            return Err(Error::new(
                ErrorKind::InvalidParams,
                format!("machine {id} still has {} tasks", tasks.len()),
            ));
        }
        self.delete_locked(id).await
    }

    async fn delete_locked(&self, id: i64) -> Result<()> {
        let daemon = self.daemon()?;
        let stored = daemon
            .store()
            .machine(id)?
            .ok_or_else(|| Error::new(ErrorKind::NotFound, format!("no machine with id {id}")))?;
        let p = stored.provider.filter(|p| p.owned).ok_or_else(|| {
            Error::new(
                ErrorKind::InvalidParams,
                format!("machine {} was not created by a provider", stored.name),
            )
        })?;
        if let Err(e) = daemon.delete_vm(&p.provider, &p.vm_ref).await {
            // Not left running: the caller only warns, and no task will hibernate it later.
            if let Err(h) = self.hibernate_locked(id, false).await {
                eprintln!("asterismd: machine {id}: hibernating after a failed delete failed: {h}");
            }
            return Err(e);
        }
        install::forget_host_key(
            &self.settings.ssh_bin,
            &daemon.options.keygen_bin,
            &stored.destination,
        )
        .await;
        self.remove_row_and_connection(id)?;
        let _ = self
            .settings
            .events
            .send(Event::MachineRemoved { machine_id: id });
        Ok(())
    }
}
