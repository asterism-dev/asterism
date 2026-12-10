#![cfg(feature = "test-fixtures")]

mod common;

use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use asterism_core::daemon::{Daemon, DaemonOptions};
use asterism_core::integrations::fixtures::VmFake;
use asterism_core::integrations::observatory::Observatory;
use asterism_core::integrations::{Integration, Integrations};
use asterism_core::paths::Paths;
use asterism_core::store::StoredProvider;
use asterism_proto::client::{Client, ClientError};
use asterism_proto::rpc::ErrorKind;
use asterism_proto::types::{method, *};
use asterism_proto::PROTO_VERSION;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::net::UnixStream;
use tokio_tungstenite::tungstenite::Message;

fn integrations(list: Vec<Arc<dyn Integration>>) -> Option<Integrations> {
    Some(Integrations::with(list))
}

fn daemon_with(home: &Path, fail: &str, extra: Vec<Arc<dyn Integration>>) -> Arc<Daemon> {
    let paths = Paths {
        home: home.join("h"),
    };
    paths.ensure_dirs().unwrap();
    let vms = home.join("vms.json");
    std::fs::write(&vms, fixture_vms().to_string()).unwrap();
    let mut list: Vec<Arc<dyn Integration>> = vec![Arc::new(VmFake {
        vms,
        fail: fail.into(),
        ..VmFake::default()
    })];
    list.extend(extra);
    let options = DaemonOptions {
        integrations: integrations(list),
        ..Default::default()
    };
    Daemon::with_options(paths, options).unwrap()
}

fn daemon(home: &Path, fail: &str) -> Arc<Daemon> {
    daemon_with(home, fail, Vec::new())
}

#[tokio::test]
async fn provider_resolves_by_id() {
    let home = tempfile::tempdir().unwrap();
    let d = daemon(home.path(), "");
    assert_eq!(d.provider("vmfake").unwrap().display_name(), "Fake VMs");
    assert_eq!(d.provider("nope").err().unwrap().kind, ErrorKind::NotFound);
}

#[tokio::test]
async fn machine_provider_list_returns_vms_and_options() {
    let home = tempfile::tempdir().unwrap();
    let d = daemon(home.path(), "");
    let all = d.machine_providers().await.unwrap();
    assert_eq!(all.len(), 1);
    let info = &all[0];
    assert_eq!(
        (info.provider.as_str(), info.display_name.as_str()),
        ("vmfake", "Fake VMs")
    );
    assert_eq!(info.error, None);
    assert_eq!(info.vms.len(), 2);
    assert_eq!(info.create_options[0].key, "cpus");
}

#[tokio::test]
async fn machine_provider_list_reports_plugin_errors_per_provider() {
    let home = tempfile::tempdir().unwrap();
    let d = daemon(home.path(), "machine_provider.list");
    let all = d.machine_providers().await.unwrap();
    assert_eq!(all.len(), 1);
    assert!(all[0].error.as_deref().unwrap().contains("forced failure"));
    assert!(all[0].vms.is_empty());
}

#[tokio::test]
async fn machine_providers_reports_failing_provider() {
    let home = tempfile::tempdir().unwrap();
    let observatory = Observatory::with_bin(PathBuf::from("/nonexistent"), Duration::ZERO);
    let d = daemon_with(home.path(), "", vec![Arc::new(observatory)]);
    let all = d.machine_providers().await.unwrap();
    assert_eq!(all.len(), 2);
    let find = |id: &str| all.iter().find(|p| p.provider == id).unwrap();
    assert_eq!(
        find("observatory").error.as_deref(),
        Some("observatory CLI not found on PATH")
    );
    assert!(!find("observatory").available);
    assert!(find("vmfake").available);
    assert_eq!(find("vmfake").vms.len(), 2);
}

#[tokio::test]
async fn machine_provider_list_denied_to_remote_devices() {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths {
        home: home.path().to_path_buf(),
    };
    let socket = paths.socket();
    tokio::spawn(asterism_core::run_with_options(
        paths,
        DaemonOptions {
            remote_retry: Duration::from_millis(100),
            ..Default::default()
        },
    ));
    for _ in 0..100 {
        if UnixStream::connect(&socket).await.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let client = Client::connect_unix(&socket).await.unwrap();
    let _: HelloResult = client
        .call(
            method::HELLO,
            HelloParams {
                proto_version: PROTO_VERSION,
                client_kind: ClientKind::Cli,
            },
        )
        .await
        .unwrap();
    let _: Value = client
        .call(
            method::REMOTE_CONFIG_SET,
            RemoteConfigSetParams {
                config: RemoteConfig {
                    enabled: true,
                    bind: "127.0.0.1".into(),
                    port: 0,
                    ..RemoteConfig::default()
                },
            },
        )
        .await
        .unwrap();
    let addr: SocketAddr = loop {
        let status: RemoteStatus = client.call(method::REMOTE_STATUS, json!({})).await.unwrap();
        if status.state == RemoteState::Listening {
            break status.address.unwrap().parse().unwrap();
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    let pairing: RemotePairing = client
        .call(
            method::REMOTE_DEVICE_ADD,
            RemoteDeviceAddParams {
                name: "phone".into(),
            },
        )
        .await
        .unwrap();
    let token = pairing.pairing_url.split("#token=").nth(1).unwrap();

    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws"))
        .await
        .unwrap();
    ws.send(Message::Text(json!({ "auth": token }).to_string().into()))
        .await
        .unwrap();
    for (id, method, params) in [(1, method::MACHINE_PROVIDER_LIST, json!({}))] {
        let request = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        ws.send(Message::Text(request.to_string().into()))
            .await
            .unwrap();
        let reply = loop {
            let msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            if let Message::Text(text) = msg {
                let value: Value = serde_json::from_str(text.as_str()).unwrap();
                if value["id"] == id {
                    break value;
                }
            }
        };
        assert_eq!(reply["error"]["data"]["kind"], "forbidden", "{method}");
    }
}

fn provided(provider: &str, vm_ref: &str, owned: bool, hibernated: bool) -> StoredProvider {
    StoredProvider {
        provider: provider.into(),
        vm_ref: vm_ref.into(),
        owned,
        delete_with_tasks: false,
        hibernated,
    }
}

#[tokio::test]
async fn set_delete_with_tasks_refused_for_unowned() {
    let home = tempfile::tempdir().unwrap();
    let d = daemon(home.path(), "");
    let m = d
        .machines()
        .add_provided("one", "u@one", provided("vmfake", "a", false, true))
        .unwrap();
    let err = d.machines().set_delete_with_tasks(m.id, true).unwrap_err();
    assert_eq!(err.kind, ErrorKind::InvalidParams);
}

#[tokio::test]
async fn set_delete_with_tasks_updates_owned_machine() {
    let home = tempfile::tempdir().unwrap();
    let d = daemon(home.path(), "");
    let m = d
        .machines()
        .add_provided("one", "u@one", provided("vmfake", "a", true, true))
        .unwrap();
    let m = d.machines().set_delete_with_tasks(m.id, true).unwrap();
    assert!(m.provider.unwrap().delete_with_tasks);
}

#[tokio::test]
async fn listed_vms_exclude_existing_machines() {
    let home = tempfile::tempdir().unwrap();
    let d = daemon(home.path(), "");
    d.machines()
        .add_provided("one", "u@one", provided("vmfake", "a", false, true))
        .unwrap();
    let all = d.machine_providers().await.unwrap();
    let refs: Vec<_> = all[0].vms.iter().map(|vm| vm.vm_ref.as_str()).collect();
    assert_eq!(refs, ["b"]);
}

#[tokio::test]
async fn hibernated_machine_survives_restart_without_connecting() {
    let home = tempfile::tempdir().unwrap();
    let fake = common::FakeSsh::new();
    let paths = Paths {
        home: home.path().to_path_buf(),
    };
    paths.ensure_dirs().unwrap();
    {
        let store = asterism_core::store::Store::open(&paths.db()).unwrap();
        store
            .add_provided_machine("one", "u@one", &provided("vmfake", "a", true, true))
            .unwrap();
    }
    let d = Daemon::with_options(
        paths,
        DaemonOptions {
            ssh_bin: fake.bin(),
            machine_service: false,
            ..Default::default()
        },
    )
    .unwrap();
    d.machines().start_stored().unwrap();
    tokio::time::sleep(Duration::from_secs(2)).await;
    let machines = d.machines().list().unwrap();
    assert_eq!(machines[0].status.state, MachineState::Hibernated);
    assert_eq!(fake.invocations(), 0);
}

struct Provisioning {
    d: Arc<Daemon>,
    home: tempfile::TempDir,
    fake: common::FakeSsh,
    /// A client of `d` over its socket.
    rpc: Client,
}

impl Provisioning {
    fn vms(&self) -> Value {
        serde_json::from_str(&std::fs::read_to_string(self.home.path().join("vms.json")).unwrap())
            .unwrap()
    }

    /// Arguments of every `ssh-keygen` run, one per line.
    fn keygen_runs(&self) -> String {
        std::fs::read_to_string(self.home.path().join("keygen.log")).unwrap_or_default()
    }

    fn count(&self, method: &str) -> usize {
        self.calls().iter().filter(|c| *c == method).count()
    }

    fn machine(&self) -> Machine {
        self.d.machines().list().unwrap().remove(0)
    }

    fn calls(&self) -> Vec<String> {
        self.vms()["calls"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["method"].as_str().unwrap().to_string())
            .collect()
    }

    fn store(&self) -> asterism_core::store::Store {
        let paths = Paths {
            home: self.home.path().join("h"),
        };
        asterism_core::store::Store::open(&paths.db()).unwrap()
    }

    async fn provision(&self, vm: ProviderVmChoice) -> asterism_core::error::Result<i64> {
        self.d.provision_machine("vmfake", &vm, None).await
    }

    async fn call<P: serde::Serialize, T: serde::de::DeserializeOwned>(
        &self,
        name: &str,
        params: P,
    ) -> Result<T, ClientError> {
        self.rpc.call(name, params).await
    }

    async fn provision_rpc(&self, vm: ProviderVmChoice) -> Result<Machine, ClientError> {
        self.call(
            method::MACHINE_PROVISION,
            MachineProvisionParams {
                provider: "vmfake".into(),
                vm,
                activity_token: Some("provision-token".into()),
            },
        )
        .await
    }

    async fn eventually_count(&self, method: &str, n: usize) -> bool {
        common::eventually_within(Duration::from_secs(20), || self.count(method) >= n).await
    }

    /// A client of the provisioned machine's own server.
    async fn managed(&self) -> Client {
        let client = Client::connect_unix(&self.fake.machine_home().join("asterismd.sock"))
            .await
            .unwrap();
        let _: HelloResult = client
            .call(
                method::HELLO,
                HelloParams {
                    proto_version: PROTO_VERSION,
                    client_kind: ClientKind::Cli,
                },
            )
            .await
            .unwrap();
        client
    }

    /// A task created directly on the managed server.
    async fn managed_task(&self) -> (Client, Task) {
        let client = self.managed().await;
        let project: Project = client
            .call(
                method::PROJECT_ADD,
                ProjectAddParams {
                    path: self.home.path().join("work").display().to_string(),
                    workspace_id: None,
                },
            )
            .await
            .unwrap();
        let created: TaskCreateResult = client
            .call(
                method::TASK_CREATE,
                TaskCreateParams {
                    project_id: project.id,
                    title: "On the VM".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        (client, created.task)
    }

    async fn hibernated(&self) -> i64 {
        let id = self.provision(new_vm(json!({}))).await.unwrap();
        self.d.machines().hibernate_if_idle(id).await.unwrap();
        assert_eq!(self.machine().status.state, MachineState::Hibernated);
        id
    }
}

fn fixture_vms() -> Value {
    json!({"vms": {
        "a": {"name": "one", "state": "running", "destination": "u@one"},
        "b": {"name": "two", "state": "hibernated", "destination": "u@two"},
    }, "calls": []})
}

fn provisioning_vmfake(home: &Path) -> VmFake {
    VmFake {
        vms: home.join("vms.json"),
        destination: "u@created".into(),
        resume_destination: "u@resumed".into(),
        ..VmFake::default()
    }
}

fn provisioning_options(home: &Path, fake: &common::FakeSsh) -> DaemonOptions {
    let keygen = home.join("keygen");
    std::fs::write(
        &keygen,
        format!(
            "#!/bin/sh\necho \"$*\" >> '{}'\n",
            home.join("keygen.log").display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&keygen, std::fs::Permissions::from_mode(0o755)).unwrap();
    DaemonOptions {
        keygen_bin: keygen,
        integrations: integrations(vec![Arc::new(provisioning_vmfake(home))]),
        ssh_bin: fake.bin(),
        machine_bins_dir: Some(fake.bins_dir()),
        machine_service: false,
        managed_remote: common::managed_remote(),
        machine_idle_grace: Duration::from_secs(60),
        machine_health_interval: Duration::from_millis(200),
        machine_health_timeout: Duration::from_secs(2),
        machine_backoff_max: Duration::from_millis(300),
        ..Default::default()
    }
}

async fn provisioning() -> Provisioning {
    provisioning_with(|_, _| {}).await
}

async fn provisioning_with(
    configure: impl FnOnce(&mut DaemonOptions, &mut VmFake),
) -> Provisioning {
    let home = tempfile::tempdir().unwrap();
    let fake = common::FakeSsh::new();
    let paths = Paths {
        home: home.path().join("h"),
    };
    paths.ensure_dirs().unwrap();
    std::fs::write(home.path().join("vms.json"), fixture_vms().to_string()).unwrap();
    let mut options = provisioning_options(home.path(), &fake);
    let mut vmfake = provisioning_vmfake(home.path());
    configure(&mut options, &mut vmfake);
    options.integrations = integrations(vec![Arc::new(vmfake)]);
    let d = Daemon::with_options(paths, options).unwrap();
    // The managed server's tasks are created in this repository.
    let work = home.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    common::init_repo(&work);
    let socket = home.path().join("h").join("asterismd.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    tokio::spawn(asterism_core::rpc::serve(d.clone(), listener));
    let rpc = Client::connect_unix(&socket).await.unwrap();
    let _: HelloResult = rpc
        .call(
            method::HELLO,
            HelloParams {
                proto_version: PROTO_VERSION,
                client_kind: ClientKind::Cli,
            },
        )
        .await
        .unwrap();
    Provisioning { d, home, fake, rpc }
}

fn kind(err: ClientError) -> ErrorKind {
    match err {
        ClientError::Rpc(e) => e.kind(),
        other => panic!("{other:?}"),
    }
}

fn new_vm_without_flag() -> ProviderVmChoice {
    ProviderVmChoice::New {
        name: "vm-1".into(),
        options: Default::default(),
        delete_with_tasks: false,
    }
}

fn new_vm(options: Value) -> ProviderVmChoice {
    ProviderVmChoice::New {
        name: "vm-1".into(),
        options: options.as_object().unwrap().clone(),
        delete_with_tasks: true,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn new_vm_becomes_an_owned_machine() {
    let p = provisioning().await;
    let id = p.provision(new_vm(json!({"cpus": 4}))).await.unwrap();

    let vms = p.vms();
    let create = vms["calls"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["method"] == "machine_provider.create")
        .unwrap();
    assert_eq!(create["params"]["options"]["cpus"], 4);
    let machines = p.d.machines().list().unwrap();
    assert_eq!(machines.len(), 1);
    let m = &machines[0];
    assert_eq!(
        (m.id, m.name.as_str(), m.destination.as_str()),
        (id, "vm-1", "u@created")
    );
    assert_eq!(m.status.state, MachineState::Ready);
    let provider = m.provider.as_ref().unwrap();
    assert!(provider.owned && provider.delete_with_tasks);
    assert!(p.store().pending_vms().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn existing_vm_is_unowned() {
    let p = provisioning().await;
    p.provision(ProviderVmChoice::Existing { vm_ref: "a".into() })
        .await
        .unwrap();

    let machines = p.d.machines().list().unwrap();
    assert_eq!(machines.len(), 1);
    assert_eq!(machines[0].name, "one");
    assert!(!machines[0].provider.as_ref().unwrap().owned);
    assert!(!p.calls().iter().any(|c| c == "machine_provider.create"));
}

#[tokio::test(flavor = "multi_thread")]
async fn existing_hibernated_vm_is_resumed_first() {
    let p = provisioning().await;
    p.provision(ProviderVmChoice::Existing { vm_ref: "b".into() })
        .await
        .unwrap();

    assert!(p.calls().iter().any(|c| c == "machine_provider.resume"));
    // The resumed destination can only be on the machine if resume ran before it was added.
    assert_eq!(p.d.machines().list().unwrap()[0].destination, "u@resumed");
}

#[tokio::test(flavor = "multi_thread")]
async fn new_vm_name_clash_creates_nothing() {
    let p = provisioning().await;
    p.d.machines().add("vm-1", "u@elsewhere").unwrap();

    let err = p.provision(new_vm(json!({}))).await.unwrap_err();

    assert_eq!(err.kind, ErrorKind::InvalidParams);
    assert!(!p.calls().iter().any(|c| c == "machine_provider.create"));
    assert!(p.store().pending_vms().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn invalid_create_option_is_rejected() {
    let p = provisioning().await;

    let err = p
        .provision(new_vm(json!({"cpus": "four"})))
        .await
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::InvalidParams);
    let err = p.provision(new_vm(json!({"gpus": 1}))).await.unwrap_err();
    assert_eq!(err.kind, ErrorKind::InvalidParams);
    let err = p
        .provision(new_vm(json!({"token": "s3cret"})))
        .await
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::InvalidParams);

    assert!(!p.calls().iter().any(|c| c == "machine_provider.create"));
}

#[tokio::test(flavor = "multi_thread")]
async fn pending_vm_is_cleaned_up_at_startup() {
    let home = tempfile::tempdir().unwrap();
    let fake = common::FakeSsh::new();
    let paths = Paths {
        home: home.path().join("h"),
    };
    paths.ensure_dirs().unwrap();
    let mut vms = fixture_vms();
    vms["vms"]["x"] = json!({"name": "vm-x", "state": "running", "destination": "u@x"});
    std::fs::write(home.path().join("vms.json"), vms.to_string()).unwrap();
    asterism_core::store::Store::open(&paths.db())
        .unwrap()
        .add_pending_vm("vmfake", "vm-x")
        .unwrap();

    let running = tokio::spawn(asterism_core::run_with_options(
        paths.clone(),
        provisioning_options(home.path(), &fake),
    ));

    let cleaned = common::eventually_within(Duration::from_secs(20), || {
        asterism_core::store::Store::open(&paths.db())
            .unwrap()
            .pending_vms()
            .unwrap()
            .is_empty()
    })
    .await;
    assert!(cleaned);
    let state: Value =
        serde_json::from_str(&std::fs::read_to_string(home.path().join("vms.json")).unwrap())
            .unwrap();
    let deletes: Vec<&Value> = state["calls"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["method"] == "machine_provider.delete")
        .map(|c| &c["params"]["ref"])
        .collect();
    assert_eq!(deletes, [&json!("x")]);

    let client = Client::connect_unix(&paths.socket()).await.unwrap();
    let _: Value = client.call(method::SHUTDOWN, Value::Null).await.unwrap();
    tokio::time::timeout(Duration::from_secs(10), running)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn new_vm_named_like_a_provider_vm_creates_nothing() {
    let p = provisioning().await;
    let err = p
        .provision(ProviderVmChoice::New {
            name: "one".into(),
            options: Default::default(),
            delete_with_tasks: true,
        })
        .await
        .unwrap_err();

    assert_eq!(err.kind, ErrorKind::InvalidParams);
    assert!(!p.calls().iter().any(|c| c == "machine_provider.create"));
}

#[tokio::test(flavor = "multi_thread")]
async fn missing_required_create_option_is_rejected() {
    let p = provisioning_with(|_, f| f.require_region = true).await;

    let err = p.provision(new_vm(json!({}))).await.unwrap_err();
    assert_eq!(err.kind, ErrorKind::InvalidParams);
    assert!(!p.calls().iter().any(|c| c == "machine_provider.create"));
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_connect_deletes_new_vm() {
    let empty_bins = tempfile::tempdir().unwrap();
    let bins = empty_bins.path().to_path_buf();
    let p = provisioning_with(|o, _| o.machine_bins_dir = Some(bins)).await;

    let err = p.provision(new_vm(json!({}))).await.unwrap_err();

    assert_eq!(err.kind, ErrorKind::MachineOffline, "{}", err.message);
    assert_eq!(p.calls().last().unwrap(), "machine_provider.delete");
    assert_eq!(p.keygen_runs().trim(), "-R created");
    assert!(p.d.machines().list().unwrap().is_empty());
    let store = p.store();
    assert!(store.tasks(None, true).unwrap().is_empty());
    assert!(store.pending_vms().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_create_keeps_pending_vm_for_the_sweep() {
    let p = provisioning_with(|_, f| f.fail = "machine_provider.create".into()).await;

    p.provision(new_vm(json!({}))).await.unwrap_err();

    let pending = p.store().pending_vms().unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(
        (pending[0].1.as_str(), pending[0].2.as_str()),
        ("vmfake", "vm-1")
    );
    assert!(p.keygen_runs().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn idle_owned_vm_hibernates() {
    let p = provisioning().await;
    let id = p.provision(new_vm(json!({}))).await.unwrap();

    p.d.machines().hibernate_if_idle(id).await.unwrap();

    assert_eq!(p.count("machine_provider.hibernate"), 1);
    assert_eq!(p.machine().status.state, MachineState::Hibernated);
    assert!(
        p.store()
            .machine(id)
            .unwrap()
            .unwrap()
            .provider
            .unwrap()
            .hibernated
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn vm_with_an_active_task_stays_awake() {
    let p = provisioning().await;
    let id = p.provision(new_vm(json!({}))).await.unwrap();
    p.managed_task().await;

    p.d.machines().hibernate_if_idle(id).await.unwrap();

    assert_eq!(p.count("machine_provider.hibernate"), 0);
    assert_eq!(p.machine().status.state, MachineState::Ready);
}

#[tokio::test(flavor = "multi_thread")]
async fn unowned_vm_is_never_hibernated_or_deleted() {
    let p = provisioning().await;
    let id = p
        .provision(ProviderVmChoice::Existing { vm_ref: "a".into() })
        .await
        .unwrap();

    p.d.machines().hibernate_if_idle(id).await.unwrap();
    let err = p.d.machines().delete_vm(id).await.unwrap_err();

    assert_eq!(err.kind, ErrorKind::InvalidParams);
    assert_eq!(p.count("machine_provider.hibernate"), 0);
    assert_eq!(p.count("machine_provider.delete"), 0);
    assert_eq!(p.d.machines().list().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn wake_resumes_hibernated_vm() {
    let p = provisioning().await;
    let id = p.hibernated().await;

    let woken: Machine = p
        .call(method::MACHINE_WAKE, MachineIdParams { machine_id: id })
        .await
        .unwrap();

    assert_eq!(woken.status.state, MachineState::Ready);
    let calls = p.calls();
    let hibernated = calls.iter().position(|c| c == "machine_provider.hibernate");
    let resumed = calls.iter().position(|c| c == "machine_provider.resume");
    assert!(hibernated < resumed, "{calls:?}");
    let m = p.machine();
    assert_eq!(m.status.state, MachineState::Ready);
    assert!(
        !p.store()
            .machine(m.id)
            .unwrap()
            .unwrap()
            .provider
            .unwrap()
            .hibernated
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn resume_with_new_destination_updates_machine() {
    let p = provisioning().await;
    let id = p.hibernated().await;

    p.d.machines().wake(id).await.unwrap();

    assert_eq!(p.machine().destination, "u@resumed");
    let ssh = std::fs::read_to_string(p.fake.bin().with_file_name("calls")).unwrap();
    let first = ssh.lines().find(|l| l.contains("u@resumed")).unwrap();
    assert!(
        first.contains("StrictHostKeyChecking=accept-new"),
        "{first}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn resume_with_same_destination_keeps_host_key_strict() {
    let p = provisioning_with(|_, f| f.resume_destination = String::new()).await;
    let id = p.hibernated().await;
    let ssh_before = std::fs::read_to_string(p.fake.bin().with_file_name("calls")).unwrap();

    p.d.machines().wake(id).await.unwrap();

    assert_eq!(p.machine().destination, "u@created");
    let ssh = std::fs::read_to_string(p.fake.bin().with_file_name("calls")).unwrap();
    assert!(!ssh[ssh_before.len()..].contains("accept-new"));
}

#[tokio::test(flavor = "multi_thread")]
async fn vm_without_tasks_is_deleted() {
    let p = provisioning().await;
    let id = p.provision(new_vm(json!({}))).await.unwrap();
    let mut events = p.d.subscribe();

    p.d.machines().delete_vm(id).await.unwrap();

    assert_eq!(p.count("machine_provider.delete"), 1);
    assert!(p.d.machines().list().unwrap().is_empty());
    assert_eq!(p.keygen_runs().trim(), "-R created");
    let removed = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(Event::MachineRemoved { machine_id }) = events.recv().await {
                break machine_id;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(removed, id);
}

#[tokio::test(flavor = "multi_thread")]
async fn unreachable_vm_is_hibernated_not_deleted() {
    let p = provisioning().await;
    let id = p.provision(new_vm(json!({}))).await.unwrap();
    p.fake
        .fail_with("ssh: connect to host vm port 22: Connection refused", 255);
    p.fake.drop_link();
    assert!(
        common::eventually_within(Duration::from_secs(10), || p.machine().status.state
            == MachineState::Offline)
        .await
    );

    p.d.machines().delete_vm(id).await.unwrap();

    assert_eq!(p.count("machine_provider.delete"), 0);
    assert_eq!(p.count("machine_provider.hibernate"), 1);
    assert_eq!(p.machine().status.state, MachineState::Hibernated);
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_hibernated_vm_does_not_wake_it() {
    let p = provisioning().await;
    let id = p.hibernated().await;

    p.d.machines().remove(id).await.unwrap();

    assert_eq!(p.count("machine_provider.resume"), 0);
    assert!(p.d.machines().list().unwrap().is_empty());
    assert!(p.store().machine(id).unwrap().is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_vm_delete_hibernates_it() {
    let p = provisioning_with(|_, f| f.fail = "machine_provider.delete".into()).await;
    let id = p.provision(new_vm(json!({}))).await.unwrap();

    p.d.machines().delete_vm(id).await.unwrap_err();

    assert_eq!(p.d.machines().list().unwrap().len(), 1);
    assert_eq!(p.count("machine_provider.hibernate"), 1);
    assert_eq!(p.machine().status.state, MachineState::Hibernated);
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_hibernates_happen_once() {
    let p = provisioning().await;
    let id = p.provision(new_vm(json!({}))).await.unwrap();

    let (a, b) = tokio::join!(
        p.d.machines().hibernate_if_idle(id),
        p.d.machines().hibernate_if_idle(id)
    );
    a.unwrap();
    b.unwrap();

    assert_eq!(p.count("machine_provider.hibernate"), 1);
    assert_eq!(p.machine().status.state, MachineState::Hibernated);
}

#[tokio::test(flavor = "multi_thread")]
async fn vm_with_a_task_left_is_not_deleted() {
    let p = provisioning().await;
    let id = p.provision(new_vm(json!({}))).await.unwrap();
    let (client, task) = p.managed_task().await;
    let _: Task = client
        .call(
            method::TASK_ARCHIVE,
            TaskArchiveParams {
                task_id: task.id,
                force: false,
            },
        )
        .await
        .unwrap();

    p.d.machines().delete_vm(id).await.unwrap();

    assert_eq!(p.count("machine_provider.delete"), 0);
    assert_eq!(p.machine().status.state, MachineState::Hibernated);
}

#[tokio::test(flavor = "multi_thread")]
async fn call_wakes_hibernated_vm_first() {
    let p = provisioning().await;
    let id = p.hibernated().await;

    let tasks: Vec<Task> =
        p.d.machines()
            .call(id, method::TASK_LIST, TaskListParams::default())
            .await
            .unwrap();

    assert!(tasks.is_empty());
    assert_eq!(p.count("machine_provider.resume"), 1);
    assert_eq!(p.machine().status.state, MachineState::Ready);
}

#[tokio::test(flavor = "multi_thread")]
async fn read_only_views_do_not_wake_hibernated_vm() {
    let p = provisioning().await;
    let id = p.hibernated().await;

    let err =
        p.d.machines()
            .call::<_, DiffStat>(id, method::TASK_DIFF_STAT, TaskIdParams { task_id: 1 })
            .await
            .unwrap_err();

    assert_eq!(err.kind, ErrorKind::MachineOffline);
    assert!(
        err.message.contains("vm-1 is hibernated"),
        "{}",
        err.message
    );
    assert_eq!(p.count("machine_provider.resume"), 0);
    assert_eq!(p.machine().status.state, MachineState::Hibernated);
}

#[tokio::test(flavor = "multi_thread")]
async fn destination_read_as_an_ssh_option_is_rejected() {
    let p = provisioning_with(|_, f| f.destination = "-oProxyCommand=x".into()).await;

    let err = p.provision(new_vm(json!({}))).await.unwrap_err();

    assert_eq!(err.kind, ErrorKind::InvalidParams, "{}", err.message);
    assert_eq!(p.calls().last().unwrap(), "machine_provider.delete");
    assert!(p.d.machines().list().unwrap().is_empty());
    let ssh = std::fs::read_to_string(p.fake.bin().with_file_name("calls")).unwrap_or_default();
    assert!(!ssh.contains("ProxyCommand"), "{ssh}");
}

#[tokio::test(flavor = "multi_thread")]
async fn existing_vm_named_like_a_machine_is_not_resumed() {
    let p = provisioning().await;
    p.d.machines().add("two", "u@elsewhere").unwrap();

    let err = p
        .provision(ProviderVmChoice::Existing { vm_ref: "b".into() })
        .await
        .unwrap_err();

    assert_eq!(err.kind, ErrorKind::InvalidParams);
    assert_eq!(p.count("machine_provider.resume"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn provisioning_reports_steps_under_the_callers_token() {
    let p = provisioning().await;
    p.provision_rpc(new_vm(json!({}))).await.unwrap();
    let activities: Vec<Activity> = p.call(method::ACTIVITY_LIST, Value::Null).await.unwrap();
    let a = activities
        .iter()
        .find(|a| a.token.as_deref() == Some("provision-token"))
        .expect("provisioning activity carries the token");
    let labels: Vec<&str> = a.steps.iter().map(|s| s.label.as_str()).collect();
    assert_eq!(
        labels,
        ["Create VM", "Accept host key", "Install", "Connect"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_last_task_deletes_owned_vm() {
    let p = provisioning_with(|o, _| o.machine_idle_grace = SHORT_GRACE).await;
    let m = p.provision_rpc(new_vm(json!({}))).await.unwrap();
    assert_eq!(m.status.state, MachineState::Ready);
    let mut events = p.d.subscribe();
    let (client, task) = p.managed_task().await;

    let _: TaskDeleteResult = client
        .call(
            method::TASK_DELETE,
            TaskDeleteParams {
                task_id: task.id,
                delete_branch: false,
            },
        )
        .await
        .unwrap();

    let removed = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if let Ok(Event::MachineRemoved { machine_id }) = events.recv().await {
                break machine_id;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(removed, m.id);
    assert_eq!(p.count("machine_provider.delete"), 1);
    assert_eq!(p.count("machine_provider.hibernate"), 0);
    assert!(p.d.machines().list().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_last_task_hibernates_without_flag() {
    let p = provisioning_with(|o, _| o.machine_idle_grace = SHORT_GRACE).await;
    p.provision_rpc(new_vm_without_flag()).await.unwrap();
    let (client, task) = p.managed_task().await;

    let _: TaskDeleteResult = client
        .call(
            method::TASK_DELETE,
            TaskDeleteParams {
                task_id: task.id,
                delete_branch: false,
            },
        )
        .await
        .unwrap();

    assert!(p.eventually_count("machine_provider.hibernate", 1).await);
    assert!(common::eventually(|| p.machine().status.state == MachineState::Hibernated).await);
    assert_eq!(p.count("machine_provider.delete"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn archiving_last_active_task_hibernates_vm() {
    let p = provisioning_with(|o, _| o.machine_idle_grace = SHORT_GRACE).await;
    p.provision_rpc(new_vm(json!({}))).await.unwrap();
    let (client, task) = p.managed_task().await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(p.count("machine_provider.hibernate"), 0);

    let _: Task = client
        .call(
            method::TASK_ARCHIVE,
            TaskArchiveParams {
                task_id: task.id,
                force: false,
            },
        )
        .await
        .unwrap();

    assert!(p.eventually_count("machine_provider.hibernate", 1).await);
    assert!(common::eventually(|| p.machine().status.state == MachineState::Hibernated).await);
    assert_eq!(p.count("machine_provider.delete"), 0);
}

/// A managing daemon as `asterismd` runs it, with a client of its socket.
async fn run_hub(
    paths: &Paths,
    options: DaemonOptions,
) -> (tokio::task::JoinHandle<std::io::Result<()>>, Client) {
    let running = tokio::spawn(asterism_core::run_with_options(paths.clone(), options));
    for _ in 0..250 {
        if UnixStream::connect(paths.socket()).await.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let client = Client::connect_unix(&paths.socket()).await.unwrap();
    let _: HelloResult = client
        .call(
            method::HELLO,
            HelloParams {
                proto_version: PROTO_VERSION,
                client_kind: ClientKind::Cli,
            },
        )
        .await
        .unwrap();
    (running, client)
}

async fn shut_down(running: tokio::task::JoinHandle<std::io::Result<()>>, client: Client) {
    let _: Value = client.call(method::SHUTDOWN, Value::Null).await.unwrap();
    tokio::time::timeout(Duration::from_secs(10), running)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn restart_recounts_and_hibernates_idle_vm_once() {
    let p = provisioning().await;
    let paths = Paths {
        home: p.home.path().join("hub"),
    };
    let (running, client) = run_hub(&paths, provisioning_options(p.home.path(), &p.fake)).await;
    let m: Machine = client
        .call(
            method::MACHINE_PROVISION,
            MachineProvisionParams {
                provider: "vmfake".into(),
                vm: new_vm_without_flag(),
                activity_token: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(p.count("machine_provider.hibernate"), 0);
    shut_down(running, client).await;

    let (running, client) = run_hub(&paths, provisioning_options(p.home.path(), &p.fake)).await;

    assert!(p.eventually_count("machine_provider.hibernate", 1).await);
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(p.count("machine_provider.hibernate"), 1);
    let machines: Vec<Machine> = client
        .call(method::MACHINE_LIST, Value::Null)
        .await
        .unwrap();
    assert_eq!(machines[0].id, m.id);
    assert_eq!(machines[0].status.state, MachineState::Hibernated);
    shut_down(running, client).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn restart_deletes_vm_without_tasks_set_to_go_with_them() {
    let p = provisioning().await;
    let paths = Paths {
        home: p.home.path().join("hub"),
    };
    let (running, client) = run_hub(&paths, provisioning_options(p.home.path(), &p.fake)).await;
    let _: Machine = client
        .call(
            method::MACHINE_PROVISION,
            MachineProvisionParams {
                provider: "vmfake".into(),
                vm: new_vm(json!({})),
                activity_token: None,
            },
        )
        .await
        .unwrap();
    shut_down(running, client).await;

    let (running, client) = run_hub(&paths, provisioning_options(p.home.path(), &p.fake)).await;

    assert!(p.eventually_count("machine_provider.delete", 1).await);
    assert_eq!(p.count("machine_provider.hibernate"), 0);
    assert!(
        common::eventually_async(async || {
            let machines: Vec<Machine> = client
                .call(method::MACHINE_LIST, Value::Null)
                .await
                .unwrap();
            machines.is_empty()
        })
        .await
    );
    shut_down(running, client).await;
}

const SHORT_GRACE: Duration = Duration::from_secs(2);

#[tokio::test(flavor = "multi_thread")]
async fn idle_provisioned_vm_hibernates_after_the_grace() {
    let p = provisioning_with(|o, _| o.machine_idle_grace = SHORT_GRACE).await;
    p.provision_rpc(new_vm(json!({}))).await.unwrap();
    assert_eq!(p.count("machine_provider.hibernate"), 0);

    assert!(p.eventually_count("machine_provider.hibernate", 1).await);
    assert!(common::eventually(|| p.machine().status.state == MachineState::Hibernated).await);
    assert_eq!(p.count("machine_provider.delete"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn task_created_in_the_grace_keeps_vm_awake() {
    let grace = Duration::from_secs(5);
    let p = provisioning_with(|o, _| o.machine_idle_grace = grace).await;
    p.provision_rpc(new_vm(json!({}))).await.unwrap();
    p.managed_task().await;

    tokio::time::sleep(grace + Duration::from_secs(2)).await;

    assert_eq!(p.count("machine_provider.hibernate"), 0);
    assert_eq!(p.machine().status.state, MachineState::Ready);
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_remote_enable_undoes_provisioning() {
    let p = provisioning_with(|o, _| o.managed_remote.bind = "not-an-address".into()).await;

    let err = p.provision_rpc(new_vm(json!({}))).await.unwrap_err();

    assert_eq!(kind(err), ErrorKind::MachineOffline);
    assert_eq!(p.count("machine_provider.delete"), 1);
    assert!(p.d.machines().list().unwrap().is_empty());
    assert!(p.store().pending_vms().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_provision_after_create_deletes_vm() {
    let p = provisioning().await;
    p.fake.fail_on(".part");

    let err = p.provision_rpc(new_vm(json!({}))).await.unwrap_err();

    assert_eq!(kind(err), ErrorKind::MachineOffline);
    assert_eq!(p.count("machine_provider.create"), 1);
    assert_eq!(p.count("machine_provider.delete"), 1);
    let machines: Vec<Machine> = p.call(method::MACHINE_LIST, Value::Null).await.unwrap();
    assert!(machines.is_empty());
    assert!(p.store().pending_vms().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn discard_refuses_vm_with_tasks() {
    let p = provisioning().await;
    let m = p.provision_rpc(new_vm(json!({}))).await.unwrap();
    p.managed_task().await;

    let err = p
        .call::<_, Value>(
            method::MACHINE_DISCARD,
            MachineIdParams { machine_id: m.id },
        )
        .await
        .unwrap_err();

    assert_eq!(kind(err), ErrorKind::InvalidParams);
    assert_eq!(p.count("machine_provider.delete"), 0);
    assert_eq!(p.machine().status.state, MachineState::Ready);
}

#[tokio::test(flavor = "multi_thread")]
async fn discard_deletes_vm_without_tasks() {
    let p = provisioning().await;
    let m = p.provision_rpc(new_vm(json!({}))).await.unwrap();

    let _: Value = p
        .call(
            method::MACHINE_DISCARD,
            MachineIdParams { machine_id: m.id },
        )
        .await
        .unwrap();

    assert_eq!(p.count("machine_provider.delete"), 1);
    assert!(p.d.machines().list().unwrap().is_empty());
}
