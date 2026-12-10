use std::io::{Read, Write};
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};

use asterism_core::machines::install::Ssh;
use asterism_proto::types::RemoteConfig;
use tempfile::TempDir;

/// A stand-in `ssh` that runs the remote command locally with `HOME` set to a temp dir.
pub struct FakeSsh {
    // Short and under /tmp: Task 4 binds a unix socket inside home (104-byte limit on macOS).
    root: TempDir,
    home: PathBuf,
}

impl FakeSsh {
    pub fn new() -> Self {
        let root = tempfile::Builder::new()
            .prefix("as ")
            .tempdir_in("/tmp")
            .unwrap();
        let home = root.path().join("home");
        std::fs::create_dir(&home).unwrap();
        let script = format!(
            r#"#!/bin/sh
root={root}
echo "$*" >> "$root/calls"
if [ -f "$root/hang" ]; then
  exec sleep 86400
fi
if [ -f "$root/fail" ]; then
  {{ read -r code; read -r line; }} < "$root/fail"
  echo "$line" >&2
  exit "$code"
fi
if [ -f "$root/fail_on" ]; then
  case "$*" in *"$(cat "$root/fail_on")"*) echo "fake ssh: forced failure" >&2; exit 1 ;; esac
fi
if [ "$1" = -G ]; then
  [ -f "$root/hostname" ] && echo "hostname $(cat "$root/hostname")"
  exit 0
fi
while [ $# -gt 0 ]; do
  case "$1" in
    -T) shift ;;
    -o) shift 2 ;;
    --) shift; break ;;
    *) break ;;
  esac
done
shift
extra=$(cat "$root/env" 2>/dev/null)
# Like real ssh, the remote side gets none of our environment (e.g. ASTERISM_SOCKET).
if [ -f "$root/shell" ]; then
  exec env -i $extra HOME={home} PATH=/usr/bin:/bin SHELL="$(cat "$root/shell")" sh -c "$*"
fi
exec env -i $extra HOME={home} PATH="$PATH" sh -c "$*"
"#,
            root = sh_quote(root.path()),
            home = sh_quote(&home),
        );
        let bin = root.path().join("ssh");
        std::fs::write(&bin, script).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();

        let bins = root.path().join("bins").join(host_platform());
        std::fs::create_dir_all(&bins).unwrap();
        symlink(env!("CARGO_BIN_EXE_asterismd"), bins.join("asterismd")).unwrap();
        symlink(env!("CARGO_BIN_EXE_asterism"), bins.join("asterism")).unwrap();
        Self { root, home }
    }

    pub fn bin(&self) -> PathBuf {
        self.root.path().join("ssh")
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    pub fn bins_dir(&self) -> PathBuf {
        self.root.path().join("bins")
    }

    pub fn ssh(&self, destination: &str) -> Ssh {
        Ssh::new(self.bin(), destination.to_string())
    }

    /// Every later invocation prints `stderr_line` and exits with `code`.
    pub fn fail_with(&self, stderr_line: &str, code: i32) {
        std::fs::write(
            self.root.path().join("fail"),
            format!("{code}\n{stderr_line}\n"),
        )
        .unwrap();
    }

    /// Every later invocation whose command line contains `pattern` fails.
    pub fn fail_on(&self, pattern: &str) {
        std::fs::write(self.root.path().join("fail_on"), pattern).unwrap();
    }

    pub fn recover(&self) {
        let _ = std::fs::remove_file(self.root.path().join("fail"));
        let _ = std::fs::remove_file(self.root.path().join("hang"));
    }

    /// Every later invocation sleeps forever, like an unreachable host.
    pub fn hang(&self) {
        std::fs::write(self.root.path().join("hang"), "").unwrap();
    }

    /// The remote side gets `shell` as `SHELL` and only the system dirs on `PATH`, like a bare ssh login.
    pub fn set_login_shell(&self, shell: &Path) {
        std::fs::write(
            self.root.path().join("shell"),
            shell.as_os_str().as_encoded_bytes(),
        )
        .unwrap();
    }

    /// The remote side gets `name=value` (no spaces) in its environment, like a machine's login profile.
    pub fn set_env(&self, name: &str, value: &str) {
        std::fs::write(self.root.path().join("env"), format!("{name}={value}")).unwrap();
    }

    /// `ssh -G` reports `hostname` for every destination, like a `Host` alias in `~/.ssh/config`.
    pub fn set_hostname(&self, hostname: &str) {
        std::fs::write(self.root.path().join("hostname"), hostname).unwrap();
    }

    pub fn calls(&self) -> String {
        std::fs::read_to_string(self.root.path().join("calls")).unwrap_or_default()
    }

    pub fn invocations(&self) -> usize {
        std::fs::read_to_string(self.root.path().join("calls"))
            .map_or(0, |calls| calls.lines().count())
    }

    pub fn last_call(&self) -> String {
        let calls = std::fs::read_to_string(self.root.path().join("calls")).unwrap_or_default();
        calls.lines().last().unwrap_or_default().to_string()
    }

    pub fn machine_home(&self) -> PathBuf {
        self.home.join(".asterism")
    }

    /// Where machines added before managed servers keep their data.
    pub fn old_machine_home(&self) -> PathBuf {
        self.home.join(".asterism-machine")
    }

    /// Stops the `asterism attach` relays of open connections, like a link that went silent.
    pub fn pause_link(&self) {
        self.signal_link("-STOP");
    }

    /// Kills the relays of open connections; the machine daemon and its sessions keep running.
    pub fn drop_link(&self) {
        self.signal_link("-KILL");
    }

    pub fn resume_link(&self) {
        self.signal_link("-CONT");
    }

    fn signal_link(&self, signal: &str) {
        let pattern = format!("{}/[^/]*/bin/.*/asterism attach", self.home.display());
        std::process::Command::new("pkill")
            .args([signal, "-f", &pattern])
            .status()
            .unwrap();
    }

    /// Sends `shutdown` to the machine daemon, if one is listening.
    pub fn stop_daemon(&self) {
        stop_daemon_in(&self.machine_home());
    }
}

fn stop_daemon_in(home: &Path) {
    let socket = home.join("asterismd.sock");
    if let Ok(mut stream) = std::os::unix::net::UnixStream::connect(socket) {
        let _ = stream.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"shutdown\"}\n");
        let _ = stream.read(&mut [0; 512]);
    }
}

impl Drop for FakeSsh {
    fn drop(&mut self) {
        // The machine daemon runs detached and would outlive the test.
        self.stop_daemon();
        stop_daemon_in(&self.old_machine_home());
    }
}

/// Managed servers listen on loopback with a free port, so parallel tests never fight over 0.0.0.0:7420.
pub fn managed_remote() -> RemoteConfig {
    RemoteConfig {
        enabled: true,
        bind: "127.0.0.1".into(),
        port: 0,
        ..RemoteConfig::default()
    }
}

pub fn host_platform() -> String {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        os => os,
    };
    format!("{os}-{}", std::env::consts::ARCH)
}

fn sh_quote(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', r"'\''"))
}
