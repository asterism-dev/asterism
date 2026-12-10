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
        let mut cmd = std::process::Command::new(self.key_dir().join("asterism"));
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

impl Drop for Installed {
    fn drop(&mut self) {
        let _ = self.command(&["daemon", "stop"]).output();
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
