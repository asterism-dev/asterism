use std::sync::Arc;

use asterism_proto::rpc::ErrorKind;
use asterism_proto::types::{
    ActivityKind, Machine, ProviderVm, ProviderVmChoice, ProviderVmState, SettingType,
};
use serde_json::Value;

use super::{activity, Daemon};
use crate::error::{Error, Result};
use crate::integration_settings as settings;
use crate::machines::provider::CreatedVm;
use crate::machines::{check_destination, install, PROVISION_READY_TIMEOUT};
use crate::store::StoredProvider;

/// What a failed provisioning has to undo.
#[derive(Default)]
struct Undo {
    pending: Option<i64>,
    /// Ref and destination of a VM this provisioning created.
    created: Option<(String, String)>,
    machine_id: Option<i64>,
}

impl Daemon {
    /// Runs detached, so a client that goes away cannot cancel provisioning or its undo halfway.
    pub async fn provision_detached(
        self: &Arc<Self>,
        provider: String,
        vm: ProviderVmChoice,
        activity_token: Option<String>,
    ) -> Result<Machine> {
        let daemon = self.clone();
        tokio::spawn(async move {
            let (first, title) = match &vm {
                ProviderVmChoice::New { name, .. } => ("Create VM", name.trim().to_string()),
                ProviderVmChoice::Existing { vm_ref } => ("Start VM", vm_ref.clone()),
            };
            let activity = daemon.start_activity(
                ActivityKind::CreateTask,
                title,
                activity_token,
                &[first, "Accept host key", "Install", "Connect"],
            );
            let _guard = activity::ActivityGuard {
                daemon: &daemon,
                id: activity,
            };
            match daemon
                .provision_machine(&provider, &vm, Some(activity))
                .await
            {
                Ok(id) => daemon.machines().get(id),
                Err(e) => {
                    daemon.fail_activity_step(activity, e.message.clone(), true);
                    Err(e)
                }
            }
        })
        .await
        .map_err(|e| Error::new(ErrorKind::Internal, e.to_string()))?
    }

    /// Adds the chosen provider VM as a machine and waits until it is ready; returns the machine id.
    pub async fn provision_machine(
        self: &Arc<Self>,
        provider: &str,
        vm: &ProviderVmChoice,
        activity: Option<i64>,
    ) -> Result<i64> {
        let mut undo = Undo::default();
        let provisioned = self.provision(provider, vm, activity, &mut undo).await;
        if provisioned.is_err() {
            self.undo(provider, vm, undo).await;
        }
        provisioned
    }

    async fn provision(
        self: &Arc<Self>,
        provider: &str,
        vm: &ProviderVmChoice,
        activity: Option<i64>,
        undo: &mut Undo,
    ) -> Result<i64> {
        let step = || {
            if let Some(id) = activity {
                self.advance_activity(id, None);
            }
        };
        let (name, destination, stored) = match vm {
            ProviderVmChoice::New {
                name,
                options,
                delete_with_tasks,
            } => {
                let name = name.trim();
                self.check_new_vm(provider, name, options).await?;
                undo.pending = Some(self.store().add_pending_vm(provider, name)?);
                let created = match self.create_vm(provider, name, options).await {
                    Ok(created) => created,
                    Err(e) => {
                        // The VM may exist anyway; the startup sweep finds it by its unique name.
                        undo.pending = None;
                        return Err(e);
                    }
                };
                undo.created = Some((created.vm_ref.clone(), created.destination.clone()));
                let stored = StoredProvider {
                    provider: provider.to_string(),
                    vm_ref: created.vm_ref,
                    owned: true,
                    delete_with_tasks: *delete_with_tasks,
                    hibernated: false,
                };
                (name.to_string(), created.destination, stored)
            }
            ProviderVmChoice::Existing { vm_ref } => {
                let vm = self
                    .provider_list(provider)
                    .await?
                    .vms
                    .into_iter()
                    .find(|vm| &vm.vm_ref == vm_ref)
                    .ok_or_else(|| {
                        Error::new(
                            ErrorKind::NotFound,
                            format!("{provider} has no VM {vm_ref:?}"),
                        )
                    })?;
                // Checked before resuming, so a clash does not leave the VM running.
                if self.store().machines()?.iter().any(|m| m.name == vm.name) {
                    return Err(Error::new(
                        ErrorKind::InvalidParams,
                        format!("a machine named {} already exists", vm.name),
                    ));
                }
                let destination = self.start_vm(provider, &vm).await?;
                let stored = StoredProvider {
                    provider: provider.to_string(),
                    vm_ref: vm.vm_ref,
                    owned: false,
                    delete_with_tasks: false,
                    hibernated: false,
                };
                (vm.name, destination, stored)
            }
        };
        step();
        check_destination(&destination)?;
        install::trust_host_key(&self.options.ssh_bin, &destination, PROVISION_READY_TIMEOUT)
            .await
            .map_err(|e| Error::new(ErrorKind::MachineOffline, e.to_string()))?;
        step();
        // Before the machine exists, so a failed install fails here instead of retrying offline.
        self.machines().install(&destination).await?;
        step();
        let machine = self.machines().add_provided(&name, &destination, stored)?;
        undo.machine_id = Some(machine.id);
        if let Some(id) = undo.pending.take() {
            self.store().remove_pending_vm(id)?;
        }
        self.machines()
            .wait_ready(machine.id, PROVISION_READY_TIMEOUT)
            .await?;
        self.machines().check_remote(machine.id).await?;
        step();
        Ok(machine.id)
    }

    async fn create_vm(
        &self,
        id: &str,
        name: &str,
        options: &serde_json::Map<String, Value>,
    ) -> Result<CreatedVm> {
        let (provider, settings) = (self.provider(id)?, self.provider_settings(id)?);
        self.within(id, None, provider.create(name, options, &settings))
            .await
    }

    async fn check_new_vm(
        &self,
        provider: &str,
        name: &str,
        options: &serde_json::Map<String, Value>,
    ) -> Result<()> {
        if name.is_empty() {
            return Err(Error::new(ErrorKind::InvalidParams, "VM name is empty"));
        }
        if self.store().machines()?.iter().any(|m| m.name == name) {
            return Err(Error::new(
                ErrorKind::InvalidParams,
                format!("a machine named {name} already exists"),
            ));
        }
        let listed = self.provider_list(provider).await?;
        // Pending VMs are deleted by name, so the name must not match a VM Asterism did not create.
        if listed.vms.iter().any(|vm| vm.name == name) {
            return Err(Error::new(
                ErrorKind::InvalidParams,
                format!("{provider} already has a VM named {name}"),
            ));
        }
        let specs: Vec<_> = listed
            .create_options
            .into_iter()
            .filter(|spec| spec.kind != SettingType::Secret)
            .collect();
        if let Some(missing) = specs.iter().find(|spec| {
            spec.required
                && spec.default.is_none()
                && options.get(&spec.key).is_none_or(Value::is_null)
        }) {
            return Err(Error::new(
                ErrorKind::InvalidParams,
                format!("{} is required", missing.title),
            ));
        }
        for (key, value) in options {
            let spec = specs.iter().find(|s| &s.key == key).ok_or_else(|| {
                Error::new(
                    ErrorKind::InvalidParams,
                    format!("{provider} has no create option {key:?}"),
                )
            })?;
            settings::check(spec, value)?;
        }
        Ok(())
    }

    /// Deletes a provider VM; one the provider no longer knows counts as deleted.
    pub(crate) async fn delete_vm(&self, provider: &str, vm_ref: &str) -> Result<()> {
        let (p, settings) = (self.provider(provider)?, self.provider_settings(provider)?);
        match self
            .within(provider, None, p.delete(vm_ref, &settings))
            .await
        {
            Err(e) if e.kind == ErrorKind::NotFound => Ok(()),
            other => other,
        }
    }

    pub(crate) async fn resume_vm(&self, id: &str, vm_ref: &str) -> Result<String> {
        let (provider, settings) = (self.provider(id)?, self.provider_settings(id)?);
        self.within(id, None, provider.resume(vm_ref, &settings))
            .await
    }

    pub(crate) async fn hibernate_vm(&self, id: &str, vm_ref: &str) -> Result<()> {
        let (provider, settings) = (self.provider(id)?, self.provider_settings(id)?);
        self.within(id, None, provider.hibernate(vm_ref, &settings))
            .await
    }

    /// Resumes a hibernated or stopped VM; returns where it is reachable.
    async fn start_vm(&self, provider: &str, vm: &ProviderVm) -> Result<String> {
        if !matches!(
            vm.state,
            ProviderVmState::Hibernated | ProviderVmState::Stopped
        ) {
            return Ok(vm.destination.clone());
        }
        self.resume_vm(provider, &vm.vm_ref).await
    }

    /// Best effort: the caller reports the original error, so cleanup failures are only logged.
    async fn undo(&self, provider: &str, vm: &ProviderVmChoice, undo: Undo) {
        if let Some(id) = undo.machine_id {
            // Not `remove`: that asks the machine's server, which a failed provisioning may never have reached.
            if let Err(e) = self.machines().forget(id).await {
                eprintln!(
                    "asterismd: removing machine {id} after a failed provisioning failed: {e}"
                );
            }
        }
        let mut deleted = true;
        if let Some((vm_ref, destination)) = undo.created {
            // A rejected destination was never trusted, so there is no host key to forget.
            if check_destination(&destination).is_ok() {
                install::forget_host_key(
                    &self.options.ssh_bin,
                    &self.options.keygen_bin,
                    &destination,
                )
                .await;
            }
            if let Err(e) = self.delete_vm(provider, &vm_ref).await {
                eprintln!("asterismd: {provider}: deleting VM {vm_ref} after a failed provisioning failed: {e}");
                deleted = false;
            }
        }
        let store = self.store();
        if let Some(id) = undo.pending {
            if let Err(e) = store.remove_pending_vm(id) {
                eprintln!("asterismd: removing pending VM {id} failed: {e}");
            }
        }
        // Leaves the VM to the startup sweep, which deletes it by name.
        if let (false, ProviderVmChoice::New { name, .. }) = (deleted, vm) {
            if let Err(e) = store.add_pending_vm(provider, name.trim()) {
                eprintln!("asterismd: recording VM {name} for deletion failed: {e}");
            }
        }
    }

    /// Deletes VMs whose creation was interrupted by a crash; rows of unreachable providers are kept.
    pub async fn cleanup_pending_vms(self: Arc<Self>) {
        let pending = match self.store().pending_vms() {
            Ok(pending) => pending,
            Err(e) => {
                eprintln!("asterismd: reading pending VMs failed: {e}");
                return;
            }
        };
        for (id, provider, name) in pending {
            let vms = match self.provider_list(&provider).await {
                Ok(list) => list.vms,
                Err(e) => {
                    eprintln!("asterismd: {provider}: keeping pending VM {name}: {e}");
                    continue;
                }
            };
            let adopted: Vec<String> = match self.store().machines() {
                Ok(machines) => machines
                    .into_iter()
                    .filter_map(|m| m.provider)
                    .filter(|p| p.provider == provider)
                    .map(|p| p.vm_ref)
                    .collect(),
                Err(e) => {
                    eprintln!("asterismd: reading machines failed: {e}");
                    continue;
                }
            };
            let mut all_deleted = true;
            // A crash between adding the machine and clearing the row leaves a VM that is already a machine.
            for vm in vms
                .iter()
                .filter(|vm| vm.name == name && !adopted.contains(&vm.vm_ref))
            {
                if let Err(e) = self.delete_vm(&provider, &vm.vm_ref).await {
                    eprintln!("asterismd: {provider}: deleting pending VM {name} failed: {e}");
                    all_deleted = false;
                }
            }
            if all_deleted {
                if let Err(e) = self.store().remove_pending_vm(id) {
                    eprintln!("asterismd: removing pending VM {name} failed: {e}");
                }
            }
        }
    }
}
