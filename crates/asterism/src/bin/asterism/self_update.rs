use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use asterism_core::layout::{self, MANAGED_MARKER, SERVICE_LABEL};
use asterism_core::machines::install::sha256_file;
use asterism_core::machines::{running, split_preview};
use asterism_core::paths::Paths;
use asterism_proto::client::{Client, ClientError};
use asterism_proto::types::{method, *};

use super::server::{installed_key, point_current};
use super::{hello_params, invalid, spawn_daemon};

const DEFAULT_RELEASE_URL: &str = "https://github.com/asterism-dev/asterism/releases";
const RESTART_WAIT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(100);

pub async fn run(yes: bool, version: Option<String>) -> Result<(), ClientError> {
    let paths = Paths::from_env();
    let running_key = installed_key(&paths.home).ok_or_else(|| {
        invalid("this server isn't a standalone install; use the desktop app's updater".into())
    })?;
    if let Ok(manager) = std::fs::read_to_string(paths.home.join(MANAGED_MARKER)) {
        return Err(invalid(format!(
            "managed by {}; update it there",
            manager.trim()
        )));
    }
    let platform = platform().ok_or_else(|| invalid("no release for this platform".into()))?;

    let base = std::env::var("ASTERISM_RELEASE_URL")
        .unwrap_or_else(|_| DEFAULT_RELEASE_URL.into())
        .trim_end_matches('/')
        .to_string();
    let version = match version {
        Some(v) => v.trim_start_matches('v').to_string(),
        None => latest_version(&base)?,
    };
    if version == running_version() {
        println!("already up to date ({version})");
        return Ok(());
    }

    let bin = paths.home.join("bin");
    let tarball = download_verified(&base, &version, platform, &paths.home.join("tmp"))?;
    let staged = stage(&bin, &tarball);
    let _ = std::fs::remove_file(&tarball);
    let key = staged?;
    if key == running_key {
        println!("already up to date ({version})");
        return Ok(());
    }

    let daemon = match Client::connect_unix(&paths.socket()).await {
        Ok(client) => {
            let hello: HelloResult = client.call(method::HELLO, hello_params()).await?;
            Some((client, hello.pid))
        }
        Err(_) => None,
    };
    if let Some((client, _)) = &daemon {
        confirm_sessions(client, yes).await?;
    }

    point_current(&bin, &key)?;
    if let Some((client, pid)) = daemon {
        let _ = client
            .call::<_, serde_json::Value>(method::SHUTDOWN, ())
            .await;
        restart(&paths, &bin.join(&key), pid).await?;
    }
    remove_other_installs(&bin, &key)?;
    println!("updated to {version}");
    Ok(())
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
    std::fs::create_dir_all(&staging)?;
    let status = Command::new("tar")
        .arg("-xzf")
        .arg(tarball)
        .arg("-C")
        .arg(&staging)
        .status()?;
    if !status.success() {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(invalid(format!(
            "unpacking the release failed: tar {status}"
        )));
    }
    let key = layout::install_key(
        &sha256_file(&staging.join("asterismd"))?,
        &sha256_file(&staging.join("asterism"))?,
    );
    let key_dir = bin.join(&key);
    if key_dir.join("ok").exists() {
        std::fs::remove_dir_all(&staging)?;
        return Ok(key);
    }
    let _ = std::fs::remove_dir_all(&key_dir);
    std::fs::rename(&staging, &key_dir)?;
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
    if yes || entries.is_empty() {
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

/// Waits for the old daemon to exit and a new one to answer from `key_dir`; starts it unless a service does.
async fn restart(paths: &Paths, key_dir: &Path, old_pid: u32) -> Result<(), ClientError> {
    let started = Instant::now();
    let timed_out = || started.elapsed() > RESTART_WAIT;
    // SAFETY: signal 0 only checks that the process exists.
    while unsafe { libc::kill(old_pid as libc::pid_t, 0) } == 0 {
        if timed_out() {
            return Err(invalid("the old server did not stop within 30 s".into()));
        }
        tokio::time::sleep(POLL).await;
    }
    if !service_installed(&paths.home) {
        spawn_daemon(&key_dir.join("asterismd"))?;
    }
    let want = key_dir.join("asterismd").canonicalize()?;
    loop {
        if let Ok(client) = Client::connect_unix(&paths.socket()).await {
            if let Ok(hello) = client
                .call::<_, HelloResult>(method::HELLO, hello_params())
                .await
            {
                if Path::new(&hello.exe).canonicalize().ok().as_ref() == Some(&want) {
                    return Ok(());
                }
            }
        }
        if timed_out() {
            return Err(invalid(format!(
                "the new server did not start within 30 s; bin/current already points at {}",
                key_dir.display()
            )));
        }
        tokio::time::sleep(POLL).await;
    }
}

/// Whether `server setup` installed a user service for this home, which then restarts the daemon itself.
fn service_installed(home: &Path) -> bool {
    let Some(user_home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return false;
    };
    let Some(rel) = home.strip_prefix(&user_home).ok().and_then(Path::to_str) else {
        return false;
    };
    let read = |path: PathBuf| std::fs::read_to_string(path).unwrap_or_default();
    read(user_home.join(".config/systemd/user/asterismd.service")) == layout::systemd_unit(rel)
        || read(user_home.join(format!("Library/LaunchAgents/{SERVICE_LABEL}.plist"))).trim_end()
            == layout::launchd_plist(rel, &user_home)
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
    use super::expected_sha256;

    #[test]
    fn expected_sha256_reads_sha256sum_lines() {
        let sums = "AA  a.tar.gz\nbb *b.tar.gz\n";
        assert_eq!(expected_sha256(sums, "a.tar.gz").as_deref(), Some("aa"));
        assert_eq!(expected_sha256(sums, "b.tar.gz").as_deref(), Some("bb"));
        assert_eq!(expected_sha256(sums, "c.tar.gz"), None);
    }
}
