mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use asterism_core::daemon::{Daemon, DaemonOptions};
use asterism_core::machines::install::{self, InstallError};
use asterism_core::paths::Paths;
use asterism_core::store::Store;
use asterism_proto::client::{Client, ClientError};
use asterism_proto::rpc::ErrorKind;
use asterism_proto::types::{method, *};
use asterism_proto::PROTO_VERSION;
use common::{host_platform, FakeSsh};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;
use tempfile::TempDir;
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::mpsc::UnboundedReceiver;

const DEADLINE: Duration = Duration::from_secs(30);

struct D {
    _home: TempDir,
    client: Client,
}

impl D {
    async fn call<P: Serialize, T: DeserializeOwned>(&self, name: &str, params: P) -> T {
        self.client.call(name, params).await.unwrap()
    }

    fn events(&self) -> UnboundedReceiver<Event> {
        self.client.take_events().unwrap()
    }
}

async fn start_with_fake_ssh() -> (D, FakeSsh) {
    start(Duration::from_secs(30)).await
}

fn options(fake: &FakeSsh, open_deadline: Duration) -> DaemonOptions {
    DaemonOptions {
        ssh_bin: fake.bin(),
        machine_bins_dir: Some(fake.bins_dir()),
        machine_health_interval: Duration::from_millis(200),
        machine_health_timeout: Duration::from_secs(2),
        machine_backoff_max: Duration::from_millis(300),
        machine_open_deadline: open_deadline,
        machine_service: false,
        managed_remote: common::managed_remote(),
        ..Default::default()
    }
}

async fn hello(client: &Client) {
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
}

async fn subscribed_client(socket: &Path) -> Client {
    for _ in 0..100 {
        if UnixStream::connect(socket).await.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let client = Client::connect_unix(socket).await.unwrap();
    hello(&client).await;
    let _: Value = client.call(method::SUBSCRIBE, Value::Null).await.unwrap();
    client
}

async fn start(open_deadline: Duration) -> (D, FakeSsh) {
    let fake = FakeSsh::new();
    let options = options(&fake, open_deadline);
    start_with(fake, options).await
}

async fn start_with(fake: FakeSsh, options: DaemonOptions) -> (D, FakeSsh) {
    start_in(tempfile::tempdir().unwrap(), fake, options).await
}

async fn start_in(home: TempDir, fake: FakeSsh, options: DaemonOptions) -> (D, FakeSsh) {
    let paths = Paths {
        home: home.path().to_path_buf(),
    };
    tokio::spawn(asterism_core::run_with_options(paths.clone(), options));
    let client = subscribed_client(&paths.socket()).await;
    (
        D {
            _home: home,
            client,
        },
        fake,
    )
}

/// An in-process node, so tests can reach `Machines` directly.
async fn hub(call_timeout: Duration) -> (Arc<Daemon>, D, FakeSsh) {
    let fake = FakeSsh::new();
    let home = tempfile::tempdir().unwrap();
    let paths = Paths {
        home: home.path().to_path_buf(),
    };
    let options = DaemonOptions {
        machine_call_timeout: call_timeout,
        ..options(&fake, DEADLINE)
    };
    let daemon = Daemon::with_options(paths.clone(), options).unwrap();
    let listener = UnixListener::bind(paths.socket()).unwrap();
    tokio::spawn(asterism_core::rpc::serve(daemon.clone(), listener));
    let client = subscribed_client(&paths.socket()).await;
    (
        daemon,
        D {
            _home: home,
            client,
        },
        fake,
    )
}

async fn add_machine(d: &D, name: &str) -> Machine {
    d.call(
        method::MACHINE_ADD,
        MachineAddParams {
            name: name.into(),
            destination: name.into(),
        },
    )
    .await
}

async fn machine(d: &D, id: i64) -> Machine {
    let machines: Vec<Machine> = d.call(method::MACHINE_LIST, Value::Null).await;
    machines.into_iter().find(|m| m.id == id).unwrap()
}

async fn eventually_state(d: &D, id: i64, state: MachineState) -> bool {
    // Generous: each test uploads ~60 MB of debug binaries and macOS vets every new executable.
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        if machine(d, id).await.status.state == state {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

fn kill_machine_daemon(fake: &FakeSsh) {
    fake.stop_daemon();
}

/// Events received within `window` after the `machine.removed` event for `id`.
async fn events_after_removed(
    mut events: UnboundedReceiver<Event>,
    id: i64,
    window: Duration,
) -> Vec<Event> {
    loop {
        let event = tokio::time::timeout(Duration::from_secs(5), events.recv())
            .await
            .unwrap()
            .unwrap();
        if matches!(event, Event::MachineRemoved { machine_id } if machine_id == id) {
            break;
        }
    }
    let mut after = Vec::new();
    let deadline = tokio::time::Instant::now() + window;
    while let Ok(Some(event)) = tokio::time::timeout_at(deadline, events.recv()).await {
        after.push(event);
    }
    after
}

/// Starts a daemon in the machine's home from `bin/old/`, as an older install would.
fn start_foreign_daemon(fake: &FakeSsh, role: &str) -> std::process::Child {
    start_foreign_daemon_with(fake, role, &[])
}

fn start_foreign_daemon_with(
    fake: &FakeSsh,
    role: &str,
    env: &[(&str, String)],
) -> std::process::Child {
    let dir = fake.machine_home().join("bin").join("old");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("ok"), "").unwrap();
    std::fs::write(fake.machine_home().join("managed"), "hub\n").unwrap();
    for name in ["asterismd", "asterism"] {
        let built = Path::new(env!("CARGO_BIN_EXE_asterismd")).with_file_name(name);
        std::fs::copy(built, dir.join(name)).unwrap();
    }
    start_daemon(fake, &dir.join("asterismd"), role, env)
}

fn start_daemon(
    fake: &FakeSsh,
    exe: &Path,
    role: &str,
    env: &[(&str, String)],
) -> std::process::Child {
    let child = std::process::Command::new(exe)
        .env_clear()
        .envs(env.iter().map(|(k, v)| (k, v)))
        .env("HOME", fake.home())
        .env("ASTERISM_HOME", fake.machine_home())
        .env("ASTERISM_ROLE", role)
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .spawn()
        .unwrap();
    let socket = fake.machine_home().join("asterismd.sock");
    for _ in 0..250 {
        if std::os::unix::net::UnixStream::connect(&socket).is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    child
}

#[tokio::test]
async fn probe_reports_host_platform() {
    let fake = FakeSsh::new();
    let platform = install::probe(&fake.ssh("vm"), DEADLINE).await.unwrap();
    assert_eq!(platform.to_string(), host_platform());
}

#[tokio::test]
async fn install_uploads_binaries_once_into_a_home_with_spaces() {
    let fake = FakeSsh::new();
    assert!(fake.home().to_string_lossy().contains(' '));
    let ssh = fake.ssh("vm");
    let platform = install::probe(&ssh, DEADLINE).await.unwrap();
    let first = install::ensure_installed(
        &ssh,
        ".asterism",
        "hub",
        &fake.bins_dir().join(platform.to_string()),
        None,
        DEADLINE,
    )
    .await
    .unwrap();
    let dir = fake.home().join(".asterism/bin").join(&first.key);
    assert!(dir.join("asterismd").is_file() && dir.join("asterism").is_file());
    assert_eq!(
        std::fs::read_link(fake.home().join(".asterism/bin/current")).unwrap(),
        PathBuf::from(&first.key)
    );
    let mtime = std::fs::metadata(dir.join("asterismd"))
        .unwrap()
        .modified()
        .unwrap();
    let second = install::ensure_installed(
        &ssh,
        ".asterism",
        "hub",
        &fake.bins_dir().join(platform.to_string()),
        None,
        DEADLINE,
    )
    .await
    .unwrap();
    assert_eq!(first.key, second.key);
    assert_eq!(
        mtime,
        std::fs::metadata(dir.join("asterismd"))
            .unwrap()
            .modified()
            .unwrap()
    );
}

#[tokio::test]
async fn changed_cli_is_uploaded_again() {
    let fake = FakeSsh::new();
    let ssh = fake.ssh("vm");
    let platform = install::probe(&ssh, DEADLINE).await.unwrap();
    let first = install::ensure_installed(
        &ssh,
        ".asterism",
        "hub",
        &fake.bins_dir().join(platform.to_string()),
        None,
        DEADLINE,
    )
    .await
    .unwrap();
    let cli = fake.bins_dir().join(host_platform()).join("asterism");
    let mut changed = std::fs::read(&cli).unwrap();
    changed.push(0);
    std::fs::remove_file(&cli).unwrap();
    std::fs::write(&cli, &changed).unwrap();
    let second = install::ensure_installed(
        &ssh,
        ".asterism",
        "hub",
        &fake.bins_dir().join(platform.to_string()),
        None,
        DEADLINE,
    )
    .await
    .unwrap();
    assert_ne!(first.key, second.key);
    let dir = fake.home().join(".asterism/bin").join(&second.key);
    assert_eq!(std::fs::read(dir.join("asterism")).unwrap(), changed);
}

#[tokio::test]
async fn install_fails_without_binaries_for_the_platform() {
    let fake = FakeSsh::new();
    let empty = tempfile::tempdir().unwrap();
    let ssh = fake.ssh("vm");
    let err = install::ensure_installed(&ssh, ".asterism", "hub", empty.path(), None, DEADLINE)
        .await
        .unwrap_err();
    assert!(matches!(err, InstallError::MissingBinaries(_)));
}

#[tokio::test]
async fn ssh_failure_reports_the_last_stderr_line() {
    let fake = FakeSsh::new();
    fake.fail_with("Permission denied (publickey).", 255);
    let err = install::probe(&fake.ssh("vm"), DEADLINE).await.unwrap_err();
    assert!(matches!(
        err,
        InstallError::Ssh { status: Some(255), ref line } if line == "Permission denied (publickey)."
    ));
}

#[tokio::test]
async fn interrupted_install_is_uploaded_again() {
    let fake = FakeSsh::new();
    let ssh = fake.ssh("vm");
    let platform = install::probe(&ssh, DEADLINE).await.unwrap();
    let first = install::ensure_installed(
        &ssh,
        ".asterism",
        "hub",
        &fake.bins_dir().join(platform.to_string()),
        None,
        DEADLINE,
    )
    .await
    .unwrap();
    let dir = fake.home().join(".asterism/bin").join(&first.key);
    std::fs::remove_file(dir.join("ok")).unwrap();
    std::fs::write(dir.join("asterismd"), b"truncated").unwrap();
    install::ensure_installed(
        &ssh,
        ".asterism",
        "hub",
        &fake.bins_dir().join(platform.to_string()),
        None,
        DEADLINE,
    )
    .await
    .unwrap();
    assert!(dir.join("ok").is_file());
    assert_eq!(
        std::fs::read(dir.join("asterismd")).unwrap(),
        std::fs::read(env!("CARGO_BIN_EXE_asterismd")).unwrap()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn added_machine_becomes_ready() {
    let (d, fake) = start_with_fake_ssh().await;
    let m: Machine = d
        .call(
            method::MACHINE_ADD,
            MachineAddParams {
                name: "vm".into(),
                destination: "vm".into(),
            },
        )
        .await;
    assert!(eventually_state(&d, m.id, MachineState::Ready).await);
    assert_eq!(
        machine(&d, m.id).await.status.platform.as_deref(),
        Some(host_platform().as_str())
    );
    assert!(fake.home().join(".asterism/asterismd.sock").exists());
}

#[tokio::test]
async fn machine_install_includes_the_cli() {
    let (d, fake) = start_with_fake_ssh().await;
    let m = add_machine(&d, "vm").await;
    assert!(eventually_state(&d, m.id, MachineState::Ready).await);
    let key = std::fs::read_dir(fake.home().join(".asterism/bin"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let mode = std::fs::metadata(key.join("asterism"))
        .unwrap()
        .permissions()
        .mode();
    assert_ne!(mode & 0o111, 0, "not executable: {mode:o}");
}

async fn managed_install_with_web() -> (D, FakeSsh, Machine, TempDir) {
    let web = tempfile::tempdir().unwrap();
    std::fs::write(web.path().join("mobile.html"), "mobile page").unwrap();
    std::fs::write(web.path().join("web.html"), "web page").unwrap();
    let fake = FakeSsh::new();
    let options = DaemonOptions {
        mobile_dir: Some(web.path().to_path_buf()),
        node_name: Some("boss".into()),
        ..options(&fake, DEADLINE)
    };
    let (d, fake) = start_with(fake, options).await;
    let m = add_machine(&d, "vm").await;
    assert!(eventually_state(&d, m.id, MachineState::Ready).await);
    (d, fake, m, web)
}

#[tokio::test(flavor = "multi_thread")]
async fn managed_install_uploads_web_assets() {
    let (_d, fake, _m, _web) = managed_install_with_web().await;
    let key = std::fs::read_link(fake.machine_home().join("bin/current")).unwrap();
    let web = fake.machine_home().join("bin").join(key).join("web");
    assert_eq!(
        std::fs::read_to_string(web.join("web.html")).unwrap(),
        "web page"
    );
    let status: RemoteStatus = machine_client(&fake)
        .await
        .call(method::REMOTE_STATUS, Value::Null)
        .await
        .unwrap();
    let url = format!("http://{}/", status.address.unwrap());
    let body =
        tokio::task::spawn_blocking(move || ureq::get(&url).call().unwrap().into_string().unwrap())
            .await
            .unwrap();
    assert_eq!(body, "web page");
}

#[tokio::test(flavor = "multi_thread")]
async fn managed_install_writes_marker() {
    let (_d, fake, _m, _web) = managed_install_with_web().await;
    assert_eq!(
        std::fs::read_to_string(fake.machine_home().join("managed")).unwrap(),
        "boss\n"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn installed_key_without_web_gets_only_the_web_assets() {
    let fake = FakeSsh::new();
    let ssh = fake.ssh("vm");
    let platform = install::probe(&ssh, DEADLINE).await.unwrap();
    let key = install::ensure_installed(
        &ssh,
        ".asterism",
        "hub",
        &fake.bins_dir().join(platform.to_string()),
        None,
        DEADLINE,
    )
    .await
    .unwrap()
    .key;
    let dir = fake.machine_home().join("bin").join(&key);
    assert!(!dir.join("web").exists());
    let mtime = std::fs::metadata(dir.join("asterismd"))
        .unwrap()
        .modified()
        .unwrap();
    let web = tempfile::tempdir().unwrap();
    std::fs::write(web.path().join("mobile.html"), "mobile page").unwrap();
    std::fs::write(web.path().join("web.html"), "web page").unwrap();
    let options = DaemonOptions {
        mobile_dir: Some(web.path().to_path_buf()),
        ..options(&fake, DEADLINE)
    };
    let (d, fake) = start_with(fake, options).await;
    let m = add_machine(&d, "vm").await;
    assert!(eventually_state(&d, m.id, MachineState::Ready).await);
    let dir = fake.machine_home().join("bin").join(&key);
    assert!(dir.join("web/web.html").is_file());
    assert_eq!(
        mtime,
        std::fs::metadata(dir.join("asterismd"))
            .unwrap()
            .modified()
            .unwrap()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn missing_mobile_dir_skips_the_web_upload() {
    let fake = FakeSsh::new();
    let options = DaemonOptions {
        mobile_dir: Some("/nonexistent/web".into()),
        ..options(&fake, DEADLINE)
    };
    let (d, fake) = start_with(fake, options).await;
    let m = add_machine(&d, "vm").await;
    assert!(eventually_state(&d, m.id, MachineState::Ready).await);
    assert!(machine(&d, m.id).await.status.error.is_none());
    let key = std::fs::read_link(fake.machine_home().join("bin/current")).unwrap();
    assert!(!fake
        .machine_home()
        .join("bin")
        .join(key)
        .join("web")
        .exists());
}

fn write_script(path: &Path, body: &str) {
    std::fs::write(path, format!("#!/bin/sh\n{body}")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn machine_daemon_finds_agent_on_login_path() {
    let (d, fake) = start_with_fake_ssh().await;
    let tmp = tempfile::tempdir().unwrap();
    let agentbin = tmp.path().join("agentbin");
    std::fs::create_dir(&agentbin).unwrap();
    write_script(&agentbin.join("claude"), "exit 0\n");
    let shell = tmp.path().join("login-shell");
    write_script(
        &shell,
        &format!(
            "echo 'Welcome to the machine'\nif [ \"$1\" = -l ]; then\n  shift\n  PATH='{}':\"$PATH\"\n  export PATH\nfi\nexec /bin/sh \"$@\"\n",
            agentbin.display()
        ),
    );
    fake.set_login_shell(&shell);
    let m = add_machine(&d, "vm").await;
    assert!(eventually_state(&d, m.id, MachineState::Ready).await);

    let client = machine_client(&fake).await;
    let agents: Vec<AgentInfo> = client.call(method::AGENT_LIST, Value::Null).await.unwrap();
    assert!(
        agents.iter().any(|a| a.name == "claude" && a.available),
        "{agents:?}"
    );

    let origin = bare_origin(tmp.path());
    let project: Project = client
        .call(method::PROJECT_ENSURE, ProjectEnsureParams { url: origin })
        .await
        .unwrap();
    let created: TaskCreateResult = client
        .call(
            method::TASK_CREATE,
            TaskCreateParams {
                project_id: project.id,
                title: "path".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let session: Session = client
        .call(
            method::SESSION_START,
            SessionStartParams {
                task_id: created.task.id,
                kind: SessionKind::Command {
                    argv: vec![
                        "sh".into(),
                        "-c".into(),
                        "echo \"P=$PATH\"; sleep 30".into(),
                    ],
                },
                prompt: None,
            },
        )
        .await
        .unwrap();
    let want = agentbin.display().to_string();
    let mut text = String::new();
    for _ in 0..250 {
        let read: SessionReadResult = client
            .call(
                method::SESSION_READ,
                SessionReadParams {
                    session_id: session.id,
                    lines: 50,
                },
            )
            .await
            .unwrap();
        // The terminal wraps the long PATH.
        text = read.text.replace('\n', "");
        if text.contains(&want) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(text.contains(&want), "{text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn killed_machine_daemon_reconnects() {
    let (d, fake) = start_with_fake_ssh().await;
    let m = add_machine(&d, "vm").await;
    assert!(eventually_state(&d, m.id, MachineState::Ready).await);
    kill_machine_daemon(&fake);
    assert!(eventually_state(&d, m.id, MachineState::Offline).await);
    assert!(eventually_state(&d, m.id, MachineState::Ready).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn auth_failure_blocks_without_retry() {
    let (d, fake) = start_with_fake_ssh().await;
    fake.fail_with("ubuntu@vm: Permission denied (publickey).", 255);
    let m = add_machine(&d, "vm").await;
    assert!(eventually_state(&d, m.id, MachineState::Blocked).await);
    assert!(machine(&d, m.id)
        .await
        .status
        .error
        .unwrap()
        .contains("Permission denied"));
    let calls = fake.invocations();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(fake.invocations(), calls);
}

#[tokio::test(flavor = "multi_thread")]
async fn retry_reconnects_a_blocked_machine() {
    let (d, fake) = start_with_fake_ssh().await;
    fake.fail_with("Host key verification failed.", 255);
    let m = add_machine(&d, "vm").await;
    assert!(eventually_state(&d, m.id, MachineState::Blocked).await);
    fake.recover();
    d.call::<_, Value>(method::MACHINE_RETRY, MachineIdParams { machine_id: m.id })
        .await;
    assert!(eventually_state(&d, m.id, MachineState::Ready).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn unreachable_machine_does_not_delay_other_requests() {
    let (d, fake) = start_with_fake_ssh().await;
    fake.hang();
    add_machine(&d, "vm").await;
    let started = Instant::now();
    d.call::<_, Vec<Project>>(method::PROJECT_LIST, Value::Null)
        .await;
    assert!(started.elapsed() < Duration::from_millis(200));
}

#[tokio::test(flavor = "multi_thread")]
async fn hanging_machine_goes_offline_and_test_fails() {
    let (d, fake) = start(Duration::from_millis(300)).await;
    fake.hang();
    let mut events = d.events();
    let m = add_machine(&d, "vm").await;
    let error = loop {
        let event = tokio::time::timeout(Duration::from_secs(5), events.recv())
            .await
            .unwrap()
            .unwrap();
        if let Event::MachineChanged(x) = event {
            if x.id == m.id && x.status.state == MachineState::Offline {
                break x.status.error.unwrap();
            }
        }
    };
    assert!(error.contains("did not answer"), "{error}");
    let err = tokio::time::timeout(
        Duration::from_secs(5),
        d.client.call::<_, MachineTestResult>(
            method::MACHINE_TEST,
            MachineTestParams {
                destination: "vm".into(),
            },
        ),
    )
    .await
    .unwrap()
    .unwrap_err();
    assert!(err.to_string().contains("did not answer"), "{err}");
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_a_connecting_machine_stops_its_events() {
    let (d, fake) = start_with_fake_ssh().await;
    fake.hang();
    let events = d.events();
    let m = add_machine(&d, "vm").await;
    let _: MachineForgetResult = d
        .call(method::MACHINE_FORGET, MachineIdParams { machine_id: m.id })
        .await;
    let after = events_after_removed(events, m.id, Duration::from_millis(300)).await;
    assert!(after
        .iter()
        .all(|e| !matches!(e, Event::MachineChanged(x) if x.id == m.id)));
    let machines: Vec<Machine> = d.call(method::MACHINE_LIST, Value::Null).await;
    assert!(machines.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn destinations_that_look_like_ssh_options_are_rejected() {
    let (d, fake) = start_with_fake_ssh().await;
    for destination in ["-oProxyCommand=x", "", "a b", "vm\n"] {
        let err = d
            .client
            .call::<_, Machine>(
                method::MACHINE_ADD,
                MachineAddParams {
                    name: "vm".into(),
                    destination: destination.into(),
                },
            )
            .await
            .unwrap_err();
        assert!(
            matches!(err, ClientError::Rpc(ref e) if e.kind() == ErrorKind::InvalidParams),
            "{destination:?}: {err}"
        );
    }
    let err = d
        .client
        .call::<_, MachineTestResult>(
            method::MACHINE_TEST,
            MachineTestParams {
                destination: "-oProxyCommand=x".into(),
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(err, ClientError::Rpc(ref e) if e.kind() == ErrorKind::InvalidParams));
    assert_eq!(fake.invocations(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn test_connects_once_without_storing() {
    let (d, _fake) = start_with_fake_ssh().await;
    let result: MachineTestResult = d
        .call(
            method::MACHINE_TEST,
            MachineTestParams {
                destination: "vm".into(),
            },
        )
        .await;
    assert_eq!(result.platform, host_platform());
    let machines: Vec<Machine> = d.call(method::MACHINE_LIST, Value::Null).await;
    assert!(machines.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn idle_daemon_from_an_older_install_is_replaced() {
    let (d, fake) = start_with_fake_ssh().await;
    let mut old = start_foreign_daemon(&fake, "machine");
    let m = add_machine(&d, "vm").await;
    assert!(eventually_state(&d, m.id, MachineState::Ready).await);
    assert!(old.wait().unwrap().success());
    assert!(!machine(&d, m.id).await.status.update_available);
}

#[tokio::test(flavor = "multi_thread")]
async fn node_daemon_from_an_older_install_is_replaced() {
    let (d, fake) = start_with_fake_ssh().await;
    let mut old = start_foreign_daemon(&fake, "node");
    let m = add_machine(&d, "vm").await;
    assert!(eventually_state(&d, m.id, MachineState::Ready).await);
    assert!(old.wait().unwrap().success());
    assert!(!machine(&d, m.id).await.status.update_available);
}

#[tokio::test(flavor = "multi_thread")]
async fn another_asterism_in_the_machine_home_is_left_alone() {
    let fake = FakeSsh::new();
    let options = DaemonOptions {
        machine_service: true,
        ..options(&fake, DEADLINE)
    };
    let (d, fake) = start_with(fake, options).await;
    // Like the desktop app's daemon of a second Mac: not run from the home's `bin/`.
    let exe = Path::new(env!("CARGO_BIN_EXE_asterismd"));
    let mut other = start_daemon(&fake, exe, "node", &[]);
    let m = add_machine(&d, "vm").await;
    assert!(eventually_state(&d, m.id, MachineState::Blocked).await);
    let error = machine(&d, m.id).await.status.error.unwrap();
    assert!(
        error.contains("another Asterism server already runs in ~/.asterism"),
        "{error}"
    );
    assert!(other.try_wait().unwrap().is_none());
    assert!(!fake.calls().contains("systemctl"), "{}", fake.calls());
    let status: RemoteStatus = machine_client(&fake)
        .await
        .call(method::REMOTE_STATUS, Value::Null)
        .await
        .unwrap();
    assert_eq!(status.config, RemoteConfig::default());
    fake.stop_daemon();
    other.wait().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn idle_asterism_home_of_another_install_is_left_alone() {
    let fake = FakeSsh::new();
    let options = DaemonOptions {
        machine_service: true,
        ..options(&fake, DEADLINE)
    };
    let (d, fake) = start_with(fake, options).await;
    std::fs::create_dir_all(fake.machine_home()).unwrap();
    let db = fake.machine_home().join("state.db");
    std::fs::write(&db, b"theirs").unwrap();
    let mtime = std::fs::metadata(&db).unwrap().modified().unwrap();
    let m = add_machine(&d, "vm").await;
    assert!(eventually_state(&d, m.id, MachineState::Blocked).await);
    let error = machine(&d, m.id).await.status.error.unwrap();
    assert!(
        error.contains("another Asterism server already runs in ~/.asterism"),
        "{error}"
    );
    let calls = fake.calls();
    assert!(
        !calls.contains(".part") && !calls.contains("attach"),
        "{calls}"
    );
    assert!(!calls.contains("systemctl"), "{calls}");
    assert!(!fake.machine_home().join("bin").exists());
    assert_eq!(std::fs::read(&db).unwrap(), b"theirs");
    assert_eq!(std::fs::metadata(&db).unwrap().modified().unwrap(), mtime);
}

#[tokio::test(flavor = "multi_thread")]
async fn standalone_server_in_the_home_is_left_alone() {
    let fake = FakeSsh::new();
    let options = DaemonOptions {
        machine_service: true,
        ..options(&fake, DEADLINE)
    };
    let (d, fake) = start_with(fake, options).await;
    let k1 = fake.machine_home().join("bin/k1");
    std::fs::create_dir_all(&k1).unwrap();
    std::fs::write(k1.join("ok"), "").unwrap();
    std::os::unix::fs::symlink("k1", fake.machine_home().join("bin/current")).unwrap();
    std::fs::write(fake.machine_home().join("state.db"), b"theirs").unwrap();
    let m = add_machine(&d, "vm").await;
    assert!(eventually_state(&d, m.id, MachineState::Blocked).await);
    let error = machine(&d, m.id).await.status.error.unwrap();
    assert!(
        error.contains(
            "a standalone Asterism server runs in ~/.asterism; pair with it directly, or uninstall it first"
        ),
        "{error}"
    );
    let calls = fake.calls();
    assert!(
        !calls.contains(".part") && !calls.contains("attach"),
        "{calls}"
    );
    assert!(!calls.contains("systemctl"), "{calls}");
    assert_eq!(installed_keys(&fake), ["k1"]);
    assert_eq!(
        std::fs::read_link(fake.machine_home().join("bin/current")).unwrap(),
        PathBuf::from("k1")
    );
    assert!(!fake.machine_home().join("managed").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn fresh_host_is_marked_by_its_first_install() {
    let fake = FakeSsh::new();
    let ssh = fake.ssh("vm");
    let platform = install::probe(&ssh, DEADLINE).await.unwrap();
    install::ensure_installed(
        &ssh,
        ".asterism",
        "hub",
        &fake.bins_dir().join(platform.to_string()),
        None,
        DEADLINE,
    )
    .await
    .unwrap();
    // Before any daemon started, so an interrupted first connect never leaves an unmarked layout.
    assert!(fake.machine_home().join("managed").is_file());
    let options = options(&fake, DEADLINE);
    let (d, fake) = start_with(fake, options).await;
    let m = add_machine(&d, "vm").await;
    assert!(eventually_state(&d, m.id, MachineState::Ready).await);
    kill_machine_daemon(&fake);
    assert!(eventually_state(&d, m.id, MachineState::Offline).await);
    assert!(eventually_state(&d, m.id, MachineState::Ready).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn remove_deletes_the_managed_marker() {
    let (d, fake) = start_with_fake_ssh().await;
    let m = add_machine(&d, "vm").await;
    assert!(eventually_state(&d, m.id, MachineState::Ready).await);
    assert!(fake.machine_home().join("managed").is_file());
    let _: Value = d
        .call(method::MACHINE_REMOVE, MachineIdParams { machine_id: m.id })
        .await;
    assert!(!fake.machine_home().join("managed").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn forget_deletes_the_managed_marker_of_a_reachable_machine() {
    let (d, fake) = start_with_fake_ssh().await;
    let m = add_machine(&d, "vm").await;
    assert!(eventually_state(&d, m.id, MachineState::Ready).await);
    let _: MachineForgetResult = d
        .call(method::MACHINE_FORGET, MachineIdParams { machine_id: m.id })
        .await;
    assert!(!fake.machine_home().join("managed").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn fresh_machine_installs_its_service_before_starting_the_daemon() {
    let fake = FakeSsh::new();
    let options = DaemonOptions {
        machine_service: true,
        ..options(&fake, DEADLINE)
    };
    let (d, fake) = start_with(fake, options).await;
    let m = add_machine(&d, "vm").await;
    assert!(eventually_state(&d, m.id, MachineState::Ready).await);
    let calls = fake.calls();
    let service = calls.find("systemctl").expect(&calls);
    let attach = calls.find("attach").expect(&calls);
    assert!(service < attach, "{calls}");
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_command_permission_denied_is_offline_not_blocked() {
    let (d, fake) = start_with_fake_ssh().await;
    fake.fail_with("mkdir: /x: Permission denied", 1);
    let m = add_machine(&d, "vm").await;
    assert!(eventually_state(&d, m.id, MachineState::Offline).await);
    assert!(machine(&d, m.id)
        .await
        .status
        .error
        .unwrap()
        .contains("Permission denied"));
}

#[tokio::test(flavor = "multi_thread")]
async fn machine_with_active_tasks_cannot_be_removed() {
    let (d, fake) = start_with_fake_ssh().await;
    let m = add_machine(&d, "vm").await;
    assert!(eventually_state(&d, m.id, MachineState::Ready).await);
    let dir = tempfile::tempdir().unwrap();
    let (client, task_id, _) = remote_shell(&fake, &bare_origin(dir.path())).await;

    let err = d
        .client
        .call::<_, Value>(method::MACHINE_REMOVE, MachineIdParams { machine_id: m.id })
        .await
        .unwrap_err();
    match err {
        ClientError::Rpc(e) => {
            assert_eq!(e.kind(), ErrorKind::InvalidParams);
            assert_eq!(e.message, "machine vm still has 1 active tasks");
        }
        other => panic!("{other:?}"),
    }

    let _: Task = client
        .call(
            method::TASK_ARCHIVE,
            TaskArchiveParams {
                task_id,
                force: false,
            },
        )
        .await
        .unwrap();
    let _: Value = d
        .call(method::MACHINE_REMOVE, MachineIdParams { machine_id: m.id })
        .await;
    let machines: Vec<Machine> = d.call(method::MACHINE_LIST, Value::Null).await;
    assert!(machines.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn offline_machine_cannot_be_removed_but_can_be_forgotten() {
    let (d, fake) = start_with_fake_ssh().await;
    fake.fail_with("ssh: Could not resolve hostname vm", 255);
    let m = add_machine(&d, "vm").await;
    assert!(eventually_state(&d, m.id, MachineState::Offline).await);

    let err = d
        .client
        .call::<_, Value>(method::MACHINE_REMOVE, MachineIdParams { machine_id: m.id })
        .await
        .unwrap_err();
    assert!(matches!(err, ClientError::Rpc(ref e) if e.kind() == ErrorKind::MachineOffline));

    let events = d.events();
    let calls = fake.invocations();
    let forgotten = tokio::time::timeout(
        Duration::from_secs(1),
        d.client.call::<_, MachineForgetResult>(
            method::MACHINE_FORGET,
            MachineIdParams { machine_id: m.id },
        ),
    )
    .await
    .expect("forget must not wait on the machine")
    .unwrap();
    assert!(forgotten.archived_task_ids.is_empty());
    let after = events_after_removed(events, m.id, Duration::from_millis(300)).await;
    assert!(
        !after
            .iter()
            .any(|e| matches!(e, Event::MachineRemoved { machine_id } if *machine_id == m.id)),
        "machine.removed sent once"
    );
    assert!(
        fake.invocations() <= calls + 1,
        "ssh retry in flight at most"
    );
    let machines: Vec<Machine> = d.call(method::MACHINE_LIST, Value::Null).await;
    assert!(machines.is_empty());
}

/// A `file://` origin under an owner, as `project.ensure` needs.
fn bare_origin(dir: &Path) -> String {
    let work = dir.join("work");
    std::fs::create_dir_all(&work).unwrap();
    common::init_repo(&work);
    let bare = dir.join("remotes/acme/demo.git");
    std::fs::create_dir_all(bare.parent().unwrap()).unwrap();
    common::run_git(
        dir,
        &[
            "clone",
            "-q",
            "--bare",
            &work.display().to_string(),
            &bare.display().to_string(),
        ],
    );
    format!("file://{}", bare.display())
}

/// A task and a running shell created over the machine daemon's own socket; returns their ids.
async fn remote_shell(fake: &FakeSsh, origin: &str) -> (Client, i64, i64) {
    let client = machine_client(fake).await;
    let project: Project = client
        .call(
            method::PROJECT_ENSURE,
            ProjectEnsureParams { url: origin.into() },
        )
        .await
        .unwrap();
    let created: TaskCreateResult = client
        .call(
            method::TASK_CREATE,
            TaskCreateParams {
                project_id: project.id,
                title: "remote".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let session: Session = client
        .call(
            method::SESSION_START,
            SessionStartParams {
                task_id: created.task.id,
                kind: SessionKind::Shell,
                prompt: None,
            },
        )
        .await
        .unwrap();
    (client, created.task.id, session.id)
}

#[tokio::test(flavor = "multi_thread")]
async fn call_to_offline_machine_fails_fast() {
    let (daemon, d, fake) = hub(DEADLINE).await;
    fake.hang();
    let m = daemon.machines().add("vm", "vm").unwrap();
    let started = Instant::now();
    let err = daemon
        .machines()
        .call::<_, Vec<Session>>(m.id, method::SESSION_LIST, SessionListParams::default())
        .await
        .unwrap_err();
    assert!(started.elapsed() < Duration::from_secs(1));
    assert_eq!(err.kind, ErrorKind::MachineOffline);
    assert_eq!(err.message, "machine vm is offline");
    hello(&d.client).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn hung_machine_call_times_out() {
    let (daemon, d, fake) = hub(Duration::from_millis(500)).await;
    let m = daemon.machines().add("vm", "vm").unwrap();
    assert!(eventually_state(&d, m.id, MachineState::Ready).await);
    fake.hang();
    fake.pause_link();
    let started = Instant::now();
    let result = daemon
        .machines()
        .call::<_, Vec<Session>>(m.id, method::SESSION_LIST, SessionListParams::default())
        .await;
    fake.resume_link();
    let err = result.unwrap_err();
    assert_eq!(err.kind, ErrorKind::Timeout, "{err}");
    assert!(started.elapsed() < Duration::from_secs(2));
}

/// A daemon in the machine's home from an older install, with one shell that exits if `kill`.
async fn foreign_daemon_with_shell(fake: &FakeSsh, kill: bool) -> std::process::Child {
    let old = start_foreign_daemon(fake, "machine");
    let dir = tempfile::tempdir().unwrap();
    let (client, _, session) = remote_shell(fake, &bare_origin(dir.path())).await;
    if kill {
        let _: Value = client
            .call(
                method::SESSION_KILL,
                SessionIdParams {
                    session_id: session,
                },
            )
            .await
            .unwrap();
        let mut exited = false;
        for _ in 0..250 {
            let sessions: Vec<Session> = client
                .call(method::SESSION_LIST, SessionListParams::default())
                .await
                .unwrap();
            if sessions.iter().all(|s| s.status == SessionStatus::Exited) {
                exited = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(exited);
    }
    old
}

#[tokio::test(flavor = "multi_thread")]
async fn idle_upgrade_ignores_exited_sessions() {
    let (d, fake) = start_with_fake_ssh().await;
    let mut old = foreign_daemon_with_shell(&fake, true).await;
    let m = add_machine(&d, "vm").await;
    assert!(eventually_state(&d, m.id, MachineState::Ready).await);
    let exited = common::eventually_within(DEADLINE, || old.try_wait().unwrap().is_some()).await;
    assert!(exited, "the old daemon was not replaced");
    assert!(old.wait().unwrap().success());
    assert!(!machine(&d, m.id).await.status.update_available);
}

#[tokio::test(flavor = "multi_thread")]
async fn sessions_present_reports_update_available() {
    let (d, fake) = start_with_fake_ssh().await;
    let mut old = foreign_daemon_with_shell(&fake, false).await;
    let m = add_machine(&d, "vm").await;
    assert!(eventually_state(&d, m.id, MachineState::Ready).await);
    assert!(machine(&d, m.id).await.status.update_available);
    assert!(old.try_wait().unwrap().is_none());
    fake.stop_daemon();
    old.wait().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn previous_protocol_machine_is_ready_with_update() {
    let (d, fake) = start_with_fake_ssh().await;
    fake.set_env(
        "ASTERISM_TEST_PROTO_VERSION",
        &(PROTO_VERSION - 1).to_string(),
    );
    let m = add_machine(&d, "vm").await;
    assert!(eventually_update_available(&d, m.id).await);
    let status = machine(&d, m.id).await.status;
    assert_eq!(status.protocol, Some(PROTO_VERSION - 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn older_machine_is_blocked_incompatible() {
    let (d, fake) = start_with_fake_ssh().await;
    fake.set_env(
        "ASTERISM_TEST_PROTO_VERSION",
        &(PROTO_VERSION - 2).to_string(),
    );
    let m = add_machine(&d, "vm").await;
    assert!(eventually_state(&d, m.id, MachineState::Blocked).await);
    let status = machine(&d, m.id).await.status;
    assert!(
        status
            .error
            .as_deref()
            .unwrap()
            .contains("incompatible version"),
        "{:?}",
        status.error
    );
    let calls = fake.invocations();
    tokio::time::sleep(Duration::from_millis(1000)).await;
    assert_eq!(fake.invocations(), calls);
}

#[tokio::test(flavor = "multi_thread")]
async fn idle_previous_protocol_machine_is_upgraded_silently() {
    let (d, fake) = start_with_fake_ssh().await;
    let mut old = start_foreign_daemon_with(
        &fake,
        "machine",
        &[(
            "ASTERISM_TEST_PROTO_VERSION",
            (PROTO_VERSION - 1).to_string(),
        )],
    );
    let m = add_machine(&d, "vm").await;
    let exited = common::eventually_within(DEADLINE, || old.try_wait().unwrap().is_some()).await;
    assert!(exited, "the old daemon was not replaced");
    assert!(eventually_state(&d, m.id, MachineState::Ready).await);
    let status = machine(&d, m.id).await.status;
    assert!(!status.update_available);
    assert_eq!(status.protocol, Some(PROTO_VERSION));
}

/// A client of the machine's own server, over its socket.
async fn machine_client(fake: &FakeSsh) -> Client {
    let client = Client::connect_unix(&fake.machine_home().join("asterismd.sock"))
        .await
        .unwrap();
    hello(&client).await;
    client
}

#[tokio::test(flavor = "multi_thread")]
async fn machine_status_lists_machine_agents() {
    let (d, fake) = start_with_fake_ssh().await;
    let tmp = tempfile::tempdir().unwrap();
    let agentbin = tmp.path().join("agentbin");
    std::fs::create_dir(&agentbin).unwrap();
    write_script(&agentbin.join("claude"), "exit 0\n");
    let shell = tmp.path().join("login-shell");
    write_script(
        &shell,
        &format!(
            "if [ \"$1\" = -l ]; then\n  shift\n  PATH='{}':\"$PATH\"\n  export PATH\nfi\nexec /bin/sh \"$@\"\n",
            agentbin.display()
        ),
    );
    fake.set_login_shell(&shell);
    let m = add_machine(&d, "vm").await;
    assert!(eventually_state(&d, m.id, MachineState::Ready).await);
    let agents = machine(&d, m.id).await.status.agents;
    assert!(
        agents.iter().any(|a| a.name == "claude" && a.available),
        "{agents:?}"
    );
}

/// Gives the machine a login PATH with `agents` (true: a fake `claude`); returns the file the fake appends its argv to.
fn machine_login_path(fake: &FakeSsh, dir: &Path, agents: bool) -> PathBuf {
    let agentbin = dir.join("agentbin");
    std::fs::create_dir_all(&agentbin).unwrap();
    let log = dir.join("claude-argv");
    if agents {
        // Like Claude's own hooks: report through the machine's CLI, the stop carrying the conversation ref.
        write_script(
            &agentbin.join("claude"),
            &format!(
                "printf '%s\\n' \"$*\" >> '{}'\n\"$ASTERISM_CLI\" hook prompt-submit\nsleep 1\n\"$ASTERISM_CLI\" hook stop --agent-ref ref-1\nexec sleep 300\n",
                log.display()
            ),
        );
    }
    let shell = dir.join("login-shell");
    write_script(
        &shell,
        &format!(
            "if [ \"$1\" = -l ]; then\n  shift\n  PATH='{}':/usr/bin:/bin\n  export PATH\nfi\nexec /bin/sh \"$@\"\n",
            agentbin.display()
        ),
    );
    fake.set_login_shell(&shell);
    log
}

fn launches(log: &Path) -> Vec<String> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(String::from)
        .collect()
}

fn machine_store(fake: &FakeSsh) -> Store {
    Store::open(
        &Paths {
            home: fake.machine_home(),
        }
        .db(),
    )
    .unwrap()
}

fn machine_agent_ref(fake: &FakeSsh) -> Option<String> {
    machine_store(fake)
        .sessions(None)
        .unwrap()
        .into_iter()
        .find_map(|s| s.agent_ref)
}

/// Makes the hub's bundled build differ from the one the machine runs, as an app update does.
fn new_build(fake: &FakeSsh) {
    // A copy with a trailing byte: it hashes differently but still runs from where it is installed.
    let cli = fake.bins_dir().join(host_platform()).join("asterism");
    std::fs::remove_file(&cli).unwrap();
    let mut bytes = std::fs::read(env!("CARGO_BIN_EXE_asterism")).unwrap();
    bytes.push(0);
    std::fs::write(&cli, bytes).unwrap();
    std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn installed_keys(fake: &FakeSsh) -> Vec<String> {
    let mut keys: Vec<String> = std::fs::read_dir(fake.machine_home().join("bin"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name != "current")
        .collect();
    keys.sort();
    keys
}

async fn eventually_update_available(d: &D, id: i64) -> bool {
    let deadline = Instant::now() + DEADLINE;
    while Instant::now() < deadline {
        let status = machine(d, id).await.status;
        if status.state == MachineState::Ready && status.update_available {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

/// A task on the machine's own server with a shell and an agent whose stop hook recorded `ref-1`; returns the fake claude's argv log.
async fn task_with_shell_and_agent(
    d: &D,
    fake: &FakeSsh,
    dir: &Path,
) -> (Machine, Task, Session, Session, PathBuf) {
    let log = machine_login_path(fake, &dir.join("login"), true);
    let m = add_machine(d, "vm").await;
    assert!(eventually_state(d, m.id, MachineState::Ready).await);
    let (client, task_id, shell_id) = remote_shell(fake, &bare_origin(dir)).await;
    let tasks: Vec<Task> = client
        .call(method::TASK_LIST, TaskListParams::default())
        .await
        .unwrap();
    let task = tasks.into_iter().find(|t| t.id == task_id).unwrap();
    let sessions: Vec<Session> = client
        .call(method::SESSION_LIST, SessionListParams::default())
        .await
        .unwrap();
    let shell = sessions.into_iter().find(|s| s.id == shell_id).unwrap();
    let agent: Session = client
        .call(
            method::SESSION_START,
            SessionStartParams {
                task_id,
                kind: SessionKind::Agent {
                    name: "claude".into(),
                },
                prompt: None,
            },
        )
        .await
        .unwrap();
    assert!(common::eventually_within(DEADLINE, || machine_agent_ref(fake).is_some()).await);
    (m, task, shell, agent, log)
}

fn machine_session_status(fake: &FakeSsh, id: i64) -> SessionStatus {
    machine_store(fake)
        .session(id)
        .unwrap()
        .unwrap()
        .session
        .status
}

fn session_ref(session: &Session, task: &Task) -> MachineSessionRef {
    MachineSessionRef {
        session_id: session.id,
        task_id: task.id,
        task_title: task.title.clone(),
        kind: session.kind.clone(),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn update_preview_lists_resume_and_end() {
    let (d, fake) = start_with_fake_ssh().await;
    let dir = tempfile::tempdir().unwrap();
    let (m, task, shell, agent, _log) = task_with_shell_and_agent(&d, &fake, dir.path()).await;

    let preview: MachineUpdatePreview = d
        .call(
            method::MACHINE_UPDATE_PREVIEW,
            MachineIdParams { machine_id: m.id },
        )
        .await;

    assert_eq!(preview.resume, vec![session_ref(&agent, &task)]);
    assert!(
        preview.end.contains(&session_ref(&shell, &task)),
        "{preview:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn update_now_restarts_and_resumes() {
    let (d, fake) = start_with_fake_ssh().await;
    let dir = tempfile::tempdir().unwrap();
    let (m, _task, shell, agent, log) = task_with_shell_and_agent(&d, &fake, dir.path()).await;
    let old_keys = installed_keys(&fake);
    new_build(&fake);
    fake.drop_link();
    assert!(eventually_update_available(&d, m.id).await);

    let () = d
        .call(method::MACHINE_UPDATE, MachineIdParams { machine_id: m.id })
        .await;

    let status = machine(&d, m.id).await.status;
    assert_eq!(status.state, MachineState::Ready);
    assert!(!status.update_available);
    assert!(
        common::eventually_within(DEADLINE, || launches(&log)
            .iter()
            .any(|l| l.ends_with("--resume ref-1")))
        .await,
        "{:?}",
        launches(&log)
    );
    assert!(
        common::eventually_within(DEADLINE, || machine_session_status(&fake, shell.id)
            == SessionStatus::Exited)
        .await
    );
    assert_ne!(
        machine_session_status(&fake, agent.id),
        SessionStatus::Exited
    );
    let keys = installed_keys(&fake);
    assert_eq!(keys.len(), 1, "{keys:?}");
    assert!(!old_keys.contains(&keys[0]));
}

#[tokio::test(flavor = "multi_thread")]
async fn update_now_on_incompatible_machine() {
    let (d, fake) = start_with_fake_ssh().await;
    let mut old = start_foreign_daemon_with(
        &fake,
        "machine",
        &[(
            "ASTERISM_TEST_PROTO_VERSION",
            (PROTO_VERSION - 2).to_string(),
        )],
    );
    let m = add_machine(&d, "vm").await;
    assert!(eventually_state(&d, m.id, MachineState::Blocked).await);

    let () = d
        .call(method::MACHINE_UPDATE, MachineIdParams { machine_id: m.id })
        .await;

    assert!(old.wait().unwrap().success());
    let status = machine(&d, m.id).await.status;
    assert_eq!(status.state, MachineState::Ready);
    assert!(!status.update_available);
    assert_eq!(status.protocol, Some(PROTO_VERSION));
}

#[tokio::test(flavor = "multi_thread")]
async fn update_now_on_blocked_machine_removes_old_keys() {
    let (d, fake) = start_with_fake_ssh().await;
    let m = add_machine(&d, "vm").await;
    assert!(eventually_state(&d, m.id, MachineState::Ready).await);
    fake.set_env(
        "ASTERISM_TEST_PROTO_VERSION",
        &(PROTO_VERSION - 2).to_string(),
    );
    new_build(&fake);
    fake.stop_daemon();
    assert!(eventually_state(&d, m.id, MachineState::Blocked).await);
    assert_eq!(installed_keys(&fake).len(), 2);
    fake.set_env("ASTERISM_TEST_PROTO_VERSION", &PROTO_VERSION.to_string());

    let () = d
        .call(method::MACHINE_UPDATE, MachineIdParams { machine_id: m.id })
        .await;

    assert_eq!(machine(&d, m.id).await.status.state, MachineState::Ready);
    let removed = common::eventually_within(DEADLINE, || installed_keys(&fake).len() == 1).await;
    assert!(removed, "{:?}", installed_keys(&fake));
}

#[tokio::test(flavor = "multi_thread")]
async fn old_keys_removed_after_restart() {
    let (d, fake) = start_with_fake_ssh().await;
    let m = add_machine(&d, "vm").await;
    assert!(eventually_state(&d, m.id, MachineState::Ready).await);
    let old_keys = installed_keys(&fake);
    new_build(&fake);
    fake.drop_link();

    // Idle, so the hub restarts the machine daemon onto the new key by itself.
    let replaced = common::eventually_within(DEADLINE, || {
        let keys = installed_keys(&fake);
        keys.len() == 1 && !old_keys.contains(&keys[0])
    })
    .await;
    assert!(replaced, "{:?}", installed_keys(&fake));
    assert!(eventually_state(&d, m.id, MachineState::Ready).await);
    assert!(!machine(&d, m.id).await.status.update_available);
}

#[tokio::test(flavor = "multi_thread")]
async fn update_preview_on_blocked_machine() {
    let (d, fake) = start_with_fake_ssh().await;
    let dir = tempfile::tempdir().unwrap();
    let (m, task, _shell, agent, _log) = task_with_shell_and_agent(&d, &fake, dir.path()).await;
    // The restarted daemon resumes the agent but is too old for the hub.
    fake.set_env(
        "ASTERISM_TEST_PROTO_VERSION",
        &(PROTO_VERSION - 2).to_string(),
    );
    fake.stop_daemon();
    assert!(eventually_state(&d, m.id, MachineState::Blocked).await);

    let preview: MachineUpdatePreview = d
        .call(
            method::MACHINE_UPDATE_PREVIEW,
            MachineIdParams { machine_id: m.id },
        )
        .await;

    assert!(preview.exact, "{preview:?}");
    assert_eq!(preview.resume, vec![session_ref(&agent, &task)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn update_preview_of_unreachable_machine_is_offline() {
    let (d, fake) = start_with_fake_ssh().await;
    let m = add_machine(&d, "vm").await;
    assert!(eventually_state(&d, m.id, MachineState::Ready).await);
    fake.fail_with("ssh: connect to host vm port 22: Connection refused", 255);
    fake.drop_link();
    assert!(eventually_state(&d, m.id, MachineState::Offline).await);

    let err = d
        .client
        .call::<_, MachineUpdatePreview>(
            method::MACHINE_UPDATE_PREVIEW,
            MachineIdParams { machine_id: m.id },
        )
        .await
        .unwrap_err();

    assert!(matches!(err, ClientError::Rpc(ref e) if e.kind() == ErrorKind::MachineOffline));
    fake.recover();
}

#[tokio::test]
async fn trust_host_key_uses_accept_new() {
    let fake = FakeSsh::new();
    install::trust_host_key(&fake.bin(), "ubuntu@vm", Duration::from_secs(5))
        .await
        .unwrap();
    let call = fake.last_call();
    assert!(call.contains("StrictHostKeyChecking=accept-new"), "{call}");
    assert!(call.ends_with("true"), "{call}");
}

#[tokio::test]
async fn trust_host_key_retries_until_deadline() {
    let fake = FakeSsh::new();
    fake.fail_with("Connection refused", 255);
    let recover = async {
        tokio::time::sleep(Duration::from_secs(1)).await;
        fake.recover();
    };
    let bin = fake.bin();
    let trust = install::trust_host_key(&bin, "ubuntu@vm", Duration::from_secs(10));
    let (result, ()) = tokio::join!(trust, recover);
    result.unwrap();
    assert!(fake.invocations() >= 2);

    fake.fail_with("Connection refused", 255);
    let started = Instant::now();
    let result = install::trust_host_key(&fake.bin(), "ubuntu@vm", Duration::from_secs(3)).await;
    assert!(matches!(result, Err(InstallError::Ssh { .. })));
    assert!(started.elapsed() < Duration::from_secs(6));
}

#[tokio::test]
async fn trust_host_key_gives_up_on_a_hanging_ssh_within_the_deadline() {
    let fake = FakeSsh::new();
    fake.hang();
    let started = Instant::now();
    let result = install::trust_host_key(&fake.bin(), "ubuntu@vm", Duration::from_secs(2)).await;
    assert!(matches!(result, Err(InstallError::Ssh { .. })));
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn forget_host_key_removes_the_destination_host() {
    let fake = FakeSsh::new();
    let dir = TempDir::new().unwrap();
    let keygen = dir.path().join("keygen");
    let log = dir.path().join("log");
    std::fs::write(
        &keygen,
        format!("#!/bin/sh\necho \"$*\" > '{}'\n", log.display()),
    )
    .unwrap();
    std::fs::set_permissions(&keygen, std::fs::Permissions::from_mode(0o755)).unwrap();
    install::forget_host_key(&fake.bin(), &keygen, "ubuntu@10.0.0.7").await;
    assert_eq!(std::fs::read_to_string(log).unwrap().trim(), "-R 10.0.0.7");
}

#[tokio::test(flavor = "multi_thread")]
async fn new_machine_uses_dot_asterism_home() {
    let (d, fake) = start_with_fake_ssh().await;
    let m = add_machine(&d, "vm").await;
    assert!(eventually_state(&d, m.id, MachineState::Ready).await);
    let home = fake.home().join(".asterism");
    assert!(home.join("asterismd.sock").exists());
    assert!(home.join("state.db").is_file());
    assert!(!fake.old_machine_home().exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn migrated_machine_keeps_asterism_machine_home() {
    let fake = FakeSsh::new();
    let home = tempfile::tempdir().unwrap();
    let db = Paths {
        home: home.path().to_path_buf(),
    }
    .db();
    drop(Store::open(&db).unwrap());
    // Back to the schema before the `home` column (and the later `machine_devices`, tasks rebuild and session cwd), with a machine added then.
    let conn = rusqlite::Connection::open(&db).unwrap();
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    conn.execute_batch(&format!(
        "DROP TABLE machine_devices;
         ALTER TABLE machines DROP COLUMN home;
         ALTER TABLE sessions DROP COLUMN cwd;
         ALTER TABLE sessions DROP COLUMN shell_origin;
         PRAGMA user_version = {};
         INSERT INTO machines (name, destination, created_at) VALUES ('vm', 'vm', 0);",
        version - 4
    ))
    .unwrap();
    drop(conn);
    let options = options(&fake, DEADLINE);
    let (d, fake) = start_in(home, fake, options).await;
    let machines: Vec<Machine> = d.call(method::MACHINE_LIST, Value::Null).await;
    assert!(eventually_state(&d, machines[0].id, MachineState::Ready).await);
    assert!(fake.old_machine_home().join("asterismd.sock").exists());
    assert!(!fake.machine_home().exists());
}

fn remote_config(fake: &FakeSsh) -> RemoteConfig {
    let text = std::fs::read_to_string(fake.machine_home().join("config.toml")).unwrap();
    let mut file: toml::Table = toml::from_str(&text).unwrap();
    file.remove("remote").unwrap().try_into().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn connect_enables_remote_access() {
    let (d, fake) = start_with_fake_ssh().await;
    let m = add_machine(&d, "vm").await;
    assert!(eventually_state(&d, m.id, MachineState::Ready).await);
    assert_eq!(remote_config(&fake), common::managed_remote());
    let server: HelloResult = machine_client(&fake)
        .await
        .call(
            method::HELLO,
            HelloParams {
                proto_version: PROTO_VERSION,
                client_kind: ClientKind::Cli,
            },
        )
        .await
        .unwrap();
    assert!(!server.server_id.is_empty());
    assert_eq!(machine(&d, m.id).await.status.server_id, server.server_id);
}

#[tokio::test(flavor = "multi_thread")]
async fn user_changed_remote_config_is_kept() {
    let (d, fake) = start_with_fake_ssh().await;
    std::fs::create_dir_all(fake.machine_home()).unwrap();
    std::fs::write(
        fake.machine_home().join("config.toml"),
        "[remote]\nenabled = true\nbind = \"127.0.0.1\"\nport = 7555\n",
    )
    .unwrap();
    let m = add_machine(&d, "vm").await;
    assert!(eventually_state(&d, m.id, MachineState::Ready).await);
    let config = remote_config(&fake);
    assert_eq!(config.port, 7555);
    assert_eq!(config.bind, "127.0.0.1");
}

#[tokio::test(flavor = "multi_thread")]
async fn old_machine_role_daemon_with_sessions_is_not_restarted() {
    let (d, fake) = start_with_fake_ssh().await;
    let ssh = fake.ssh("vm");
    let platform = install::probe(&ssh, DEADLINE).await.unwrap();
    let key = install::ensure_installed(
        &ssh,
        ".asterism",
        "hub",
        &fake.bins_dir().join(platform.to_string()),
        None,
        DEADLINE,
    )
    .await
    .unwrap()
    .key;
    // Like a daemon the previous `attach` started with the machine role, from the current install dir.
    let exe = fake.machine_home().join("bin").join(&key).join("asterismd");
    let mut old = std::process::Command::new(exe)
        .env_clear()
        .env("HOME", fake.home())
        .env("ASTERISM_HOME", fake.machine_home())
        .env("ASTERISM_ROLE", "machine")
        .env("ASTERISM_TEST_ROLE", "machine")
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .spawn()
        .unwrap();
    let socket = fake.machine_home().join("asterismd.sock");
    assert!(common::eventually_within(DEADLINE, || socket.exists()).await);
    let dir = tempfile::tempdir().unwrap();
    let (client, _, shell) = remote_shell(&fake, &bare_origin(dir.path())).await;
    let m = add_machine(&d, "vm").await;
    assert!(eventually_update_available(&d, m.id).await);
    assert!(old.try_wait().unwrap().is_none());
    let sessions: Vec<Session> = client
        .call(method::SESSION_LIST, SessionListParams::default())
        .await
        .unwrap();
    let shell = sessions.iter().find(|s| s.id == shell).unwrap();
    assert_ne!(shell.status, SessionStatus::Exited);
    fake.stop_daemon();
    old.wait().unwrap();
}

async fn pair(d: &D, machine_id: i64) -> MachinePairResult {
    d.call(
        method::MACHINE_PAIR,
        MachinePairParams {
            machine_id,
            name: "phone".into(),
        },
    )
    .await
}

async fn managed_devices(fake: &FakeSsh) -> Vec<RemoteDevice> {
    machine_client(fake)
        .await
        .call(method::REMOTE_DEVICE_LIST, Value::Null)
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn pair_mints_a_device_on_the_managed_server() {
    let (d, fake) = start_with_fake_ssh().await;
    let m = add_machine(&d, "vm").await;
    assert!(eventually_state(&d, m.id, MachineState::Ready).await);

    let paired = pair(&d, m.id).await;

    let devices = managed_devices(&fake).await;
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].name, "phone");
    let status: RemoteStatus = machine_client(&fake)
        .await
        .call(method::REMOTE_STATUS, Value::Null)
        .await
        .unwrap();
    let port = status
        .address
        .unwrap()
        .parse::<std::net::SocketAddr>()
        .unwrap()
        .port();
    let prefix = format!("http://vm:{port}/#token=");
    assert!(paired.url.starts_with(&prefix), "{}", paired.url);
    assert!(paired.url.len() > prefix.len());
    assert_eq!(paired.server_id, machine(&d, m.id).await.status.server_id);
}

#[tokio::test(flavor = "multi_thread")]
async fn pair_url_uses_the_ssh_config_hostname() {
    let (d, fake) = start_with_fake_ssh().await;
    fake.set_hostname("vm.lan");
    let m = add_machine(&d, "vm").await;
    assert!(eventually_state(&d, m.id, MachineState::Ready).await);
    let paired = pair(&d, m.id).await;
    assert!(paired.url.starts_with("http://vm.lan:"), "{}", paired.url);
}

#[tokio::test(flavor = "multi_thread")]
async fn pair_asks_to_update_a_busy_machine() {
    let (d, fake) = start_with_fake_ssh().await;
    let mut old = foreign_daemon_with_shell(&fake, false).await;
    let m = add_machine(&d, "vm").await;
    assert!(eventually_update_available(&d, m.id).await);
    let err = d
        .client
        .call::<_, MachinePairResult>(
            method::MACHINE_PAIR,
            MachinePairParams {
                machine_id: m.id,
                name: "phone".into(),
            },
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("update vm first"), "{err}");
    fake.stop_daemon();
    old.wait().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn pair_replaces_its_own_unused_devices_only() {
    let (d, fake) = start_with_fake_ssh().await;
    let m = add_machine(&d, "vm").await;
    assert!(eventually_state(&d, m.id, MachineState::Ready).await);
    let _: RemotePairing = machine_client(&fake)
        .await
        .call(
            method::REMOTE_DEVICE_ADD,
            RemoteDeviceAddParams {
                name: "phone".into(),
            },
        )
        .await
        .unwrap();

    pair(&d, m.id).await;
    pair(&d, m.id).await;

    let devices = managed_devices(&fake).await;
    assert_eq!(devices.len(), 2, "{devices:?}");
    assert!(devices.iter().all(|dev| dev.name == "phone"));
}

#[tokio::test(flavor = "multi_thread")]
async fn remove_revokes_minted_devices() {
    let (d, fake) = start_with_fake_ssh().await;
    let m = add_machine(&d, "vm").await;
    assert!(eventually_state(&d, m.id, MachineState::Ready).await);
    pair(&d, m.id).await;
    assert_eq!(managed_devices(&fake).await.len(), 1);

    let _: Value = d
        .call(method::MACHINE_REMOVE, MachineIdParams { machine_id: m.id })
        .await;

    assert!(managed_devices(&fake).await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn pair_fails_while_offline() {
    let (d, fake) = start_with_fake_ssh().await;
    fake.fail_with("ssh: Could not resolve hostname vm", 255);
    let m = add_machine(&d, "vm").await;
    assert!(eventually_state(&d, m.id, MachineState::Offline).await);

    let err = d
        .client
        .call::<_, MachinePairResult>(
            method::MACHINE_PAIR,
            MachinePairParams {
                machine_id: m.id,
                name: "phone".into(),
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(err, ClientError::Rpc(ref e) if e.kind() == ErrorKind::MachineOffline));
}

#[tokio::test(flavor = "multi_thread")]
async fn wake_answers_at_once_for_a_machine_that_is_not_hibernated() {
    let (d, fake) = start_with_fake_ssh().await;
    fake.fail_with("ssh: Could not resolve hostname vm", 255);
    let m = add_machine(&d, "vm").await;
    assert!(eventually_state(&d, m.id, MachineState::Offline).await);

    let err = tokio::time::timeout(
        Duration::from_secs(2),
        d.client
            .call::<_, Machine>(method::MACHINE_WAKE, MachineIdParams { machine_id: m.id }),
    )
    .await
    .expect("wake must not wait for an offline machine")
    .unwrap_err();
    assert!(matches!(err, ClientError::Rpc(ref e) if e.kind() == ErrorKind::MachineOffline));

    fake.recover();
    assert!(eventually_state(&d, m.id, MachineState::Ready).await);
    let woken: Machine = d
        .call(method::MACHINE_WAKE, MachineIdParams { machine_id: m.id })
        .await;
    assert_eq!(woken.status.state, MachineState::Ready);
}
