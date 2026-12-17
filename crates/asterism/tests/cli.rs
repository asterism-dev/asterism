mod common;

use std::io::Write;
use std::path::Path;
use std::process::Stdio;

use common::{run_git, Node};

fn stderr(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn task_new_autostarts_the_daemon_and_creates_a_worktree() {
    let node = Node::new();
    let created = node.json(&["task", "new", "--no-agent", "Fix login"]);
    assert_eq!(created["task"]["branch"], "asterism/1-fix-login");
    assert!(
        Path::new(created["task"]["worktree_path"].as_str().unwrap())
            .join("README.md")
            .exists()
    );
    assert!(node.home().join("asterismd.sock").exists());

    let status = node.json(&["daemon", "status"]);
    assert_eq!(status["proto_version"], asterism_proto::PROTO_VERSION);
}

#[test]
fn session_send_read_wait_kill() {
    let node = Node::new();
    let task = node.json(&["task", "new", "--no-agent", "shell"])["task"]["id"].to_string();
    let session = node.json(&[
        "session",
        "start",
        &task,
        "--",
        "sh",
        "-c",
        "echo ready; cat",
    ])["id"]
        .to_string();

    let idle = node.json(&["wait", &session, "--until", "idle", "--timeout", "10s"]);
    assert_eq!(idle["status"], "idle");

    let out = node.cmd(&["send", &session, "ping\n", "--no-submit"]);
    assert!(out.status.success(), "{}", stderr(&out));
    node.json(&["wait", &session, "--until", "idle", "--timeout", "10s"]);
    let read = node.json(&["read", &session, "--lines", "5"]);
    assert!(read["text"].as_str().unwrap().contains("ping"), "{read}");

    assert!(node.cmd(&["session", "kill", &session]).status.success());
    let exited = node.json(&["wait", &session, "--until", "exited", "--timeout", "5s"]);
    assert_eq!(exited["status"], "exited");
}

#[test]
fn wait_timeout_is_an_error() {
    let node = Node::new();
    let task = node.json(&["task", "new", "--no-agent", "busy"])["task"]["id"].to_string();
    let session = node.json(&[
        "session",
        "start",
        &task,
        "--",
        "sh",
        "-c",
        "while true; do echo x; sleep 0.2; done",
    ])["id"]
        .to_string();
    let out = node.cmd(&["wait", &session, "--until", "idle", "--timeout", "1s"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("Timeout"), "{}", stderr(&out));
}

#[test]
fn archive_restore_and_delete_from_the_cli() {
    let node = Node::new();
    let created = node.json(&["task", "new", "--no-agent", "lifecycle"]);
    let id = created["task"]["id"].to_string();
    let worktree = created["task"]["worktree_path"]
        .as_str()
        .unwrap()
        .to_string();
    std::fs::write(Path::new(&worktree).join("wip.txt"), "x").unwrap();

    assert_eq!(node.json(&["task", "archive", &id])["archived"], true);
    assert!(Path::new(&worktree).join("wip.txt").exists());
    assert_eq!(node.json(&["task", "restore", &id])["archived"], false);
    node.json(&["task", "delete", &id, "--delete-branch"]);
    assert!(!Path::new(&worktree).exists());
}

#[test]
fn task_hibernate_from_the_cli_returns_the_task() {
    let node = Node::new();
    let id = node.json(&["task", "new", "--no-agent", "sleepy"])["task"]["id"].to_string();
    assert_eq!(node.json(&["task", "hibernate", &id])["title"], "sleepy");
}

#[test]
fn hook_reports_status_and_is_silent_outside_sessions() {
    let node = Node::new();
    let task = node.json(&["task", "new", "--no-agent", "hooked"])["task"]["id"].to_string();
    let session =
        node.json(&["session", "start", &task, "--", "sh", "-c", "sleep 30"])["id"].to_string();

    let outside = node
        .command(&["hook", "stop"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(outside.status.success());
    assert!(outside.stdout.is_empty() && outside.stderr.is_empty());

    let inside = node
        .command(&["hook", "notification", "--agent-ref", "claude-abc"])
        .env("ASTERISM_SESSION", &session)
        .stdin(Stdio::null())
        .status()
        .unwrap();
    assert!(inside.success());

    let waiting = node.json(&[
        "wait",
        &session,
        "--until",
        "waiting_input",
        "--timeout",
        "5s",
    ]);
    assert_eq!(waiting["status"], "waiting_input");
    node.cmd(&["session", "kill", &session]);
}

#[test]
fn hook_with_daemon_down_still_exits_cleanly() {
    let home = tempfile::tempdir().unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_asterism"))
        .args(["hook", "stop"])
        .env("ASTERISM_HOME", home.path())
        .env("ASTERISM_SESSION", "1")
        .env_remove("ASTERISM_SOCKET")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(!home.path().join("asterismd.sock").exists());
}

#[test]
fn project_flag_accepts_id_or_name() {
    let node = Node::new();
    let project = node.json(&["project", "add"]);
    let name = project["name"].as_str().unwrap();
    let by_name = node.json(&["task", "new", "--no-agent", "named", "--project", name]);
    assert_eq!(by_name["task"]["project_id"], project["id"]);

    let out = node.cmd(&[
        "task",
        "new",
        "--no-agent",
        "x",
        "--project",
        "does-not-exist",
    ]);
    assert_eq!(out.status.code(), Some(1));
}

#[test]
fn json_mode_is_parseable_for_commands_without_a_result() {
    let node = Node::new();
    let task = node.json(&["task", "new", "--no-agent", "k"])["task"]["id"].to_string();
    let session =
        node.json(&["session", "start", &task, "--", "sh", "-c", "sleep 30"])["id"].to_string();
    assert_eq!(
        node.json(&["session", "kill", &session]),
        serde_json::json!({"ok": true})
    );
    assert_eq!(
        node.json(&["daemon", "stop"]),
        serde_json::json!({"ok": true})
    );
}

#[test]
fn daemon_stop_does_not_autostart() {
    let node = Node::new();
    let out = node.cmd(&["daemon", "stop"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(!node.home().join("asterismd.sock").exists());
}

#[test]
fn hook_with_invalid_event_exits_zero_silently() {
    let node = Node::new();
    let out = node
        .command(&["hook", "bogus-event"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(out.stdout.is_empty() && out.stderr.is_empty());
}

#[test]
fn hook_with_hung_stdin_returns_promptly() {
    let node = Node::new();
    let started = std::time::Instant::now();
    let mut child = node
        .command(&["hook", "stop"])
        .env("ASTERISM_SESSION", "1")
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let _held_open = child.stdin.take();
    assert!(child.wait().unwrap().success());
    assert!(started.elapsed() < std::time::Duration::from_secs(3));
}

#[test]
fn claude_hook_payloads_are_normalized_by_the_cli() {
    let node = Node::new();
    let task = node.json(&["task", "new", "--no-agent", "idle prompt"])["task"]["id"].to_string();
    let session =
        node.json(&["session", "start", &task, "--", "sh", "-c", "sleep 30"])["id"].to_string();
    let hook = |event: &str, payload: &[u8]| {
        let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_asterism"))
            .args(["claude-hook", event])
            .env("ASTERISM_HOME", node.home())
            .env("ASTERISM_SESSION", &session)
            .env("ASTERISM_CLI", env!("CARGO_BIN_EXE_asterism"))
            .env_remove("ASTERISM_SOCKET")
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(payload).unwrap();
        assert!(child.wait().unwrap().success());
    };
    hook("prompt-submit", br#"{"session_id":"x"}"#);
    let working = (0..40).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(50));
        node.json(&["session", "list", "--task", &task])[0]["status"] == "working"
    });
    assert!(working);
    hook(
        "notification",
        br#"{"session_id":"x","message":"Claude is waiting for your input"}"#,
    );
    let idle = node.json(&["wait", &session, "--until", "idle", "--timeout", "5s"]);
    assert_eq!(idle["status"], "idle");
    node.cmd(&["session", "kill", &session]);
}

#[test]
fn claude_subagent_hooks_track_start_and_stop() {
    use asterism_core::paths::Paths;
    use asterism_proto::client::Client;
    use asterism_proto::types::*;
    use asterism_proto::PROTO_VERSION;

    let node = Node::new();
    let task = node.json(&["task", "new", "--no-agent", "subagents"])["task"]["id"].to_string();
    let session =
        node.json(&["session", "start", &task, "--", "sh", "-c", "sleep 30"])["id"].to_string();
    let hook = |event: &str, payload: &[u8]| {
        let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_asterism"))
            .args(["claude-hook", event])
            .env("ASTERISM_HOME", node.home())
            .env("ASTERISM_SESSION", &session)
            .env("ASTERISM_CLI", env!("CARGO_BIN_EXE_asterism"))
            .env_remove("ASTERISM_SOCKET")
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(payload).unwrap();
        assert!(child.wait().unwrap().success());
    };
    let subagents = || -> Vec<Subagent> {
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let paths = Paths {
                home: node.home().to_path_buf(),
            };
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
            client
                .call(
                    method::SESSION_SUBAGENTS,
                    SessionSubagentsParams {
                        session_id: session.parse().unwrap(),
                    },
                )
                .await
                .unwrap()
        })
    };
    let eventually = |f: &dyn Fn() -> bool| {
        (0..100).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(50));
            f()
        })
    };
    hook(
        "subagent-start",
        br#"{"tool_use_id":"t1","tool_input":{"subagent_type":"Explore","description":"-d"}}"#,
    );
    assert!(eventually(&|| subagents().len() == 1));
    assert_eq!(subagents()[0].kind, "Explore");
    assert_eq!(subagents()[0].description, "-d");
    hook(
        "subagent-stop",
        br#"{"tool_use_id":"t1","tool_response":{}}"#,
    );
    assert!(eventually(&|| subagents()[0].status == SubagentStatus::Done));
    hook(
        "subagent-start",
        br#"{"tool_use_id":"t2","tool_input":{"subagent_type":"Explore","description":"async"}}"#,
    );
    hook(
        "subagent-stop",
        br#"{"tool_use_id":"t2","tool_response":{"isAsync":true,"status":"async_launched","agentId":"a884c554c74adf3e3"}}"#,
    );
    assert!(eventually(&|| subagents().len() == 2));
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(subagents()[1].status, SubagentStatus::Running);
    hook(
        "subagent-end",
        br#"{"agent_id":"a884c554c74adf3e3","agent_type":"Explore"}"#,
    );
    assert!(eventually(&|| subagents()[1].status == SubagentStatus::Done));
    let bare = node.cmd(&["hook", "subagent-stop"]);
    assert!(bare.status.success());
    node.cmd(&["session", "kill", &session]);
}

#[test]
fn autostarted_daemon_drops_the_callers_claude_env() {
    let node = Node::new();
    let created = node
        .command(&["--json", "task", "new", "--no-agent", "env"])
        .env("CLAUDECODE", "1")
        .output()
        .unwrap();
    assert!(created.status.success(), "{}", stderr(&created));
    let task = serde_json::from_slice::<serde_json::Value>(&created.stdout).unwrap()["task"]["id"]
        .to_string();
    let session = node.json(&[
        "session",
        "start",
        &task,
        "--",
        "sh",
        "-c",
        "echo \"[$CLAUDECODE]\"; sleep 30",
    ])["id"]
        .to_string();
    node.json(&["wait", &session, "--until", "idle", "--timeout", "10s"]);
    let read = node.json(&["read", &session, "--lines", "5"]);
    assert!(read["text"].as_str().unwrap().contains("[]"), "{read}");
    node.cmd(&["session", "kill", &session]);
}

#[test]
fn task_new_takes_a_base_and_project_set_base_changes_the_default() {
    let node = Node::new();
    run_git(node.repo(), &["branch", "develop"]);
    let created = node.json(&[
        "task",
        "new",
        "--no-agent",
        "on develop",
        "--base",
        "develop",
    ]);
    assert_eq!(created["task"]["base_branch"], "develop");

    assert_eq!(
        node.json(&["project", "set-base", "develop"])["default_base"],
        "develop"
    );
    assert_eq!(
        node.json(&["task", "new", "--no-agent", "by default"])["task"]["base_branch"],
        "develop"
    );
    assert!(node.json(&["project", "set-base", "auto"])["default_base"].is_null());

    let out = node.cmd(&["task", "new", "--no-agent", "bad", "--base", "nope"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr(&out).contains("does not point to a commit"),
        "{}",
        stderr(&out)
    );
}

fn json_stdout(out: &std::process::Output) -> serde_json::Value {
    assert!(out.status.success(), "{}", stderr(out));
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn task_new_without_agent_flag_starts_claude() {
    use std::os::unix::fs::PermissionsExt;
    let node = Node::new();
    let bin = tempfile::tempdir().unwrap();
    let claude = bin.path().join("claude");
    std::fs::write(&claude, "#!/bin/sh\nexec cat\n").unwrap();
    std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!(
        "{}:{}",
        bin.path().display(),
        std::env::var("PATH").unwrap()
    );

    let out = node
        .command(&["--json", "task", "new", "x"])
        .env("PATH", path)
        .output()
        .unwrap();
    let created = json_stdout(&out);
    assert_eq!(
        created["session"]["kind"],
        serde_json::json!({"type": "agent", "name": "claude"})
    );
}

#[test]
fn task_new_no_agent_starts_no_session() {
    let node = Node::new();
    let created = node.json(&["task", "new", "x", "--no-agent"]);
    assert!(created["session"].is_null());
}

#[test]
fn task_new_hints_no_agent_when_claude_is_missing() {
    let node = Node::new();
    let out = node
        .command(&["task", "new", "x"])
        .env("PATH", "/usr/bin:/bin")
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(stderr(&out).contains("--no-agent"), "{}", stderr(&out));
}

#[test]
fn task_new_rejects_agent_with_no_agent() {
    let node = Node::new();
    let out = node.cmd(&["task", "new", "x", "--agent", "claude", "--no-agent"]);
    assert!(
        stderr(&out).contains("cannot be used with"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn machine_add_list_remove_and_forget() {
    let node = Node::new();
    // The first call autostarts the daemon, which keeps this ssh so the machine stays unreachable.
    let out = node
        .command(&["--json", "machine", "add", "vm", "vm.invalid"])
        .env("ASTERISM_SSH", "/usr/bin/false")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let added: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(added["destination"], "vm.invalid");
    assert_eq!(node.json(&["machine", "list"])[0]["name"], "vm");

    let unknown = node.cmd(&["machine", "remove", "nope"]);
    assert!(stderr(&unknown).contains("no machine with id or name nope"));
    // Removing asks the machine's own server for active tasks, which an unreachable machine cannot answer.
    let offline = node.cmd(&["machine", "remove", "vm"]);
    assert!(!offline.status.success());
    assert_eq!(node.json(&["machine", "list"])[0]["name"], "vm");

    assert!(node.cmd(&["machine", "forget", "vm"]).status.success());
    assert_eq!(node.json(&["machine", "list"]), serde_json::json!([]));
}

/// A HOME whose `~/.asterism/bin/k1` holds copies of the test binaries, like an installed server.
struct Installed {
    home: tempfile::TempDir,
    repo: tempfile::TempDir,
}

impl Installed {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        common::init_repo(repo.path());
        let installed = Self { home, repo };
        std::fs::create_dir_all(installed.key_dir()).unwrap();
        for (name, path) in [
            ("asterism", env!("CARGO_BIN_EXE_asterism")),
            ("asterismd", env!("CARGO_BIN_EXE_asterismd")),
        ] {
            std::fs::copy(path, installed.key_dir().join(name)).unwrap();
        }
        installed
    }

    fn dir(&self) -> std::path::PathBuf {
        self.home.path().join(".asterism")
    }

    fn key_dir(&self) -> std::path::PathBuf {
        self.dir().join("bin/k1")
    }

    fn command(&self, args: &[&str]) -> std::process::Command {
        self.command_in("k1", args)
    }

    /// Runs the CLI of install `key`.
    fn command_in(&self, key: &str, args: &[&str]) -> std::process::Command {
        let mut cmd = std::process::Command::new(self.dir().join("bin").join(key).join("asterism"));
        cmd.args(args)
            .env("HOME", self.home.path())
            .env("ASTERISM_TEST_REMOTE_PORT", "0")
            .env_remove("ASTERISM_HOME")
            .env_remove("ASTERISM_SOCKET")
            .env_remove("ASTERISM_TASK")
            .env_remove("ASTERISM_SESSION")
            .current_dir(self.repo.path());
        cmd
    }

    fn setup(&self) -> std::process::Output {
        let out = self
            .command(&["server", "setup", "--no-service"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", stderr(&out));
        out
    }

    fn call(&self, method: &str, params: serde_json::Value) -> serde_json::Value {
        use asterism_proto::types::*;
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let client =
                asterism_proto::client::Client::connect_unix(&self.dir().join("asterismd.sock"))
                    .await
                    .unwrap();
            let _: HelloResult = client
                .call(
                    method::HELLO,
                    HelloParams {
                        proto_version: asterism_proto::PROTO_VERSION,
                        client_kind: ClientKind::Cli,
                    },
                )
                .await
                .unwrap();
            client.call(method, params).await.unwrap()
        })
    }
}

impl Installed {
    /// A daemon on this home that runs from outside its `bin/`, like the desktop app's.
    fn start_foreign_daemon(&self) -> std::process::Child {
        let child = std::process::Command::new(env!("CARGO_BIN_EXE_asterismd"))
            .env_clear()
            .env("HOME", self.home.path())
            .env("ASTERISM_HOME", self.dir())
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .spawn()
            .unwrap();
        let socket = self.dir().join("asterismd.sock");
        for _ in 0..250 {
            if std::os::unix::net::UnixStream::connect(&socket).is_ok() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        child
    }

    fn has_current(&self) -> bool {
        std::fs::symlink_metadata(self.dir().join("bin/current")).is_ok()
    }
}

impl Drop for Installed {
    fn drop(&mut self) {
        // After a self-update the CLI that started the daemon may be gone; `current` is the one that remains.
        let current = self.dir().join("bin/current/asterism");
        let mut cmd = self.command(&["daemon", "stop"]);
        if current.exists() {
            cmd = std::process::Command::new(current);
            cmd.args(["daemon", "stop"])
                .env("HOME", self.home.path())
                .env_remove("ASTERISM_HOME")
                .env_remove("ASTERISM_SOCKET");
        }
        let _ = cmd.output();
    }
}

#[test]
fn server_setup_enables_remote_and_prints_pairing_url() {
    let installed = Installed::new();
    let out = installed.setup();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("#token="), "{stdout}");
    let port = installed.call("remote.status", serde_json::Value::Null)["address"]
        .as_str()
        .unwrap()
        .rsplit_once(':')
        .unwrap()
        .1
        .to_string();
    assert!(
        stdout
            .lines()
            .all(|l| l.starts_with("http://") && l.contains(&format!(":{port}/#token="))),
        "{stdout}"
    );
    let config: toml::Value =
        toml::from_str(&std::fs::read_to_string(installed.dir().join("config.toml")).unwrap())
            .unwrap();
    assert_eq!(config["remote"]["enabled"].as_bool(), Some(true));
    assert_eq!(config["remote"]["bind"].as_str(), Some("0.0.0.0"));
    assert_eq!(
        std::fs::read_link(installed.dir().join("bin/current")).unwrap(),
        Path::new("k1")
    );
    assert!(installed.key_dir().join("ok").exists());
}

#[test]
fn server_setup_prints_json_urls() {
    let installed = Installed::new();
    let out = installed
        .command(&["--json", "server", "setup", "--no-service"])
        .output()
        .unwrap();
    let urls = json_stdout(&out);
    let urls = urls.as_array().unwrap();
    assert!(!urls.is_empty());
    assert!(urls
        .iter()
        .all(|u| u.as_str().unwrap().contains("/#token=")));
}

#[test]
fn server_setup_is_idempotent() {
    let installed = Installed::new();
    let first = String::from_utf8_lossy(&installed.setup().stdout).into_owned();
    let task = installed
        .command(&["--json", "task", "new", "--no-agent", "kept"])
        .output()
        .unwrap();
    assert!(task.status.success(), "{}", stderr(&task));

    let second = String::from_utf8_lossy(&installed.setup().stdout).into_owned();
    assert!(second.contains("#token="), "{second}");
    assert_ne!(first, second);
    let devices = installed.call("remote.device_list", serde_json::json!({}));
    assert_eq!(devices.as_array().unwrap().len(), 2, "{devices}");
    let tasks = installed
        .command(&["--json", "task", "list"])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&tasks.stdout).contains("kept"));
}

#[test]
fn server_setup_keeps_custom_remote_config() {
    let installed = Installed::new();
    let custom = "[remote]\nenabled = false\nbind = \"127.0.0.1\"\nport = 7555\n";
    std::fs::write(installed.dir().join("config.toml"), custom).unwrap();
    let out = installed.setup();
    assert!(
        String::from_utf8_lossy(&out.stdout)
            .contains("remote access is disabled in config.toml; enable [remote] to pair"),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert_eq!(
        std::fs::read_to_string(installed.dir().join("config.toml")).unwrap(),
        custom
    );
}

#[test]
fn server_setup_refuses_outside_layout() {
    let node = Node::new();
    let out = node.cmd(&["server", "setup", "--no-service"]);
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("run setup from an installed server (~/.asterism/bin/…)"),
        "{}",
        stderr(&out)
    );
    assert!(!node.home().join("asterismd.sock").exists());
}

#[test]
fn server_setup_refuses_managed_install() {
    let installed = Installed::new();
    std::fs::write(installed.dir().join("managed"), "mac\n").unwrap();
    let out = installed
        .command(&["server", "setup", "--no-service"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("managed by mac; update it there"),
        "{}",
        stderr(&out)
    );
    assert!(!installed.has_current());
    assert!(!installed.dir().join("asterismd.sock").exists());
}

#[test]
fn server_setup_refuses_another_server_in_the_home() {
    let installed = Installed::new();
    let mut other = installed.start_foreign_daemon();
    let out = installed
        .command(&["server", "setup", "--no-service"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let err = stderr(&out);
    assert!(err.contains("another Asterism server ("), "{err}");
    assert!(err.contains(") uses ~/.asterism; stop it first"), "{err}");
    assert!(!installed.has_current());
    assert!(other.try_wait().unwrap().is_none());
    other.kill().unwrap();
    other.wait().unwrap();
}

#[test]
fn server_setup_refuses_a_home_with_another_servers_data() {
    let installed = Installed::new();
    std::fs::write(installed.dir().join("state.db"), b"theirs").unwrap();
    let out = installed
        .command(&["server", "setup", "--no-service"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("another Asterism server uses ~/.asterism; stop it first"),
        "{}",
        stderr(&out)
    );
    assert!(!installed.has_current());
    assert!(!installed.dir().join("asterismd.sock").exists());
    assert_eq!(
        std::fs::read(installed.dir().join("state.db")).unwrap(),
        b"theirs"
    );
}

#[test]
fn server_key_prints_install_key() {
    use sha2::{Digest, Sha256};
    let sha = |path: &str| format!("{:x}", Sha256::digest(std::fs::read(path).unwrap()));
    let (daemon, cli) = (
        env!("CARGO_BIN_EXE_asterismd"),
        env!("CARGO_BIN_EXE_asterism"),
    );
    let out = std::process::Command::new(cli)
        .args(["server", "key", daemon, cli])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        asterism_core::layout::install_key(&sha(daemon), &sha(cli))
    );
}

fn platform() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => "linux-x86_64",
        ("linux", "aarch64") => "linux-aarch64",
        ("macos", "aarch64") => "darwin-aarch64",
        ("macos", "x86_64") => "darwin-x86_64",
        other => panic!("unsupported test platform {other:?}"),
    }
}

fn sha256_hex(path: &Path) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(std::fs::read(path).unwrap()))
}

fn test_install_key() -> String {
    asterism_core::layout::install_key(
        &sha256_hex(Path::new(env!("CARGO_BIN_EXE_asterismd"))),
        &sha256_hex(Path::new(env!("CARGO_BIN_EXE_asterism"))),
    )
}

#[derive(PartialEq)]
enum Fake {
    Good,
    /// The tarball is corrupted after its checksum was taken.
    Tampered,
    /// A correctly checksummed release whose daemon exits right away.
    BrokenDaemon,
}

/// A release `tag` of the test binaries laid out like GitHub's `download/<tag>/`.
fn fake_release(tag: &str, fake: Fake) -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    let src = root.path().join("src");
    std::fs::create_dir_all(src.join("web")).unwrap();
    std::fs::write(src.join("web/mobile.html"), "<html></html>").unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_asterismd"), src.join("asterismd")).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_asterism"), src.join("asterism")).unwrap();
    if fake == Fake::BrokenDaemon {
        std::fs::write(src.join("asterismd"), "#!/bin/sh\nexit 1\n").unwrap();
    }
    let download = root.path().join("download").join(tag);
    std::fs::create_dir_all(&download).unwrap();
    let name = format!("asterism-server-{}.tar.gz", platform());
    let tarball = download.join(&name);
    let status = std::process::Command::new("tar")
        .arg("-czf")
        .arg(&tarball)
        .arg("-C")
        .arg(&src)
        .args(["asterismd", "asterism", "web"])
        .status()
        .unwrap();
    assert!(status.success());
    let sums = format!(
        "{}  asterism-server-other.tar.gz\n{}  {name}\n",
        "0".repeat(64),
        sha256_hex(&tarball)
    );
    std::fs::write(download.join("SHA256SUMS"), sums).unwrap();
    if fake == Fake::Tampered {
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&tarball)
            .unwrap();
        file.write_all(b"tampered").unwrap();
    }
    root
}

/// Serves `dir` as `<base>/…` over HTTP, with `<base>/latest` redirecting to `<base>/tag/<latest>` like GitHub.
fn serve_release(dir: &Path, latest: &str) -> String {
    use std::io::{BufRead, BufReader};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/releases", listener.local_addr().unwrap());
    let location = format!("{base}/tag/{latest}");
    let dir = dir.to_path_buf();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request = String::new();
            let _ = reader.read_line(&mut request);
            let mut header = String::new();
            while reader.read_line(&mut header).unwrap_or(0) > 2 {
                header.clear();
            }
            let path = request.split_whitespace().nth(1).unwrap_or_default();
            let (status, extra, body) = if path == "/releases/latest" {
                ("302 Found", format!("Location: {location}\r\n"), Vec::new())
            } else {
                match path
                    .strip_prefix("/releases/")
                    .and_then(|p| std::fs::read(dir.join(p)).ok())
                {
                    Some(body) => ("200 OK", String::new(), body),
                    None => ("404 Not Found", String::new(), Vec::new()),
                }
            };
            let head = format!(
                "HTTP/1.1 {status}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(&[head.into_bytes(), body].concat());
        }
    });
    base
}

impl Installed {
    fn self_update(&self, base: &str, args: &[&str]) -> std::process::Output {
        self.command(&[&["self-update"], args].concat())
            .env("ASTERISM_RELEASE_URL", base)
            .env("ASTERISM_TEST_VERSION", "1.0.0")
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    fn hello(&self) -> serde_json::Value {
        self.call(
            "hello",
            serde_json::json!({"proto_version": asterism_proto::PROTO_VERSION, "client_kind": "cli"}),
        )
    }

    fn current(&self) -> std::path::PathBuf {
        std::fs::read_link(self.dir().join("bin/current")).unwrap()
    }

    fn bin_entries(&self) -> Vec<String> {
        let mut entries: Vec<String> = std::fs::read_dir(self.dir().join("bin"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        entries.sort();
        entries
    }
}

#[test]
fn self_update_installs_new_version() {
    let installed = Installed::new();
    installed.setup();
    let release = fake_release("v99.0.0", Fake::Good);
    let base = serve_release(release.path(), "v99.0.0");

    let out = installed.self_update(&base, &["--yes"]);
    assert!(out.status.success(), "{}", stderr(&out));

    let key = test_install_key();
    assert_eq!(installed.current(), Path::new(&key));
    let mut expected = vec![key.clone(), "current".to_string()];
    expected.sort();
    assert_eq!(installed.bin_entries(), expected);
    let key_dir = installed.dir().join("bin").join(&key);
    assert!(key_dir.join("ok").exists());
    assert!(key_dir.join("web/mobile.html").exists());
    let hello = installed.hello();
    assert_eq!(
        Path::new(hello["exe"].as_str().unwrap())
            .canonicalize()
            .unwrap(),
        key_dir.join("asterismd").canonicalize().unwrap()
    );
}

#[test]
fn self_update_rejects_checksum_mismatch() {
    let installed = Installed::new();
    installed.setup();
    let pid = installed.hello()["pid"].clone();
    let release = fake_release("v99.0.0", Fake::Tampered);
    let base = serve_release(release.path(), "v99.0.0");

    let out = installed.self_update(&base, &["--yes", "--version", "99.0.0"]);
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("checksum mismatch"),
        "{}",
        stderr(&out)
    );
    assert_eq!(installed.current(), Path::new("k1"));
    assert_eq!(installed.bin_entries(), ["current", "k1"]);
    let leftovers: Vec<_> = std::fs::read_dir(installed.dir().join("tmp"))
        .map(|d| d.flatten().map(|e| e.file_name()).collect())
        .unwrap_or_default();
    assert!(
        !leftovers
            .iter()
            .any(|n| n.to_string_lossy().ends_with(".tar.gz")),
        "{leftovers:?}"
    );
    assert_eq!(installed.hello()["pid"], pid);
}

#[test]
fn self_update_rolls_back_when_the_new_server_fails() {
    let installed = Installed::new();
    installed.setup();
    let release = fake_release("v99.0.0", Fake::BrokenDaemon);
    let base = serve_release(release.path(), "v99.0.0");

    let out = installed.self_update(&base, &["--yes"]);
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("rolled back to k1"),
        "{}",
        stderr(&out)
    );
    assert_eq!(installed.current(), Path::new("k1"));
    assert_eq!(installed.bin_entries(), ["current", "k1"]);
    assert_eq!(
        Path::new(installed.hello()["exe"].as_str().unwrap())
            .canonicalize()
            .unwrap(),
        installed
            .key_dir()
            .join("asterismd")
            .canonicalize()
            .unwrap()
    );
}

#[test]
fn self_update_refuses_running_sessions_without_yes() {
    let installed = Installed::new();
    installed.setup();
    let task = installed
        .command(&["--json", "task", "new", "--no-agent", "busy work"])
        .output()
        .unwrap();
    let task = json_stdout(&task)["task"]["id"].to_string();
    let session = installed
        .command(&[
            "--json", "session", "start", &task, "--", "sh", "-c", "sleep 30",
        ])
        .output()
        .unwrap();
    let session = json_stdout(&session)["id"].to_string();
    let pid = installed.hello()["pid"].clone();
    let release = fake_release("v99.0.0", Fake::Good);
    let base = serve_release(release.path(), "v99.0.0");

    let out = installed.self_update(&base, &[]);
    assert!(!out.status.success());
    let err = stderr(&out);
    assert!(
        err.contains("sessions are running; re-run with --yes to restart anyway"),
        "{err}"
    );
    assert!(err.contains(&format!("session {session}")), "{err}");
    assert!(err.contains("busy work"), "{err}");
    assert_eq!(installed.current(), Path::new("k1"));
    assert_eq!(installed.hello()["pid"], pid);
}

#[test]
fn self_update_refuses_managed_install() {
    let installed = Installed::new();
    std::fs::write(installed.dir().join("managed"), "mac\n").unwrap();
    let out = installed.self_update("http://127.0.0.1:9/releases", &["--yes"]);
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("managed by mac; update it there"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn self_update_refuses_outside_layout() {
    let node = Node::new();
    let out = node.cmd(&["self-update", "--yes"]);
    assert!(!out.status.success());
    assert!(
        stderr(&out)
            .contains("this server isn't a standalone install; use the desktop app's updater"),
        "{}",
        stderr(&out)
    );
    assert!(!node.home().join("asterismd.sock").exists());
}

#[test]
fn self_update_reports_up_to_date() {
    let installed = Installed::new();
    let release = fake_release("v99.0.0", Fake::Good);
    let base = serve_release(release.path(), "v99.0.0");
    let out = installed
        .command(&["self-update"])
        .env("ASTERISM_RELEASE_URL", &base)
        .env("ASTERISM_TEST_VERSION", "99.0.0")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("already up to date"),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
}

#[test]
fn self_update_refuses_another_server_in_the_home() {
    let installed = Installed::new();
    let mut other = installed.start_foreign_daemon();
    let release = fake_release("v99.0.0", Fake::Good);
    let base = serve_release(release.path(), "v99.0.0");
    let out = installed.self_update(&base, &["--yes"]);
    assert!(!out.status.success());
    let err = stderr(&out);
    assert!(err.contains("another Asterism server ("), "{err}");
    assert!(err.contains(") uses ~/.asterism; stop it first"), "{err}");
    assert_eq!(installed.bin_entries(), ["k1"]);
    assert!(other.try_wait().unwrap().is_none());
    other.kill().unwrap();
    other.wait().unwrap();
}

#[test]
fn self_update_switches_the_server_left_on_an_older_install() {
    let installed = Installed::new();
    installed.setup();
    let k2 = installed.dir().join("bin/k2");
    std::fs::create_dir_all(&k2).unwrap();
    for name in ["asterism", "asterismd"] {
        std::fs::copy(installed.key_dir().join(name), k2.join(name)).unwrap();
    }
    let exe = |installed: &Installed| {
        Path::new(installed.hello()["exe"].as_str().unwrap())
            .canonicalize()
            .unwrap()
    };

    let out = installed
        .command_in("k2", &["server", "setup", "--no-service"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        stderr(&out)
            .contains("restart pending: run `asterism self-update` to switch the running server"),
        "{}",
        stderr(&out)
    );
    assert_eq!(installed.current(), Path::new("k2"));
    assert_eq!(
        exe(&installed),
        installed
            .key_dir()
            .join("asterismd")
            .canonicalize()
            .unwrap()
    );

    let release = fake_release("v99.0.0", Fake::Good);
    let base = serve_release(release.path(), "v99.0.0");
    let out = installed
        .command_in("k2", &["self-update", "--yes"])
        .env("ASTERISM_RELEASE_URL", &base)
        .env("ASTERISM_TEST_VERSION", "99.0.0")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        !String::from_utf8_lossy(&out.stdout).contains("already up to date"),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert_eq!(
        exe(&installed),
        k2.join("asterismd").canonicalize().unwrap()
    );
    assert_eq!(installed.bin_entries(), ["current", "k2"]);
}

#[test]
fn self_update_refuses_an_older_latest_release_unless_asked() {
    let installed = Installed::new();
    installed.setup();
    let release = fake_release("v0.9.0", Fake::Good);
    let base = serve_release(release.path(), "v0.9.0");

    let out = installed.self_update(&base, &["--yes"]);
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains(
            "the latest release (0.9.0) is older than this server (1.0.0); pass --version 0.9.0 to downgrade"
        ),
        "{}",
        stderr(&out)
    );
    assert_eq!(installed.bin_entries(), ["current", "k1"]);

    let out = installed.self_update(&base, &["--yes", "--version", "0.9.0"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(installed.current(), Path::new(&test_install_key()));
}
