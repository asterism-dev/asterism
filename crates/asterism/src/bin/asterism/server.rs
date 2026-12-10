use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use asterism_core::layout::{self, MANAGED_MARKER};
use asterism_core::machines::install::sha256_file;
use asterism_core::paths::Paths;
use asterism_core::remote::is_routable;
use asterism_proto::client::{Client, ClientError};
use asterism_proto::types::{method, *};
use clap::Subcommand;
use serde_json::Value;

use super::{connect, hello_params, invalid, print, socket_path};

const SERVICE_WAIT: Duration = Duration::from_secs(30);
const LISTENER_WAIT: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(100);
const REMOTE_PORT: u16 = 7420;

#[derive(Subcommand)]
pub enum ServerCmd {
    /// Set up this installed server: service, remote access and a pairing URL.
    Setup {
        /// Name of the device to pair (default: "setup <hostname>").
        #[arg(long)]
        name: Option<String>,
        /// Start the daemon directly instead of installing a user service.
        #[arg(long)]
        no_service: bool,
    },
    /// Print the install key of two binaries.
    #[command(hide = true)]
    Key {
        asterismd: PathBuf,
        asterism: PathBuf,
    },
}

pub async fn run(cmd: ServerCmd, json: bool) -> Result<(), ClientError> {
    match cmd {
        ServerCmd::Key {
            asterismd,
            asterism,
        } => {
            let key = layout::install_key(&sha256_file(&asterismd)?, &sha256_file(&asterism)?);
            println!("{key}");
            Ok(())
        }
        ServerCmd::Setup { name, no_service } => setup(name, no_service, json).await,
    }
}

async fn setup(name: Option<String>, no_service: bool, json: bool) -> Result<(), ClientError> {
    let paths = Paths::from_env();
    let key = installed_key(&paths.home)
        .ok_or_else(|| invalid("run setup from an installed server (~/.asterism/bin/…)".into()))?;
    refuse_managed(&paths.home)?;
    let running_key = match Client::connect_unix(&socket_path()).await {
        Ok(client) => {
            let hello: HelloResult = client.call(method::HELLO, hello_params()).await?;
            Some(daemon_key(&paths.home, &hello.exe)?)
        }
        Err(_) if foreign_home(&paths.home, &key) => {
            return Err(invalid(format!(
                "another Asterism server uses {}; stop it first",
                tilde(&paths.home)
            )))
        }
        Err(_) => None,
    };
    let bin = paths.home.join("bin");
    let ok = bin.join(&key).join("ok");
    if !ok.exists() {
        std::fs::write(&ok, "")?;
    }
    point_current(&bin, &key)?;
    if running_key.is_some_and(|running| running != key) {
        eprintln!("restart pending: run `asterism self-update` to switch the running server");
    }
    if !no_service {
        install_service(&paths)?;
    }

    let client = connect().await?;
    let status: RemoteStatus = client.call(method::REMOTE_STATUS, Value::Null).await?;
    if layout::remote_config_untouched(&status.config) {
        let config = RemoteConfig {
            enabled: true,
            bind: "0.0.0.0".into(),
            port: remote_port(),
            ..RemoteConfig::default()
        };
        client
            .call::<_, Value>(method::REMOTE_CONFIG_SET, RemoteConfigSetParams { config })
            .await?;
    } else if !status.config.enabled {
        println!("remote access is disabled in config.toml; enable [remote] to pair");
        return Ok(());
    }
    let bound = wait_listening(&client).await?;

    let name =
        name.unwrap_or_else(|| format!("setup {}", gethostname::gethostname().to_string_lossy()));
    let pairing: RemotePairing = client
        .call(method::REMOTE_DEVICE_ADD, RemoteDeviceAddParams { name })
        .await?;
    let interfaces: Vec<RemoteInterface> = if bound.ip().is_unspecified() {
        client.call(method::REMOTE_INTERFACES, Value::Null).await?
    } else {
        Vec::new()
    };
    let urls = pairing_urls(bound, &interfaces, pairing.pairing_url).map_err(invalid)?;
    print(json, &urls, || urls.join("\n"));
    Ok(())
}

/// One URL per routable interface for an unspecified bind; otherwise, or without such an interface, the daemon's own URL.
fn pairing_urls(
    bound: SocketAddr,
    interfaces: &[RemoteInterface],
    pairing_url: String,
) -> Result<Vec<String>, String> {
    // A specific bind or Tailscale serve has exactly one reachable URL, which the daemon already built.
    if !bound.ip().is_unspecified() {
        return Ok(vec![pairing_url]);
    }
    let token = pairing_url
        .split_once("#token=")
        .map(|(_, token)| token)
        .filter(|token| !token.is_empty())
        .ok_or("the server returned a pairing URL without a token")?;
    let urls: Vec<String> = interfaces
        .iter()
        .filter_map(|i| i.address.parse::<IpAddr>().ok())
        .filter(|ip| ip.is_ipv4() == bound.is_ipv4() && is_routable(*ip))
        .map(|ip| {
            format!(
                "http://{}/#token={token}",
                SocketAddr::new(ip, bound.port())
            )
        })
        .collect();
    if !urls.is_empty() {
        return Ok(urls);
    }
    let host = pairing_url
        .strip_prefix("http://")
        .and_then(|rest| rest.split_once('/'))
        .and_then(|(host, _)| host.parse::<SocketAddr>().ok());
    if host.is_some_and(|a| a.ip().is_unspecified()) {
        return Err("no network interface to pair over".into());
    }
    Ok(vec![pairing_url])
}

/// The key of the install this CLI runs from, if it is `<home>/bin/<key>/asterism`.
pub(super) fn installed_key(home: &Path) -> Option<String> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    let key_dir = exe.parent()?;
    if exe.file_name()? != "asterism"
        || key_dir.parent()? != home.join("bin").canonicalize().ok()?
    {
        return None;
    }
    key_dir.file_name()?.to_str().map(str::to_string)
}

pub(super) fn refuse_managed(home: &Path) -> Result<(), ClientError> {
    match std::fs::read_to_string(home.join(MANAGED_MARKER)) {
        Ok(manager) => Err(invalid(format!(
            "managed by {}; update it there",
            manager.trim()
        ))),
        Err(_) => Ok(()),
    }
}

/// The install key the daemon at `exe` runs from; refuses a daemon outside `<home>/bin`, e.g. the desktop app's.
pub(super) fn daemon_key(home: &Path, exe: &str) -> Result<String, ClientError> {
    let exe_path = Path::new(exe).canonicalize().ok();
    let key_dir = exe_path.as_deref().and_then(Path::parent);
    let bin = home.join("bin").canonicalize().ok();
    match key_dir.and_then(|dir| Some((dir.parent()?, dir.file_name()?.to_str()?))) {
        Some((parent, key)) if Some(parent) == bin.as_deref() => Ok(key.to_string()),
        _ => Err(invalid(format!(
            "another Asterism server ({exe}) uses {}; stop it first",
            tilde(home)
        ))),
    }
}

/// Another Asterism keeps its data here: a database, and no install but the one setup runs from.
fn foreign_home(home: &Path, key: &str) -> bool {
    let bin = home.join("bin");
    home.join("state.db").exists()
        && std::fs::symlink_metadata(bin.join("current")).is_err()
        && !std::fs::read_dir(&bin)
            .into_iter()
            .flatten()
            .flatten()
            .any(|e| e.file_name() != key && e.path().join("ok").exists())
}

fn tilde(home: &Path) -> String {
    std::env::var_os("HOME")
        .and_then(|user_home| home.strip_prefix(user_home).ok())
        .filter(|rel| !rel.as_os_str().is_empty())
        .map_or_else(
            || home.display().to_string(),
            |rel| format!("~/{}", rel.display()),
        )
}

pub(super) fn point_current(bin: &Path, key: &str) -> std::io::Result<()> {
    let tmp = bin.join("current.tmp");
    let _ = std::fs::remove_file(&tmp);
    std::os::unix::fs::symlink(key, &tmp)?;
    std::fs::rename(tmp, bin.join("current"))
}

fn install_service(paths: &Paths) -> Result<(), ClientError> {
    let home = std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .and_then(|user_home| paths.home.strip_prefix(user_home).ok())
        .and_then(Path::to_str)
        .filter(|h| !h.is_empty())
        .ok_or_else(|| {
            invalid("a service needs the Asterism home under $HOME; pass --no-service".into())
        })?;
    let out = Command::new("sh")
        .arg("-c")
        .arg(layout::service_install_script(home))
        .args(["sh", home])
        .output()?;
    if !out.status.success() {
        return Err(invalid(format!(
            "installing the service failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut lines = stdout.lines().map(str::trim);
    if lines.next() == Some("none") {
        return Err(invalid(
            "no systemd user session or launchd found; pass --no-service".into(),
        ));
    }
    if lines.any(|l| l == "nolinger") {
        eprintln!("note: lingering is off: the server stops when your last session ends");
    }
    let started = Instant::now();
    while !paths.socket().exists() {
        if started.elapsed() > SERVICE_WAIT {
            return Err(invalid("the service did not start within 30 s".into()));
        }
        std::thread::sleep(POLL);
    }
    Ok(())
}

async fn wait_listening(client: &Client) -> Result<SocketAddr, ClientError> {
    let started = Instant::now();
    loop {
        let status: RemoteStatus = client.call(method::REMOTE_STATUS, Value::Null).await?;
        match (status.state, status.address.and_then(|a| a.parse().ok())) {
            (RemoteState::Listening, Some(address)) => return Ok(address),
            (RemoteState::Error, _) => {
                return Err(invalid(format!(
                    "remote access failed: {}",
                    status.error.unwrap_or_default()
                )))
            }
            _ if started.elapsed() > LISTENER_WAIT => {
                return Err(invalid("remote access did not start within 5 s".into()))
            }
            _ => tokio::time::sleep(POLL).await,
        }
    }
}

/// Debug builds take the port from the environment, so tests never bind 7420.
fn remote_port() -> u16 {
    #[cfg(debug_assertions)]
    if let Some(port) = std::env::var("ASTERISM_TEST_REMOTE_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
    {
        return port;
    }
    REMOTE_PORT
}

#[cfg(test)]
mod tests {
    use super::pairing_urls;
    use asterism_proto::types::RemoteInterface;

    fn interface(address: &str, tailscale: bool) -> RemoteInterface {
        RemoteInterface {
            name: "x".into(),
            address: address.into(),
            tailscale,
        }
    }

    #[test]
    fn pairing_urls_list_routable_interfaces_of_the_bound_family() {
        let interfaces = [
            interface("100.64.0.1", true),
            interface("127.0.0.1", false),
            interface("fe80::1", false),
            interface("192.168.1.2", false),
            interface("0.0.0.0", false),
        ];
        let urls = pairing_urls(
            "0.0.0.0:7420".parse().unwrap(),
            &interfaces,
            "http://100.64.0.1:7420/#token=t".into(),
        );
        assert_eq!(
            urls.unwrap(),
            [
                "http://100.64.0.1:7420/#token=t",
                "http://192.168.1.2:7420/#token=t"
            ]
        );
    }

    #[test]
    fn pairing_urls_fall_back_to_the_daemon_url() {
        let loopback = [interface("127.0.0.1", false)];
        let any = "0.0.0.0:7420".parse().unwrap();
        assert_eq!(
            pairing_urls(
                "127.0.0.1:7420".parse().unwrap(),
                &[],
                "http://127.0.0.1:7420/#token=t".into()
            )
            .unwrap(),
            ["http://127.0.0.1:7420/#token=t"]
        );
        assert_eq!(
            pairing_urls(any, &loopback, "http://0.0.0.0:7420/#token=t".into()).unwrap_err(),
            "no network interface to pair over"
        );
        assert!(pairing_urls(any, &loopback, "http://0.0.0.0:7420/".into()).is_err());
    }
}
