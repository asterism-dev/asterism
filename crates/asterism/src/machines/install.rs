use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use sha2::{Digest, Sha256};

use crate::layout::{self, MANAGED_MARKER, SERVICE_LABEL};
use crate::lock;

const SSH_OPTIONS: &[&str] = &[
    "-T",
    "-o",
    "BatchMode=yes",
    "-o",
    "ConnectTimeout=10",
    "-o",
    "ServerAliveInterval=15",
    "-o",
    "ServerAliveCountMax=2",
];
const BINARIES: [&str; 2] = ["asterismd", "asterism"];
const INSTALL_DIR: &str = r#"d="$HOME/$1/bin/$2""#;

pub fn default_ssh_bin() -> PathBuf {
    std::env::var_os("ASTERISM_SSH").map_or_else(|| "ssh".into(), PathBuf::from)
}

/// Pins the key of a machine that was just created; strict checking applies everywhere else.
pub async fn trust_host_key(
    ssh_bin: &Path,
    destination: &str,
    deadline: Duration,
) -> Result<(), InstallError> {
    const ATTEMPT_CAP: Duration = Duration::from_secs(15);
    const RETRY_PAUSE: Duration = Duration::from_secs(2);
    let started = tokio::time::Instant::now();
    loop {
        let mut cmd = tokio::process::Command::new(ssh_bin);
        cmd.args(["-T", "-o", "BatchMode=yes"])
            .args(["-o", "StrictHostKeyChecking=accept-new"])
            .args(["-o", "ConnectTimeout=10"])
            .args(["--", destination, "true"])
            .stdin(Stdio::null())
            .kill_on_drop(true);
        let remaining = deadline.saturating_sub(started.elapsed());
        // ConnectTimeout does not bound a sshd that stalls after accepting the connection.
        let err = match tokio::time::timeout(remaining.min(ATTEMPT_CAP), cmd.output()).await {
            Ok(Ok(out)) if out.status.success() => return Ok(()),
            Ok(Ok(out)) => InstallError::Ssh {
                status: out.status.code(),
                line: String::from_utf8_lossy(&out.stderr)
                    .lines()
                    .rev()
                    .find(|l| !l.trim().is_empty())
                    .map_or_else(|| format!("ssh exited with {}", out.status), str::to_string),
            },
            Ok(Err(e)) => InstallError::Ssh {
                status: None,
                line: e.to_string(),
            },
            Err(_) => InstallError::Ssh {
                status: None,
                line: "the machine did not answer".into(),
            },
        };
        if started.elapsed() + RETRY_PAUSE >= deadline {
            return Err(err);
        }
        tokio::time::sleep(RETRY_PAUSE).await;
    }
}

pub fn default_keygen_bin() -> PathBuf {
    std::env::var_os("ASTERISM_SSH_KEYGEN").map_or_else(|| "ssh-keygen".into(), PathBuf::from)
}

pub async fn ssh_hostname(ssh_bin: &Path, destination: &str) -> Option<String> {
    let out = tokio::process::Command::new(ssh_bin)
        .args(["-G", "--", destination])
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .ok()?;
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .find_map(|l| l.strip_prefix("hostname ").map(|h| h.trim().to_string()))
}

/// Best effort: drops the machine's key from known_hosts when it is deleted.
pub async fn forget_host_key(ssh_bin: &Path, keygen_bin: &Path, destination: &str) {
    let host = ssh_hostname(ssh_bin, destination).await.unwrap_or_else(|| {
        destination
            .rsplit_once('@')
            .map_or(destination, |(_, host)| host)
            .to_string()
    });
    let _ = tokio::process::Command::new(keygen_bin)
        .args(["-R", &host])
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await;
}

/// Inside `asterism.app` the per-platform machine binaries sit in `Contents/Resources/machine`.
pub fn default_bins_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("ASTERISM_MACHINE_BINS") {
        return Some(dir.into());
    }
    bins_dir_for(&std::env::current_exe().ok()?)
}

fn bins_dir_for(exe: &Path) -> Option<PathBuf> {
    let dir = exe.parent()?.parent()?.join("Resources").join("machine");
    dir.is_dir().then_some(dir)
}

pub struct Ssh {
    bin: PathBuf,
    destination: String,
}

impl Ssh {
    pub fn new(bin: PathBuf, destination: String) -> Self {
        Self { bin, destination }
    }

    /// Runs `script` under `sh -c` on the machine with `args` as `$1…`, whatever the login shell is.
    pub fn command(&self, script: &str, args: &[&str]) -> tokio::process::Command {
        let mut remote = format!("sh -c {} sh", quote(script));
        for arg in args {
            remote.push(' ');
            remote.push_str(&quote(arg));
        }
        let mut cmd = tokio::process::Command::new(&self.bin);
        cmd.args(SSH_OPTIONS)
            .arg(&self.destination)
            .arg(remote)
            .kill_on_drop(true);
        cmd
    }
}

/// Single-quotes `word` for sh, bash, zsh and fish alike; fish treats `\` inside quotes as an escape, so it stays outside.
fn quote(word: &str) -> String {
    let mut out = String::from("'");
    for c in word.chars() {
        match c {
            '\'' => out.push_str(r"'\''"),
            '\\' => out.push_str(r"'\\'"),
            c => out.push(c),
        }
    }
    out.push('\'');
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    LinuxX86_64,
    LinuxAarch64,
    DarwinAarch64,
    DarwinX86_64,
}

impl fmt::Display for Platform {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Platform::LinuxX86_64 => "linux-x86_64",
            Platform::LinuxAarch64 => "linux-aarch64",
            Platform::DarwinAarch64 => "darwin-aarch64",
            Platform::DarwinX86_64 => "darwin-x86_64",
        })
    }
}

#[derive(Debug)]
pub enum InstallError {
    /// `status` is the ssh exit code; 255 means ssh itself failed, not the remote command.
    Ssh {
        status: Option<i32>,
        line: String,
    },
    Unsupported(String),
    MissingBinaries(String),
    Checksum,
    /// The home holds another Asterism's data and none of our installs.
    Foreign(String),
}

impl fmt::Display for InstallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InstallError::Ssh { line, .. } => write!(f, "ssh failed: {line}"),
            InstallError::Unsupported(uname) => write!(f, "unsupported platform: {uname}"),
            InstallError::MissingBinaries(path) => write!(f, "missing machine binaries: {path}"),
            InstallError::Checksum => f.write_str("uploaded binaries failed the checksum"),
            InstallError::Foreign(home) => {
                write!(f, "another Asterism server already runs in ~/{home}")
            }
        }
    }
}

impl std::error::Error for InstallError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteInstall {
    pub key: String,
    /// A daemon socket existed in the home before installing.
    pub running: bool,
    /// Web assets are optional, so their failure is reported instead of failing the install.
    pub web_error: Option<String>,
}

pub async fn probe(ssh: &Ssh, deadline: Duration) -> Result<Platform, InstallError> {
    let uname = run(ssh, "uname -sm", &[], None, Some(deadline)).await?;
    let uname = uname.trim();
    let mut words = uname.split_whitespace();
    let os = words.next().unwrap_or_default();
    let arch = match words.next().unwrap_or_default() {
        "arm64" => "aarch64",
        arch => arch,
    };
    match (os, arch) {
        ("Linux", "x86_64") => Ok(Platform::LinuxX86_64),
        ("Linux", "aarch64") => Ok(Platform::LinuxAarch64),
        ("Darwin", "aarch64") => Ok(Platform::DarwinAarch64),
        ("Darwin", "x86_64") => Ok(Platform::DarwinX86_64),
        _ => Err(InstallError::Unsupported(uname.to_string())),
    }
}

pub async fn ensure_installed(
    ssh: &Ssh,
    home: &str,
    platform: &Platform,
    bins_dir: &Path,
    web_dir: Option<&Path>,
    deadline: Duration,
) -> Result<RemoteInstall, InstallError> {
    let local = bins_dir.join(platform.to_string());
    let hashes = {
        let local = local.clone();
        tokio::task::spawn_blocking(move || local_hashes(&local))
            .await
            .map_err(|e| InstallError::MissingBinaries(e.to_string()))??
    };
    let key = layout::install_key(&hashes[0], &hashes[1]);

    let check = format!(
        r#"{INSTALL_DIR}; h="$HOME/$1"
if [ -f "$h/state.db" ] && ! ls -d "$h/bin/current" "$h"/bin/*/ok 2>/dev/null | grep -q .; then echo foreign; exit 0; fi
[ -S "$h/asterismd.sock" ] && echo running
test -f "$d/ok" && ln -sfn "$2" "$h/bin/current" && echo installed
[ -f "$d/web/mobile.html" ] && echo web
true"#
    );
    let out = run(ssh, &check, &[home, &key], None, Some(deadline)).await?;
    let lines: Vec<&str> = out.lines().map(str::trim).collect();
    if lines.contains(&"foreign") {
        return Err(InstallError::Foreign(home.to_string()));
    }
    let running = lines.contains(&"running");
    if lines.contains(&"installed") {
        let web_error = match web_dir {
            Some(web_dir) if !lines.contains(&"web") => {
                upload_web(ssh, home, &key, web_dir).await.err()
            }
            _ => None,
        };
        return Ok(RemoteInstall {
            key,
            running,
            web_error,
        });
    }

    let upload = format!(
        r#"{INSTALL_DIR}; mkdir -p "$d" && cat > "$d/$3.part" && chmod 755 "$d/$3.part" && mv "$d/$3.part" "$d/$3""#
    );
    for name in BINARIES {
        let file = std::fs::File::open(local.join(name))
            .map_err(|e| InstallError::MissingBinaries(e.to_string()))?;
        // A large upload over a slow link legitimately takes long.
        run(ssh, &upload, &[home, &key, name], Some(file.into()), None).await?;
    }
    let web_error = match web_dir {
        Some(web_dir) => upload_web(ssh, home, &key, web_dir).await.err(),
        None => None,
    };

    let files = BINARIES.map(|name| format!(r#""$d/{name}""#)).join(" ");
    let verify = format!(
        r#"{INSTALL_DIR}; if command -v sha256sum >/dev/null 2>&1; then sha256sum {files}; else shasum -a 256 {files}; fi"#
    );
    let sums = run(ssh, &verify, &[home, &key], None, Some(deadline)).await?;
    let remote: Vec<&str> = sums
        .lines()
        .filter_map(|l| l.split_whitespace().next())
        .collect();
    if remote != hashes {
        run(
            ssh,
            &format!(r#"{INSTALL_DIR}; rm -rf "$d""#),
            &[home, &key],
            None,
            Some(deadline),
        )
        .await?;
        return Err(InstallError::Checksum);
    }
    // Written only after verification, so an interrupted upload never counts as installed.
    run(
        ssh,
        &format!(r#"{INSTALL_DIR}; touch "$d/ok" && ln -sfn "$2" "$HOME/$1/bin/current""#),
        &[home, &key],
        None,
        Some(deadline),
    )
    .await?;
    Ok(RemoteInstall {
        key,
        running,
        web_error,
    })
}

async fn upload_web(ssh: &Ssh, home: &str, key: &str, web_dir: &Path) -> Result<(), String> {
    let mut tar = std::process::Command::new("tar")
        .arg("-C")
        .arg(web_dir)
        .args(["-cf", "-", "."])
        .env("COPYFILE_DISABLE", "1")
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| format!("tar: {e}"))?;
    let stream = tar.stdout.take().ok_or("tar: no output")?;
    let script = format!(r#"{INSTALL_DIR}; mkdir -p "$d/web" && tar -xf - -C "$d/web""#);
    let sent = run(ssh, &script, &[home, key], Some(stream.into()), None).await;
    let status = tar.wait().map_err(|e| format!("tar: {e}"))?;
    sent.map_err(|e| e.to_string())?;
    if !status.success() {
        return Err(format!("tar exited with {status}"));
    }
    Ok(())
}

/// Records which server manages `home`, so standalone tooling does not mistake it for its own.
pub async fn write_managed_marker(
    ssh: &Ssh,
    home: &str,
    hostname: &str,
    deadline: Duration,
) -> Result<(), InstallError> {
    let script = format!(
        r#"f="$HOME/$1/{MANAGED_MARKER}"; [ "$(cat "$f" 2>/dev/null)" = "$2" ] || printf '%s\n' "$2" > "$f""#
    );
    run(ssh, &script, &[home, hostname], None, Some(deadline))
        .await
        .map(drop)
}

/// Removes every install under `bin/` except `key`; only safe once no daemon or session runs from them.
pub async fn remove_other_installs(
    ssh: &Ssh,
    home: &str,
    key: &str,
    deadline: Duration,
) -> Result<(), InstallError> {
    let script = r#"cd "$HOME/$1/bin" && for d in *; do [ "$d" = "$2" ] || [ "$d" = current ] || rm -rf "./$d"; done"#;
    run(ssh, script, &[home, key], None, Some(deadline))
        .await
        .map(drop)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceKind {
    Systemd,
    Launchd,
    None,
}

impl ServiceKind {
    pub fn name(self) -> Option<String> {
        match self {
            ServiceKind::Systemd => Some("systemd".into()),
            ServiceKind::Launchd => Some("launchd".into()),
            ServiceKind::None => None,
        }
    }
}

/// Runs the server in `home` as a user service so it survives reboots; the note says why it may still stop.
pub async fn install_service(
    ssh: &Ssh,
    home: &str,
    deadline: Duration,
) -> Result<(ServiceKind, Option<String>), InstallError> {
    let unit = layout::systemd_unit(home);
    let plist = layout::launchd_plist(home, Path::new("$HOME"));
    // Started only while no daemon listens (a second one would crash-loop on the lock); waits so `attach` cannot race it.
    let script = format!(
        r#"h="$HOME/$1"
wait_socket() {{ i=0; while [ ! -S "$h/asterismd.sock" ] && [ $i -lt 150 ]; do sleep 0.1; i=$((i+1)); done; }}
if [ "$(uname -s)" = Darwin ]; then
  p="$HOME/Library/LaunchAgents/{SERVICE_LABEL}.plist"
  mkdir -p "$HOME/Library/LaunchAgents"
  cat > "$p" <<EOF
{plist}
EOF
  u=$(id -u)
  if ! launchctl print "gui/$u/{SERVICE_LABEL}" >/dev/null 2>&1 && ! launchctl print "user/$u/{SERVICE_LABEL}" >/dev/null 2>&1 && [ ! -S "$h/asterismd.sock" ]; then
    launchctl bootstrap "gui/$u" "$p" 2>/dev/null || launchctl bootstrap "user/$u" "$p" || exit 1
    wait_socket
  fi
  echo launchd
elif systemctl --user show-environment >/dev/null 2>&1; then
  mkdir -p "$HOME/.config/systemd/user"
  cat > "$HOME/.config/systemd/user/asterismd.service" <<'EOF'
{unit}EOF
  systemctl --user daemon-reload && systemctl --user enable asterismd 2>/dev/null || exit 1
  case "$(systemctl --user is-active asterismd)" in
    active|activating|reloading) wait_socket ;;
    *) [ -S "$h/asterismd.sock" ] || {{ systemctl --user start asterismd || exit 1; wait_socket; }} ;;
  esac
  echo systemd
  [ "$(loginctl show-user "$USER" --property=Linger --value 2>/dev/null)" = yes ] || loginctl enable-linger "$USER" >/dev/null 2>&1 || echo nolinger
else
  echo none
fi"#
    );
    let out = run(ssh, &script, &[home], None, Some(deadline)).await?;
    let mut lines = out.lines().map(str::trim);
    let kind = match lines.next() {
        Some("systemd") => ServiceKind::Systemd,
        Some("launchd") => ServiceKind::Launchd,
        _ => ServiceKind::None,
    };
    let note = lines.any(|l| l == "nolinger").then(|| {
        "lingering is off: the server stops when your last session on the machine ends".to_string()
    });
    Ok((kind, note))
}

/// Hashes are cached per directory and recomputed only when a binary's size or mtime changes, e.g. after a dev rebuild.
fn local_hashes(dir: &Path) -> Result<Vec<String>, InstallError> {
    type Stamps = Vec<(SystemTime, u64)>;
    static CACHE: Mutex<BTreeMap<PathBuf, (Stamps, Vec<String>)>> = Mutex::new(BTreeMap::new());
    let missing = |path: &Path, e: std::io::Error| {
        InstallError::MissingBinaries(format!("{}: {e}", path.display()))
    };
    let mut stamps = Vec::new();
    for name in BINARIES {
        let path = dir.join(name);
        let meta = std::fs::metadata(&path).map_err(|e| missing(&path, e))?;
        stamps.push((meta.modified().map_err(|e| missing(&path, e))?, meta.len()));
    }
    if let Some((cached, hashes)) = lock(&CACHE).get(dir) {
        if *cached == stamps {
            return Ok(hashes.clone());
        }
    }
    let mut hashes = Vec::new();
    for name in BINARIES {
        let path = dir.join(name);
        hashes.push(sha256_file(&path).map_err(|e| missing(&path, e))?);
    }
    lock(&CACHE).insert(dir.to_path_buf(), (stamps, hashes.clone()));
    Ok(hashes)
}

fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut hasher = Sha256::new();
    std::io::copy(&mut std::fs::File::open(path)?, &mut hasher)?;
    Ok(format!("{:x}", hasher.finalize()))
}

async fn run(
    ssh: &Ssh,
    script: &str,
    args: &[&str],
    stdin: Option<Stdio>,
    deadline: Option<Duration>,
) -> Result<String, InstallError> {
    let mut cmd = ssh.command(script, args);
    let output = cmd.stdin(stdin.unwrap_or_else(Stdio::null)).output();
    let output = match deadline {
        Some(deadline) => {
            tokio::time::timeout(deadline, output)
                .await
                .map_err(|_| InstallError::Ssh {
                    status: None,
                    line: "the machine did not answer".into(),
                })?
        }
        None => output.await,
    };
    let out = output.map_err(|e| InstallError::Ssh {
        status: None,
        line: e.to_string(),
    })?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let line = stderr
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .map_or_else(|| format!("ssh exited with {}", out.status), str::to_string);
        return Err(InstallError::Ssh {
            status: out.status.code(),
            line,
        });
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::{bins_dir_for, quote};

    #[test]
    fn default_bins_dir_finds_bundle_layout() {
        let tmp = tempfile::tempdir().unwrap();
        let contents = tmp.path().join("asterism.app/Contents");
        std::fs::create_dir_all(contents.join("MacOS")).unwrap();
        std::fs::create_dir_all(contents.join("Resources/machine/linux-x86_64")).unwrap();
        let exe = contents.join("MacOS/asterismd");
        assert_eq!(bins_dir_for(&exe), Some(contents.join("Resources/machine")));
        assert_eq!(bins_dir_for(&tmp.path().join("bin/asterismd")), None);
    }

    #[test]
    fn quote_survives_quotes_backslashes_and_spaces() {
        let word = r#"it's a \ "path" $HOME"#;
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(format!("printf %s {}", quote(word)))
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), word);
        assert_eq!(quote("a'b\\c"), r"'a'\''b'\\'c'");
    }
}
