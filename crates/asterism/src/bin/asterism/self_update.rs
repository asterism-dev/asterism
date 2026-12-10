use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use asterism_core::layout::{self, SERVICE_LABEL};
use asterism_core::machines::install::sha256_file;
use asterism_core::machines::{running, split_preview};
use asterism_core::paths::Paths;
use asterism_proto::client::{Client, ClientError};
use asterism_proto::types::{method, *};

use super::server::{daemon_key, installed_key, point_current, refuse_managed};
use super::{hello_params, invalid, socket_path, spawn_daemon};

const DEFAULT_RELEASE_URL: &str = "https://github.com/asterism-dev/asterism/releases";
const RESTART_WAIT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(100);

pub async fn run(yes: bool, version: Option<String>) -> Result<(), ClientError> {
    let paths = Paths::from_env();
    let cli_key = installed_key(&paths.home).ok_or_else(|| {
        invalid("this server isn't a standalone install; use the desktop app's updater".into())
    })?;
    refuse_managed(&paths.home)?;
    let platform = platform().ok_or_else(|| invalid("no release for this platform".into()))?;
    let bin = paths.home.join("bin");

    let socket = socket_path();
    let daemon = match Client::connect_unix(&socket).await {
        Ok(client) => {
            let hello: HelloResult = client.call(method::HELLO, hello_params()).await?;
            let key = daemon_key(&paths.home, &hello.exe)?;
            Some((client, hello.pid, key))
        }
        // Skipping the session check here could delete the key dir a live daemon runs from.
        Err(e) if socket.exists() => {
            return Err(invalid(format!(
                "the server at {} does not answer ({e}); start it or remove the stale socket, then retry",
                socket.display()
            )))
        }
        Err(_) => None,
    };
    let current = std::fs::read_link(bin.join("current"))
        .ok()
        .and_then(|key| key.to_str().map(str::to_string))
        .unwrap_or(cli_key);

    let base = std::env::var("ASTERISM_RELEASE_URL")
        .unwrap_or_else(|_| DEFAULT_RELEASE_URL.into())
        .trim_end_matches('/')
        .to_string();
    let version = match version {
        Some(v) => v.trim_start_matches('v').to_string(),
        None => {
            let latest = latest_version(&base)?;
            if older(&latest, &running_version()) {
                return Err(invalid(format!(
                    "the latest release ({latest}) is older than this server ({}); pass --version {latest} to downgrade",
                    running_version()
                )));
            }
            latest
        }
    };
    // `current` may be newer than the daemon after install.sh re-ran; switching to it is then still pending.
    let key = if version == running_version() {
        current.clone()
    } else {
        let tarball = download_verified(&base, &version, platform, &paths.home.join("tmp"))?;
        let staged = stage(&bin, &tarball);
        let _ = std::fs::remove_file(&tarball);
        staged?
    };
    let running_key = daemon.as_ref().map_or(&current, |(_, _, key)| key).clone();
    if key == running_key {
        println!("already up to date ({version})");
        return Ok(());
    }

    if let Some((client, pid, _)) = daemon {
        confirm_sessions(&client, yes).await?;
        let service = service_runs(pid);
        point_current(&bin, &key)?;
        let _ = client
            .call::<_, serde_json::Value>(method::SHUTDOWN, ())
            .await;
        if let Err(e) = wait_exit(pid).await {
            point_current(&bin, &running_key)?;
            return Err(invalid(format!("{e}; rolled back to {running_key}")));
        }
        let child = if service {
            None
        } else {
            Some(spawn_daemon(&bin.join(&key).join("asterismd"))?)
        };
        if let Err(e) = wait_answering(&socket, &bin.join(&key), child).await {
            return Err(rollback(&socket, &bin, &running_key, &key, service, e).await);
        }
    } else {
        point_current(&bin, &key)?;
    }
    remove_other_installs(&bin, &key)?;
    println!("updated to {version}");
    Ok(())
}

/// Compares dotted release numbers; a pre-release suffix is ignored.
fn older(version: &str, than: &str) -> bool {
    let parts = |v: &str| -> Vec<u64> {
        v.split('-')
            .next()
            .unwrap_or_default()
            .split('.')
            .map(|part| part.parse().unwrap_or(0))
            .collect()
    };
    parts(version) < parts(than)
}

fn platform() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Some("linux-x86_64"),
        ("linux", "aarch64") => Some("linux-aarch64"),
        ("macos", "aarch64") => Some("darwin-aarch64"),
        ("macos", "x86_64") => Some("darwin-x86_64"),
        _ => None,
    }
}

/// Debug builds let tests pretend to run another version.
fn running_version() -> String {
    #[cfg(debug_assertions)]
    if let Ok(version) = std::env::var("ASTERISM_TEST_VERSION") {
        return version;
    }
    env!("CARGO_PKG_VERSION").into()
}

fn agent() -> ureq::AgentBuilder {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(60))
}

/// GitHub answers `<base>/latest` with a redirect to `<base>/tag/vX.Y.Z`.
fn latest_version(base: &str) -> Result<String, ClientError> {
    let url = format!("{base}/latest");
    let fetch_error = |e: &dyn std::fmt::Display| invalid(format!("fetching {url} failed: {e}"));
    let response = agent()
        .redirects(0)
        .build()
        .get(&url)
        .call()
        .map_err(|e| fetch_error(&e))?;
    response
        .header("location")
        .and_then(|location| location.rsplit_once("/tag/"))
        .map(|(_, tag)| {
            tag.trim_end_matches('/')
                .trim_start_matches('v')
                .to_string()
        })
        .filter(|version| !version.is_empty())
        .ok_or_else(|| fetch_error(&"no release tag in the redirect"))
}

fn download(url: &str, to: &Path) -> Result<(), ClientError> {
    let response = agent()
        .build()
        .get(url)
        .call()
        .map_err(|e| invalid(format!("downloading {url} failed: {e}")))?;
    let mut file = std::fs::File::create(to)?;
    std::io::copy(&mut response.into_reader(), &mut file)?;
    file.flush()?;
    Ok(())
}

/// Returns the downloaded tarball, deleting it again unless its checksum matches `SHA256SUMS`.
fn download_verified(
    base: &str,
    version: &str,
    platform: &str,
    tmp: &Path,
) -> Result<PathBuf, ClientError> {
    std::fs::create_dir_all(tmp)?;
    let release = format!("{base}/download/v{version}");
    let name = format!("asterism-server-{platform}.tar.gz");
    let sums_path = tmp.join("SHA256SUMS");
    download(&format!("{release}/SHA256SUMS"), &sums_path)?;
    let sums = std::fs::read_to_string(&sums_path);
    let _ = std::fs::remove_file(&sums_path);
    let expected = expected_sha256(&sums?, &name)
        .ok_or_else(|| invalid(format!("SHA256SUMS has no entry for {name}")))?;
    let tarball = tmp.join(&name);
    let verified = download(&format!("{release}/{name}"), &tarball).and_then(|()| {
        if sha256_file(&tarball)? == expected {
            Ok(())
        } else {
            Err(invalid("checksum mismatch".into()))
        }
    });
    if let Err(e) = verified {
        let _ = std::fs::remove_file(&tarball);
        return Err(e);
    }
    Ok(tarball)
}

/// Looks `file` up in `sha256sum` output (`<hex>  <file>`, or `<hex> *<file>` in binary mode).
fn expected_sha256(sums: &str, file: &str) -> Option<String> {
    sums.lines().find_map(|line| {
        let (hex, name) = line.split_once(char::is_whitespace)?;
        (name.trim_start().trim_start_matches('*') == file).then(|| hex.to_ascii_lowercase())
    })
}

/// Unpacks the tarball to `bin/<key>` unless that install is already complete; returns the key.
fn stage(bin: &Path, tarball: &Path) -> Result<String, ClientError> {
    let staging = bin.join(".staging");
    let _ = std::fs::remove_dir_all(&staging);
    let staged = unpack(&staging, tarball).and_then(|()| install_staged(bin, &staging));
    let _ = std::fs::remove_dir_all(&staging);
    staged
}

fn unpack(staging: &Path, tarball: &Path) -> Result<(), ClientError> {
    std::fs::create_dir_all(staging)?;
    let status = Command::new("tar")
        .arg("-xzf")
        .arg(tarball)
        .arg("-C")
        .arg(staging)
        .status()?;
    if !status.success() {
        return Err(invalid(format!(
            "unpacking the release failed: tar {status}"
        )));
    }
    Ok(())
}

fn install_staged(bin: &Path, staging: &Path) -> Result<String, ClientError> {
    let key = layout::install_key(
        &sha256_file(&staging.join("asterismd"))?,
        &sha256_file(&staging.join("asterism"))?,
    );
    let key_dir = bin.join(&key);
    if key_dir.join("ok").exists() {
        return Ok(key);
    }
    let _ = std::fs::remove_dir_all(&key_dir);
    std::fs::rename(staging, &key_dir)?;
    std::fs::write(key_dir.join("ok"), "")?;
    Ok(key)
}

async fn confirm_sessions(client: &Client, yes: bool) -> Result<(), ClientError> {
    let sessions: Vec<Session> = client
        .call(method::SESSION_LIST, SessionListParams { task_id: None })
        .await?;
    let tasks: Vec<Task> = client
        .call(
            method::TASK_LIST,
            TaskListParams {
                project_id: None,
                include_archived: true,
            },
        )
        .await?;
    let entries: Vec<_> = sessions
        .into_iter()
        .filter(|s| running(s.status))
        .map(|s| {
            let task_title = tasks
                .iter()
                .find(|t| t.id == s.task_id)
                .map(|t| t.title.clone())
                .unwrap_or_default();
            let entry = MachineSessionRef {
                session_id: s.id,
                task_id: s.task_id,
                task_title,
                kind: s.kind,
            };
            (entry, s.resumable)
        })
        .collect();
    if entries.is_empty() {
        return Ok(());
    }
    let preview = split_preview(entries);
    let mut listing = String::new();
    for (label, list) in [("Will resume", &preview.resume), ("Will end", &preview.end)] {
        if !list.is_empty() {
            listing.push_str(&format!("{label}:\n"));
        }
        for s in list {
            listing.push_str(&format!(
                "  session {}: {} ({})\n",
                s.session_id,
                s.task_title,
                kind_label(&s.kind)
            ));
        }
    }
    if yes {
        print!("{listing}");
        return Ok(());
    }
    if !std::io::stdin().is_terminal() {
        eprint!("{listing}");
        return Err(invalid(
            "sessions are running; re-run with --yes to restart anyway".into(),
        ));
    }
    print!("{listing}Restart now? [y/N] ");
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    if matches!(answer.trim(), "y" | "Y" | "yes") {
        Ok(())
    } else {
        Err(invalid("update cancelled".into()))
    }
}

fn kind_label(kind: &SessionKind) -> String {
    match kind {
        SessionKind::Agent { name } => name.clone(),
        SessionKind::Shell => "shell".into(),
        SessionKind::Command { argv } => argv.join(" "),
    }
}

async fn wait_exit(pid: u32) -> Result<(), ClientError> {
    let started = Instant::now();
    // SAFETY: signal 0 only checks that the process exists.
    while unsafe { libc::kill(pid as libc::pid_t, 0) } == 0 {
        if started.elapsed() > RESTART_WAIT {
            return Err(invalid("the old server did not stop within 30 s".into()));
        }
        tokio::time::sleep(POLL).await;
    }
    Ok(())
}

/// Waits for a daemon running from `key_dir` to answer; `child` is the one this process started, if any.
async fn wait_answering(
    socket: &Path,
    key_dir: &Path,
    mut child: Option<std::process::Child>,
) -> Result<(), ClientError> {
    let started = Instant::now();
    let want = key_dir.join("asterismd").canonicalize()?;
    loop {
        if let Ok(client) = Client::connect_unix(socket).await {
            if let Ok(hello) = client
                .call::<_, HelloResult>(method::HELLO, hello_params())
                .await
            {
                if Path::new(&hello.exe).canonicalize().ok().as_ref() == Some(&want) {
                    return Ok(());
                }
            }
        }
        if let Some(status) = child.as_mut().and_then(|c| c.try_wait().ok().flatten()) {
            return Err(invalid(format!(
                "the server from {} exited with {status}",
                key_dir.display()
            )));
        }
        if started.elapsed() > RESTART_WAIT {
            if let Some(child) = child.as_mut() {
                let _ = child.kill();
                let _ = child.wait();
            }
            return Err(invalid(format!(
                "the server from {} did not answer within 30 s",
                key_dir.display()
            )));
        }
        tokio::time::sleep(POLL).await;
    }
}

/// Points `current` back at `running_key`, starts that server again and drops the failed `new_key`; returns the error to report.
async fn rollback(
    socket: &Path,
    bin: &Path,
    running_key: &str,
    new_key: &str,
    service: bool,
    error: ClientError,
) -> ClientError {
    let old_dir = bin.join(running_key);
    let restored = async {
        point_current(bin, running_key)?;
        // A unit that hit its start limit stays down after the symlink flip unless restarted.
        let child = if service {
            restart_service()?;
            None
        } else {
            Some(spawn_daemon(&old_dir.join("asterismd"))?)
        };
        wait_answering(socket, &old_dir, child).await
    };
    let restored = restored.await;
    // Nothing runs from it any more, and a retry must stage it afresh.
    let _ = std::fs::remove_dir_all(bin.join(new_key));
    // The rollback error carries its own kind; repeating the inner one reads "InvalidParams: InvalidParams: …".
    let error = match error {
        ClientError::Rpc(e) => e.message,
        e => e.to_string(),
    };
    match restored {
        Ok(()) => invalid(format!("{error}; rolled back to {running_key}")),
        Err(e) => invalid(format!(
            "{error}; rolling back to {running_key} failed: {e}"
        )),
    }
}

fn launchd_targets() -> [String; 2] {
    // SAFETY: getuid has no preconditions.
    let uid = unsafe { libc::getuid() };
    [
        format!("gui/{uid}/{SERVICE_LABEL}"),
        format!("user/{uid}/{SERVICE_LABEL}"),
    ]
}

fn succeeds(program: &str, args: &[&str]) -> bool {
    Command::new(program)
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn stdout_of(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program)
        .args(args)
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Whether the user service's main process is `pid`, so the service restarts it after `shutdown`.
fn service_runs(pid: u32) -> bool {
    let pid = pid.to_string();
    if cfg!(target_os = "macos") {
        launchd_targets().iter().any(|target| {
            stdout_of("launchctl", &["print", target]).is_some_and(|out| {
                out.lines()
                    .any(|l| l.trim().strip_prefix("pid = ") == Some(pid.as_str()))
            })
        })
    } else {
        stdout_of(
            "systemctl",
            &[
                "--user",
                "show",
                "--property=MainPID",
                "--value",
                "asterismd",
            ],
        )
        .is_some_and(|out| out.trim() == pid)
    }
}

fn restart_service() -> Result<(), ClientError> {
    let restarted = if cfg!(target_os = "macos") {
        launchd_targets()
            .iter()
            .any(|target| succeeds("launchctl", &["kickstart", "-k", target]))
    } else {
        let _ = succeeds("systemctl", &["--user", "reset-failed", "asterismd"]);
        succeeds("systemctl", &["--user", "restart", "asterismd"])
    };
    if restarted {
        Ok(())
    } else {
        Err(invalid("restarting the service failed".into()))
    }
}

fn remove_other_installs(bin: &Path, key: &str) -> std::io::Result<()> {
    for entry in std::fs::read_dir(bin)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == key || name == "current" {
            continue;
        }
        if entry.file_type()?.is_dir() {
            std::fs::remove_dir_all(entry.path())?;
        } else {
            std::fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{expected_sha256, older};

    #[test]
    fn older_compares_release_numbers() {
        assert!(older("0.9.0", "1.0.0"));
        assert!(older("1.2.9", "1.10.0"));
        assert!(!older("1.0.0", "1.0.0"));
        assert!(!older("1.0.1-rc.1", "1.0.0"));
    }

    #[test]
    fn expected_sha256_reads_sha256sum_lines() {
        let sums = "AA  a.tar.gz\nbb *b.tar.gz\n";
        assert_eq!(expected_sha256(sums, "a.tar.gz").as_deref(), Some("aa"));
        assert_eq!(expected_sha256(sums, "b.tar.gz").as_deref(), Some("bb"));
        assert_eq!(expected_sha256(sums, "c.tar.gz"), None);
    }
}
