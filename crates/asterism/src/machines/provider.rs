use std::future::Future;
use std::pin::Pin;

use asterism_proto::rpc::{ErrorKind, RpcError};
use asterism_proto::types::{ProviderVm, SettingSpec};
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::error::{Error, Result};

pub type SettingValues = Map<String, Value>;
pub type ProviderFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T>> + Send + 'a>>;

#[derive(Debug, Clone, Deserialize)]
pub struct ProviderList {
    pub vms: Vec<ProviderVm>,
    #[serde(default)]
    pub create_options: Vec<SettingSpec>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreatedVm {
    #[serde(rename = "ref")]
    pub vm_ref: String,
    pub name: String,
    pub destination: String,
}

pub(crate) async fn blocking<T, F>(f: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce() -> std::result::Result<T, RpcError> + Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| Error::new(ErrorKind::Internal, e.to_string()))?
        .map_err(|e| Error::new(e.kind(), e.message))
}

pub trait MachineProvider: Send + Sync {
    fn id(&self) -> &str;
    fn display_name(&self) -> &str;
    /// Why the provider's tool is missing, found without running it.
    fn unavailable(&self) -> Option<String>;
    fn list<'a>(&'a self, settings: &'a SettingValues) -> ProviderFuture<'a, ProviderList>;
    fn create<'a>(
        &'a self,
        name: &'a str,
        options: &'a Map<String, Value>,
        settings: &'a SettingValues,
    ) -> ProviderFuture<'a, CreatedVm>;
    /// Returns the VM's new destination.
    fn resume<'a>(
        &'a self,
        vm_ref: &'a str,
        settings: &'a SettingValues,
    ) -> ProviderFuture<'a, String>;
    fn hibernate<'a>(
        &'a self,
        vm_ref: &'a str,
        settings: &'a SettingValues,
    ) -> ProviderFuture<'a, ()>;
    /// A VM the provider no longer knows counts as deleted.
    fn delete<'a>(&'a self, vm_ref: &'a str, settings: &'a SettingValues)
        -> ProviderFuture<'a, ()>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use asterism_proto::types::ProviderVmState;
    use serde_json::json;

    #[test]
    fn provider_list_payload_deserializes() {
        let list: ProviderList = serde_json::from_value(json!({
            "vms": [
                {"ref": "a", "name": "one", "state": "running", "destination": "u@h"},
                {"ref": "b", "name": "two", "state": "migrating", "destination": ""},
            ],
        }))
        .unwrap();
        assert_eq!(list.vms[0].vm_ref, "a");
        assert_eq!(list.vms[1].state, ProviderVmState::Other);
        assert!(list.create_options.is_empty());
    }
}
