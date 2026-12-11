use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use sha2::{Digest, Sha256};

use crate::layout::{self, MANAGED_MARKER};
use crate::lock;
use crate::release;
use crate::store::NEW_MACHINE_HOME;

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

pub fn default_bins_override() -> Option<PathBuf> {
    std::env::var_os("ASTERISM_MACHINE_BINS").map(PathBuf::from)
}

/// Finds the binaries to install on a machine of a given platform.
#[derive(Debug, Clone)]
pub struct MachineBins {
    /// `<dir>/<platform>/`, used for the platforms it has.
    pub override_dir: Option<PathBuf>,
    /// The running daemon's directory, used for machines of its own platform.
    pub own_dir: Option<PathBuf>,
    /// `<home>/cache/machine/v<version>`, filled from the release.
    pub cache: PathBuf,
    pub version: String,
    /// Release page to download from; `None` outside release builds.
    pub download_base: Option<String>,
}

static STAGING_SEQ: AtomicU64 = AtomicU64::new(0);

impl MachineBins {
    pub fn new(override_dir: Option<PathBuf>, home: &Path) -> Self {
        let version = env!("CARGO_PKG_VERSION");
        Self {
            override_dir,
            own_dir: std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(Path::to_path_buf)),
            cache: home.join("cache/machine").join(format!("v{version}")),
            version: version.into(),
            download_base: release::is_release_build().then(release::release_base),
        }
    }

    /// Returns a directory holding `asterismd` and `asterism` (and maybe `web/`); blocks while downloading.
    pub fn resolve(&self, platform: Platform) -> Result<PathBuf, InstallError> {
        let has_binaries = |dir: &Path| BINARIES.iter().all(|name| dir.join(name).is_file());
        let mut tried = Vec::new();
        if let Some(dir) = &self.override_dir {
            let dir = dir.join(platform.to_string());
            if dir.is_dir() {
                return Ok(dir);
            }
            tried.push(dir.display().to_string());
        }
        if let Some(dir) = self
            .own_dir
            .as_ref()
            .filter(|_| Platform::host() == Some(platform))
        {
            if has_binaries(dir) {
                return Ok(dir.clone());
            }
            tried.push(dir.display().to_string());
        }
        let cached = self.cache.join(platform.to_string());
        if cached.join("ok").is_file() {
            return Ok(cached);
        }
        tried.push(cached.display().to_string());
        let Some(base) = &self.download_base else {
            return Err(InstallError::MissingBinaries(format!(
                "no {platform} binaries in {}{}",
                tried.join(", "),
                source_build_hint()
            )));
        };
        self.download(base, platform).map_err(|e| {
            let detail = format!(
                "no {platform} binaries in {}, and downloading release {} failed: {e}",
                tried.join(", "),
                self.version
            );
            if e.kind() == std::io::ErrorKind::InvalidData {
                InstallError::MissingBinaries(detail)
            } else {
                InstallError::Download(detail)
            }
        })
    }

    /// Unpacks under a unique name and renames into place, so concurrent downloads never leave a half-filled cache.
    pub fn download(&self, base: &str, platform: Platform) -> std::io::Result<PathBuf> {
        let dest = self.cache.join(platform.to_string());
        let staging = self.cache.join(format!(
            ".{platform}-{}-{}",
            std::process::id(),
            STAGING_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let staged = (|| {
            let tarball =
                release::download_verified(base, &self.version, &platform.to_string(), &staging)?;
            let unpacked = staging.join("unpacked");
            release::unpack(&tarball, &unpacked)?;
            if let Some(name) = BINARIES.iter().find(|name| !unpacked.join(name).is_file()) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("the release has no {name}"),
                ));
            }
            std::fs::write(unpacked.join("ok"), "")?;
            if dest.exists() && !dest.join("ok").exists() {
                std::fs::remove_dir_all(&dest)?;
            }
            match std::fs::rename(&unpacked, &dest) {
                Err(_) if dest.join("ok").is_file() => Ok(()),
                renamed => renamed,
            }
        })();
        let _ = std::fs::remove_dir_all(&staging);
        staged?;
        self.prune();
        Ok(dest)
    }

    /// Best effort: drops other versions' caches and staging dirs that an earlier daemon left behind.
    fn prune(&self) {
        let own_staging = format!("-{}-", std::process::id());
        let stale = |dir: &Path, keep: &dyn Fn(&str) -> bool| {
            for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                if !keep(&entry.file_name().to_string_lossy()) {
                    let _ = std::fs::remove_dir_all(entry.path());
                }
            }
        };
        if let (Some(versions), Some(current)) = (self.cache.parent(), self.cache.file_name()) {
            stale(versions, &|name| {
                !name.starts_with('v') || name == current.to_string_lossy()
            });
        }
        stale(&self.cache, &|name| {
            !name.starts_with('.') || name.contains(&own_staging)
        });
    }
}

fn source_build_hint() -> &'static str {
    if release::is_release_build() {
        ""
    } else {
        " (a source build needs `make machine-bins`)"
    }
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
pub(crate) fn quote(word: &str) -> String {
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

impl Platform {
    /// The platform this binary was built for.
    pub fn host() -> Option<Platform> {
        match (std::env::consts::OS, std::env::consts::ARCH) {
            ("linux", "x86_64") => Some(Platform::LinuxX86_64),
            ("linux", "aarch64") => Some(Platform::LinuxAarch64),
            ("macos", "aarch64") => Some(Platform::DarwinAarch64),
            ("macos", "x86_64") => Some(Platform::DarwinX86_64),
            _ => None,
        }
    }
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
    /// Fetching the release failed in a way a later attempt may not.
    Download(String),
    Checksum,
    /// The home holds another Asterism's data and none of our installs.
    Foreign(String),
    /// The home holds our layout without the managed marker: a server installed with install.sh.
    Standalone(String),
}

impl fmt::Display for InstallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InstallError::Ssh { line, .. } => write!(f, "ssh failed: {line}"),
            InstallError::Unsupported(uname) => write!(f, "unsupported platform: {uname}"),
            InstallError::MissingBinaries(detail) => {
                write!(f, "missing machine binaries: {detail}")
            }
            InstallError::Download(detail) => write!(f, "machine binaries: {detail}"),
            InstallError::Checksum => f.write_str("uploaded binaries failed the checksum"),
            InstallError::Foreign(home) => {
                write!(f, "another Asterism server already runs in ~/{home}")
            }
            InstallError::Standalone(home) => write!(
                f,
                "a standalone Asterism server runs in ~/{home}; pair with it directly, or uninstall it first"
            ),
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

/// Installs into `home` for the server `manager`; a fresh home is marked as managed before anything else.
pub async fn ensure_installed(
    ssh: &Ssh,
    home: &str,
    manager: &str,
    local: &Path,
    web_dir: Option<&Path>,
    deadline: Duration,
) -> Result<RemoteInstall, InstallError> {
    let hashes = {
        let local = local.to_path_buf();
        tokio::task::spawn_blocking(move || local_hashes(&local))
            .await
            .map_err(|e| InstallError::MissingBinaries(e.to_string()))??
    };
    let key = layout::install_key(&hashes[0], &hashes[1]);

    let check = format!(
        r#"{INSTALL_DIR}; h="$HOME/$1"
if ls -d "$h/bin/current" "$h"/bin/*/ok 2>/dev/null | grep -q .; then
  if [ ! -f "$h/{MANAGED_MARKER}" ] && [ "$1" = {NEW_MACHINE_HOME} ]; then echo standalone; exit 0; fi
elif [ -f "$h/state.db" ]; then echo foreign; exit 0
else mkdir -p "$h" && printf '%s\n' "$3" > "$h/{MANAGED_MARKER}"
fi
[ -S "$h/asterismd.sock" ] && echo running
test -f "$d/ok" && ln -sfn "$2" "$h/bin/current" && echo installed
[ -f "$d/web/mobile.html" ] && echo web
true"#
    );
    let out = run(ssh, &check, &[home, &key, manager], None, Some(deadline)).await?;
    let lines: Vec<&str> = out.lines().map(str::trim).collect();
    if lines.contains(&"foreign") {
        return Err(InstallError::Foreign(home.to_string()));
    }
    if lines.contains(&"standalone") {
        return Err(InstallError::Standalone(home.to_string()));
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

/// Best effort when a machine is removed, so the server left behind counts as standalone.
pub async fn remove_managed_marker(
    ssh: &Ssh,
    home: &str,
    deadline: Duration,
) -> Result<(), InstallError> {
    let script = format!(r#"rm -f "$HOME/$1/{MANAGED_MARKER}""#);
    run(ssh, &script, &[home], None, Some(deadline))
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
    let script = layout::service_install_script(home);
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
        InstallError::MissingBinaries(format!("{}: {e}{}", path.display(), source_build_hint()))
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

pub fn sha256_file(path: &Path) -> std::io::Result<String> {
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
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::path::{Path, PathBuf};

    use super::{quote, sha256_file, InstallError, MachineBins, Platform};

    fn host() -> Platform {
        Platform::host().unwrap()
    }

    fn other_platform() -> Platform {
        match host() {
            Platform::LinuxX86_64 => Platform::LinuxAarch64,
            _ => Platform::LinuxX86_64,
        }
    }

    fn bins(root: &Path) -> MachineBins {
        MachineBins {
            override_dir: Some(root.join("override")),
            own_dir: Some(root.join("own")),
            cache: root.join("cache/v1.2.3"),
            version: "1.2.3".into(),
            download_base: None,
        }
    }

    fn fill(dir: &Path, names: &[&str]) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        for name in names {
            std::fs::write(dir.join(name), name).unwrap();
        }
        dir.to_path_buf()
    }

    #[test]
    fn resolve_prefers_override_then_own_then_cache() {
        let tmp = tempfile::tempdir().unwrap();
        let bins = bins(tmp.path());
        let own = fill(&tmp.path().join("own"), &["asterismd", "asterism"]);
        let other = fill(
            &tmp.path()
                .join("override")
                .join(other_platform().to_string()),
            &[],
        );
        assert_eq!(bins.resolve(other_platform()).unwrap(), other);
        assert_eq!(bins.resolve(host()).unwrap(), own);

        let overridden = fill(&tmp.path().join("override").join(host().to_string()), &[]);
        assert_eq!(bins.resolve(host()).unwrap(), overridden);

        std::fs::remove_dir_all(&overridden).unwrap();
        std::fs::remove_file(own.join("asterism")).unwrap();
        let cached = fill(&bins.cache.join(host().to_string()), &["ok"]);
        assert_eq!(bins.resolve(host()).unwrap(), cached);
    }

    #[test]
    fn resolve_without_binaries_points_at_make_machine_bins() {
        let tmp = tempfile::tempdir().unwrap();
        fill(&tmp.path().join("own"), &["asterismd"]);
        let err = bins(tmp.path()).resolve(host()).unwrap_err();
        assert!(matches!(err, InstallError::MissingBinaries(_)));
        assert!(err.to_string().contains("make machine-bins"), "{err}");
    }

    /// Serves `files` by URL path until the test ends; anything else is a 404.
    fn serve(files: Vec<(String, Vec<u8>)>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/releases", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request = String::new();
                reader.read_line(&mut request).unwrap();
                let path = request.split_whitespace().nth(1).unwrap_or_default();
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap() > 2 {
                    line.clear();
                }
                let (status, body) = files
                    .iter()
                    .find(|(p, _)| p == path)
                    .map_or(("404 Not Found", &[][..]), |(_, b)| ("200 OK", &b[..]));
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(body);
            }
        });
        base
    }

    fn release(platform: Platform, sums_for: impl FnOnce(&str) -> String) -> String {
        release_of(platform, &["asterismd", "asterism", "web"], sums_for)
    }

    fn release_of(
        platform: Platform,
        entries: &[&str],
        sums_for: impl FnOnce(&str) -> String,
    ) -> String {
        let src = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(src.path().join("web")).unwrap();
        fill(src.path(), &["asterismd", "asterism", "web/mobile.html"]);
        let name = format!("asterism-server-{platform}.tar.gz");
        let tarball = src.path().join(&name);
        let status = std::process::Command::new("tar")
            .arg("-czf")
            .arg(&tarball)
            .arg("-C")
            .arg(src.path())
            .args(entries)
            .status()
            .unwrap();
        assert!(status.success());
        let sums = format!("{}  {name}\n", sums_for(&sha256_file(&tarball).unwrap()));
        serve(vec![
            (
                format!("/releases/download/v1.2.3/{name}"),
                std::fs::read(&tarball).unwrap(),
            ),
            (
                "/releases/download/v1.2.3/SHA256SUMS".into(),
                sums.into_bytes(),
            ),
        ])
    }

    #[test]
    fn resolve_downloads_the_release_into_the_cache() {
        let tmp = tempfile::tempdir().unwrap();
        let platform = other_platform();
        let mut bins = bins(tmp.path());
        let old = fill(&tmp.path().join("cache/v0.0.1/linux-x86_64"), &["ok"]);
        let stale = fill(&bins.cache.join(".linux-x86_64-1-0"), &[]);
        bins.download_base = Some(release(platform, str::to_string));
        let dir = bins.resolve(platform).unwrap();
        assert!(!old.parent().unwrap().exists() && !stale.exists());
        assert_eq!(dir, bins.cache.join(platform.to_string()));
        assert!(dir.join("ok").is_file() && dir.join("asterismd").is_file());
        assert!(dir.join("web/mobile.html").is_file());
        assert_eq!(std::fs::read_dir(&bins.cache).unwrap().count(), 1);

        bins.download_base = None;
        assert_eq!(bins.resolve(platform).unwrap(), dir);
    }

    #[test]
    fn checksum_mismatch_leaves_no_cache() {
        let tmp = tempfile::tempdir().unwrap();
        let platform = other_platform();
        let mut bins = bins(tmp.path());
        bins.download_base = Some(release(platform, |_| "00".repeat(32)));
        let err = bins.resolve(platform).unwrap_err();
        assert!(matches!(err, InstallError::MissingBinaries(_)), "{err}");
        assert!(err.to_string().contains("checksum mismatch"), "{err}");
        assert!(!bins.cache.join(platform.to_string()).exists());
        assert_eq!(std::fs::read_dir(&bins.cache).unwrap().count(), 0);
    }

    #[test]
    fn release_without_a_binary_leaves_no_cache() {
        let tmp = tempfile::tempdir().unwrap();
        let platform = other_platform();
        let mut bins = bins(tmp.path());
        bins.download_base = Some(release_of(platform, &["asterismd", "web"], str::to_string));
        let err = bins.resolve(platform).unwrap_err();
        assert!(matches!(err, InstallError::MissingBinaries(_)), "{err}");
        assert!(err.to_string().ends_with("has no asterism"), "{err}");
        assert_eq!(std::fs::read_dir(&bins.cache).unwrap().count(), 0);
    }

    #[test]
    fn unreachable_or_unpublished_release_is_a_download_error() {
        let tmp = tempfile::tempdir().unwrap();
        let mut bins = bins(tmp.path());
        let closed = TcpListener::bind("127.0.0.1:0").unwrap();
        let unreachable = format!("http://{}/releases", closed.local_addr().unwrap());
        drop(closed);
        for base in [serve(Vec::new()), unreachable] {
            bins.download_base = Some(base);
            let err = bins.resolve(other_platform()).unwrap_err();
            assert!(matches!(err, InstallError::Download(_)), "{err}");
        }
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
