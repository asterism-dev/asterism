use std::io::ErrorKind as IoKind;
use std::net::{TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use asterism_proto::rpc::{ErrorKind, RpcError};
use asterism_proto::types::{ProviderVmState, SettingSpec, SettingType};
use serde_json::{json, Map, Value};

use super::protocol::{
    method, params, to_value, ProviderCreateParams, ProviderCreateResult, ProviderListResult,
    ProviderResumeResult, ProviderVm, ProviderVmParams,
};
use super::{
    blocking, unknown_method, CallFuture, Integration, IntegrationSpec, MachineProviderDecl,
};

// the CLI's own default of 5m can be too short when a node first pulls an image
const WAIT: [&str; 3] = ["--wait", "--timeout", "10m"];
const NOT_FOUND_EXIT: i32 = 5;
const TIMEOUT_EXIT: i32 = 6;

#[derive(Clone)]
pub struct Observatory {
    bin: PathBuf,
    ssh_wait: Duration,
    pub ssh_host: fn(&str) -> (String, u16),
}

fn internal_host(name: &str) -> (String, u16) {
    (format!("{name}.internal"), 22)
}

fn spec() -> &'static IntegrationSpec {
    static SPEC: OnceLock<IntegrationSpec> = OnceLock::new();
    SPEC.get_or_init(|| {
        let setting =
            |key: &str, title: &str, kind, description: Option<&str>, default| SettingSpec {
                key: key.into(),
                title: title.into(),
                kind,
                required: false,
                description: description.map(String::from),
                default: Some(default),
                options: Vec::new(),
            };
        IntegrationSpec {
            name: "observatory".into(),
            display_name: "Observatory".into(),
            description: "Observatory VMs as machines".into(),
            settings: vec![
                setting(
                    "image",
                    "Default image",
                    SettingType::String,
                    Some("Image ref for new VMs; empty uses your default image"),
                    json!(""),
                ),
                setting("cpus", "Default CPUs", SettingType::Number, None, json!(2)),
                setting(
                    "memory_gb",
                    "Default RAM (GB)",
                    SettingType::Number,
                    None,
                    json!(4),
                ),
                setting(
                    "disk_gb",
                    "Default disk (GB)",
                    SettingType::Number,
                    None,
                    json!(20),
                ),
            ],
            agents: Vec::new(),
            forges: Vec::new(),
            task_sources: Vec::new(),
            machine_providers: vec![MachineProviderDecl {
                id: "observatory".into(),
                display_name: "Observatory".into(),
            }],
        }
    })
}

fn plugin_error(message: impl Into<String>) -> RpcError {
    RpcError::new(ErrorKind::PluginError, message)
}

fn destination(name: &str) -> String {
    format!("dev@{name}.internal")
}

fn vm_state(state: &str) -> ProviderVmState {
    match state {
        "running" | "suspended" => ProviderVmState::Running,
        "stopped" | "paused" => ProviderVmState::Stopped,
        "hibernated" => ProviderVmState::Hibernated,
        _ => ProviderVmState::Other,
    }
}

fn setting_or<'a>(settings: &'a Map<String, Value>, key: &str, default: &'a Value) -> &'a Value {
    settings
        .get(key)
        .filter(|v| !v.is_null())
        .unwrap_or(default)
}

fn number_option(key: &str, title: &str, default: Value) -> SettingSpec {
    SettingSpec {
        key: key.into(),
        title: title.into(),
        kind: SettingType::Number,
        required: true,
        description: None,
        default: Some(default),
        options: Vec::new(),
    }
}

fn whole_number(options: &Map<String, Value>, key: &str) -> Result<u64, RpcError> {
    let value = options
        .get(key)
        .ok_or_else(|| RpcError::new(ErrorKind::InvalidParams, format!("missing {key}")))?;
    let whole = value
        .as_u64()
        .or_else(|| {
            value
                .as_f64()
                .filter(|f| f.fract() == 0.0 && *f >= 1.0)
                .map(|f| f as u64)
        })
        .filter(|n| *n >= 1);
    whole.ok_or_else(|| {
        RpcError::new(
            ErrorKind::InvalidParams,
            format!("{key} must be a whole number of at least 1, got {value}"),
        )
    })
}

fn field<'a>(value: &'a Value, key: &str) -> Result<&'a str, RpcError> {
    value[key]
        .as_str()
        .ok_or_else(|| plugin_error(format!("unexpected CLI output: missing {key}")))
}

impl Observatory {
    pub fn new() -> Self {
        Self::with_bin(PathBuf::from("observatory"), Duration::from_secs(300))
    }

    pub fn with_bin(bin: PathBuf, ssh_wait: Duration) -> Self {
        Self {
            bin,
            ssh_wait,
            ssh_host: internal_host,
        }
    }

    fn run_cli(&self, args: &[&str]) -> Result<Value, RpcError> {
        let output = Command::new(&self.bin)
            .args(args)
            .arg("--json")
            .stdin(Stdio::null())
            .output()
            .map_err(|e| match e.kind() {
                IoKind::NotFound => plugin_error("observatory CLI not found on PATH"),
                _ => plugin_error(e.to_string()),
            })?;
        if !output.status.success() {
            let code = output.status.code();
            let kind = match code {
                Some(NOT_FOUND_EXIT) => ErrorKind::NotFound,
                Some(TIMEOUT_EXIT) => ErrorKind::Timeout,
                _ => ErrorKind::PluginError,
            };
            // stderr also carries update hints and session warnings; the error is the "observatory: " line
            let stderr = String::from_utf8_lossy(&output.stderr);
            let message = stderr
                .lines()
                .filter_map(|l| l.strip_prefix("observatory: "))
                .next_back()
                .map(String::from)
                .unwrap_or_else(|| {
                    let trimmed = stderr.trim();
                    if trimmed.is_empty() {
                        format!("observatory exited with {}", code.unwrap_or(-1))
                    } else {
                        trimmed.to_string()
                    }
                });
            return Err(RpcError::new(kind, message));
        }
        if output.stdout.iter().all(u8::is_ascii_whitespace) {
            return Ok(Value::Null);
        }
        serde_json::from_slice(&output.stdout).map_err(|e| plugin_error(e.to_string()))
    }

    fn wait_for_ssh(&self, name: &str) -> Result<(), RpcError> {
        let (host, port) = (self.ssh_host)(name);
        let deadline = Instant::now() + self.ssh_wait;
        loop {
            let connected = (host.as_str(), port)
                .to_socket_addrs()
                .ok()
                .and_then(|mut addrs| {
                    addrs.find_map(|a| TcpStream::connect_timeout(&a, Duration::from_secs(2)).ok())
                });
            if connected.is_some() {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(RpcError::new(
                    ErrorKind::Timeout,
                    format!(
                        "VM {name} did not accept SSH within {} s; is your WireGuard device up?",
                        self.ssh_wait.as_secs()
                    ),
                ));
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    }

    fn list(&self, settings: &Map<String, Value>) -> Result<Value, RpcError> {
        let listed = self.run_cli(&["vm", "list"])?;
        let vms = listed["vms"]
            .as_array()
            .ok_or_else(|| plugin_error("unexpected CLI output: missing vms"))?
            .iter()
            .map(|vm| {
                let name = field(vm, "name")?;
                Ok(ProviderVm {
                    vm_ref: field(vm, "id")?.to_string(),
                    name: name.to_string(),
                    state: vm_state(vm["state"].as_str().unwrap_or_default()),
                    destination: destination(name),
                })
            })
            .collect::<Result<Vec<_>, RpcError>>()?;
        let mut images = vec!["default".to_string()];
        let listed_images = self.run_cli(&["image", "list"])?;
        for image in listed_images.as_array().into_iter().flatten() {
            images.push(field(image, "ref")?.to_string());
        }
        let configured = setting_or(settings, "image", &Value::Null)
            .as_str()
            .unwrap_or_default();
        if !configured.is_empty() && !images.iter().any(|i| i == configured) {
            images.push(configured.to_string());
        }
        let number = |key: &str, default: i64| setting_or(settings, key, &json!(default)).clone();
        let create_options = vec![
            SettingSpec {
                key: "image".into(),
                title: "Image".into(),
                kind: SettingType::Enum,
                required: true,
                description: None,
                default: Some(json!(if configured.is_empty() {
                    "default"
                } else {
                    configured
                })),
                options: images,
            },
            number_option("cpus", "CPUs", number("cpus", 2)),
            number_option("memory_gb", "RAM (GB)", number("memory_gb", 4)),
            number_option("disk_gb", "Disk (GB)", number("disk_gb", 20)),
        ];
        to_value(ProviderListResult {
            vms,
            create_options,
        })
    }

    fn create(&self, p: ProviderCreateParams) -> Result<Value, RpcError> {
        let o = &p.options;
        let cpus = whole_number(o, "cpus")?.to_string();
        let memory = format!("{}G", whole_number(o, "memory_gb")?);
        let disk = whole_number(o, "disk_gb")?.to_string();
        let mut args = vec![
            "vm", "create", &p.name, "--cpus", &cpus, "--memory", &memory, "--disk", &disk,
        ];
        let image = o.get("image").and_then(Value::as_str).unwrap_or("default");
        if image != "default" {
            args.extend(["--image", image]);
        }
        args.extend(WAIT);
        let created = self.run_cli(&args).and_then(|vm| {
            self.wait_for_ssh(field(&vm, "name")?)?;
            Ok(vm)
        });
        let vm = match created {
            Ok(vm) => vm,
            Err(e) => {
                // a timeout means the VM exists but Asterism never gets its ref, so it would be left behind
                if e.kind() == ErrorKind::Timeout {
                    self.delete(&p.name)?;
                }
                return Err(e);
            }
        };
        let name = field(&vm, "name")?;
        to_value(ProviderCreateResult {
            vm_ref: field(&vm, "id")?.to_string(),
            name: name.to_string(),
            destination: destination(name),
        })
    }

    fn resume(&self, vm_ref: &str) -> Result<Value, RpcError> {
        let vm = self.run_cli(&["vm", "start", vm_ref, WAIT[0], WAIT[1], WAIT[2]])?;
        let name = field(&vm, "name")?;
        self.wait_for_ssh(name)?;
        to_value(ProviderResumeResult {
            destination: destination(name),
        })
    }

    fn hibernate(&self, vm_ref: &str) -> Result<Value, RpcError> {
        self.run_cli(&["vm", "hibernate", vm_ref, WAIT[0], WAIT[1], WAIT[2]])?;
        Ok(Value::Null)
    }

    fn delete(&self, vm_ref: &str) -> Result<Value, RpcError> {
        match self.run_cli(&["vm", "delete", vm_ref, "--yes", WAIT[0], WAIT[1], WAIT[2]]) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
            _ => Ok(Value::Null),
        }
    }
}

impl Default for Observatory {
    fn default() -> Self {
        Self::new()
    }
}

impl Integration for Observatory {
    fn spec(&self) -> &IntegrationSpec {
        spec()
    }

    fn unavailable(&self) -> Option<String> {
        (!crate::agents::on_path(&self.bin.to_string_lossy()))
            .then(|| "observatory CLI not found on PATH".into())
    }

    fn call<'a>(
        &'a self,
        method_name: &'a str,
        raw: Value,
        settings: Map<String, Value>,
    ) -> CallFuture<'a> {
        Box::pin(async move {
            let me = self.clone();
            match method_name {
                method::MACHINE_PROVIDER_LIST => blocking(move || me.list(&settings)).await,
                method::MACHINE_PROVIDER_CREATE => {
                    let p: ProviderCreateParams = params(raw)?;
                    blocking(move || me.create(p)).await
                }
                method::MACHINE_PROVIDER_RESUME => {
                    let p: ProviderVmParams = params(raw)?;
                    blocking(move || me.resume(&p.vm_ref)).await
                }
                method::MACHINE_PROVIDER_HIBERNATE => {
                    let p: ProviderVmParams = params(raw)?;
                    blocking(move || me.hibernate(&p.vm_ref)).await
                }
                method::MACHINE_PROVIDER_DELETE => {
                    let p: ProviderVmParams = params(raw)?;
                    blocking(move || me.delete(&p.vm_ref)).await
                }
                other => Err(unknown_method(other)),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    fn fake_cli(dir: &Path, exit_script: &str) -> Observatory {
        let log = dir.join("argv.log");
        let script = format!(
            r#"#!/bin/sh
echo "$@" >> {log}
case "$1 $2" in
{exit_script}
"vm list") echo '{{"vms":[{{"id":"i1","name":"one","state":"running"}},{{"id":"i2","name":"two","state":"weird"}}]}}' ;;
"image list") echo '[{{"ref":"img/x"}}]' ;;
"vm create") echo '{{"id":"i3","name":"new"}}' ;;
esac
"#,
            log = log.display()
        );
        let bin = dir.join("observatory");
        std::fs::write(&bin, script).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        Observatory::with_bin(bin, Duration::ZERO)
    }

    fn argv(dir: &Path) -> String {
        std::fs::read_to_string(dir.join("argv.log")).unwrap()
    }

    type SshHost = fn(&str) -> (String, u16);

    fn listening() -> (TcpListener, SshHost) {
        static PORT: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(0);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        PORT.store(
            listener.local_addr().unwrap().port(),
            std::sync::atomic::Ordering::SeqCst,
        );
        (listener, |_| {
            (
                "127.0.0.1".into(),
                PORT.load(std::sync::atomic::Ordering::SeqCst),
            )
        })
    }

    #[tokio::test]
    async fn list_maps_states_and_destinations() {
        let dir = tempfile::tempdir().unwrap();
        let obs = fake_cli(dir.path(), "");
        let settings = json!({"image": "custom", "cpus": 8})
            .as_object()
            .unwrap()
            .clone();
        let out = obs
            .call(
                method::MACHINE_PROVIDER_LIST,
                json!({"provider": "observatory"}),
                settings,
            )
            .await
            .unwrap();
        let list: ProviderListResult = serde_json::from_value(out).unwrap();
        assert_eq!(list.vms[0].state, ProviderVmState::Running);
        assert_eq!(list.vms[0].destination, "dev@one.internal");
        assert_eq!(list.vms[1].state, ProviderVmState::Other);
        let image = &list.create_options[0];
        assert_eq!(image.key, "image");
        assert_eq!(image.options, ["default", "img/x", "custom"]);
        assert_eq!(image.default, Some(json!("custom")));
        assert_eq!(list.create_options[1].default, Some(json!(8)));
        assert_eq!(list.create_options[2].default, Some(json!(4)));
    }

    #[tokio::test]
    async fn create_passes_sizes_and_image() {
        let dir = tempfile::tempdir().unwrap();
        let mut obs = fake_cli(dir.path(), "");
        let (_listener, host) = listening();
        obs.ssh_host = host;
        let out = obs
            .call(
                method::MACHINE_PROVIDER_CREATE,
                json!({"provider": "observatory", "name": "new",
                       "options": {"image": "img/x", "cpus": 4, "memory_gb": 8.0, "disk_gb": 30}}),
                Map::new(),
            )
            .await
            .unwrap();
        assert_eq!(out["ref"], "i3");
        assert_eq!(out["destination"], "dev@new.internal");
        assert_eq!(
            argv(dir.path()).trim(),
            "vm create new --cpus 4 --memory 8G --disk 30 --image img/x --wait --timeout 10m --json"
        );
    }

    #[tokio::test]
    async fn create_rejects_fractional_cpus() {
        let dir = tempfile::tempdir().unwrap();
        let obs = fake_cli(dir.path(), "");
        let err = obs
            .call(
                method::MACHINE_PROVIDER_CREATE,
                json!({"provider": "observatory", "name": "n",
                       "options": {"cpus": 1.5, "memory_gb": 8, "disk_gb": 30}}),
                Map::new(),
            )
            .await
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidParams);
    }

    #[tokio::test]
    async fn create_ssh_timeout_deletes_vm() {
        let dir = tempfile::tempdir().unwrap();
        let mut obs = fake_cli(dir.path(), "");
        obs.ssh_host = |_| ("127.0.0.1".into(), 1);
        let err = obs
            .call(
                method::MACHINE_PROVIDER_CREATE,
                json!({"provider": "observatory", "name": "new",
                       "options": {"cpus": 1, "memory_gb": 1, "disk_gb": 1}}),
                Map::new(),
            )
            .await
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Timeout);
        assert!(err.message.contains("did not accept SSH within 0 s"));
        assert!(argv(dir.path()).contains("vm delete new --yes --wait --timeout 10m"));
    }

    #[tokio::test]
    async fn delete_ignores_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let obs = fake_cli(
            dir.path(),
            "\"vm delete\") echo 'observatory: gone' >&2; exit 5 ;;",
        );
        let out = obs
            .call(
                method::MACHINE_PROVIDER_DELETE,
                json!({"provider": "observatory", "ref": "i1"}),
                Map::new(),
            )
            .await
            .unwrap();
        assert!(out.is_null());
    }

    #[tokio::test]
    async fn cli_error_uses_observatory_line() {
        let dir = tempfile::tempdir().unwrap();
        let obs = fake_cli(
            dir.path(),
            "\"vm list\") printf 'hint\\nobservatory: not logged in\\n' >&2; exit 1 ;;",
        );
        let err = obs
            .call(method::MACHINE_PROVIDER_LIST, Value::Null, Map::new())
            .await
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::PluginError);
        assert_eq!(err.message, "not logged in");
    }

    #[tokio::test]
    async fn cli_missing_reports_error() {
        let obs = Observatory::with_bin(PathBuf::from("/nonexistent/observatory"), Duration::ZERO);
        let err = obs
            .call(method::MACHINE_PROVIDER_LIST, Value::Null, Map::new())
            .await
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::PluginError);
        assert_eq!(err.message, "observatory CLI not found on PATH");
    }

    #[test]
    fn spec_declares_provider_and_settings() {
        let spec = Observatory::new().spec().clone();
        assert_eq!(spec.machine_providers[0].id, "observatory");
        let keys: Vec<_> = spec.settings.iter().map(|s| s.key.as_str()).collect();
        assert_eq!(keys, ["image", "cpus", "memory_gb", "disk_gb"]);
    }
}
