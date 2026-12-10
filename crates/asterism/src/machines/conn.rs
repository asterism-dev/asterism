use std::collections::hash_map::RandomState;
use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use asterism_proto::client::{Client, ClientError};
use asterism_proto::rpc::ErrorKind;
use asterism_proto::types::{
    method, ClientKind, Event, HelloParams, HelloResult, Machine, MachineState, RemoteConfig,
    RemoteConfigSetParams, RemoteStatus, Role, Session, SessionListParams, SessionStatus,
};
use asterism_proto::{PROTO_VERSION, PROTO_VERSION_PREVIOUS};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::Child;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::sync::{broadcast, oneshot, Notify};
use tokio::task::{JoinHandle, JoinSet};

use super::install::{self, InstallError, Ssh};
use crate::daemon::Daemon;
use crate::error::Error;
use crate::lock;
use crate::store::NEW_MACHINE_HOME;

const ATTACH: &str = r#"ASTERISM_HOME="$HOME/$1" exec "$HOME/$1/bin/$2/asterism" attach"#;
const INITIAL_BACKOFF: Duration = Duration::from_secs(1);
const STDERR_GRACE: Duration = Duration::from_secs(1);
const AUTH_ERRORS: &[&str] = &[
    "Permission denied",
    "Host key verification failed",
    "REMOTE HOST IDENTIFICATION HAS CHANGED",
];
const SSH_FAILED: i32 = 255;
const INCOMPATIBLE: &str = "incompatible version";

pub(crate) struct Settings {
    pub ssh_bin: PathBuf,
    pub bins: install::MachineBins,
    pub web_dir: Option<PathBuf>,
    pub host_name: String,
    pub health_interval: Duration,
    pub health_timeout: Duration,
    pub backoff_max: Duration,
    pub open_deadline: Duration,
    pub call_timeout: Duration,
    pub service: bool,
    pub idle_grace: Duration,
    pub managed_remote: RemoteConfig,
    pub daemon: Weak<Daemon>,
    pub events: broadcast::Sender<Event>,
    /// Per destination, so `machine.test` never uploads over a running install.
    pub installs: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

#[derive(Debug)]
pub(crate) enum Failure {
    /// Needs the user to act; no automatic retry.
    Blocked(String),
    Offline(String),
}

impl Failure {
    pub fn message(self) -> String {
        match self {
            Failure::Blocked(m) | Failure::Offline(m) => m,
        }
    }
}

fn classify(status: Option<i32>, line: String) -> Failure {
    if status == Some(SSH_FAILED) && AUTH_ERRORS.iter().any(|e| line.contains(e)) {
        Failure::Blocked(line)
    } else {
        Failure::Offline(line)
    }
}

fn install_failure(e: InstallError) -> Failure {
    match e {
        InstallError::Ssh { status, line } => classify(status, line),
        e @ InstallError::Download(_) => Failure::Offline(e.to_string()),
        e => Failure::Blocked(e.to_string()),
    }
}

struct State {
    machine: Machine,
    client: Option<Arc<Client>>,
    closed: bool,
    installed_key: Option<String>,
    /// A restart was requested; the next connect onto the current key removes older installs.
    cleanup_pending: bool,
    /// The caller of a running Update now, answered once the machine is ready again or the update failed.
    update: Option<oneshot::Sender<Result<(), String>>>,
    /// Set for a while after adding or waking, which happens for a task about to be created; recounts wait until it ends.
    grace: bool,
    /// A task was removed during the grace, so the recount at its end may delete the VM.
    deferred_delete: bool,
}

impl State {
    fn finish_update(&mut self, result: Result<(), String>) {
        if let Some(reply) = self.update.take() {
            let _ = reply.send(result);
        }
    }
}

/// What the registry and the connection task share for one machine.
pub(crate) struct Shared {
    pub(super) settings: Arc<Settings>,
    home: String,
    state: Mutex<State>,
    retry: Notify,
    update_requested: Notify,
}

impl Shared {
    pub fn new(settings: Arc<Settings>, machine: Machine, home: String) -> Self {
        Self {
            settings,
            home,
            state: Mutex::new(State {
                machine,
                client: None,
                closed: false,
                installed_key: None,
                cleanup_pending: false,
                update: None,
                grace: false,
                deferred_delete: false,
            }),
            retry: Notify::new(),
            update_requested: Notify::new(),
        }
    }

    pub fn machine(&self) -> Machine {
        lock(&self.state).machine.clone()
    }

    pub fn client(&self) -> Option<Arc<Client>> {
        lock(&self.state).client.clone()
    }

    /// After this no more `machine.changed` events go out, even from a task that is still unwinding.
    pub fn close(&self) {
        let mut state = lock(&self.state);
        state.closed = true;
        state.client = None;
        state.update = None;
    }

    /// Defers lifecycle recounts for `idle_grace`, then recounts once.
    pub fn start_grace(self: &Arc<Self>) {
        lock(&self.state).grace = true;
        let shared = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(shared.settings.idle_grace).await;
            let delete = {
                let mut state = lock(&shared.state);
                if state.closed {
                    return;
                }
                state.grace = false;
                std::mem::take(&mut state.deferred_delete)
            };
            recount_now(&shared.settings, shared.machine().id, delete);
        });
    }

    pub fn retry(&self) {
        let state = lock(&self.state).machine.status.state;
        if matches!(state, MachineState::Offline | MachineState::Blocked) {
            self.retry.notify_one();
        }
    }

    /// Has the supervisor restart the machine daemon on the current build; returns once it is ready on it.
    pub async fn request_update(&self) -> Result<(), Error> {
        let done = {
            let mut state = lock(&self.state);
            let status = &state.machine.status;
            match status.state {
                MachineState::Ready if !status.update_available => return Ok(()),
                MachineState::Ready => {}
                MachineState::Blocked if status.error.as_deref() == Some(INCOMPATIBLE) => {}
                _ => {
                    return Err(Error::new(
                        ErrorKind::InvalidParams,
                        format!("machine {} is not ready", state.machine.name),
                    ))
                }
            }
            if state.update.is_some() {
                return Err(Error::new(
                    ErrorKind::InvalidParams,
                    format!("machine {} is already updating", state.machine.name),
                ));
            }
            let (reply, done) = oneshot::channel();
            state.update = Some(reply);
            done
        };
        self.update_requested.notify_one();
        match done.await {
            Ok(result) => result.map_err(|e| Error::new(ErrorKind::Internal, e)),
            Err(_) => Err(Error::new(
                ErrorKind::Internal,
                "the machine was removed during the update",
            )),
        }
    }

    fn updating(&self) -> bool {
        lock(&self.state).update.is_some()
    }

    fn finish_update(&self, result: Result<(), String>) {
        lock(&self.state).finish_update(result);
    }

    pub fn publish(&self) {
        let state = lock(&self.state);
        if !state.closed {
            let _ = self
                .settings
                .events
                .send(Event::MachineChanged(state.machine.clone()));
        }
    }

    pub fn set_delete_with_tasks(&self, on: bool) -> Machine {
        let mut state = lock(&self.state);
        if let Some(p) = state.machine.provider.as_mut() {
            p.delete_with_tasks = on;
        }
        if !state.closed {
            let _ = self
                .settings
                .events
                .send(Event::MachineChanged(state.machine.clone()));
        }
        state.machine.clone()
    }

    fn update(&self, f: impl FnOnce(&mut State)) {
        let mut state = lock(&self.state);
        if state.closed {
            return;
        }
        let before = state.machine.status.clone();
        f(&mut state);
        if state.machine.status != before {
            let _ = self
                .settings
                .events
                .send(Event::MachineChanged(state.machine.clone()));
        }
    }

    fn set(&self, new: MachineState, error: Option<String>) {
        self.update(|state| {
            state.machine.status.state = new;
            state.machine.status.error = error;
            state.machine.status.protocol = None;
            state.client = None;
        });
    }
}

pub(crate) async fn run(shared: Arc<Shared>) {
    let initial = INITIAL_BACKOFF.min(shared.settings.backoff_max);
    let mut backoff = initial;
    loop {
        let failure = connect(&shared, &mut backoff).await;
        let (Failure::Blocked(reason) | Failure::Offline(reason)) = &failure;
        shared.finish_update(Err(reason.clone()));
        match failure {
            Failure::Blocked(reason) => {
                shared.set(MachineState::Blocked, Some(reason));
                wait_blocked(&shared).await;
                backoff = initial;
            }
            Failure::Offline(reason) => {
                shared.set(MachineState::Offline, Some(reason));
                tokio::select! {
                    _ = tokio::time::sleep(jitter(backoff)) => {}
                    _ = shared.retry.notified() => {}
                }
                backoff = (backoff * 2).min(shared.settings.backoff_max);
            }
        }
    }
}

/// Until a retry, or an Update now that stopped the blocked machine daemon.
async fn wait_blocked(shared: &Shared) {
    loop {
        // Biased, so a retry that arrives together with an update cannot skip stopping the daemon.
        tokio::select! {
            biased;
            _ = shared.update_requested.notified() => {}
            _ = shared.retry.notified() => return,
        }
        if shared.updating() {
            match stop_blocked(shared).await {
                Ok(()) => return,
                Err(failure) => shared.finish_update(Err(failure.message())),
            }
        }
    }
}

/// One call to the machine daemon while there is no ready link; it answers without `hello`.
pub(crate) async fn call_without_hello<P: Serialize, T: DeserializeOwned>(
    shared: &Shared,
    method_name: &str,
    params: P,
) -> Option<T> {
    let settings = &shared.settings;
    let key = lock(&shared.state).installed_key.clone()?;
    let link = Link::spawn(settings, &shared.machine().destination, &shared.home, &key).ok()?;
    let result = tokio::time::timeout(
        settings.health_timeout,
        link.client.call(method_name, params),
    )
    .await;
    result.ok()?.ok()
}

async fn stop_blocked(shared: &Shared) -> Result<(), Failure> {
    let key = install_current(shared).await?;
    // The daemon serves `shutdown` without a successful `hello`, so even an incompatible one stops.
    let link = Link::spawn(
        &shared.settings,
        &shared.machine().destination,
        &shared.home,
        &key,
    )?;
    link.shutdown(&shared.settings).await;
    lock(&shared.state).cleanup_pending = true;
    Ok(())
}

async fn install_current(shared: &Shared) -> Result<String, Failure> {
    install_on(
        &shared.settings,
        &shared.machine().destination,
        &shared.home,
    )
    .await
}

/// Probes and installs the current build; returns its key.
pub(crate) async fn install_on(
    settings: &Settings,
    destination: &str,
    home: &str,
) -> Result<String, Failure> {
    let ssh = Ssh::new(settings.ssh_bin.clone(), destination.to_string());
    let platform = install::probe(&ssh, settings.open_deadline)
        .await
        .map_err(install_failure)?;
    ensure_installed(settings, &ssh, destination, home, &platform)
        .await
        .map(|installed| installed.key)
}

/// Runs until the connection is lost; resets `backoff` once the machine daemon answers.
async fn connect(shared: &Arc<Shared>, backoff: &mut Duration) -> Failure {
    shared.set(MachineState::Connecting, None);
    let settings = &shared.settings;
    let home = shared.home.as_str();
    let destination = shared.machine().destination;
    let ssh = Ssh::new(settings.ssh_bin.clone(), destination.clone());
    let platform = match install::probe(&ssh, settings.open_deadline).await {
        Ok(platform) => platform,
        Err(e) => return install_failure(e),
    };
    shared.update(|state| state.machine.status.platform = Some(platform.to_string()));
    let (mut key, running, mut web_error) =
        match ensure_installed(settings, &ssh, &destination, home, &platform).await {
            Ok(installed) => (installed.key, installed.running, installed.web_error),
            Err(failure) => return failure,
        };
    let mut upgraded = false;
    loop {
        lock(&shared.state).installed_key = Some(key.clone());
        let mut notes: Vec<String> = web_error
            .take()
            .map(|e| format!("uploading the web app failed: {e}"))
            .into_iter()
            .collect();
        // The service starts a new daemon before `attach` can, so it runs under the service right away.
        let service_first = upgraded || !running;
        if service_first {
            install_service(shared, &ssh, &mut notes).await;
        }
        let (link, hello) = match Link::open(settings, &destination, home, &key).await {
            Ok(opened) => opened,
            Err(failure) => return failure,
        };
        if !managed_install(&hello.exe, home) {
            return install_failure(InstallError::Foreign(home.into()));
        }
        if !service_first {
            install_service(shared, &ssh, &mut notes).await;
        }
        if let Err(e) =
            install::write_managed_marker(&ssh, home, &settings.host_name, settings.open_deadline)
                .await
        {
            notes.push(format!("marking the server as managed failed: {e}"));
        }
        let mut update_available = link.protocol != PROTO_VERSION;
        if hello.role == Role::Machine || !runs_from(&hello.exe, &key) {
            let sessions = tokio::time::timeout(
                settings.health_timeout,
                link.client.call::<_, Vec<Session>>(
                    method::SESSION_LIST,
                    SessionListParams { task_id: None },
                ),
            )
            .await;
            match sessions {
                Ok(Ok(sessions))
                    if sessions.iter().all(|s| s.status == SessionStatus::Exited) && !upgraded =>
                {
                    link.shutdown(settings).await;
                    upgraded = true;
                    continue;
                }
                Ok(Ok(_)) => update_available = true,
                Ok(Err(e)) => return link.failure(e).await,
                Err(_) => return Failure::Offline("the machine daemon did not answer".into()),
            }
        }
        let cleanup_pending = lock(&shared.state).cleanup_pending;
        if (upgraded || cleanup_pending) && runs_from(&hello.exe, &key) {
            lock(&shared.state).cleanup_pending = false;
            // Best effort: a leftover install only costs disk space until the next restart.
            let _ = install::remove_other_installs(&ssh, home, &key, settings.open_deadline).await;
        }
        if !update_available {
            if let Err(e) = enable_remote_access(settings, &link.client).await {
                notes.push(format!("enabling remote access failed: {e}"));
            }
        }
        let subscribed = tokio::time::timeout(
            settings.health_timeout,
            link.client.call::<_, Value>(method::SUBSCRIBE, Value::Null),
        )
        .await;
        match subscribed {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => return link.failure(e).await,
            Err(_) => return Failure::Offline("the machine daemon did not answer".into()),
        }
        let Some(events) = link.client.take_events() else {
            return Failure::Offline("the machine's event stream is gone".into());
        };
        *backoff = INITIAL_BACKOFF.min(settings.backoff_max);
        let client = link.client.clone();
        shared.update(|state| {
            state.machine.status.state = MachineState::Ready;
            state.machine.status.error = (!notes.is_empty()).then(|| notes.join("; "));
            state.machine.status.update_available = update_available;
            state.machine.status.agents = hello.agents;
            state.machine.status.server_id = hello.server_id;
            state.machine.status.protocol = Some(link.protocol);
            state.client = Some(client.clone());
            state.finish_update(if update_available {
                Err("the machine daemon still runs an older build".into())
            } else {
                Ok(())
            });
        });
        // Dropped with this connection, which stops the pump.
        let mut pump = JoinSet::new();
        pump.spawn(lifecycle_events(shared.clone(), events));
        // A `task.removed` may have been missed while the link was down; in the grace the recount at its end covers this.
        if !lock(&shared.state).grace {
            recount_now(settings, shared.machine().id, true);
        }
        match link.supervise(shared).await {
            Supervised::Lost(failure) => return failure,
            Supervised::Restarting(installed) => {
                shared.set(MachineState::Connecting, None);
                key = installed;
                upgraded = true;
                lock(&shared.state).cleanup_pending = true;
            }
        }
    }
}

enum Supervised {
    Lost(Failure),
    /// Update now stopped the machine daemon; reconnect onto install `key`.
    Restarting(String),
}

/// Probes, installs and says `hello` once over a throwaway connection; returns the platform.
pub(crate) async fn test(settings: &Settings, destination: &str) -> Result<String, Failure> {
    let ssh = Ssh::new(settings.ssh_bin.clone(), destination.to_string());
    let platform = install::probe(&ssh, settings.open_deadline)
        .await
        .map_err(install_failure)?;
    let installed =
        ensure_installed(settings, &ssh, destination, NEW_MACHINE_HOME, &platform).await?;
    Link::open(settings, destination, NEW_MACHINE_HOME, &installed.key).await?;
    Ok(platform.to_string())
}

/// Opens the managed server to direct clients, unless its remote access was configured there.
async fn enable_remote_access(settings: &Settings, client: &Client) -> Result<(), String> {
    let enable = async {
        let status: RemoteStatus = client.call(method::REMOTE_STATUS, Value::Null).await?;
        if crate::layout::remote_config_untouched(&status.config) {
            let config = settings.managed_remote.clone();
            client
                .call::<_, Value>(method::REMOTE_CONFIG_SET, RemoteConfigSetParams { config })
                .await?;
        }
        Ok::<_, ClientError>(())
    };
    match tokio::time::timeout(settings.health_timeout, enable).await {
        Ok(result) => result.map_err(|e| e.to_string()),
        Err(_) => Err("the machine daemon did not answer".into()),
    }
}

/// Applies the lifecycle rules after the managed server archived or removed a task.
async fn lifecycle_events(shared: Arc<Shared>, mut events: UnboundedReceiver<Event>) {
    while let Some(event) = events.recv().await {
        let delete = match event {
            Event::TaskChanged(task) if task.archived => false,
            Event::TaskRemoved { .. } => true,
            _ => continue,
        };
        {
            let mut state = lock(&shared.state);
            if state.grace {
                state.deferred_delete |= delete;
                continue;
            }
        }
        recount_now(&shared.settings, shared.machine().id, delete);
    }
}

/// Detached: hibernating or deleting replaces the connection task that asked for it.
fn recount_now(settings: &Settings, id: i64, delete: bool) {
    let daemon = settings.daemon.clone();
    tokio::spawn(async move {
        let Some(daemon) = daemon.upgrade() else {
            return;
        };
        if let Err(e) = daemon.machines().recount(id, delete).await {
            eprintln!("asterismd: machine {id}: applying the lifecycle rules failed: {e}");
        }
    });
}

async fn ensure_installed(
    settings: &Settings,
    ssh: &Ssh,
    destination: &str,
    home: &str,
    platform: &install::Platform,
) -> Result<install::RemoteInstall, Failure> {
    let guard = lock(&settings.installs)
        .entry(destination.to_string())
        .or_default()
        .clone();
    let _installing = guard.lock().await;
    let bins = settings.bins.clone();
    let platform = *platform;
    let local = tokio::task::spawn_blocking(move || bins.resolve(platform))
        .await
        .map_err(|e| Failure::Blocked(e.to_string()))?
        .map_err(install_failure)?;
    // A downloaded release brings its own web assets for a daemon that has none.
    let release_web = local.join("web");
    let web_dir = [settings.web_dir.as_deref(), Some(release_web.as_path())]
        .into_iter()
        .flatten()
        .find(|dir| dir.is_dir());
    install::ensure_installed(
        ssh,
        home,
        &settings.host_name,
        &local,
        web_dir,
        settings.open_deadline,
    )
    .await
    .map_err(install_failure)
}

async fn install_service(shared: &Shared, ssh: &Ssh, notes: &mut Vec<String>) {
    let settings = &shared.settings;
    if !settings.service {
        return;
    }
    match install::install_service(ssh, &shared.home, settings.open_deadline).await {
        Ok((kind, note)) => {
            shared.update(|state| state.machine.status.service = kind.name());
            notes.extend(note);
        }
        // The daemon still runs on demand through `attach`.
        Err(e) => notes.push(format!("installing the service failed: {e}")),
    }
}

/// Whether the daemon runs from one of our installs in `home`, of whatever build.
fn managed_install(exe: &str, home: &str) -> bool {
    Path::new(exe)
        .parent()
        .and_then(Path::parent)
        .is_some_and(|bin| bin.ends_with(Path::new(home).join("bin")))
}

fn runs_from(exe: &str, key: &str) -> bool {
    Path::new(exe)
        .parent()
        .is_some_and(|dir| dir.ends_with(Path::new("bin").join(key)))
}

/// One ssh process running `asterism attach` on the machine, with a client over its stdio.
struct Link {
    child: Child,
    client: Arc<Client>,
    stderr: JoinHandle<Option<String>>,
    protocol: u32,
}

impl Link {
    fn spawn(
        settings: &Settings,
        destination: &str,
        home: &str,
        key: &str,
    ) -> Result<Self, Failure> {
        let mut child = Ssh::new(settings.ssh_bin.clone(), destination.to_string())
            .command(ATTACH, &[home, key])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| Failure::Offline(format!("starting ssh: {e}")))?;
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err(Failure::Offline("ssh has no stdio".into()));
        };
        Ok(Link {
            child,
            client: Arc::new(Client::new(stdout, stdin)),
            stderr: tokio::spawn(last_line(stderr)),
            protocol: PROTO_VERSION,
        })
    }

    async fn open(
        settings: &Settings,
        destination: &str,
        home: &str,
        key: &str,
    ) -> Result<(Self, HelloResult), Failure> {
        let mut link = Self::spawn(settings, destination, home, key)?;
        let opened = tokio::time::timeout(settings.open_deadline, async {
            match hello(&link.client, PROTO_VERSION).await {
                Err(ClientError::Rpc(e)) if e.kind() == ErrorKind::IncompatibleVersion => {
                    link.protocol = PROTO_VERSION_PREVIOUS;
                    hello(&link.client, PROTO_VERSION_PREVIOUS).await
                }
                result => result,
            }
        })
        .await;
        match opened {
            Ok(Ok(hello)) => Ok((link, hello)),
            Ok(Err(ClientError::Rpc(e))) if e.kind() == ErrorKind::IncompatibleVersion => {
                Err(Failure::Blocked(INCOMPATIBLE.into()))
            }
            Ok(Err(e)) => Err(link.failure(e).await),
            Err(_) => Err(Failure::Offline("the machine daemon did not answer".into())),
        }
    }

    async fn supervise(mut self, shared: &Shared) -> Supervised {
        let settings = &shared.settings;
        loop {
            let healthy = tokio::select! {
                _ = self.child.wait() => None,
                _ = shared.update_requested.notified() => Some(None),
                _ = tokio::time::sleep(settings.health_interval) => {
                    Some(Some(tokio::time::timeout(settings.health_timeout, hello(&self.client, self.protocol)).await))
                }
            };
            match healthy {
                Some(None) if shared.updating() => match install_current(shared).await {
                    Ok(key) => {
                        self.shutdown(settings).await;
                        return Supervised::Restarting(key);
                    }
                    // The old daemon keeps running.
                    Err(failure) => shared.finish_update(Err(failure.message())),
                },
                Some(None) | Some(Some(Ok(Ok(_)))) => {}
                Some(Some(Ok(Err(e)))) => return Supervised::Lost(self.failure(e).await),
                Some(Some(Err(_))) => {
                    return Supervised::Lost(Failure::Offline("health check timed out".into()))
                }
                None => return Supervised::Lost(self.failure(ClientError::Closed).await),
            }
        }
    }

    /// Returns once `attach` has exited, which it does when the daemon closes its socket.
    async fn shutdown(mut self, settings: &Settings) {
        let _ = tokio::time::timeout(
            settings.health_timeout,
            self.client.call::<_, Value>(method::SHUTDOWN, Value::Null),
        )
        .await;
        let _ = tokio::time::timeout(settings.open_deadline, self.child.wait()).await;
    }

    /// Prefers ssh's own last stderr line, which says why the connection went away.
    async fn failure(mut self, error: ClientError) -> Failure {
        if let ClientError::Rpc(e) = error {
            return Failure::Offline(e.to_string());
        }
        let status = tokio::time::timeout(STDERR_GRACE, self.child.wait())
            .await
            .ok()
            .and_then(Result::ok)
            .and_then(|status| status.code());
        let line = tokio::time::timeout(STDERR_GRACE, self.stderr)
            .await
            .ok()
            .and_then(Result::ok)
            .flatten();
        classify(status, line.unwrap_or_else(|| error.to_string()))
    }
}

async fn hello(client: &Client, protocol: u32) -> Result<HelloResult, ClientError> {
    client
        .call(
            method::HELLO,
            HelloParams {
                proto_version: protocol,
                client_kind: ClientKind::Cli,
            },
        )
        .await
}

async fn last_line(stderr: impl AsyncRead + Unpin) -> Option<String> {
    let mut lines = BufReader::new(stderr).lines();
    let mut last = None;
    while let Ok(Some(line)) = lines.next_line().await {
        if !line.trim().is_empty() {
            last = Some(line);
        }
    }
    last
}

/// ±20 %, so machines that dropped together do not reconnect in lockstep.
fn jitter(base: Duration) -> Duration {
    let random = RandomState::new().build_hasher().finish();
    base.mul_f64(0.8 + (random % 1000) as f64 / 1000.0 * 0.4)
}

#[cfg(test)]
mod tests {
    use super::{install_failure, Failure, InstallError};

    #[test]
    fn failed_downloads_retry_but_bad_releases_block() {
        let download = install_failure(InstallError::Download("404".into()));
        assert!(matches!(download, Failure::Offline(_)));
        let missing = install_failure(InstallError::MissingBinaries("checksum mismatch".into()));
        assert!(matches!(missing, Failure::Blocked(_)));
    }
}
