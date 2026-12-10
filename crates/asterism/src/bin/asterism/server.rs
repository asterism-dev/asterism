use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use asterism_core::layout;
use asterism_core::machines::install::sha256_file;
use asterism_core::paths::Paths;
use asterism_core::remote::is_routable;
use asterism_proto::client::{Client, ClientError};
use asterism_proto::types::{method, *};
use clap::Subcommand;
use serde_json::Value;

use super::{connect, invalid, print};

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
    let bin = paths.home.join("bin");
    let ok = bin.join(&key).join("ok");
    if !ok.exists() {
        std::fs::write(&ok, "")?;
    }
    point_current(&bin, &key)?;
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
    // A specific bind or Tailscale serve has exactly one reachable URL, which the daemon already built.
    let urls = if bound.ip().is_unspecified() {
        let token = pairing
            .pairing_url
            .split_once("#token=")
            .map(|(_, token)| token)
            .unwrap_or_default();
        let interfaces: Vec<RemoteInterface> =
            client.call(method::REMOTE_INTERFACES, Value::Null).await?;
        interfaces
            .iter()
            .filter_map(|i| i.address.parse::<IpAddr>().ok())
            .filter(|ip| ip.is_ipv4() == bound.is_ipv4() && is_routable(*ip))
            .map(|ip| {
                format!(
                    "http://{}/#token={token}",
                    SocketAddr::new(ip, bound.port())
                )
            })
            .collect()
    } else {
        vec![pairing.pairing_url]
    };
    print(json, &urls, || urls.join("\n"));
    Ok(())
}

/// The key of the install this CLI runs from, if it is `<home>/bin/<key>/asterism`.
fn installed_key(home: &Path) -> Option<String> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    let key_dir = exe.parent()?;
    if exe.file_name()? != "asterism"
        || key_dir.parent()? != home.join("bin").canonicalize().ok()?
    {
        return None;
    }
    key_dir.file_name()?.to_str().map(str::to_string)
}

fn point_current(bin: &Path, key: &str) -> std::io::Result<()> {
    let tmp = bin.join("current.tmp");
    let _ = std::fs::remove_file(&tmp);
    std::os::unix::fs::symlink(key, &tmp)?;
    std::fs::rename(tmp, bin.join("current"))
}

fn install_service(paths: &Paths) -> Result<(), ClientError> {
    let user_home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let home = paths
        .home
        .strip_prefix(&user_home)
        .ok()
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
