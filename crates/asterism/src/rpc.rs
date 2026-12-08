use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use asterism_proto::rpc::{ErrorKind, Request, Response, RpcError};
use asterism_proto::types::{method, *};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::Instant;

use crate::daemon::Daemon;
use crate::error::{Error, Result};
use crate::lock;
use crate::machines;
use crate::plugins::process::HostFn;
use crate::remote;

const MAX_OUTPUT_FRAME: usize = 64 * 1024;
// Bounded so a client that stops reading backs up into the broadcast channels, which drop on lag.
pub(crate) const OUT_QUEUE: usize = 256;
// Lets the shutdown response reach the client before the server stops.
const SHUTDOWN_GRACE: Duration = Duration::from_millis(50);
const ACCEPT_BACKOFF: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Peer {
    Local,
    Remote { device_id: i64 },
    Machine { machine_id: i64 },
}

const REMOTE_DENIED: &[&str] = &[
    method::SHUTDOWN,
    method::SESSION_HOOK,
    method::SESSION_OPEN_URL,
    method::PROJECT_ENSURE,
];

/// A leaked device token must not be able to stop the daemon, rotate itself or reach other hosts.
fn remote_denied(method_name: &str, params: &Value) -> bool {
    REMOTE_DENIED.contains(&method_name)
        // Positional params could carry `provider_machine` too, so only null or an object without it pass.
        || (method_name == method::TASK_CREATE
            && params.as_object().map_or(!params.is_null(), |o| {
                o.get("provider_machine").is_some_and(|p| !p.is_null())
            }))
        || method_name.starts_with("remote.")
        || method_name.starts_with("machine.")
        || method_name.starts_with("machine_provider.")
}

/// One client connection; background forwarders are keyed so re-attaching replaces them.
struct Conn {
    out: mpsc::Sender<String>,
    forwarders: Mutex<HashMap<String, JoinHandle<()>>>,
    peer: Peer,
    /// Set once the hub registers this connection as a machine daemon's uplink.
    uplink: OnceLock<Arc<Uplink>>,
}

/// The hub's connection on a machine daemon; the machine's calls to the hub go out over it.
pub(crate) struct Uplink {
    out: mpsc::Sender<String>,
    next_id: AtomicU64,
    /// `None` once the connection is gone, so no call can start waiting on it afterwards.
    pending: Mutex<Option<HashMap<u64, oneshot::Sender<Response>>>>,
    last_line: Mutex<Instant>,
    timeout: Duration,
}

impl Uplink {
    fn resolve(&self, line: &str) {
        let Ok(response) = serde_json::from_str::<Response>(line) else {
            return;
        };
        if let Some(tx) = lock(&self.pending)
            .as_mut()
            .and_then(|pending| pending.remove(&response.id))
        {
            let _ = tx.send(response);
        }
    }

    /// A half-open link never reaches EOF, so silence past this instant counts as the hub being gone.
    fn deadline(&self) -> Instant {
        *lock(&self.last_line) + self.timeout
    }

    fn forget(&self, id: u64) {
        if let Some(pending) = lock(&self.pending).as_mut() {
            pending.remove(&id);
        }
    }

    /// Drops every waiting call's sender, which fails it with `MachineOffline`.
    pub(crate) fn close(&self) {
        lock(&self.pending).take();
    }
}

fn hub_offline() -> Error {
    Error::new(ErrorKind::MachineOffline, "the hub is not connected")
}

/// Sends one call up to the hub and waits for its answer for as long as the uplink lives and keeps talking.
async fn forward(daemon: &Daemon, method_name: &str, params: Value) -> Result<Value> {
    let uplink = daemon.uplink().ok_or_else(hub_offline)?;
    if uplink.deadline() <= Instant::now() {
        return Err(hub_offline());
    }
    let id = uplink.next_id.fetch_add(1, Ordering::Relaxed);
    let (tx, mut rx) = oneshot::channel();
    lock(&uplink.pending)
        .as_mut()
        .ok_or_else(hub_offline)?
        .insert(id, tx);
    let line = serde_json::to_string(&Request::new(id, method_name, params))
        .map_err(|e| Error::new(ErrorKind::Internal, e.to_string()))?;
    uplink.out.send(line).await.map_err(|_| hub_offline())?;
    let response = loop {
        tokio::select! {
            response = &mut rx => break response.map_err(|_| hub_offline())?,
            () = tokio::time::sleep_until(uplink.deadline()) => {
                if uplink.deadline() <= Instant::now() {
                    uplink.forget(id);
                    return Err(hub_offline());
                }
            }
        }
    };
    match response.error {
        Some(e) => Err(Error::new(e.kind(), e.message)),
        None => Ok(response.result.unwrap_or(Value::Null)),
    }
}

/// On a machine, hub-owned calls from local clients go to the hub; the uplink's own calls never do, or they would loop.
fn forwards(daemon: &Daemon, conn: &Conn, method_name: &str) -> bool {
    daemon.role() == Role::Machine
        && conn.uplink.get().is_none()
        && method_name != method::HELLO
        && machines::peer::machine_allowed(method_name)
}

const HUB_PROJECT_METHODS: &[&str] = &[
    method::PROJECT_ADD,
    method::PROJECT_REMOVE,
    method::PROJECT_UPDATE,
    method::PROJECT_SET_DEFAULT_MACHINE,
    method::PROJECT_WORKTREES,
];

/// A CLI on a machine works with hub project ids, which mean nothing to these machine-local methods.
fn refuses_project_call(daemon: &Daemon, conn: &Conn, method_name: &str) -> bool {
    daemon.role() == Role::Machine
        && conn.uplink.get().is_none()
        && HUB_PROJECT_METHODS.contains(&method_name)
}

impl Conn {
    // Awaiting (not try_send) so a briefly full queue delays a response instead of losing it.
    async fn send(&self, response: &Response) {
        if let Ok(line) = serde_json::to_string(response) {
            let _ = self.out.send(line).await;
        }
    }

    fn replace_forwarder(&self, key: String, handle: JoinHandle<()>) {
        if let Some(old) = lock(&self.forwarders).insert(key, handle) {
            old.abort();
        }
    }

    fn stop_forwarder(&self, key: &str) {
        if let Some(handle) = lock(&self.forwarders).remove(key) {
            handle.abort();
        }
    }

    fn stop_all(&self) {
        for (_, handle) in lock(&self.forwarders).drain() {
            handle.abort();
        }
    }
}

pub async fn serve(daemon: Arc<Daemon>, listener: UnixListener) {
    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                tokio::spawn(handle_conn(daemon.clone(), stream));
            }
            Err(e) => {
                eprintln!("asterismd: accept failed: {e}");
                // Persistent errors such as EMFILE would otherwise spin a core.
                tokio::time::sleep(ACCEPT_BACKOFF).await;
            }
        }
    }
}

async fn handle_conn(daemon: Arc<Daemon>, stream: UnixStream) {
    let (reader, mut writer) = stream.into_split();
    let (out, mut out_rx) = mpsc::channel::<String>(OUT_QUEUE);
    tokio::spawn(async move {
        while let Some(mut line) = out_rx.recv().await {
            line.push('\n');
            if writer.write_all(line.as_bytes()).await.is_err() {
                break;
            }
        }
    });
    let (lines_tx, lines_rx) = mpsc::channel::<String>(OUT_QUEUE);
    tokio::spawn(async move {
        let mut lines = BufReader::new(reader).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if lines_tx.send(line).await.is_err() {
                break;
            }
        }
    });
    run_conn(daemon, Peer::Local, lines_rx, out).await;
}

pub async fn run_conn(
    daemon: Arc<Daemon>,
    peer: Peer,
    mut incoming: mpsc::Receiver<String>,
    out: mpsc::Sender<String>,
) {
    let conn = Arc::new(Conn {
        out,
        forwarders: Mutex::new(HashMap::new()),
        peer,
        uplink: OnceLock::new(),
    });
    // Dropping the set on disconnect aborts in-flight requests such as an unbounded `wait`.
    let mut requests = JoinSet::new();
    while let Some(line) = incoming.recv().await {
        while requests.try_join_next().is_some() {}
        requests.spawn(handle_line(daemon.clone(), conn.clone(), line));
    }
    requests.shutdown().await;
    conn.stop_all();
    if let Some(uplink) = conn.uplink.get() {
        uplink.close();
    }
}

async fn handle_line(daemon: Arc<Daemon>, conn: Arc<Conn>, line: String) {
    if let Some(uplink) = conn.uplink.get() {
        *lock(&uplink.last_line) = Instant::now();
        // Lines without a method are the hub's answers to calls this machine forwarded.
        if serde_json::from_str::<Value>(&line).is_ok_and(|v| v.get("method").is_none()) {
            uplink.resolve(&line);
            return;
        }
    }
    let request = match serde_json::from_str::<Request>(&line) {
        Ok(request) => request,
        Err(e) => {
            conn.send(&Response::err(
                0,
                RpcError::new(ErrorKind::ParseError, e.to_string()),
            ))
            .await;
            return;
        }
    };
    let id = request.id;
    if let Peer::Machine { machine_id } = conn.peer {
        let response =
            match machines::peer::dispatch(&daemon, machine_id, &request.method, request.params)
                .await
            {
                Ok(result) => Response::ok(id, result),
                Err(e) => Response::err(id, e.into()),
            };
        conn.send(&response).await;
        return;
    }
    if matches!(conn.peer, Peer::Remote { .. }) && remote_denied(&request.method, &request.params) {
        let message = format!("{} is not available remotely", request.method);
        conn.send(&Response::err(
            id,
            RpcError::new(ErrorKind::Forbidden, message),
        ))
        .await;
        return;
    }
    if request.method == method::SESSION_ATTACH {
        attach(&daemon, &conn, id, request.params).await;
        return;
    }
    let result = if forwards(&daemon, &conn, &request.method) {
        forward(&daemon, &request.method, request.params).await
    } else if refuses_project_call(&daemon, &conn, &request.method) {
        Err(Error::new(
            ErrorKind::InvalidParams,
            "project commands are not available inside a remote session",
        ))
    } else {
        dispatch(&daemon, &conn, request).await
    };
    let response = match result {
        Ok(result) => Response::ok(id, result),
        Err(e) => Response::err(id, e.into()),
    };
    conn.send(&response).await;
}

/// The snapshot response is queued before the forwarder starts, so output never overtakes it.
async fn attach(daemon: &Arc<Daemon>, conn: &Conn, id: u64, raw: Value) {
    let result = async {
        let p = params::<SessionIdParams>(raw)?;
        // Each attach subscribes on its own, so one connection's detach never ends another's stream.
        let (result, rx) = match daemon.remote_session(p.session_id)? {
            Some((machine, remote)) => {
                let (result, rx) = daemon.machines().attach_output(machine, remote).await?;
                (result, Output::Remote(rx))
            }
            None => {
                let (snapshot, rx) = daemon.attach(p.session_id).await?;
                let result = SessionAttachResult {
                    snapshot: BASE64.encode(&snapshot.screen),
                    rows: snapshot.rows,
                    cols: snapshot.cols,
                };
                (result, Output::Local(rx))
            }
        };
        Ok::<_, Error>((p.session_id, to_value(result)?, rx))
    }
    .await;
    match result {
        Ok((session_id, value, rx)) => {
            conn.send(&Response::ok(id, value)).await;
            let forwarder = tokio::spawn(forward_output(session_id, rx, conn.out.clone()));
            conn.replace_forwarder(format!("attach:{session_id}"), forwarder);
        }
        Err(e) => conn.send(&Response::err(id, e.into())).await,
    }
}

async fn blocking(f: impl FnOnce() -> Result<Value> + Send + 'static) -> Result<Value> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| Error::new(ErrorKind::Internal, e.to_string()))?
}

async fn dispatch(daemon: &Arc<Daemon>, conn: &Conn, request: Request) -> Result<Value> {
    let raw = request.params;
    match request.method.as_str() {
        method::SHUTDOWN => {
            let daemon = daemon.clone();
            tokio::spawn(async move {
                tokio::time::sleep(SHUTDOWN_GRACE).await;
                daemon.request_shutdown();
            });
            Ok(Value::Null)
        }
        method::SUBSCRIBE => {
            let forwarder = tokio::spawn(forward_events(daemon.subscribe(), conn.out.clone()));
            conn.replace_forwarder("subscribe".into(), forwarder);
            Ok(Value::Null)
        }
        method::SESSION_DETACH => {
            conn.stop_forwarder(&format!(
                "attach:{}",
                params::<SessionIdParams>(raw)?.session_id
            ));
            Ok(Value::Null)
        }
        method::REMOTE_STATUS => to_value(remote::status(daemon)?),
        method::REMOTE_CONFIG_SET => {
            remote::set_config(daemon, &params::<RemoteConfigSetParams>(raw)?.config)?;
            Ok(Value::Null)
        }
        method::REMOTE_INTERFACES => to_value(remote::interfaces()?),
        method::REMOTE_DEVICE_ADD => to_value(remote::add_device(
            daemon,
            &params::<RemoteDeviceAddParams>(raw)?.name,
        )?),
        method::REMOTE_DEVICE_LIST => to_value(remote::list_devices(daemon)?),
        method::REMOTE_DEVICE_ROTATE => to_value(remote::rotate_device(
            daemon,
            params::<RemoteDeviceIdParams>(raw)?.device_id,
        )?),
        method::REMOTE_DEVICE_REMOVE => {
            remote::remove_device(daemon, params::<RemoteDeviceIdParams>(raw)?.device_id)?;
            Ok(Value::Null)
        }
        method::MACHINE_LIST => to_value(daemon.machines().list()?),
        method::MACHINE_ADD => {
            let p: MachineAddParams = params(raw)?;
            to_value(daemon.machines().add(&p.name, &p.destination)?)
        }
        method::MACHINE_REMOVE => {
            daemon
                .machines()
                .remove(params::<MachineIdParams>(raw)?.machine_id)
                .await?;
            Ok(Value::Null)
        }
        method::MACHINE_FORGET => to_value(
            daemon
                .machines()
                .forget(params::<MachineIdParams>(raw)?.machine_id)
                .await?,
        ),
        method::MACHINE_SET_DELETE_WITH_TASKS => {
            let p: MachineSetDeleteWithTasksParams = params(raw)?;
            to_value(
                daemon
                    .machines()
                    .set_delete_with_tasks(p.machine_id, p.delete_with_tasks)?,
            )
        }
        method::MACHINE_TASKS => to_value(
            daemon
                .machines()
                .tasks(params::<MachineIdParams>(raw)?.machine_id)?,
        ),
        method::MACHINE_RETRY => {
            daemon
                .machines()
                .retry(params::<MachineIdParams>(raw)?.machine_id)
                .await?;
            Ok(Value::Null)
        }
        method::UPLINK_REGISTER => {
            if daemon.role() != Role::Machine || conn.peer != Peer::Local {
                return Err(Error::new(
                    ErrorKind::Forbidden,
                    "only the hub can register as a machine daemon's uplink",
                ));
            }
            let uplink = conn.uplink.get_or_init(|| {
                Arc::new(Uplink {
                    out: conn.out.clone(),
                    next_id: AtomicU64::new(1),
                    pending: Mutex::new(Some(HashMap::new())),
                    last_line: Mutex::new(Instant::now()),
                    timeout: daemon.uplink_timeout(),
                })
            });
            daemon.set_uplink(uplink);
            Ok(Value::Null)
        }
        method::MACHINE_UPDATE_PREVIEW => to_value(
            daemon
                .machines()
                .update_preview(params::<MachineIdParams>(raw)?.machine_id)
                .await?,
        ),
        method::MACHINE_UPDATE => {
            daemon
                .machines()
                .update(params::<MachineIdParams>(raw)?.machine_id)
                .await?;
            Ok(Value::Null)
        }
        method::MACHINE_TEST => to_value(
            daemon
                .machines()
                .test(&params::<MachineTestParams>(raw)?.destination)
                .await?,
        ),
        other => dispatch_method(daemon, other, raw).await,
    }
}

/// Every method that does not need the client connection; plugins reach these through the host API.
pub async fn dispatch_method(daemon: &Arc<Daemon>, method_name: &str, raw: Value) -> Result<Value> {
    match method_name {
        method::HELLO => to_value(daemon.hello(params(raw)?)?),
        method::PROJECT_LIST => to_value(daemon.projects()?),
        method::PROJECT_ADD => {
            let p = params::<ProjectAddParams>(raw)?;
            to_value(daemon.add_project_in(&p.path, p.workspace_id)?)
        }
        method::PROJECT_REMOVE => {
            daemon.remove_project(params::<ProjectIdParams>(raw)?.project_id)?;
            Ok(Value::Null)
        }
        method::STORE_LIST => to_value(daemon.store_list()),
        method::STORE_ADD => to_value(
            daemon
                .store_add(&params::<StoreAddParams>(raw)?.source)
                .await?,
        ),
        method::STORE_REMOVE => {
            let p: StoreRemoveParams = params(raw)?;
            daemon.store_remove(&p.name, p.uninstall_plugins).await?;
            Ok(Value::Null)
        }
        method::STORE_REFRESH => {
            daemon
                .refresh_stores(params::<StoreRefreshParams>(raw)?.name.as_deref())
                .await?;
            Ok(Value::Null)
        }
        method::STORE_SET_AUTO_UPDATE => {
            daemon
                .set_auto_update(params::<AutoUpdateParams>(raw)?.enabled)
                .await?;
            Ok(Value::Null)
        }
        method::PLUGIN_SEARCH => {
            to_value(daemon.plugin_search(&params::<PluginSearchParams>(raw)?)?)
        }
        method::PLUGIN_DETAILS => {
            let p: PluginRefParams = params(raw)?;
            to_value(daemon.plugin_details(&p.store, &p.name).await?)
        }
        method::PLUGIN_INSTALL => {
            let p: PluginInstallParams = params(raw)?;
            to_value(
                daemon
                    .plugin_install(&p.store, &p.name, p.accept_permissions)
                    .await?,
            )
        }
        method::PLUGIN_UPDATE => {
            let p: PluginUpdateParams = params(raw)?;
            to_value(daemon.plugin_update(&p.name, p.accept_permissions).await?)
        }
        method::PLUGIN_ROLLBACK => to_value(
            daemon
                .plugin_rollback(&params::<PluginNameParams>(raw)?.name)
                .await?,
        ),
        method::PLUGIN_UNINSTALL => {
            daemon
                .plugin_uninstall(&params::<PluginNameParams>(raw)?.name)
                .await?;
            Ok(Value::Null)
        }
        method::PLUGIN_SET_ENABLED => {
            let p: PluginEnableParams = params(raw)?;
            daemon.plugin_set_enabled(&p.name, p.enabled).await?;
            Ok(Value::Null)
        }
        method::PLUGIN_UI_FILE => to_value(daemon.plugin_ui_file(params(raw)?)?),
        method::PLUGIN_LIST => to_value(daemon.plugin_list()?),
        method::PLUGIN_LINK => to_value(
            daemon
                .plugin_link(&params::<PluginPathParams>(raw)?.path)
                .await?,
        ),
        method::PLUGIN_UNLINK => {
            daemon
                .plugin_unlink(&params::<PluginNameParams>(raw)?.name)
                .await?;
            Ok(Value::Null)
        }
        method::PLUGIN_RELOAD => {
            daemon
                .reload_plugins(params::<PluginReloadParams>(raw)?.name.as_deref())
                .await?;
            Ok(Value::Null)
        }
        method::PLUGIN_SETTINGS => {
            to_value(daemon.plugin_settings(&params::<PluginNameParams>(raw)?.name)?)
        }
        method::PLUGIN_SET_SETTINGS => {
            let p: PluginSetSettingsParams = params(raw)?;
            daemon.set_plugin_settings(&p.name, &p.values).await?;
            Ok(Value::Null)
        }
        method::NODE_CONFIG_GET => {
            let daemon = daemon.clone();
            blocking(move || to_value(daemon.node_config()?)).await
        }
        method::NODE_CONFIG_SET => {
            let daemon = daemon.clone();
            blocking(move || {
                daemon.set_node_config(&params::<NodeConfigSetParams>(raw)?.config)?;
                Ok(Value::Null)
            })
            .await
        }
        method::NODE_STATS => {
            let daemon = daemon.clone();
            let params = params::<NodeStatsParams>(raw)?;
            blocking(move || to_value(daemon.stats(params))).await
        }
        method::PROJECT_WORKTREES => {
            let daemon = daemon.clone();
            let id = params::<ProjectIdParams>(raw)?.project_id;
            blocking(move || to_value(daemon.project_worktrees(id)?)).await
        }
        method::PROJECT_WORKTREE_SIZES => {
            let daemon = daemon.clone();
            let id = params::<ProjectIdParams>(raw)?.project_id;
            blocking(move || to_value(daemon.project_worktree_sizes(id)?)).await
        }
        method::PROJECT_WORKTREE_REMOVE => {
            let daemon = daemon.clone();
            let p: ProjectWorktreeParams = params(raw)?;
            blocking(move || {
                daemon.remove_worktree(p.project_id, &p.path)?;
                Ok(Value::Null)
            })
            .await
        }
        method::PROJECT_WORKTREE_PRUNE => {
            let daemon = daemon.clone();
            let id = params::<ProjectIdParams>(raw)?.project_id;
            blocking(move || {
                daemon.prune_worktrees(id)?;
                Ok(Value::Null)
            })
            .await
        }
        method::PROJECT_BRANCHES => {
            let daemon = daemon.clone();
            let id = params::<ProjectIdParams>(raw)?.project_id;
            blocking(move || to_value(daemon.project_branches(id)?)).await
        }
        method::PROJECT_UPDATE => to_value(daemon.update_project(params(raw)?)?),
        method::PROJECT_SET_DEFAULT_MACHINE => {
            to_value(daemon.set_project_default_machine(params(raw)?)?)
        }
        method::PROJECT_MOVE => to_value(daemon.move_project(params(raw)?)?),
        method::WORKSPACE_LIST => to_value(daemon.workspaces()?),
        method::WORKSPACE_CREATE => to_value(daemon.create_workspace(params(raw)?)?),
        method::WORKSPACE_UPDATE => to_value(daemon.update_workspace(params(raw)?)?),
        method::WORKSPACE_DELETE => to_value(daemon.delete_workspace(params(raw)?)?),
        method::FORGE_LIST => to_value(daemon.forges()),
        method::FORGE_STATUS => to_value(
            daemon
                .forge_status(&params::<ForgeParams>(raw)?.forge)
                .await?,
        ),
        method::FORGE_REPOS => {
            let p: ForgeOwnerParams = params(raw)?;
            to_value(daemon.forge_repos(&p.forge, &p.owner).await?)
        }
        method::TASK_SOURCE_LIST => to_value(
            daemon
                .task_sources(params::<TaskSourceListParams>(raw)?.project_id)
                .await?,
        ),
        method::TASK_SOURCE_SEARCH => to_value(daemon.task_source_search(&params(raw)?).await?),
        method::TASK_SOURCE_GET => to_value(daemon.task_source_get(&params(raw)?).await?),
        method::MACHINE_PROVIDER_LIST => to_value(daemon.machine_providers().await?),
        method::PR_LIST => to_value(daemon.pr_list(params::<PrListParams>(raw)?.project_id)),
        method::PR_REFRESH => to_value(
            daemon
                .refresh_prs(params::<ProjectIdParams>(raw)?.project_id)
                .await?,
        ),
        method::PR_SEARCH => to_value(daemon.search_pull_requests(&params(raw)?).await?),
        method::PROJECT_CLONE => {
            let p = params::<ProjectCloneParams>(raw)?;
            to_value(
                daemon
                    .clone_project(
                        &p.source,
                        p.forge.as_deref(),
                        p.workspace_id,
                        p.activity_token,
                    )
                    .await?,
            )
        }
        method::PROJECT_ENSURE => to_value(
            daemon
                .ensure_project(&params::<ProjectEnsureParams>(raw)?.url)
                .await?,
        ),
        method::PROJECT_INITIALIZE => to_value(
            daemon
                .initialize_project(params::<ProjectIdParams>(raw)?.project_id)
                .await?,
        ),
        method::PROJECT_CLONE_COPY => to_value(daemon.clone_copy(params(raw)?).await?),
        method::PROJECT_CREATE => to_value(
            daemon
                .create_project(&params::<ProjectCreateParams>(raw)?)
                .await?,
        ),
        method::AGENT_LIST => to_value(daemon.agent_infos()),
        method::AGENT_CONFIG_GET => {
            let daemon = daemon.clone();
            blocking(move || to_value(daemon.agent_config(&params::<AgentParams>(raw)?.agent)?))
                .await
        }
        method::AGENT_CONFIG_GET_RAW => {
            let daemon = daemon.clone();
            blocking(move || to_value(daemon.agent_config_raw(&params::<AgentParams>(raw)?.agent)?))
                .await
        }
        method::AGENT_CONFIG_SET => {
            let daemon = daemon.clone();
            blocking(move || {
                let p: AgentConfigSetParams = params(raw)?;
                daemon.set_agent_config(&p.agent, &p.config)?;
                Ok(Value::Null)
            })
            .await
        }
        method::AGENT_PRESETS => to_value(crate::integrations::presets::agent_presets()),
        method::CUSTOM_AGENT_SET => {
            let daemon = daemon.clone();
            blocking(move || {
                let p: CustomAgentSetParams = params(raw)?;
                daemon.set_custom_agent(&p.id, &p.agent)?;
                Ok(Value::Null)
            })
            .await
        }
        method::CUSTOM_AGENT_REMOVE => {
            let daemon = daemon.clone();
            blocking(move || {
                daemon.remove_custom_agent(&params::<CustomAgentRemoveParams>(raw)?.id)?;
                Ok(Value::Null)
            })
            .await
        }
        method::SESSION_REMOVE => {
            daemon
                .remove_session(params::<SessionIdParams>(raw)?.session_id)
                .await?;
            Ok(Value::Null)
        }
        method::NOTIFICATION_LIST => to_value(daemon.notifications()?),
        method::NOTIFICATION_READ => {
            daemon.read_notification(params::<NotificationIdParams>(raw)?.id)?;
            Ok(Value::Null)
        }
        method::NOTIFICATION_READ_ALL => {
            daemon.read_all_notifications()?;
            Ok(Value::Null)
        }
        method::TASK_LIST => to_value(daemon.tasks(params(raw)?)?),
        method::TASK_CREATE => to_value(daemon.create_task(params(raw)?).await?),
        method::TASK_ARCHIVE => to_value(
            daemon
                .archive_task(params::<TaskArchiveParams>(raw)?.task_id)
                .await?,
        ),
        method::TASK_RESTORE => to_value(
            daemon
                .restore_task(params::<TaskIdParams>(raw)?.task_id)
                .await?,
        ),
        method::TASK_DELETE_CHECK => to_value(
            daemon
                .delete_check(params::<TaskIdParams>(raw)?.task_id)
                .await?,
        ),
        method::TASK_DELETE => {
            let p: TaskDeleteParams = params(raw)?;
            to_value(daemon.delete_task(p.task_id, p.delete_branch).await?)
        }
        method::TASK_DELETE_MANY => {
            let p: TaskDeleteManyParams = params(raw)?;
            to_value(daemon.delete_tasks(&p.task_ids, p.delete_branch)?)
        }
        method::TASK_DIFF => to_value(daemon.diff(params::<TaskIdParams>(raw)?.task_id).await?),
        method::ACTIVITY_LIST => to_value(daemon.activities()),
        method::REVIEW_GET => to_value(daemon.review_get(&params(raw)?).await?),
        method::REVIEW_SET_VIEWED => {
            daemon.review_set_viewed(&params(raw)?).await?;
            Ok(Value::Null)
        }
        method::REVIEW_COMMENT => {
            daemon.review_comment(&params(raw)?).await?;
            Ok(Value::Null)
        }
        method::REVIEW_REPLY => {
            daemon.review_reply(&params(raw)?).await?;
            Ok(Value::Null)
        }
        method::REVIEW_RESOLVE => {
            daemon.review_resolve(&params(raw)?).await?;
            Ok(Value::Null)
        }
        method::REVIEW_SUBMIT => {
            daemon.review_submit(&params(raw)?).await?;
            Ok(Value::Null)
        }
        method::REVIEW_PUBLISH => {
            daemon.review_publish(&params(raw)?).await?;
            Ok(Value::Null)
        }
        method::REVIEW_PROMPT => to_value(daemon.review_prompt(&params(raw)?).await?),
        method::REVIEW_ADD_COMMENT => {
            daemon.review_add_comment(&params(raw)?).await?;
            Ok(Value::Null)
        }
        method::REVIEW_CHECK_LOG => to_value(daemon.review_check_log(&params(raw)?).await?),
        method::REVIEW_CHECK_RERUN => {
            daemon.review_check_rerun(&params(raw)?).await?;
            Ok(Value::Null)
        }
        method::REVIEW_COMMITS => to_value(daemon.review_commits(&params(raw)?).await?),
        method::REVIEW_COMMIT_DIFF => to_value(daemon.review_commit_diff(&params(raw)?).await?),
        method::REVIEW_FILE_CONTENTS => to_value(daemon.review_file_contents(&params(raw)?).await?),
        method::TASK_FILE => to_value(daemon.file(params(raw)?).await?),
        method::TASK_LIST_DIR => to_value(daemon.list_dir(params(raw)?).await?),
        method::TASK_DIFF_STAT => to_value(
            daemon
                .diff_stat(params::<TaskIdParams>(raw)?.task_id)
                .await?,
        ),
        method::SESSION_LIST => {
            to_value(daemon.sessions(params::<SessionListParams>(raw)?.task_id)?)
        }
        method::SESSION_SUBAGENTS => to_value(
            daemon
                .subagents(params::<SessionSubagentsParams>(raw)?.session_id)
                .await?,
        ),
        method::SESSION_START => to_value(daemon.start_session(params(raw)?).await?),
        method::SESSION_KILL => {
            daemon
                .kill_session(params::<SessionIdParams>(raw)?.session_id)
                .await?;
            Ok(Value::Null)
        }
        method::SESSION_SEND => {
            daemon.send(params(raw)?).await?;
            Ok(Value::Null)
        }
        method::SESSION_RESIZE => {
            daemon.resize(params(raw)?).await?;
            Ok(Value::Null)
        }
        method::SESSION_READ => to_value(daemon.read(params(raw)?).await?),
        method::SESSION_WAIT => to_value(SessionWaitResult {
            status: daemon.wait(params(raw)?).await?,
        }),
        method::SESSION_HOOK => {
            daemon.hook(params(raw)?)?;
            Ok(Value::Null)
        }
        method::SESSION_OPEN_URL => {
            daemon.open_url(params(raw)?)?;
            Ok(Value::Null)
        }
        other => Err(Error::new(
            ErrorKind::MethodNotFound,
            format!("unknown method {other}"),
        )),
    }
}

const HOST_DENIED: &[&str] = &[
    method::SHUTDOWN,
    method::SUBSCRIBE,
    method::SESSION_ATTACH,
    method::SESSION_DETACH,
];

pub fn host_fn(daemon: Weak<Daemon>) -> HostFn {
    Arc::new(move |_plugin: String, method_name: String, params: Value| {
        let daemon = daemon.clone();
        Box::pin(async move {
            if method_name.starts_with("plugin.")
                || method_name.starts_with("store.")
                || method_name.starts_with("task_source.")
                || method_name.starts_with("pr.")
                || HOST_DENIED.contains(&method_name.as_str())
            {
                return Err(RpcError::new(
                    ErrorKind::MethodNotFound,
                    format!("{method_name} is not available to plugins"),
                ));
            }
            let Some(daemon) = daemon.upgrade() else {
                return Err(RpcError::new(
                    ErrorKind::Internal,
                    "the daemon is shutting down",
                ));
            };
            dispatch_method(&daemon, &method_name, params)
                .await
                .map_err(Into::into)
        })
    })
}

async fn forward_events(mut rx: broadcast::Receiver<Event>, out: mpsc::Sender<String>) {
    loop {
        match rx.recv().await {
            Ok(event) => {
                if let Ok(line) = serde_json::to_string(&event.to_notification()) {
                    if out.send(line).await.is_err() {
                        break;
                    }
                }
            }
            // ponytail: lagged events are dropped; add a resync event if clients ever fall 1024 events behind.
            Err(RecvError::Lagged(_)) => continue,
            Err(RecvError::Closed) => break,
        }
    }
}

/// A session's output: the local PTY, or this attach's own subscriber on the session's machine.
enum Output {
    Local(broadcast::Receiver<Vec<u8>>),
    Remote(mpsc::Receiver<Vec<u8>>),
}

impl Output {
    async fn recv(&mut self) -> Option<Vec<u8>> {
        match self {
            Output::Local(rx) => loop {
                match rx.recv().await {
                    Ok(chunk) => return Some(chunk),
                    // ponytail: lagging drops bytes and garbles the client screen until it re-attaches.
                    Err(RecvError::Lagged(_)) => continue,
                    Err(RecvError::Closed) => return None,
                }
            },
            Output::Remote(rx) => rx.recv().await,
        }
    }

    fn try_recv(&mut self) -> Option<Vec<u8>> {
        match self {
            Output::Local(rx) => rx.try_recv().ok(),
            Output::Remote(rx) => rx.try_recv().ok(),
        }
    }
}

async fn forward_output(session_id: i64, mut rx: Output, out: mpsc::Sender<String>) {
    while let Some(mut frame) = rx.recv().await {
        while frame.len() < MAX_OUTPUT_FRAME {
            match rx.try_recv() {
                Some(more) => frame.extend_from_slice(&more),
                None => break,
            }
        }
        let event = Event::SessionOutput {
            session_id,
            data: BASE64.encode(&frame),
        };
        let Ok(line) = serde_json::to_string(&event.to_notification()) else {
            continue;
        };
        if out.send(line).await.is_err() {
            break;
        }
    }
}

fn params<T: DeserializeOwned>(value: Value) -> Result<T> {
    let value = if value.is_null() {
        Value::Object(Default::default())
    } else {
        value
    };
    serde_json::from_value(value).map_err(|e| Error::new(ErrorKind::InvalidParams, e.to_string()))
}

fn to_value<T: Serialize>(value: T) -> Result<Value> {
    serde_json::to_value(value).map_err(|e| Error::new(ErrorKind::Internal, e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_peers_cannot_stop_the_daemon_or_manage_remote_access() {
        for name in [
            method::SHUTDOWN,
            method::SESSION_HOOK,
            method::SESSION_OPEN_URL,
            method::REMOTE_STATUS,
            method::REMOTE_DEVICE_ADD,
            method::REMOTE_CONFIG_SET,
            method::MACHINE_ADD,
            method::MACHINE_TEST,
            method::MACHINE_UPDATE,
            method::MACHINE_UPDATE_PREVIEW,
            method::MACHINE_PROVIDER_LIST,
        ] {
            assert!(remote_denied(name, &Value::Null), "{name}");
        }
        for name in [
            method::HELLO,
            method::SUBSCRIBE,
            method::SESSION_SEND,
            method::TASK_CREATE,
        ] {
            assert!(!remote_denied(name, &Value::Null), "{name}");
        }
        let provider_task = serde_json::json!({"provider_machine": {"provider": "p"}});
        assert!(remote_denied(method::TASK_CREATE, &provider_task));
        assert!(remote_denied(
            method::TASK_CREATE,
            &serde_json::json!([1, "t"])
        ));
        assert!(!remote_denied(
            method::TASK_CREATE,
            &serde_json::json!({"title": "t"})
        ));
    }
}
