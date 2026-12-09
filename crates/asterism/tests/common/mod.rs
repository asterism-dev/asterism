#![allow(dead_code)]

use std::path::Path;
use std::process::Command;
use std::time::Duration;

pub fn run_git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(["-c", "user.name=test", "-c", "user.email=test@example.com"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

pub fn init_repo(dir: &Path) {
    run_git(dir, &["init", "-q", "-b", "main"]);
    std::fs::write(dir.join("README.md"), "hello\n").unwrap();
    run_git(dir, &["add", "."]);
    run_git(dir, &["commit", "-q", "-m", "init"]);
}

/// Polls `f` for up to 5 seconds.
pub async fn eventually(f: impl FnMut() -> bool) -> bool {
    eventually_within(Duration::from_secs(5), f).await
}

/// Like `eventually`, for checks that await.
pub async fn eventually_async(mut f: impl AsyncFnMut() -> bool) -> bool {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        if f().await {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    f().await
}

pub async fn eventually_within(limit: Duration, mut f: impl FnMut() -> bool) -> bool {
    let deadline = tokio::time::Instant::now() + limit;
    while tokio::time::Instant::now() < deadline {
        if f() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    f()
}

use std::process::Output;

use tempfile::TempDir;

/// An isolated asterism home plus a git repo, driven through the real CLI binary.
pub struct Node {
    home: TempDir,
    repo: TempDir,
    env: Vec<(String, String)>,
}

impl Node {
    pub fn new() -> Self {
        Self::with_env(&[])
    }

    /// Every command gets `env`, so whichever starts the daemon hands it on, e.g. `ASTERISM_TEST_FIXTURES`.
    pub fn with_env(env: &[(&str, &str)]) -> Self {
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        init_repo(repo.path());
        let env = env
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        Self { home, repo, env }
    }

    /// Echo fixture enabled and its token set.
    pub fn with_echo(env: &[(&str, &str)]) -> Self {
        let node = Self::with_env(&[&[("ASTERISM_TEST_FIXTURES", "echo")], env].concat());
        let mut child = node
            .command(&["integration", "config", "echo", "token"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        std::io::Write::write_all(&mut child.stdin.take().unwrap(), b"t\n").unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        node
    }

    pub fn repo(&self) -> &Path {
        self.repo.path()
    }

    pub fn home(&self) -> &Path {
        self.home.path()
    }

    pub fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_asterism"));
        cmd.args(args)
            .env("ASTERISM_HOME", self.home.path())
            .env_remove("ASTERISM_SOCKET")
            .env_remove("ASTERISM_TASK")
            .env_remove("ASTERISM_SESSION")
            .envs(self.env.iter().map(|(k, v)| (k, v)))
            .current_dir(self.repo.path());
        cmd
    }

    pub fn cmd(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    pub fn json(&self, args: &[&str]) -> serde_json::Value {
        let out = self.cmd(&[&["--json"][..], args].concat());
        assert!(
            out.status.success(),
            "asterism {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        let _ = self.cmd(&["daemon", "stop"]);
    }
}

/// Claude plus `echo`, as the fixture-enabled daemon binary has them.
#[cfg(feature = "test-fixtures")]
pub fn with_echo(
    paths: &asterism_core::paths::Paths,
    echo: asterism_core::integrations::fixtures::Echo,
) -> Option<asterism_core::integrations::Integrations> {
    use asterism_core::integrations::Integrations;
    let mut list = Integrations::builtin(asterism_core::daemon::default_cli(), paths)
        .agents_only()
        .all()
        .to_vec();
    list.push(std::sync::Arc::new(echo));
    Some(Integrations::with(list))
}

#[cfg(feature = "test-fixtures")]
pub fn set_echo_token(paths: &asterism_core::paths::Paths) {
    use asterism_core::integrations::{fixtures::Echo, Integration};
    let values = [("token".to_string(), serde_json::json!("t"))].into();
    asterism_core::integration_settings::save(
        paths,
        "echo",
        &Echo::default().spec().settings,
        &values,
    )
    .unwrap();
}

/// A git environment that ignores the user's global config.
pub fn isolated_git_env() -> Vec<(String, String)> {
    [
        ("GIT_CONFIG_GLOBAL", "/dev/null"),
        ("GIT_CONFIG_NOSYSTEM", "1"),
        ("GIT_AUTHOR_NAME", "t"),
        ("GIT_AUTHOR_EMAIL", "t@example.com"),
        ("GIT_COMMITTER_NAME", "t"),
        ("GIT_COMMITTER_EMAIL", "t@example.com"),
    ]
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .to_vec()
}

pub fn commit_all(dir: &Path, message: &str) {
    run_git(dir, &["add", "-A"]);
    run_git(dir, &["commit", "-q", "--allow-empty", "-m", message]);
}

pub fn call(node: &Node, method: &str, params: serde_json::Value) -> serde_json::Value {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let client =
                asterism_proto::client::Client::connect_unix(&node.home().join("asterismd.sock"))
                    .await
                    .unwrap();
            let _: asterism_proto::types::HelloResult = client
                .call(
                    asterism_proto::types::method::HELLO,
                    asterism_proto::types::HelloParams {
                        proto_version: asterism_proto::PROTO_VERSION,
                        client_kind: asterism_proto::types::ClientKind::Cli,
                    },
                )
                .await
                .unwrap();
            client.call(method, params).await.unwrap()
        })
}

mod fake_ssh;
#[allow(unused_imports)]
pub use fake_ssh::{host_platform, managed_remote, FakeSsh};
