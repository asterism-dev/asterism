use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use asterism_proto::rpc::{ErrorKind, RpcError};
use asterism_proto::types::{SettingSpec, SettingType};
use serde_json::{json, Map, Value};

use super::super::{unknown_method, CallFuture, Integration, IntegrationSpec, MachineProviderDecl};
use crate::machines::provider::{
    blocking, CreatedVm, MachineProvider, ProviderFuture, ProviderList, SettingValues,
};

const LIST: &str = "machine_provider.list";
const CREATE: &str = "machine_provider.create";
const RESUME: &str = "machine_provider.resume";
const HIBERNATE: &str = "machine_provider.hibernate";
const DELETE: &str = "machine_provider.delete";

#[derive(Clone, Default)]
pub struct VmFake {
    pub vms: PathBuf,
    pub fail: String,
    pub destination: String,
    pub resume_destination: String,
    pub require_region: bool,
}

fn spec() -> &'static IntegrationSpec {
    static SPEC: OnceLock<IntegrationSpec> = OnceLock::new();
    SPEC.get_or_init(|| IntegrationSpec {
        name: "vmfake".into(),
        display_name: "Fake VMs".into(),
        description: "Test fixture machine provider".into(),
        settings: Vec::new(),
        agents: Vec::new(),
        forges: Vec::new(),
        task_sources: Vec::new(),
        machine_providers: vec![MachineProviderDecl {
            id: "vmfake".into(),
            display_name: "Fake VMs".into(),
        }],
    })
}

fn create_options(require_region: bool) -> Vec<SettingSpec> {
    let option =
        |key: &str, title: &str, kind, default: Option<Value>, options: &[&str]| SettingSpec {
            key: key.into(),
            title: title.into(),
            kind,
            required: false,
            description: None,
            default,
            options: options.iter().map(|o| o.to_string()).collect(),
        };
    let mut list = vec![
        option("cpus", "CPUs", SettingType::Number, Some(json!(2)), &[]),
        option(
            "image",
            "Image",
            SettingType::Enum,
            Some(json!("base")),
            &["base", "gpu"],
        ),
        option("token", "Token", SettingType::Secret, None, &[]),
    ];
    if require_region {
        let mut region = option("region", "Region", SettingType::String, None, &[]);
        region.required = true;
        list.push(region);
    }
    list
}

fn plugin_error(message: impl Into<String>) -> RpcError {
    RpcError::new(ErrorKind::PluginError, message)
}

impl VmFake {
    fn load(&self) -> Value {
        std::fs::read(&self.vms)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_else(|| json!({"vms": {}, "calls": []}))
    }

    fn save(&self, state: &Value) -> Result<(), RpcError> {
        std::fs::write(&self.vms, state.to_string()).map_err(|e| plugin_error(e.to_string()))
    }

    fn handle(&self, method_name: &str, params: Value) -> Result<Value, RpcError> {
        static LOCK: Mutex<()> = Mutex::new(());
        let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut state = self.load();
        state["calls"]
            .as_array_mut()
            .ok_or_else(|| plugin_error("corrupt state"))?
            .push(json!({"method": method_name, "params": params}));
        let outcome = self.apply(method_name, &params, &mut state);
        self.save(&state)?;
        outcome
    }

    fn apply(
        &self,
        method_name: &str,
        params: &Value,
        state: &mut Value,
    ) -> Result<Value, RpcError> {
        let vms = state["vms"]
            .as_object_mut()
            .ok_or_else(|| plugin_error("corrupt state"))?;
        let vm_ref = params["ref"].as_str();
        if self.fail == method_name {
            return Err(plugin_error(format!("forced failure in {method_name}")));
        }
        match method_name {
            LIST => {
                let view: Vec<Value> = vms
                    .iter()
                    .map(|(r, v)| {
                        json!({"ref": r, "name": v["name"], "state": v["state"],
                               "destination": v["destination"]})
                    })
                    .collect();
                Ok(json!({"vms": view, "create_options": create_options(self.require_region)}))
            }
            CREATE => {
                let vm_ref = format!("vm-{}", vms.len() + 1);
                let destination = &self.destination;
                vms.insert(
                    vm_ref.clone(),
                    json!({"name": params["name"], "state": "running", "destination": destination}),
                );
                Ok(json!({"ref": vm_ref, "name": params["name"], "destination": destination}))
            }
            RESUME | HIBERNATE | DELETE => {
                let vm = vm_ref.and_then(|r| vms.get_mut(r)).ok_or_else(|| {
                    plugin_error(format!("unknown vm {}", vm_ref.unwrap_or("None")))
                })?;
                match method_name {
                    RESUME => {
                        vm["state"] = json!("running");
                        if !self.resume_destination.is_empty() {
                            vm["destination"] = json!(self.resume_destination);
                        }
                        Ok(json!({"destination": vm["destination"]}))
                    }
                    HIBERNATE => {
                        vm["state"] = json!("hibernated");
                        Ok(Value::Null)
                    }
                    _ => {
                        vms.remove(vm_ref.unwrap_or_default());
                        Ok(Value::Null)
                    }
                }
            }
            other => Err(unknown_method(other)),
        }
    }
}

impl Integration for VmFake {
    fn spec(&self) -> &IntegrationSpec {
        spec()
    }

    fn call<'a>(&'a self, method: &'a str, _: Value, _: Map<String, Value>) -> CallFuture<'a> {
        Box::pin(async move { Err(unknown_method(method)) })
    }

    fn machine_provider(&self) -> Option<Arc<dyn MachineProvider>> {
        Some(Arc::new(self.clone()))
    }
}

impl VmFake {
    fn typed<T: serde::de::DeserializeOwned + Send + 'static>(
        &self,
        method: &'static str,
        params: Value,
    ) -> ProviderFuture<'_, T> {
        let me = self.clone();
        Box::pin(blocking(move || {
            let reply = me.handle(method, params)?;
            serde_json::from_value(reply).map_err(|e| plugin_error(e.to_string()))
        }))
    }
}

impl MachineProvider for VmFake {
    fn id(&self) -> &str {
        "vmfake"
    }

    fn display_name(&self) -> &str {
        "Fake VMs"
    }

    fn unavailable(&self) -> Option<String> {
        None
    }

    fn list<'a>(&'a self, _settings: &'a SettingValues) -> ProviderFuture<'a, ProviderList> {
        self.typed(LIST, json!({"provider": "vmfake"}))
    }

    fn create<'a>(
        &'a self,
        name: &'a str,
        options: &'a Map<String, Value>,
        _settings: &'a SettingValues,
    ) -> ProviderFuture<'a, CreatedVm> {
        self.typed(
            CREATE,
            json!({"provider": "vmfake", "name": name, "options": options}),
        )
    }

    fn resume<'a>(
        &'a self,
        vm_ref: &'a str,
        _settings: &'a SettingValues,
    ) -> ProviderFuture<'a, String> {
        let reply = self.typed::<Value>(RESUME, json!({"provider": "vmfake", "ref": vm_ref}));
        Box::pin(async move {
            Ok(reply.await?["destination"]
                .as_str()
                .unwrap_or_default()
                .into())
        })
    }

    fn hibernate<'a>(
        &'a self,
        vm_ref: &'a str,
        _settings: &'a SettingValues,
    ) -> ProviderFuture<'a, ()> {
        self.typed(HIBERNATE, json!({"provider": "vmfake", "ref": vm_ref}))
    }

    fn delete<'a>(
        &'a self,
        vm_ref: &'a str,
        _settings: &'a SettingValues,
    ) -> ProviderFuture<'a, ()> {
        self.typed(DELETE, json!({"provider": "vmfake", "ref": vm_ref}))
    }
}
