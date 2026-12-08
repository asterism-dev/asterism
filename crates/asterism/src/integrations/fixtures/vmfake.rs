use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use asterism_proto::rpc::{ErrorKind, RpcError};
use asterism_proto::types::{SettingSpec, SettingType};
use serde_json::{json, Map, Value};

use super::super::protocol::method;
use super::super::{
    blocking, unknown_method, CallFuture, Integration, IntegrationSpec, MachineProviderDecl,
};

pub struct VmFake {
    pub vms: PathBuf,
    pub fail: String,
}

fn spec() -> &'static IntegrationSpec {
    static SPEC: OnceLock<IntegrationSpec> = OnceLock::new();
    SPEC.get_or_init(|| IntegrationSpec {
        name: "vmfake".into(),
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

fn create_options() -> Vec<SettingSpec> {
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
    if std::env::var("FIXTURE_REQUIRED").is_ok_and(|v| !v.is_empty()) {
        let mut region = option("region", "Region", SettingType::String, None, &[]);
        region.required = true;
        list.push(region);
    }
    list
}

fn plugin_error(message: impl Into<String>) -> RpcError {
    RpcError::new(ErrorKind::PluginError, message)
}

fn env_nonempty(var: &str) -> Option<String> {
    std::env::var(var).ok().filter(|v| !v.is_empty())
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
            method::MACHINE_PROVIDER_LIST => {
                let view: Vec<Value> = vms
                    .iter()
                    .map(|(r, v)| {
                        json!({"ref": r, "name": v["name"], "state": v["state"],
                               "destination": v["destination"]})
                    })
                    .collect();
                Ok(json!({"vms": view, "create_options": create_options()}))
            }
            method::MACHINE_PROVIDER_CREATE => {
                let vm_ref = format!("vm-{}", vms.len() + 1);
                let destination = std::env::var("FIXTURE_DESTINATION").unwrap_or_default();
                vms.insert(
                    vm_ref.clone(),
                    json!({"name": params["name"], "state": "running", "destination": destination}),
                );
                Ok(json!({"ref": vm_ref, "name": params["name"], "destination": destination}))
            }
            method::MACHINE_PROVIDER_RESUME
            | method::MACHINE_PROVIDER_HIBERNATE
            | method::MACHINE_PROVIDER_DELETE => {
                let vm = vm_ref.and_then(|r| vms.get_mut(r)).ok_or_else(|| {
                    plugin_error(format!("unknown vm {}", vm_ref.unwrap_or("None")))
                })?;
                match method_name {
                    method::MACHINE_PROVIDER_RESUME => {
                        vm["state"] = json!("running");
                        if let Some(d) = env_nonempty("FIXTURE_RESUME_DESTINATION") {
                            vm["destination"] = json!(d);
                        }
                        Ok(json!({"destination": vm["destination"]}))
                    }
                    method::MACHINE_PROVIDER_HIBERNATE => {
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

    fn call<'a>(
        &'a self,
        method_name: &'a str,
        params: Value,
        _settings: Map<String, Value>,
    ) -> CallFuture<'a> {
        Box::pin(async move {
            let me = VmFake {
                vms: self.vms.clone(),
                fail: self.fail.clone(),
            };
            let method_name = method_name.to_string();
            blocking(move || me.handle(&method_name, params)).await
        })
    }
}
