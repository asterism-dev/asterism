use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use crate::integrations::protocol::{
    self, BranchPr, CloneParams, CreateRemoteParams, DetectParams, Detected, GetIssueParams,
    LaunchMode, ListReposParams, PrepareParams, PrepareResult, PullRequestsParams,
    ResolveOwnerParams, ResolveOwnerResult, SearchIssuesParams, SearchPullRequestsParams,
    TaskSourceCheck, TaskSourceCheckParams,
};
use asterism_proto::rpc::ErrorKind;
use asterism_proto::types::*;
use asterism_proto::PROTO_VERSION;
use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;
use tokio::sync::{broadcast, watch, Notify};

use crate::agent_settings;
use crate::agents;
use crate::config::{self, Config};
use crate::error::{Error, Result};
use crate::files;
use crate::integration_settings as settings;
use crate::integrations::claude;
use crate::integrations::decl::LaunchKind;
use crate::integrations::{AgentDecl, Integrations};
use crate::machines::install::quote;
use crate::machines::provider::{MachineProvider, ProviderFuture, ProviderList, SettingValues};
use crate::node_settings::LOCAL_OWNER;
use crate::paths::Paths;
use crate::pr_status::{self, ForgeCandidate, InFlight, PrStatus};
use crate::proc_stats::{self, CpuTracker};
use crate::session::{Pty, Snapshot, SpawnSpec, SCROLLBACK_LINES};
use crate::store::{Store, StoredSession};
use crate::{git, hibernate, lock, node_settings, repo_source, status};

mod activity;
mod provision;
mod review;
mod worktree_conflict;

const DEFAULT_ROWS: u16 = 40;
const DEFAULT_COLS: u16 = 120;
const REMOVE_GRACE: Duration = Duration::from_secs(2);
// ponytail: fixed pause so TUIs treat Enter as a submit, not part of the paste; make it per-profile if an agent needs more.
const SUBMIT_DELAY: Duration = Duration::from_millis(100);
const WAKE_READY_TIMEOUT: Duration = Duration::from_secs(30);
const SLUG_MAX: usize = 40;
const ISSUE_NAME_MAX: usize = 80;
const PROMPT_DESCRIPTION_MAX: usize = 32 * 1024;

struct LiveSession {
    pty: Arc<Pty>,
    status: Arc<watch::Sender<SessionStatus>>,
    hooks_active: Arc<AtomicBool>,
    last_output: Arc<Mutex<tokio::time::Instant>>,
    /// Set before a deliberate kill so the exit is recorded as `Hibernated`.
    hibernating: AtomicBool,
    /// Set before a user-requested stop, so that kill is not mistaken for an outside one (e.g. OS shutdown).
    stopping: AtomicBool,
}

/// Overridable external tools; tests inject an isolated git environment.
pub struct DaemonOptions {
    pub git_env: Vec<(String, String)>,
    pub integrations: Option<Integrations>,
    pub integration_call_timeout: Duration,
    /// One configured hibernate minute and the sweep interval; tests shorten it.
    pub hibernate_minute: Duration,
    /// Shown to clients instead of the hostname, e.g. to keep it out of screenshots.
    pub node_name: Option<String>,
    /// Built mobile web app served on the remote listener.
    pub mobile_dir: Option<PathBuf>,
    /// How long a failed remote listener waits before binding again.
    pub remote_retry: Duration,
    /// The Tailscale CLI used for `tailscale serve`; tests inject a fake.
    pub tailscale_bin: Option<PathBuf>,
    pub ssh_bin: PathBuf,
    pub keygen_bin: PathBuf,
    /// `<dir>/<platform>/` takes precedence over the daemon's own binaries and the release download.
    pub machine_bins_dir: Option<PathBuf>,
    pub machine_health_interval: Duration,
    pub machine_health_timeout: Duration,
    pub machine_backoff_max: Duration,
    pub machine_open_deadline: Duration,
    pub machine_call_timeout: Duration,
    pub machine_clone_timeout: Duration,
    /// Installs managed servers as a systemd/launchd service; tests turn it off.
    pub machine_service: bool,
    /// Remote access a managed server gets when its own is unconfigured; tests keep it on loopback.
    pub managed_remote: RemoteConfig,
    /// How long a VM just provisioned or woken may stay idle before the lifecycle rules apply; tests shorten it.
    pub machine_idle_grace: Duration,
}

impl Default for DaemonOptions {
    fn default() -> Self {
        Self {
            git_env: Vec::new(),
            integrations: None,
            integration_call_timeout: Duration::from_secs(20),
            hibernate_minute: Duration::from_secs(60),
            node_name: std::env::var("ASTERISM_NODE_NAME")
                .ok()
                .filter(|name| !name.trim().is_empty()),
            mobile_dir: default_mobile_dir(),
            remote_retry: Duration::from_secs(30),
            tailscale_bin: Some(crate::remote::tailscale::default_bin()),
            ssh_bin: crate::machines::install::default_ssh_bin(),
            keygen_bin: crate::machines::install::default_keygen_bin(),
            machine_bins_dir: crate::machines::install::default_bins_override(),
            machine_health_interval: Duration::from_secs(15),
            machine_health_timeout: Duration::from_secs(5),
            machine_backoff_max: Duration::from_secs(30),
            // Covers a fresh ssh handshake plus `attach` spawning the daemon, which the health deadline does not.
            machine_open_deadline: Duration::from_secs(30),
            machine_call_timeout: Duration::from_secs(30),
            machine_clone_timeout: Duration::from_secs(600),
            machine_service: true,
            machine_idle_grace: Duration::from_secs(10 * 60),
            managed_remote: RemoteConfig {
                enabled: true,
                bind: "0.0.0.0".into(),
                port: 7420,
                ..RemoteConfig::default()
            },
        }
    }
}

fn host_name(node_name: Option<&str>) -> String {
    node_name.map_or_else(
        || gethostname::gethostname().to_string_lossy().into_owned(),
        str::to_string,
    )
}

fn default_mobile_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("ASTERISM_MOBILE_DIR") {
        return Some(dir.into());
    }
    mobile_dir_for(&std::env::current_exe().ok()?)
}

/// A `web` dir next to the daemon (installs, dev builds), else inside `asterism.app` where the daemon sits in `Contents/MacOS` and the mobile app in `Contents/Resources/mobile`.
fn mobile_dir_for(exe: &Path) -> Option<PathBuf> {
    let beside = exe.parent()?.join("web");
    if beside.join("mobile.html").is_file() {
        return Some(beside);
    }
    Some(exe.parent()?.parent()?.join("Resources").join("mobile"))
}

/// Points zsh at asterism's startup files, remembering the user's ZDOTDIR (unset means $HOME) for them.
fn use_zsh_integration(env: &mut Vec<(String, String)>, zdotdir: &Path) {
    let own = zdotdir.display().to_string();
    // A daemon started from an asterism shell inherits our ZDOTDIR; taking it as the user's would make zsh source itself.
    let Some(user) = ["ASTERISM_USER_ZDOTDIR", "ZDOTDIR", "HOME"]
        .iter()
        .find_map(|key| {
            env.iter()
                .find(|(k, v)| k == key && *v != own)
                .map(|(_, v)| v.clone())
        })
    else {
        return;
    };
    env.retain(|(k, _)| k != "ZDOTDIR" && k != "ASTERISM_USER_ZDOTDIR");
    env.push(("ZDOTDIR".into(), zdotdir.display().to_string()));
    env.push(("ASTERISM_USER_ZDOTDIR".into(), user));
}

/// The daemon's directory (bundled sidecars) followed by the inherited PATH.
fn tool_path() -> Result<(PathBuf, String)> {
    let bin_dir = std::env::current_exe()?
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default();
    let inherited = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .unwrap_or_default();
    let path = std::env::join_paths(std::iter::once(bin_dir.clone()).chain(inherited))
        .map_err(|e| Error::new(ErrorKind::Internal, e.to_string()))?;
    Ok((bin_dir, path.to_string_lossy().into_owned()))
}

// `BROWSER` must name one executable: agents exec it with the URL as its only argument.

pub fn default_cli() -> PathBuf {
    tool_path()
        .map(|(dir, _)| dir)
        .unwrap_or_default()
        .join("asterism")
}

const PR_TICK: Duration = Duration::from_secs(15);
const ARCHIVE_SWEEP: Duration = Duration::from_secs(3600);

const NOTIFICATION_RETENTION_SECS: i64 = 7 * 24 * 3600;

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

pub struct Daemon {
    pub(crate) options: DaemonOptions,
    paths: Paths,
    store: Mutex<Store>,
    live: Mutex<HashMap<i64, Arc<LiveSession>>>,
    events: broadcast::Sender<Event>,
    shutdown: Notify,
    cpu: Mutex<CpuTracker>,
    integrations: Integrations,
    pr_status: Mutex<PrStatus>,
    waking: tokio::sync::Mutex<()>,
    ensuring: tokio::sync::Mutex<()>,
    /// Subagents per session, kept after exit until the session is removed.
    subagents: Mutex<HashMap<i64, SessionSubagents>>,
    review_cache: Mutex<review::ReviewCache>,
    activities: Mutex<VecDeque<Activity>>,
    next_activity_id: AtomicI64,
    pub(crate) remote: crate::remote::Hub,
    machines: crate::machines::Machines,
    exe: String,
}

#[derive(Default)]
struct SessionSubagents {
    list: Vec<Subagent>,
    /// alias -> subagent id, for agents that learn a second id after the start.
    aliases: HashMap<String, String>,
}

impl Daemon {
    pub fn new(paths: Paths) -> Result<Arc<Self>> {
        Self::with_options(paths, DaemonOptions::default())
    }

    pub fn with_options(paths: Paths, mut options: DaemonOptions) -> Result<Arc<Self>> {
        paths.ensure_dirs()?;
        // Moved to integrations/claude/ with the Claude integration.
        let _ = std::fs::remove_file(paths.home.join("claude-settings.json"));
        agent_settings::migrate_opencode_plugin(&paths);
        let store = Store::open(&paths.db())?;
        // Before any client can list them: respawned sessions report waiting afresh.
        let tidied = store
            .resolve_all_waiting()
            .and_then(|()| store.prune_notifications(unix_now() - NOTIFICATION_RETENTION_SECS));
        if let Err(e) = tidied {
            eprintln!("asterismd: tidying notifications: {e}");
        }
        let (events, _) = broadcast::channel(1024);
        let integrations = options
            .integrations
            .take()
            .unwrap_or_else(|| Integrations::builtin(default_cli(), &paths));
        let machine_bins = crate::machines::install::MachineBins::new(
            options.machine_bins_dir.clone(),
            &paths.home,
        );
        let daemon = Arc::new_cyclic(move |daemon| {
            let machines = crate::machines::Machines::new(
                daemon.clone(),
                crate::machines::conn::Settings {
                    ssh_bin: options.ssh_bin.clone(),
                    bins: machine_bins,
                    web_dir: options.mobile_dir.clone(),
                    host_name: host_name(options.node_name.as_deref()),
                    health_interval: options.machine_health_interval,
                    health_timeout: options.machine_health_timeout,
                    backoff_max: options.machine_backoff_max,
                    open_deadline: options.machine_open_deadline,
                    call_timeout: options.machine_call_timeout,
                    service: options.machine_service,
                    idle_grace: options.machine_idle_grace,
                    managed_remote: options.managed_remote.clone(),
                    daemon: daemon.clone(),
                    events: events.clone(),
                    installs: Mutex::default(),
                },
            );
            Self {
                options,
                paths,
                store: Mutex::new(store),
                live: Mutex::new(HashMap::new()),
                events,
                shutdown: Notify::new(),
                cpu: Mutex::new(CpuTracker::default()),
                integrations,
                pr_status: Mutex::new(PrStatus::default()),
                waking: tokio::sync::Mutex::new(()),
                ensuring: tokio::sync::Mutex::new(()),
                subagents: Mutex::new(HashMap::new()),
                review_cache: Mutex::new(review::ReviewCache::default()),
                activities: Mutex::new(VecDeque::new()),
                next_activity_id: AtomicI64::new(1),
                exe: running_exe(),
                remote: crate::remote::Hub::new(),
                machines,
            }
        });
        daemon.install_claude_shim();
        Ok(daemon)
    }

    fn shims_dir(&self) -> PathBuf {
        self.paths.home.join("shims")
    }

    fn zsh_dir(&self) -> PathBuf {
        self.shims_dir().join("zsh")
    }

    // ponytail: settings are written once per start, so hook config changes apply after a daemon restart.
    fn install_claude_shim(&self) {
        let dir = self.shims_dir();
        if let Err(e) = claude::shim::install_zsh(&self.zsh_dir()) {
            eprintln!("asterismd: installing the zsh integration: {e}");
        }
        if self.agent_decl("claude").is_none() {
            let _ = std::fs::remove_file(dir.join("claude"));
            return;
        }
        let installed =
            agent_settings::launch_settings(&self.paths, "claude", false).and_then(|s| {
                let settings = claude::launch::merged_settings(&default_cli(), s.hooks.as_ref());
                claude::shim::install(&dir, &settings).map_err(Error::from)
            });
        if let Err(e) = installed {
            eprintln!("asterismd: installing the claude shim: {}", e.message);
        }
    }

    pub fn call_timeout(&self) -> Duration {
        self.options.integration_call_timeout
    }

    /// `timeout: None` lets the call run as long as it needs, e.g. a clone.
    pub async fn integration_call(
        &self,
        name: &str,
        method: &str,
        params: Value,
        timeout: Option<Duration>,
    ) -> Result<Value> {
        let integration = self.integrations.get(name).ok_or_else(|| {
            Error::new(
                ErrorKind::PluginError,
                format!("integration {name} is not available"),
            )
        })?;
        let schema = &integration.spec().settings;
        let missing = settings::missing(&self.paths, name, schema)?;
        if !missing.is_empty() {
            return Err(Error::new(
                ErrorKind::NeedsSetup,
                format!(
                    "{name}: {} is not set, see Settings → Integrations",
                    missing.join(", ")
                ),
            ));
        }
        let call = integration.call(
            method,
            params,
            settings::resolved(&self.paths, name, schema)?,
        );
        let reply = match timeout {
            Some(limit) => tokio::time::timeout(limit, call).await.map_err(|_| {
                Error::new(
                    ErrorKind::Timeout,
                    format!(
                        "integration {name} did not answer within {} s",
                        limit.as_secs_f64()
                    ),
                )
            })?,
            None => call.await,
        };
        reply.map_err(|e| Error::new(e.kind(), e.message))
    }

    pub fn mobile_dir(&self) -> Option<&Path> {
        self.options.mobile_dir.as_deref()
    }

    pub fn remote_retry(&self) -> Duration {
        self.options.remote_retry
    }

    pub fn tailscale_bin(&self) -> Option<&Path> {
        self.options.tailscale_bin.as_deref()
    }

    pub fn paths(&self) -> &Paths {
        &self.paths
    }

    pub fn machines(&self) -> &crate::machines::Machines {
        &self.machines
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }

    pub fn request_shutdown(&self) {
        self.shutdown.notify_one();
    }

    pub async fn shutdown_requested(&self) {
        self.shutdown.notified().await;
    }

    pub(crate) fn store(&self) -> MutexGuard<'_, Store> {
        lock(&self.store)
    }

    pub(crate) fn emit(&self, event: Event) {
        let _ = self.events.send(event);
    }

    pub fn integration_list(&self) -> Result<Vec<IntegrationInfo>> {
        self.integrations
            .all()
            .iter()
            .map(|i| {
                let spec = i.spec();
                let tag = |kind: &str, id: &str| format!("{kind}:{id}");
                let capabilities = spec
                    .agents
                    .iter()
                    .map(|d| tag("agent", &d.id))
                    .chain(spec.forges.iter().map(|d| tag("forge", &d.id)))
                    .chain(spec.task_sources.iter().map(|d| tag("task_source", &d.id)))
                    .chain(
                        spec.machine_providers
                            .iter()
                            .map(|d| tag("machine_provider", &d.id)),
                    )
                    .collect();
                Ok(IntegrationInfo {
                    name: spec.name.clone(),
                    display_name: spec.display_name.clone(),
                    description: spec.description.clone(),
                    capabilities,
                    needs_setup: settings::missing(&self.paths, &spec.name, &spec.settings)?,
                })
            })
            .collect()
    }

    fn integration_schema(&self, name: &str) -> Result<Vec<SettingSpec>> {
        let integration = self.integrations.get(name).ok_or_else(|| {
            Error::new(
                ErrorKind::NotFound,
                format!("integration {name} is not available"),
            )
        })?;
        Ok(integration.spec().settings.clone())
    }

    pub fn integration_settings(&self, name: &str) -> Result<IntegrationSettings> {
        settings::view(&self.paths, name, &self.integration_schema(name)?)
    }

    pub fn set_integration_settings(
        &self,
        name: &str,
        values: &BTreeMap<String, Value>,
    ) -> Result<()> {
        settings::save(&self.paths, name, &self.integration_schema(name)?, values)
    }

    pub fn hello(&self, params: HelloParams) -> Result<HelloResult> {
        let daemon_proto = proto_version();
        if params.proto_version != daemon_proto && params.proto_version != daemon_proto - 1 {
            return Err(Error::new(
                ErrorKind::IncompatibleVersion,
                format!(
                    "daemon speaks protocol {daemon_proto} (or {}), client speaks {}",
                    daemon_proto - 1,
                    params.proto_version
                ),
            ));
        }
        Ok(HelloResult {
            proto_version: params.proto_version,
            server_id: self.store().server_id()?,
            daemon_version: env!("CARGO_PKG_VERSION").into(),
            daemon_build: asterism_proto::BUILD_ID.into(),
            pid: std::process::id(),
            hostname: host_name(self.options.node_name.as_deref()),
            os: std::env::consts::OS.into(),
            agents: self.agent_infos(),
            role: role(),
            exe: self.exe.clone(),
        })
    }

    pub fn add_project(&self, path: &str) -> Result<Project> {
        self.add_project_in(path, None)
    }

    pub fn add_project_in(&self, path: &str, workspace_id: Option<i64>) -> Result<Project> {
        let root = git::toplevel(Path::new(path))?;
        let name = root
            .file_name()
            .map_or_else(|| "project".into(), |n| n.to_string_lossy().into_owned());
        let origin = git::remote_url(&root, "origin");
        let project = {
            let store = self.store();
            let workspace = Self::resolve_workspace_in(&store, workspace_id)?;
            let mut project = store.add_project_in(&name, &root.to_string_lossy(), workspace.id)?;
            if project.origin_url != origin {
                store.set_project_origin(project.id, origin.as_deref())?;
                project.origin_url = origin;
            }
            project
        };
        self.emit(Event::ProjectChanged(project.clone()));
        Ok(project)
    }

    pub async fn backfill_origins(self: &Arc<Self>) {
        let projects = match self.projects() {
            Ok(p) => p,
            Err(e) => return eprintln!("asterismd: origin backfill failed: {e}"),
        };
        // Also refreshes origins changed with `git remote set-url` while the daemon was down.
        let found = tokio::task::spawn_blocking(move || {
            projects
                .into_iter()
                .filter_map(|p| {
                    let origin = git::remote_url(Path::new(&p.path), "origin")?;
                    (p.origin_url.as_deref() != Some(origin.as_str())).then_some((p.id, origin))
                })
                .collect::<Vec<_>>()
        })
        .await
        .unwrap_or_default();
        let store = self.store();
        for (id, origin) in found {
            if let Err(e) = store.set_project_origin(id, Some(&origin)) {
                eprintln!("asterismd: origin backfill failed: {e}");
            }
        }
    }

    pub fn projects(&self) -> Result<Vec<Project>> {
        Ok(self.store().projects()?)
    }

    pub fn remove_project(&self, project_id: i64) -> Result<()> {
        {
            let store = self.store();
            if !store.tasks(Some(project_id), false)?.is_empty() {
                return Err(Error::new(
                    ErrorKind::InvalidParams,
                    "project has active tasks; archive them first",
                ));
            }
            store.remove_project(project_id)?;
        }
        {
            let mut status = lock(&self.pr_status);
            status.entries.retain(|_, e| e.project_id != project_id);
            status.errors.remove(&project_id);
            status.polled.remove(&project_id);
            status.rate_limited.remove(&project_id);
        }
        self.emit(Event::ProjectRemoved { project_id });
        Ok(())
    }

    pub fn project_branches(&self, project_id: i64) -> Result<ProjectBranches> {
        let project = self
            .store()
            .project(project_id)?
            .ok_or_else(|| not_found("project", project_id))?;
        let repo = PathBuf::from(&project.path);
        let fetch_error = git::remote_url(&repo, "origin")
            .and_then(|_| git::fetch(&repo, "origin", &self.options.git_env).err())
            .map(|e| e.message);
        let default = default_base(&repo, &project);
        if let Some(base) = default.as_deref().filter(|b| b.starts_with("origin/")) {
            // Agents compare against the local branch, which nothing else keeps current.
            if let Err(e) = git::fast_forward_local(&repo, base) {
                eprintln!("asterismd: fast-forwarding {base}: {}", e.message);
            }
        }
        let worktree_root = self.worktree_root(&repo, &project).ok();
        let worktrees = match &worktree_root {
            Some(root) => self.root_worktrees(&repo, project.id, root)?,
            None => Vec::new(),
        };
        Ok(ProjectBranches {
            branches: git::branches(&repo)?,
            default,
            automatic: automatic_base(&repo),
            configured: project.default_base.clone(),
            fetch_error,
            worktree_root: worktree_root.map(|p| p.display().to_string()),
            local: git::local_branches(&repo)?,
            remote: git::remote_branches(&repo, "origin")?,
            worktrees,
        })
    }

    fn root_worktrees(
        &self,
        repo: &Path,
        project_id: i64,
        root: &Path,
    ) -> Result<Vec<BranchWorktree>> {
        // git may report /private/var/… where the root says /var/…
        let canonical = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        let root = canonical(root);
        let tasks = self.store().tasks(Some(project_id), true)?;
        Ok(git::worktrees(repo)?
            .into_iter()
            .filter(|w| !w.is_main)
            .filter_map(|w| {
                let dir = canonical(Path::new(&w.path))
                    .strip_prefix(&root)
                    .ok()?
                    .to_string_lossy()
                    .into_owned();
                let tasks = tasks
                    .iter()
                    .filter(|t| same_path(&t.worktree_path, &w.path))
                    .map(|t| WorktreeTask {
                        id: t.id,
                        title: t.title.clone(),
                        archived: t.archived,
                    })
                    .collect();
                Some(BranchWorktree {
                    dir,
                    branch: w.branch,
                    tasks,
                })
            })
            .collect())
    }

    pub fn update_project(&self, params: ProjectUpdateParams) -> Result<Project> {
        let base = params
            .default_base
            .as_deref()
            .map(str::trim)
            .filter(|b| !b.is_empty());
        let project = {
            let store = self.store();
            store.set_project_default_base(params.project_id, base)?;
            store
                .project(params.project_id)?
                .ok_or_else(|| not_found("project", params.project_id))?
        };
        self.emit(Event::ProjectChanged(project.clone()));
        Ok(project)
    }

    fn resolve_workspace(&self, id: Option<i64>) -> Result<Workspace> {
        Self::resolve_workspace_in(&self.store(), id)
    }

    fn resolve_workspace_in(store: &Store, id: Option<i64>) -> Result<Workspace> {
        match id {
            Some(id) => store
                .workspace(id)?
                .ok_or_else(|| not_found("workspace", id)),
            None => store
                .workspaces()?
                .into_iter()
                .next()
                .ok_or_else(|| Error::new(ErrorKind::Internal, "no workspaces")),
        }
    }

    pub fn workspaces(&self) -> Result<Vec<Workspace>> {
        Ok(self.store().workspaces()?)
    }

    pub fn workspace_dirs(&self, w: &Workspace) -> Result<(PathBuf, PathBuf)> {
        let resolve = |value: &str, global: fn(&Paths) -> Result<PathBuf>| {
            if value.is_empty() {
                global(&self.paths)
            } else {
                node_settings::expand_home(value)
            }
        };
        Ok((
            resolve(&w.repos, node_settings::repos_dir)?,
            resolve(&w.worktrees, node_settings::worktrees_dir)?,
        ))
    }

    pub fn create_workspace(&self, p: WorkspaceCreateParams) -> Result<Workspace> {
        let (name, label) = validated_workspace_text(&p.name, &p.label)?;
        let slug = match slug_text(&name) {
            s if s.is_empty() => "workspace".to_string(),
            s => s,
        };
        let default_dir = |leaf: &str| self.paths.home.join(&slug).join(leaf).display().to_string();
        let folder = |given: Option<String>, leaf: &str| match given.map(|g| g.trim().to_string()) {
            Some(g) if !g.is_empty() => g,
            _ => default_dir(leaf),
        };
        let repos = folder(p.repos, "repos");
        let worktrees = folder(p.worktrees, "worktrees");
        let workspace = {
            let store = self.store();
            let existing = store.workspaces()?;
            let color = match p.color {
                Some(c) => validated_color(&c)?,
                None => next_free_color(&existing),
            };
            let candidate = Workspace {
                id: 0,
                name: name.clone(),
                label: label.clone(),
                position: 0,
                repos: repos.clone(),
                worktrees: worktrees.clone(),
                color: color.clone(),
            };
            self.check_workspace_dirs(&existing, &candidate)?;
            store.add_workspace(&name, &label, &repos, &worktrees, &color)?
        };
        self.emit(Event::WorkspaceChanged(workspace.clone()));
        Ok(workspace)
    }

    pub fn update_workspace(&self, p: WorkspaceUpdateParams) -> Result<Workspace> {
        let (name, label) = validated_workspace_text(&p.name, &p.label)?;
        let workspace = {
            let store = self.store();
            let current = store
                .workspace(p.workspace_id)?
                .ok_or_else(|| not_found("workspace", p.workspace_id))?;
            let color = match p.color {
                Some(c) => validated_color(&c)?,
                None => current.color,
            };
            let updated = Workspace {
                id: p.workspace_id,
                name,
                label,
                position: 0,
                repos: p.repos.trim().to_string(),
                worktrees: p.worktrees.trim().to_string(),
                color,
            };
            self.check_workspace_dirs(&store.workspaces()?, &updated)?;
            store.update_workspace(&updated)?;
            store
                .workspace(p.workspace_id)?
                .ok_or_else(|| not_found("workspace", p.workspace_id))?
        };
        self.emit(Event::WorkspaceChanged(workspace.clone()));
        Ok(workspace)
    }

    pub fn delete_workspace(&self, p: WorkspaceDeleteParams) -> Result<()> {
        let projects = {
            let store = self.store();
            let all = store.workspaces()?;
            if !all.iter().any(|w| w.id == p.workspace_id) {
                return Err(not_found("workspace", p.workspace_id));
            }
            if all.len() == 1 {
                return Err(invalid_params("the last workspace cannot be deleted"));
            }
            if p.move_to == p.workspace_id || !all.iter().any(|w| w.id == p.move_to) {
                return Err(invalid_params("move_to must be another existing workspace"));
            }
            store
                .delete_workspace(p.workspace_id, p.move_to)?
                .into_iter()
                .filter_map(|id| store.project(id).transpose())
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        for project in projects {
            self.emit(Event::ProjectChanged(project));
        }
        self.emit(Event::WorkspaceRemoved {
            workspace_id: p.workspace_id,
        });
        Ok(())
    }

    pub fn move_project(&self, p: ProjectMoveParams) -> Result<Project> {
        let project = {
            let store = self.store();
            if store.project(p.project_id)?.is_none() {
                return Err(not_found("project", p.project_id));
            }
            if store.workspace(p.workspace_id)?.is_none() {
                return Err(not_found("workspace", p.workspace_id));
            }
            store.set_project_workspace(p.project_id, p.workspace_id)?;
            store
                .project(p.project_id)?
                .ok_or_else(|| not_found("project", p.project_id))?
        };
        self.emit(Event::ProjectChanged(project.clone()));
        Ok(project)
    }

    fn check_workspace_dirs(&self, existing: &[Workspace], candidate: &Workspace) -> Result<()> {
        let (repos, worktrees) = self.workspace_dirs(candidate)?;
        if repos == worktrees {
            return Err(invalid_params(
                "repositories and worktrees folders must differ",
            ));
        }
        for other in existing.iter().filter(|w| w.id != candidate.id) {
            let (other_repos, other_worktrees) = self.workspace_dirs(other)?;
            let clash = [&repos, &worktrees]
                .iter()
                .any(|d| **d == other_repos || **d == other_worktrees);
            if clash {
                return Err(invalid_params(format!(
                    "folders are already used by workspace {:?}",
                    other.name
                )));
            }
        }
        Ok(())
    }

    pub fn node_config(&self) -> Result<NodeConfigInfo> {
        node_settings::load(&self.paths)
    }

    pub fn set_node_config(&self, config: &NodeConfig) -> Result<()> {
        node_settings::save(&self.paths, config)
    }

    pub fn forges(&self) -> Vec<ForgeInfo> {
        self.integrations
            .forges()
            .map(|(integration, forge)| ForgeInfo {
                id: forge.id.clone(),
                display_name: forge.display_name.clone(),
                hosts: forge.hosts.clone(),
                plugin: integration.spec().name.clone(),
            })
            .collect()
    }

    async fn forge_call<P: Serialize, R: DeserializeOwned>(
        &self,
        forge: &str,
        method: &str,
        params: P,
        timeout: Option<Duration>,
    ) -> Result<R> {
        let integration = self
            .integrations
            .forge(forge)
            .map(|(integration, _)| integration.spec().name.clone())
            .ok_or_else(|| {
                Error::new(
                    ErrorKind::PluginError,
                    format!("no forge {forge:?} is installed"),
                )
            })?;
        let params = serde_json::to_value(params)
            .map_err(|e| Error::new(ErrorKind::Internal, e.to_string()))?;
        let reply = self
            .integration_call(&integration, method, params, timeout)
            .await?;
        serde_json::from_value(reply).map_err(|e| {
            Error::new(
                ErrorKind::PluginError,
                format!("{integration}: unexpected {method} reply: {e}"),
            )
        })
    }

    async fn task_source_call<P: Serialize, R: DeserializeOwned>(
        &self,
        source: &str,
        method: &str,
        params: P,
    ) -> Result<R> {
        let integration = self
            .integrations
            .task_source(source)
            .map(|(integration, _)| integration.spec().name.clone())
            .ok_or_else(|| {
                Error::new(
                    ErrorKind::NotFound,
                    format!("no task source {source:?} is installed"),
                )
            })?;
        let params = serde_json::to_value(params)
            .map_err(|e| Error::new(ErrorKind::Internal, e.to_string()))?;
        let reply = self
            .integration_call(&integration, method, params, Some(self.call_timeout()))
            .await?;
        serde_json::from_value(reply).map_err(|e| {
            Error::new(
                ErrorKind::PluginError,
                format!("{integration}: unexpected {method} reply: {e}"),
            )
        })
    }

    pub fn provider(&self, id: &str) -> Result<Arc<dyn MachineProvider>> {
        self.integrations
            .machine_provider(id)
            .and_then(|(integration, _)| integration.machine_provider())
            .ok_or_else(|| {
                Error::new(
                    ErrorKind::NotFound,
                    format!("no machine provider {id:?} is installed"),
                )
            })
    }

    /// The provider's settings, which live under its integration's name.
    pub(crate) fn provider_settings(&self, id: &str) -> Result<SettingValues> {
        let (integration, _) = self.integrations.machine_provider(id).ok_or_else(|| {
            Error::new(
                ErrorKind::NotFound,
                format!("no machine provider {id:?} is installed"),
            )
        })?;
        let name = &integration.spec().name;
        let schema = &integration.spec().settings;
        let missing = settings::missing(&self.paths, name, schema)?;
        if !missing.is_empty() {
            return Err(Error::new(
                ErrorKind::NeedsSetup,
                format!(
                    "{name}: {} is not set, see Settings → Integrations",
                    missing.join(", ")
                ),
            ));
        }
        settings::resolved(&self.paths, name, schema)
    }

    /// `timeout: None` lets the call run as long as it needs, e.g. creating a VM.
    pub(crate) async fn within<T>(
        &self,
        provider: &str,
        timeout: Option<Duration>,
        call: ProviderFuture<'_, T>,
    ) -> Result<T> {
        match timeout {
            Some(limit) => tokio::time::timeout(limit, call).await.map_err(|_| {
                Error::new(
                    ErrorKind::Timeout,
                    format!(
                        "integration {provider} did not answer within {} s",
                        limit.as_secs_f64()
                    ),
                )
            })?,
            None => call.await,
        }
    }

    pub(crate) async fn provider_list(&self, id: &str) -> Result<ProviderList> {
        let (provider, settings) = (self.provider(id)?, self.provider_settings(id)?);
        self.within(id, Some(self.call_timeout()), provider.list(&settings))
            .await
    }

    pub async fn machine_providers(&self) -> Result<Vec<MachineProviderInfo>> {
        let providers: Vec<(String, String, Option<String>)> = self
            .integrations
            .machine_providers()
            .filter_map(|(integration, decl)| {
                let p = integration.machine_provider()?;
                Some((decl.id.clone(), decl.display_name.clone(), p.unavailable()))
            })
            .collect();
        let mut infos = Vec::new();
        for (provider, display_name, unavailable) in providers {
            if let Some(reason) = unavailable {
                infos.push(MachineProviderInfo {
                    provider,
                    display_name,
                    vms: Vec::new(),
                    create_options: Vec::new(),
                    error: Some(reason),
                    available: false,
                });
                continue;
            }
            let listed = self.provider_list(&provider).await;
            let (mut vms, mut create_options, error) = match listed {
                Ok(list) => (list.vms, list.create_options, None),
                Err(e) => (Vec::new(), Vec::new(), Some(e.message)),
            };
            let adopted: Vec<String> = self
                .store()
                .machines()?
                .into_iter()
                .filter_map(|m| m.provider)
                .filter(|p| p.provider == provider)
                .map(|p| p.vm_ref)
                .collect();
            vms.retain(|vm| !adopted.contains(&vm.vm_ref));
            create_options.retain(|spec| {
                let keep = spec.kind != SettingType::Secret;
                if !keep {
                    eprintln!(
                        "asterismd: {provider}: dropping secret create option {:?}",
                        spec.key
                    );
                }
                keep
            });
            infos.push(MachineProviderInfo {
                provider,
                display_name,
                vms,
                create_options,
                error,
                available: true,
            });
        }
        Ok(infos)
    }

    pub async fn task_sources(&self, project_id: Option<i64>) -> Result<Vec<TaskSourceInfo>> {
        let project_path = project_id.map(|id| self.project_path(id)).transpose()?;
        let sources: Vec<(String, String, String)> = self
            .integrations
            .task_sources()
            .map(|(integration, source)| {
                (
                    source.id.clone(),
                    source.display_name.clone(),
                    integration.spec().name.clone(),
                )
            })
            .collect();
        let mut infos = Vec::new();
        for (id, display_name, integration) in sources {
            let (available, reason) = match &project_path {
                None => (true, None),
                Some(path) => {
                    let params = TaskSourceCheckParams {
                        source: id.clone(),
                        project_path: path.display().to_string(),
                    };
                    match self
                        .task_source_call::<_, TaskSourceCheck>(
                            &id,
                            protocol::method::TASK_SOURCE_CHECK,
                            params,
                        )
                        .await
                    {
                        Ok(check) => (check.available, check.reason),
                        // Searching surfaces the setup error with a way to fix it.
                        Err(e) if e.kind == ErrorKind::NeedsSetup => (true, None),
                        Err(e) => (false, Some(e.message)),
                    }
                }
            };
            infos.push(TaskSourceInfo {
                id,
                display_name,
                plugin: integration,
                available,
                reason,
            });
        }
        Ok(infos)
    }

    pub async fn task_source_search(&self, p: &TaskSourceSearchParams) -> Result<Vec<IssueHit>> {
        let project_path = self.project_path(p.project_id)?;
        let params = SearchIssuesParams {
            source: p.source.clone(),
            query: p.query.trim().to_string(),
            assigned_to_me: p.assigned_to_me,
            project_path: project_path.display().to_string(),
        };
        self.task_source_call(&p.source, protocol::method::TASK_SOURCE_SEARCH, params)
            .await
    }

    pub async fn task_source_get(&self, p: &TaskSourceGetParams) -> Result<IssueDetails> {
        let project_path = self.project_path(p.project_id)?;
        let params = GetIssueParams {
            source: p.source.clone(),
            key: p.key.clone(),
            project_path: project_path.display().to_string(),
        };
        let issue: Issue = self
            .task_source_call(&p.source, protocol::method::TASK_SOURCE_GET, params)
            .await?;
        let name = issue_name(&issue.key, &issue.title);
        let branch = match &issue.branch {
            Some(branch) => branch.clone(),
            None if name.is_empty() => String::new(),
            None => format!("asterism/{name}"),
        };
        let prompt = issue_prompt(&issue);
        Ok(IssueDetails {
            source: p.source.clone(),
            key: issue.key,
            title: issue.title,
            url: issue.url,
            description: issue.description,
            name,
            branch,
            prompt,
        })
    }

    pub async fn forge_status(&self, forge: &str) -> Result<ForgeStatus> {
        self.forge_call(
            forge,
            protocol::method::FORGE_STATUS,
            serde_json::json!({}),
            Some(self.call_timeout()),
        )
        .await
    }

    pub async fn forge_repos(&self, forge: &str, owner: &str) -> Result<Vec<ForgeRepo>> {
        repo_source::check_name("owner", owner)?;
        let params = ListReposParams {
            owner: owner.to_string(),
        };
        self.forge_call(
            forge,
            protocol::method::FORGE_LIST_REPOS,
            params,
            Some(self.call_timeout()),
        )
        .await
    }

    fn resolve_forge(&self, explicit: Option<&str>) -> Result<String> {
        let (id, origin) = match explicit {
            Some(id) => (id.to_string(), ""),
            None => match Config::load(&self.paths.config())?.default_forge {
                Some(id) => (id, " in config.toml"),
                None => {
                    let first = self
                        .integrations
                        .forges()
                        .next()
                        .map(|(_, forge)| forge.id.clone());
                    return first.ok_or_else(|| {
                        Error::new(
                            ErrorKind::InvalidParams,
                            "no forge is installed; clone by URL instead",
                        )
                    });
                }
            },
        };
        if self.integrations.forge(&id).is_none() {
            return Err(Error::new(
                ErrorKind::InvalidParams,
                format!(
                    "{}{id:?}{origin} is not an installed forge",
                    if origin.is_empty() {
                        "forge "
                    } else {
                        "default_forge "
                    }
                ),
            ));
        }
        Ok(id)
    }

    fn new_repo_dir(&self, workspace: &Workspace, owner: &str, name: &str) -> Result<PathBuf> {
        let dir = self.workspace_dirs(workspace)?.0.join(owner).join(name);
        if let Some(parent) = dir.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // create_dir is atomic, so concurrent requests cannot both claim (and later clean up) the same target.
        match std::fs::create_dir(&dir) {
            Ok(()) => Ok(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(Error::new(
                ErrorKind::InvalidParams,
                format!("{} already exists", dir.display()),
            )),
            Err(e) => Err(e.into()),
        }
    }

    pub async fn clone_project(
        self: &Arc<Self>,
        source: &str,
        forge: Option<&str>,
        workspace_id: Option<i64>,
        token: Option<String>,
    ) -> Result<Project> {
        let workspace = self.resolve_workspace(workspace_id)?;
        let source = repo_source::parse_source(source)?;
        let forge = match &source.url {
            Some(_) => String::new(),
            None => self.resolve_forge(forge)?,
        };
        let target = self.new_repo_dir(&workspace, &source.owner, &source.repo)?;
        let activity = self.start_activity(
            ActivityKind::Clone,
            format!("Clone {}/{}", source.owner, source.repo),
            token,
            &["Clone repository", "Register project"],
        );
        let _guard = activity::ActivityGuard {
            daemon: self,
            id: activity,
        };
        let cloned = match &source.url {
            Some(url) => self.git_clone(url.clone(), target.clone()).await,
            None => {
                self.clone_shorthand(&forge, &source.owner, &source.repo, &target)
                    .await
            }
        };
        if let Err(e) = cloned {
            // A half-cloned directory would block the next attempt.
            let _ = std::fs::remove_dir_all(&target);
            self.fail_activity_step(activity, e.message.clone(), true);
            return Err(e);
        }
        self.advance_activity(activity, None);
        let project = match self.add_project_in(&target.to_string_lossy(), Some(workspace.id)) {
            Ok(project) => project,
            Err(e) => {
                self.fail_activity_step(activity, e.message.clone(), true);
                return Err(e);
            }
        };
        self.set_activity_refs(activity, Some(project.id), None);
        self.advance_activity(activity, None);
        Ok(project)
    }

    fn project_with_origin(&self, url: &str) -> Result<Option<Project>> {
        Ok(self
            .projects()?
            .into_iter()
            .find(|p| p.origin_url.as_deref() == Some(url)))
    }

    pub async fn ensure_project(self: &Arc<Self>, url: &str) -> Result<Project> {
        let url = url.trim();
        // ponytail: one lock for all urls; clones are rare, per-url locks if ensures start queueing.
        let _ensuring = self.ensuring.lock().await;
        if let Some(project) = self.project_with_origin(url)? {
            return Ok(project);
        }
        self.clone_project(url, None, None, None).await
    }

    pub async fn clone_copy(self: &Arc<Self>, p: ProjectCloneCopyParams) -> Result<Project> {
        let project = self
            .store()
            .project(p.project_id)?
            .ok_or_else(|| not_found("project", p.project_id))?;
        if project.workspace_id == p.workspace_id {
            return Err(invalid_params(format!(
                "{} is already in that workspace",
                project.name
            )));
        }
        let origin = project.origin_url.clone().ok_or_else(|| {
            invalid_params(format!(
                "{} has no origin remote to clone from",
                project.name
            ))
        })?;
        self.clone_project(&origin, None, Some(p.workspace_id), p.activity_token)
            .await
    }

    async fn git_clone(&self, url: String, target: PathBuf) -> Result<()> {
        let env = self.options.git_env.clone();
        tokio::task::spawn_blocking(move || git::clone_url(&url, &target, &env))
            .await
            .map_err(|e| Error::new(ErrorKind::Internal, e.to_string()))?
    }

    /// `owner/repo` goes to the default forge: its own clone when signed in, else anonymous HTTPS.
    async fn clone_shorthand(
        &self,
        forge: &str,
        owner: &str,
        repo: &str,
        target: &Path,
    ) -> Result<()> {
        if forge_clone_wanted(self.forge_status(forge).await)? {
            let params = CloneParams {
                owner: owner.to_string(),
                repo: repo.to_string(),
                target: target.display().to_string(),
                git_env: git::clone_env(&self.options.git_env),
            };
            return self
                .forge_call::<_, Value>(forge, protocol::method::FORGE_CLONE, params, None)
                .await
                .map(|_| ());
        }
        let host = self
            .integrations
            .forge(forge)
            .and_then(|(_, f)| f.hosts.first().cloned());
        let host = host.ok_or_else(|| {
            Error::new(
                ErrorKind::InvalidParams,
                format!("forge {forge} has no host to clone from"),
            )
        })?;
        self.git_clone(
            format!("https://{host}/{owner}/{repo}.git"),
            target.to_path_buf(),
        )
        .await
    }

    pub async fn create_project(
        self: &Arc<Self>,
        params: &ProjectCreateParams,
    ) -> Result<ProjectCreateResult> {
        let workspace = self.resolve_workspace(params.workspace_id)?;
        repo_source::check_name("repository name", &params.name)?;
        let owner = match &params.remote {
            Some(target) => {
                let resolve = ResolveOwnerParams {
                    owner: target.owner.clone(),
                    visibility: target.visibility,
                };
                let resolved: ResolveOwnerResult = self
                    .forge_call(
                        &target.forge,
                        protocol::method::FORGE_RESOLVE_OWNER,
                        resolve,
                        Some(self.call_timeout()),
                    )
                    .await?;
                // The integration's answer names a directory.
                repo_source::check_name("owner", &resolved.owner)?;
                resolved.owner
            }
            None => LOCAL_OWNER.to_string(),
        };
        let dir = self.new_repo_dir(&workspace, &owner, &params.name)?;
        let (init_dir, name, env) = (
            dir.clone(),
            params.name.clone(),
            self.options.git_env.clone(),
        );
        let initialized =
            tokio::task::spawn_blocking(move || git::init_with_readme(&init_dir, &name, &env))
                .await
                .map_err(|e| Error::new(ErrorKind::Internal, e.to_string()))?;
        if let Err(e) = initialized {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(e);
        }
        let project = self.add_project_in(&dir.to_string_lossy(), Some(workspace.id))?;
        let remote_error = match &params.remote {
            Some(target) => {
                let create = CreateRemoteParams {
                    owner,
                    name: params.name.clone(),
                    visibility: target.visibility,
                    dir: dir.display().to_string(),
                    git_env: git::clone_env(&self.options.git_env),
                };
                self.forge_call::<_, Value>(
                    &target.forge,
                    protocol::method::FORGE_CREATE_REMOTE,
                    create,
                    None,
                )
                .await
                .err()
                .map(|e| e.message)
            }
            None => None,
        };
        Ok(ProjectCreateResult {
            project,
            remote_error,
        })
    }

    /// Gives a repository without commits a README commit and publishes it, so tasks have a base.
    pub async fn initialize_project(&self, project_id: i64) -> Result<ProjectInitializeResult> {
        let project = self
            .store()
            .project(project_id)?
            .ok_or_else(|| not_found("project", project_id))?;
        let repo = PathBuf::from(&project.path);
        if git::resolves(&repo, "HEAD") {
            return Ok(ProjectInitializeResult {
                initialized: false,
                remote_error: None,
            });
        }
        let env = self.options.git_env.clone();
        let remote_error = tokio::task::spawn_blocking(move || -> Result<Option<String>> {
            git::commit_readme(&repo, &project.name, &env)?;
            if git::remote_url(&repo, "origin").is_none() {
                return Ok(None);
            }
            let branch = git::base_ref(&repo)?;
            Ok(git::push_upstream(&repo, "origin", &branch, &env)
                .err()
                .map(|e| e.message))
        })
        .await
        .map_err(|e| Error::new(ErrorKind::Internal, e.to_string()))??;
        Ok(ProjectInitializeResult {
            initialized: true,
            remote_error,
        })
    }

    pub async fn create_task(
        self: &Arc<Self>,
        params: TaskCreateParams,
    ) -> Result<TaskCreateResult> {
        // Its git calls block; on a runtime worker they stall this daemon's connections, e.g. a machine's health check.
        let daemon = self.clone();
        let runtime = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || runtime.block_on(daemon.create_local_task(params)))
            .await
            .map_err(|e| Error::new(ErrorKind::Internal, e.to_string()))?
    }

    async fn create_local_task(
        self: &Arc<Self>,
        params: TaskCreateParams,
    ) -> Result<TaskCreateResult> {
        if let Some(name) = &params.agent {
            self.ensure_agent_available(name)?;
        }
        let project = self
            .store()
            .project(params.project_id)?
            .ok_or_else(|| not_found("project", params.project_id))?;
        let repo = PathBuf::from(&project.path);
        let mut checkout = params
            .checkout
            .as_deref()
            .map(str::trim)
            .filter(|b| !b.is_empty());
        let mut new_branch = params
            .branch
            .as_deref()
            .map(str::trim)
            .filter(|b| !b.is_empty());
        let explicit_base = params
            .base
            .as_deref()
            .map(str::trim)
            .filter(|b| !b.is_empty());
        if checkout.is_some() && (new_branch.is_some() || explicit_base.is_some()) {
            return Err(Error::new(
                ErrorKind::InvalidParams,
                "checkout cannot be combined with base or branch",
            ));
        }
        let base = match params.base.as_deref().map(str::trim).filter(|b| !b.is_empty()) {
            Some(base) if git::resolves(&repo, base) => base.to_string(),
            Some(base) => {
                return Err(Error::new(
                    ErrorKind::Git,
                    format!("base `{base}` does not point to a commit — the repository may have no commits yet"),
                ))
            }
            None => default_base(&repo, &project)
                .ok_or_else(|| Error::new(ErrorKind::Git, "repository has no commits yet — create an initial commit first"))?,
        };
        let base = git::pin_base(&repo, &base)?;
        let worktree_root = self.worktree_root(&repo, &project)?;
        let requested = checkout.or(new_branch);
        if let Some(branch) = requested {
            git::check_branch_name(&repo, branch)?;
            let target = worktree_root.join(branch);
            // Older tasks used flat directories, so a branch like `42-fix/x` could land inside one.
            if let Some(inside) = target
                .ancestors()
                .skip(1)
                .take_while(|a| *a != worktree_root)
                .find(|a| a.join(".git").exists())
            {
                return Err(Error::new(
                    ErrorKind::BranchExists,
                    format!(
                        "branch `{branch}` would be placed inside the worktree {}",
                        inside.display()
                    ),
                ));
            }
        }
        if params.on_conflict.is_some() {
            // A hand-deleted worktree stays registered and would block the checkout.
            git::prune_worktrees(&repo)?;
        }
        let suffixed;
        let mut reuse: Option<String> = None;
        let conflict = requested.and_then(|b| {
            worktree_conflict::detect(&repo, &worktree_root, b, new_branch.is_some())
        });
        if let (Some(c), Some(branch)) = (&conflict, requested) {
            match params.on_conflict {
                None => return Err(c.error(branch)),
                Some(OnConflict::Suffix) if checkout.is_some() => {
                    return Err(Error::new(
                        ErrorKind::InvalidParams,
                        "a checked-out branch cannot get a suffix; reuse or replace its worktree",
                    ))
                }
                Some(OnConflict::Suffix) => {
                    suffixed = worktree_conflict::suffixed(&repo, &worktree_root, branch)?;
                    new_branch = Some(&suffixed);
                }
                Some(OnConflict::Reuse) => {
                    if c.target.exists() {
                        let entry = worktree_conflict::registered(&repo, &c.target)?
                            .ok_or_else(|| worktree_conflict::foreign(&c.target))?;
                        reuse = Some(entry.branch.unwrap_or_else(|| branch.to_string()));
                    } else {
                        checkout = Some(branch);
                        new_branch = None;
                    }
                }
                Some(OnConflict::Replace) => {
                    self.clear_for_replace(&repo, project.id, c, branch)?;
                }
            }
        }
        let explicit = checkout.or(new_branch);
        let prepared = checkout
            .map(|b| self.prepare_checkout(&repo, b))
            .transpose()?;
        let local_checkout = prepared.as_ref().map(|p| p.0);
        let diverged = prepared.and_then(|p| p.1);
        let issue_branch = params
            .issue
            .as_ref()
            .and_then(|i| i.branch.as_deref())
            .filter(|b| !b.is_empty());
        if let Some(branch) = issue_branch {
            git::check_branch_name(&repo, branch)?;
        }
        let issue_name = params.issue.as_ref().map(|i| issue_name(&i.key, &i.title));
        let derived_title = params.issue.is_some() && params.title.trim().is_empty();
        let title = if derived_title {
            issue_name.clone().unwrap_or_default()
        } else {
            params.title.clone()
        };
        let id = self
            .store()
            .insert_task(project.id, &title, params.prompt.as_deref(), &base)?;
        let push_wanted = params.push
            && new_branch.is_some()
            && reuse.is_none()
            && git::remote_url(&repo, "origin").is_some();
        let mut steps = vec!["Create worktree"];
        if push_wanted {
            steps.push("Push branch");
        }
        if params.agent.is_some() {
            steps.push("Start agent");
        }
        let activity = self.start_activity(
            ActivityKind::CreateTask,
            title.clone(),
            params.activity_token.clone(),
            &steps,
        );
        let _guard = activity::ActivityGuard {
            daemon: self,
            id: activity,
        };
        self.set_activity_refs(activity, Some(project.id), Some(id));
        let outcome = async {
            let (slug, branch) = match explicit {
                Some(b) => (b.to_string(), b.to_string()),
                None => match (&params.issue, issue_name) {
                    (Some(_), Some(name)) => {
                        let name = if name.is_empty() {
                            id.to_string()
                        } else {
                            name
                        };
                        let branch =
                            issue_branch.map_or_else(|| format!("asterism/{name}"), String::from);
                        if git::branch_exists(&repo, &branch) || worktree_root.join(&name).exists()
                        {
                            (format!("{name}-{id}"), format!("{branch}-{id}"))
                        } else {
                            (name, branch)
                        }
                    }
                    _ => {
                        let slug = slugify(id, &params.title);
                        let branch = format!("asterism/{slug}");
                        (slug, branch)
                    }
                },
            };
            let branch = reuse.clone().unwrap_or(branch);
            let worktree = worktree_root.join(&slug);
            let added = match (&reuse, checkout, local_checkout) {
                (Some(_), _, _) => Ok(()),
                (None, Some(b), Some(true)) => git::add_existing_worktree(&repo, &worktree, b)
                    .map_err(|e| checked_out_elsewhere(b, e)),
                (None, Some(b), _) => git::add_tracking_worktree(&repo, &worktree, b, "origin")
                    .map_err(|e| checked_out_elsewhere(b, e)),
                (None, None, _) => git::add_worktree(&repo, &branch, &worktree, &base),
            };
            if let Err(e) = added {
                self.store().delete_task(id)?;
                return Err(e);
            }
            self.advance_activity(activity, None);
            self.store()
                .set_task_location(id, &slug, &branch, &worktree.to_string_lossy())?;
            let warning = if diverged.is_some() {
                diverged
            } else if push_wanted {
                let pushed =
                    git::push_upstream(&worktree, "origin", &branch, &self.options.git_env)
                        .err()
                        .map(|e| format!("Couldn't push `{branch}` to origin: {}", e.message));
                match &pushed {
                    Some(warning) => self.fail_activity_step(activity, warning.clone(), false),
                    None => self.advance_activity(activity, None),
                }
                pushed
            } else {
                None
            };
            if derived_title && slug != title {
                self.store().set_task_title(id, &slug)?;
            }
            if let Some(issue) = &params.issue {
                self.store().set_task_issue(
                    id,
                    &IssueRef {
                        source: issue.source.clone(),
                        key: issue.key.clone(),
                        url: issue.url.clone(),
                    },
                )?;
            }
            let task = self.task(id)?;
            self.emit(Event::TaskChanged(task.clone()));

            let session = match params.agent {
                Some(name) => {
                    let session = self
                        .start_session(SessionStartParams {
                            task_id: id,
                            kind: SessionKind::Agent { name },
                            prompt: params.prompt,
                        })
                        .await?;
                    Some(session)
                }
                None => None,
            };
            if session.is_some() {
                self.advance_activity(activity, None);
            }
            Ok::<_, Error>(TaskCreateResult {
                task,
                session,
                warning,
            })
        }
        .await;
        if let Err(e) = &outcome {
            self.fail_activity_step(activity, e.message.clone(), true);
        }
        outcome
    }

    /// A project-less task holding one shell in `$HOME`.
    pub async fn create_scratch(self: &Arc<Self>) -> Result<TaskCreateResult> {
        let home = std::env::var("HOME")
            .map_err(|_| Error::new(ErrorKind::Internal, "HOME is not set"))?;
        let task = {
            let store = self.store();
            let taken: Vec<String> = store
                .tasks(None, false)?
                .into_iter()
                .filter(|t| t.project_id.is_none())
                .map(|t| t.title)
                .collect();
            store.insert_scratch_task(&scratch_title(&taken), &home)?
        };
        self.emit(Event::TaskChanged(task.clone()));
        let session = self
            .start_session(SessionStartParams {
                task_id: task.id,
                kind: SessionKind::Shell,
                prompt: None,
            })
            .await?;
        Ok(TaskCreateResult {
            task,
            session: Some(session),
            warning: None,
        })
    }

    pub fn task(&self, id: i64) -> Result<Task> {
        self.store().task(id)?.ok_or_else(|| not_found("task", id))
    }

    pub fn tasks(&self, params: TaskListParams) -> Result<Vec<Task>> {
        Ok(self
            .store()
            .tasks(params.project_id, params.include_archived)?)
    }

    /// The PR-capable forge serving the repository's origin host, if any.
    fn pr_forge(&self, repo: &Path) -> Option<String> {
        let host = repo_source::url_host(&git::remote_url(repo, "origin")?)?;
        let forges: Vec<ForgeCandidate> = self
            .integrations
            .forges()
            .map(|(_, f)| ForgeCandidate {
                id: &f.id,
                hosts: &f.hosts,
                pull_requests: f.pull_requests,
            })
            .collect();
        pr_status::forge_for_host(&forges, &host)
    }

    fn worktree_root(&self, repo: &Path, project: &Project) -> Result<PathBuf> {
        let origin = git::remote_url(repo, "origin");
        let (owner, repo_name) = node_settings::layout_owner_repo(origin.as_deref(), &project.name);
        let workspace = self
            .store()
            .workspace(project.workspace_id)?
            .ok_or_else(|| not_found("workspace", project.workspace_id))?;
        Ok(self
            .workspace_dirs(&workspace)?
            .1
            .join(owner)
            .join(repo_name))
    }

    /// Checks everything before removing anything, so a refused replace leaves the repository untouched.
    fn clear_for_replace(
        &self,
        repo: &Path,
        project_id: i64,
        conflict: &worktree_conflict::Conflict,
        branch: &str,
    ) -> Result<()> {
        let target = conflict.target.to_string_lossy();
        let owners: Vec<String> = self
            .store()
            .tasks(Some(project_id), true)?
            .into_iter()
            .filter(|t| same_path(&t.worktree_path, &target) || t.branch == branch)
            .map(|t| format!("{:?}", t.title))
            .collect();
        if !owners.is_empty() {
            return Err(Error::new(
                ErrorKind::InvalidParams,
                format!(
                    "`{branch}` belongs to task {}; delete it first",
                    owners.join(", ")
                ),
            ));
        }
        let registered = if conflict.target.exists() {
            Some(
                worktree_conflict::registered(repo, &conflict.target)?
                    .ok_or_else(|| worktree_conflict::foreign(&conflict.target))?,
            )
        } else {
            None
        };
        let elsewhere = git::worktrees(repo)?
            .into_iter()
            .any(|w| w.branch.as_deref() == Some(branch) && !same_path(&w.path, &target));
        if elsewhere {
            return Err(Error::new(
                ErrorKind::InvalidParams,
                format!("branch `{branch}` is checked out in another worktree"),
            ));
        }
        if registered.is_some() {
            git::remove_worktree(repo, &conflict.target, true)?;
        }
        if conflict.branch_taken {
            git::delete_branch(repo, branch)?;
        }
        Ok(())
    }

    /// Fetches `branch`; returns whether it exists locally (true) or only on origin (false), plus a warning when the local branch differs from a freshly fetched origin one.
    fn prepare_checkout(&self, repo: &Path, branch: &str) -> Result<(bool, Option<String>)> {
        let has_origin = git::remote_url(repo, "origin").is_some();
        let fetched = if has_origin {
            git::fetch_branch(repo, "origin", branch, &self.options.git_env)
        } else {
            Ok(())
        };
        if git::branch_exists(repo, branch) {
            let remote = format!("origin/{branch}");
            let warning = (fetched.is_ok() && has_origin && git::remote_branch_exists(repo, "origin", branch))
                .then(|| (git::unmerged_commits(repo, branch, &remote), git::unmerged_commits(repo, &remote, branch)))
                .filter(|(behind, ahead)| behind + ahead > 0)
                .map(|(behind, ahead)| format!("local branch `{branch}` differs from {remote} ({behind} behind, {ahead} ahead)"));
            return Ok((true, warning));
        }
        let not_found = || {
            Error::new(
                ErrorKind::NotFound,
                format!("branch `{branch}` not found locally or on origin"),
            )
        };
        match fetched {
            Err(e) if e.message.contains("couldn't find remote ref") => Err(not_found()),
            Err(e) => Err(e),
            Ok(()) if has_origin && git::remote_branch_exists(repo, "origin", branch) => {
                Ok((false, None))
            }
            Ok(()) => Err(not_found()),
        }
    }

    pub async fn search_pull_requests(&self, p: &PrSearchParams) -> Result<PrSearchResult> {
        let project = self
            .store()
            .project(p.project_id)?
            .ok_or_else(|| not_found("project", p.project_id))?;
        let repo = PathBuf::from(&project.path);
        let forge = self.pr_forge(&repo).ok_or_else(|| {
            Error::new(
                ErrorKind::NotFound,
                "this project's origin is not served by a pull-request forge",
            )
        })?;
        let origin = git::remote_url(&repo, "origin");
        let (owner, name) = node_settings::layout_owner_repo(origin.as_deref(), &project.name);
        let params = SearchPullRequestsParams {
            forge: forge.clone(),
            project_path: project.path.clone(),
            query: p.query.trim().to_string(),
            state: p.state,
        };
        let hits = self
            .forge_call(
                &forge,
                protocol::method::FORGE_SEARCH_PULL_REQUESTS,
                params,
                Some(self.call_timeout()),
            )
            .await?;
        Ok(PrSearchResult {
            forge,
            repo: format!("{owner}/{name}"),
            hits,
        })
    }

    pub fn pr_list(&self, project_id: Option<i64>) -> PrList {
        let status = lock(&self.pr_status);
        let mut prs: Vec<TaskPr> = status
            .entries
            .iter()
            .filter(|(_, e)| project_id.is_none_or(|p| p == e.project_id))
            .map(|(id, e)| TaskPr {
                task_id: *id,
                branch: e.branch.clone(),
                pr: e.pr.clone(),
            })
            .collect();
        prs.sort_by_key(|p| p.task_id);
        let errors = status
            .errors
            .iter()
            .filter(|(id, _)| project_id.is_none_or(|p| p == **id))
            .map(|(id, message)| PrProjectError {
                project_id: *id,
                message: message.clone(),
            })
            .collect();
        PrList { prs, errors }
    }

    pub async fn refresh_prs(&self, project_id: i64) -> Result<PrList> {
        let project = self
            .store()
            .project(project_id)?
            .ok_or_else(|| not_found("project", project_id))?;
        let Some(_guard) = InFlight::start(&self.pr_status, project_id) else {
            return Ok(self.pr_list(Some(project_id)));
        };
        let result = self.poll_project(&project).await;
        if self.store().project(project_id)?.is_none() {
            return Ok(PrList::default());
        }
        let mut status = lock(&self.pr_status);
        status.polled.insert(project_id, unix_now());
        match result {
            Ok(()) => {
                status.errors.remove(&project_id);
                status.rate_limited.remove(&project_id);
            }
            Err(e) => {
                if pr_status::is_rate_limit(&e.message) {
                    status.rate_limited.insert(project_id);
                }
                status.errors.insert(project_id, e.message);
            }
        }
        drop(status);
        Ok(self.pr_list(Some(project_id)))
    }

    async fn poll_project(&self, project: &Project) -> Result<()> {
        let repo = PathBuf::from(&project.path);
        let tasks: Vec<(i64, String)> = self
            .store()
            .tasks(Some(project.id), false)?
            .into_iter()
            .map(|t| (t.id, t.branch))
            .collect();
        let (asked, reply) = match self.pr_forge(&repo) {
            None => (Vec::new(), Vec::new()),
            Some(forge) => {
                let asked = pr_status::branches_to_ask(&tasks, &lock(&self.pr_status).entries);
                let reply: Vec<BranchPr> = if asked.is_empty() {
                    Vec::new()
                } else {
                    let params = PullRequestsParams {
                        forge: forge.clone(),
                        project_path: project.path.clone(),
                        branches: asked.clone(),
                    };
                    self.forge_call(
                        &forge,
                        protocol::method::FORGE_PULL_REQUESTS,
                        params,
                        Some(self.call_timeout()),
                    )
                    .await?
                };
                (asked, reply)
            }
        };
        // Re-read under the pr_status lock so a concurrent archive/delete cannot be undone by the merge.
        let mut status = lock(&self.pr_status);
        let tasks: Vec<(i64, String)> = self
            .store()
            .tasks(Some(project.id), false)?
            .into_iter()
            .map(|t| (t.id, t.branch))
            .collect();
        let changes = pr_status::merge(project.id, &tasks, &asked, reply, &mut status.entries);
        drop(status);
        for (task_id, pr) in changes {
            self.emit(Event::PrChanged { task_id, pr });
        }
        Ok(())
    }

    fn drop_pr(&self, task_id: i64) {
        if lock(&self.pr_status).entries.remove(&task_id).is_some() {
            self.emit(Event::PrChanged { task_id, pr: None });
        }
    }

    pub async fn pr_poll_loop(self: Arc<Self>) {
        loop {
            tokio::time::sleep(PR_TICK).await;
            // Nobody is watching without a subscriber; avoid needless forge calls.
            if self.events.receiver_count() == 0 {
                continue;
            }
            let Ok(projects) = self.projects() else {
                continue;
            };
            let now = unix_now();
            // ponytail: projects are polled sequentially, so one slow forge delays the others by up to call_timeout per tick.
            for project in projects {
                let last_activity = self
                    .store()
                    .tasks(Some(project.id), false)
                    .map(|ts| ts.iter().map(|t| t.last_activity_at).max().unwrap_or(0))
                    .unwrap_or(0);
                let due = {
                    let status = lock(&self.pr_status);
                    pr_status::is_due(
                        now,
                        status.polled.get(&project.id).copied(),
                        last_activity,
                        status.rate_limited.contains(&project.id),
                    )
                };
                if due {
                    let _ = self.refresh_prs(project.id).await;
                }
            }
        }
    }

    pub fn rename_task(&self, p: TaskRenameParams) -> Result<Task> {
        let title = p.title.trim();
        if title.is_empty() {
            return Err(Error::new(
                ErrorKind::InvalidParams,
                "title must not be empty",
            ));
        }
        self.task(p.task_id)?;
        self.store().set_task_title(p.task_id, title)?;
        let task = self.task(p.task_id)?;
        self.emit(Event::TaskChanged(task.clone()));
        Ok(task)
    }

    /// Stops the task's sessions; worktree, uncommitted changes and branch stay.
    pub async fn archive_task(&self, task_id: i64) -> Result<Task> {
        let task = self.task(task_id)?;
        if task.archived {
            return Ok(task);
        }
        let sessions = self.store().sessions(Some(task_id))?;
        for stored in sessions {
            if let Ok(live) = self.live(stored.session.id) {
                live.stopping.store(true, Ordering::Relaxed);
                let _ = live.pty.kill();
            } else if stored.session.status == SessionStatus::Hibernated {
                self.store()
                    .set_session_status(stored.session.id, SessionStatus::Exited)?;
                self.emit(Event::SessionStatusChanged {
                    session_id: stored.session.id,
                    status: SessionStatus::Exited,
                });
            }
        }
        self.store().set_task_archived(task_id)?;
        self.drop_pr(task_id);
        let task = self.task(task_id)?;
        self.emit(Event::TaskChanged(task.clone()));
        Ok(task)
    }

    /// Hibernates the task's resumable sessions now, regardless of the timeout or an attached client.
    pub async fn hibernate_task(&self, task_id: i64) -> Result<Task> {
        let task = self.task(task_id)?;
        if task.archived {
            return Ok(task);
        }
        let sessions = self.store().sessions(Some(task_id))?;
        let agents = self.hibernatable_agents();
        for stored in sessions {
            let Ok(live) = self.live(stored.session.id) else {
                continue;
            };
            if stored.session.kind == SessionKind::Shell {
                // One shell failing must not keep the task's other sessions awake.
                if let Err(e) = self
                    .hibernate_shell(stored.session.id, &live, &agents, None)
                    .await
                {
                    eprintln!(
                        "asterismd: hibernating session {} failed: {e}",
                        stored.session.id
                    );
                }
            } else if self.hibernatable_agent(&stored.session.kind).is_some()
                && hibernate::can_hibernate_now(*live.status.borrow(), stored.agent_ref.is_some())
            {
                live.hibernating.store(true, Ordering::Relaxed);
                let _ = live.pty.kill();
            }
        }
        Ok(task)
    }

    pub async fn archive_cleanup_loop(self: Arc<Self>) {
        loop {
            tokio::time::sleep(ARCHIVE_SWEEP).await;
            if let Err(e) = self.sweep_archived(unix_now()).await {
                eprintln!("asterismd: archive cleanup failed: {e}");
            }
        }
    }

    /// Deletes archived tasks past the configured age; unsaved work is kept unless forced.
    pub async fn sweep_archived(self: &Arc<Self>, now: i64) -> Result<()> {
        let settings = node_settings::load(&self.paths)?.config.archive;
        let Some(hours) = settings.auto_delete_after_hours else {
            return Ok(());
        };
        let due = self.store().archived_due(now - i64::from(hours) * 3600)?;
        for task in due {
            if task.project_id.is_none() {
                // Scratch tasks own nothing on disk; deletion only drops the rows.
                if let Err(e) = self.delete_task(task.id, false).await {
                    eprintln!("asterismd: archive cleanup of task {} failed: {e}", task.id);
                }
                continue;
            }
            let check = match self.delete_check(task.id).await {
                Ok(check) => check,
                Err(e) => {
                    eprintln!("asterismd: archive cleanup of task {} failed: {e}", task.id);
                    continue;
                }
            };
            let worktree = Path::new(&task.worktree_path);
            let dirty_or_unknown =
                check.dirty || (worktree.exists() && git::is_dirty(worktree).is_err());
            if dirty_or_unknown && !settings.force {
                continue;
            }
            let delete_branch =
                settings.delete_branch && (settings.force || check.unmerged_commits == 0);
            // The task may have been restored while earlier tasks were being swept.
            if !self.task(task.id).is_ok_and(|t| t.archived) {
                continue;
            }
            match self.delete_task(task.id, delete_branch).await {
                Ok(result) => {
                    if let Some(warning) = result.warning {
                        eprintln!("asterismd: archive cleanup of task {}: {warning}", task.id);
                    }
                }
                Err(e) => eprintln!("asterismd: archive cleanup of task {} failed: {e}", task.id),
            }
        }
        Ok(())
    }

    pub async fn restore_task(self: &Arc<Self>, task_id: i64) -> Result<Task> {
        let task = self.task(task_id)?;
        if !task.archived {
            return Ok(task);
        }
        self.off_runtime(move |d| d.restore_worktree(&task)).await?;
        self.store().set_task_active(task_id)?;
        let task = self.task(task_id)?;
        self.emit(Event::TaskChanged(task.clone()));
        if let Some(project_id) = task.project_id {
            let daemon = self.clone();
            tokio::spawn(async move {
                let _ = daemon.refresh_prs(project_id).await;
            });
        }
        Ok(task)
    }

    fn restore_worktree(&self, task: &Task) -> Result<()> {
        if task.project_id.is_none() {
            return Ok(());
        }
        let worktree = PathBuf::from(&task.worktree_path);
        let repo = self.task_repo(task)?;
        if worktree.exists() {
            let listed = git::worktrees(&repo)?
                .iter()
                .any(|w| same_path(&w.path, &task.worktree_path));
            if !listed {
                return Err(Error::new(
                    ErrorKind::InvalidParams,
                    format!(
                        "{} exists but is not a worktree of this project; move it away to restore",
                        task.worktree_path
                    ),
                ));
            }
        } else if !git::branch_exists(&repo, &task.branch) {
            return Err(Error::new(
                ErrorKind::NotFound,
                format!("branch {} no longer exists", task.branch),
            ));
        } else {
            // Tasks archived before archiving kept worktrees get theirs back from the branch.
            git::add_existing_worktree(&repo, &worktree, &task.branch)?;
        }
        Ok(())
    }

    pub async fn delete_check(self: &Arc<Self>, task_id: i64) -> Result<TaskDeleteCheck> {
        self.off_runtime(move |d| d.local_delete_check(task_id))
            .await
    }

    fn local_delete_check(&self, task_id: i64) -> Result<TaskDeleteCheck> {
        let task = self.task(task_id)?;
        if task.project_id.is_none() {
            return Ok(TaskDeleteCheck {
                dirty: false,
                branch: task.branch,
                branch_exists: false,
                unmerged_commits: 0,
                shared_with: Vec::new(),
            });
        }
        let repo = self.task_repo(&task)?;
        let worktree = Path::new(&task.worktree_path);
        let branch_exists = git::branch_exists(&repo, &task.branch);
        let shared_with = self.worktree_sharers(&task)?;
        Ok(TaskDeleteCheck {
            shared_with,
            dirty: worktree.exists() && git::is_dirty(worktree).unwrap_or(false),
            unmerged_commits: if branch_exists {
                git::unmerged_commits(&repo, &self.effective_base(&repo, &task), &task.branch)
            } else {
                0
            },
            branch: task.branch,
            branch_exists,
        })
    }

    pub async fn delete_task(
        self: &Arc<Self>,
        task_id: i64,
        delete_branch: bool,
    ) -> Result<TaskDeleteResult> {
        self.off_runtime(move |d| d.delete_local_task(task_id, delete_branch))
            .await
    }

    fn delete_local_task(&self, task_id: i64, delete_branch: bool) -> Result<TaskDeleteResult> {
        let task = self.task(task_id)?;
        let repo = match task.project_id {
            Some(id) => Some((id, self.project_path(id)?)),
            None => None,
        };
        let sessions = self.store().sessions(Some(task_id))?;
        for stored in &sessions {
            // Taken out first so the status forwarder sees it gone and reports nothing after `session.removed`.
            let live = lock(&self.live).remove(&stored.session.id);
            if let Some(live) = live {
                let _ = live.pty.force_kill();
            }
        }
        // A scratch task's worktree_path is $HOME; there is nothing on disk to clean up.
        let Some((project_id, repo)) = repo else {
            self.forget_task(task_id)?;
            return Ok(TaskDeleteResult { warning: None });
        };
        let mut warnings = Vec::new();
        let worktree = Path::new(&task.worktree_path);
        if self.worktree_sharers(&task)?.is_empty() {
            if worktree.exists() {
                if let Err(e) = git::remove_worktree(&repo, worktree, true) {
                    warnings.push(e.message);
                }
            }
            self.tidy_worktree_parents(project_id, &repo, worktree);
            if delete_branch && git::branch_exists(&repo, &task.branch) {
                if let Err(e) = git::delete_branch(&repo, &task.branch) {
                    warnings.push(e.message);
                }
            }
        }
        self.forget_task(task_id)?;
        Ok(TaskDeleteResult {
            warning: (!warnings.is_empty()).then(|| warnings.join("; ")),
        })
    }

    /// Deletes the task's rows, its sessions and notifications, and announces it.
    fn forget_task(&self, task_id: i64) -> Result<()> {
        let (sessions, removed_notifications) = {
            let store = self.store();
            let sessions = store.sessions(Some(task_id))?;
            store.delete_task_sessions(task_id)?;
            store.delete_task(task_id)?;
            (sessions, store.delete_task_notifications(task_id)?)
        };
        for id in removed_notifications {
            self.emit(Event::NotificationRemoved { id });
        }
        for stored in sessions {
            lock(&self.subagents).remove(&stored.session.id);
            self.emit(Event::SessionRemoved {
                session_id: stored.session.id,
            });
        }
        self.drop_pr(task_id);
        self.emit(Event::TaskRemoved { task_id });
        Ok(())
    }

    /// Deletes in the background under one activity, returning its id; one failure doesn't stop the rest.
    pub fn delete_tasks(self: &Arc<Self>, task_ids: &[i64], delete_branch: bool) -> Result<i64> {
        if task_ids.is_empty() {
            return Err(Error::new(ErrorKind::InvalidParams, "no tasks to delete"));
        }
        let tasks = task_ids
            .iter()
            .map(|&id| self.task(id))
            .collect::<Result<Vec<_>>>()?;
        let titles: Vec<&str> = tasks.iter().map(|t| t.title.as_str()).collect();
        let activity = self.start_activity(
            ActivityKind::DeleteTasks,
            format!("Delete {} task(s)", tasks.len()),
            None,
            &titles,
        );
        let project_id = tasks.first().and_then(|t| t.project_id);
        if tasks.iter().all(|t| t.project_id == project_id) {
            self.set_activity_refs(activity, project_id, None);
        }
        let daemon = self.clone();
        // Sequential: each delete runs git against the same repo.
        tokio::spawn(async move {
            let _guard = activity::ActivityGuard {
                daemon: &daemon,
                id: activity,
            };
            for task in tasks {
                match daemon.delete_task(task.id, delete_branch).await {
                    Ok(TaskDeleteResult { warning: None }) => {
                        daemon.advance_activity(activity, None)
                    }
                    Ok(TaskDeleteResult { warning: Some(e) }) => {
                        daemon.fail_activity_step(activity, e, false)
                    }
                    Err(e) => daemon.fail_activity_step(activity, e.message, false),
                }
            }
        });
        Ok(activity)
    }

    fn worktree_sharers(&self, task: &Task) -> Result<Vec<i64>> {
        let Some(project_id) = task.project_id else {
            return Ok(Vec::new());
        };
        Ok(self
            .store()
            .tasks(Some(project_id), true)?
            .into_iter()
            .filter(|t| {
                t.id != task.id
                    && !t.worktree_path.is_empty()
                    && same_path(&t.worktree_path, &task.worktree_path)
            })
            .map(|t| t.id)
            .collect())
    }

    pub fn project_worktrees(&self, project_id: i64) -> Result<Vec<Worktree>> {
        let repo = self.project_path(project_id)?;
        let tasks = self.store().tasks(Some(project_id), true)?;
        Ok(git::worktrees(&repo)?
            .into_iter()
            .map(|entry| {
                let owners: Vec<&Task> = tasks
                    .iter()
                    .filter(|t| same_path(&t.worktree_path, &entry.path))
                    .collect();
                Worktree {
                    task_ids: owners.iter().map(|t| t.id).collect(),
                    base_branch: owners.first().map(|t| t.base_branch.clone()),
                    path: entry.path,
                    head: entry.head,
                    branch: entry.branch,
                    is_main: entry.is_main,
                    locked: entry.locked,
                    prunable: entry.prunable,
                }
            })
            .collect())
    }

    pub fn project_worktree_sizes(&self, project_id: i64) -> Result<Vec<WorktreeSize>> {
        let repo = self.project_path(project_id)?;
        Ok(git::worktrees(&repo)?
            .into_iter()
            .map(|entry| WorktreeSize {
                bytes: git::dir_size(Path::new(&entry.path)),
                path: entry.path,
            })
            .collect())
    }

    pub fn remove_worktree(&self, project_id: i64, path: &str) -> Result<()> {
        let repo = self.project_path(project_id)?;
        let listed = self.project_worktrees(project_id)?;
        let Some(worktree) = listed.iter().find(|w| same_path(&w.path, path)) else {
            return Err(Error::new(
                ErrorKind::InvalidParams,
                format!("{path} is not a worktree of this project"),
            ));
        };
        if worktree.is_main || !worktree.task_ids.is_empty() {
            return Err(Error::new(
                ErrorKind::InvalidParams,
                format!("{path} is the main checkout or belongs to a task"),
            ));
        }
        git::remove_worktree(&repo, Path::new(&worktree.path), true)?;
        self.tidy_worktree_parents(project_id, &repo, Path::new(&worktree.path));
        Ok(())
    }

    fn tidy_worktree_parents(&self, project_id: i64, repo: &Path, worktree: &Path) {
        // Drop the store guard before worktree_root re-locks; an if-let scrutinee would hold it.
        let project = self.store().project(project_id);
        if let Ok(Some(project)) = project {
            if let Ok(root) = self.worktree_root(repo, &project) {
                remove_empty_parents(worktree, &root);
            }
        }
    }

    pub fn prune_worktrees(&self, project_id: i64) -> Result<()> {
        git::prune_worktrees(&self.project_path(project_id)?)
    }

    fn project_path(&self, project_id: i64) -> Result<PathBuf> {
        let project = self
            .store()
            .project(project_id)?
            .ok_or_else(|| not_found("project", project_id))?;
        Ok(PathBuf::from(project.path))
    }

    pub fn task_repo(&self, task: &Task) -> Result<PathBuf> {
        let project_id = task.project_id.ok_or_else(|| {
            Error::new(
                ErrorKind::InvalidParams,
                format!("task {} has no project", task.id),
            )
        })?;
        self.project_path(project_id)
    }

    pub async fn diff(self: &Arc<Self>, task_id: i64) -> Result<TaskDiffResult> {
        self.off_runtime(move |d| {
            let task = d.task(task_id)?;
            let base = d.effective_base(&d.task_repo(&task)?, &task);
            Ok(TaskDiffResult {
                patch: git::diff(Path::new(&task.worktree_path), &base)?,
            })
        })
        .await
    }

    pub async fn list_dir(self: &Arc<Self>, params: TaskListDirParams) -> Result<Vec<DirEntry>> {
        self.off_runtime(move |d| {
            let task = d.task(params.task_id)?;
            let worktree = Path::new(&task.worktree_path);
            let base = d.effective_base(&d.task_repo(&task)?, &task);
            let changed = git::changed_paths(worktree, &base).unwrap_or_default();
            files::list_dir(worktree, &params.path, &changed)
        })
        .await
    }

    pub async fn diff_stat(self: &Arc<Self>, task_id: i64) -> Result<DiffStat> {
        self.off_runtime(move |d| {
            let task = d.task(task_id)?;
            let base = d.effective_base(&d.task_repo(&task)?, &task);
            git::diff_stat(Path::new(&task.worktree_path), &base)
        })
        .await
    }

    /// The task's base, or the project's default once that base is gone (e.g. a pruned remote branch).
    fn effective_base(&self, repo: &Path, task: &Task) -> String {
        if git::resolves(repo, &task.base_branch) {
            return task.base_branch.clone();
        }
        let project = task
            .project_id
            .and_then(|id| self.store().project(id).ok().flatten());
        project
            .and_then(|p| default_base(repo, &p))
            .unwrap_or_else(|| task.base_branch.clone())
    }

    pub async fn file(self: &Arc<Self>, params: TaskFileParams) -> Result<TaskFileResult> {
        self.off_runtime(move |d| {
            let task = d.task(params.task_id)?;
            let home = std::env::var_os("HOME").map(PathBuf::from);
            files::read(
                Path::new(&task.worktree_path),
                home.as_deref(),
                &params.path,
                params.known_mtime,
            )
        })
        .await
    }

    pub fn agent_infos(&self) -> Vec<AgentInfo> {
        self.integrations
            .agents()
            .map(|(integration, agent)| AgentInfo {
                name: agent.id.clone(),
                available: agents::on_path(&agent.binary),
                display_name: agent.display_name().to_string(),
                settings: agent.settings.clone(),
                plugin: integration.spec().name.clone(),
                custom: false,
                custom_agent: None,
            })
            .chain(self.custom_agents().iter().map(|(id, custom)| {
                let agent = agents::custom_decl(id, custom);
                AgentInfo {
                    name: id.clone(),
                    available: agents::on_path(&agent.binary),
                    display_name: agent.display_name().to_string(),
                    settings: agent.settings,
                    plugin: String::new(),
                    custom: true,
                    custom_agent: Some(custom.clone()),
                }
            }))
            .collect()
    }

    fn load_custom_agents(&self) -> Result<std::collections::BTreeMap<String, CustomAgent>> {
        Ok(Config::load(&self.paths.config())?.custom_agents)
    }

    fn custom_agents(&self) -> std::collections::BTreeMap<String, CustomAgent> {
        self.load_custom_agents().unwrap_or_else(|e| {
            eprintln!("asterismd: ignoring custom agents: {}", e.message);
            Default::default()
        })
    }

    /// The integration name is `None` for custom agents.
    pub fn agent_decl(&self, name: &str) -> Option<(Option<String>, AgentDecl)> {
        agent_settings::find_decl(&self.integrations, &self.custom_agents(), name)
    }

    /// Like `agent_decl`, but a broken config.toml is an error instead of a missing agent.
    fn require_agent_decl(&self, name: &str) -> Result<(Option<String>, AgentDecl)> {
        let custom = self.load_custom_agents()?;
        agent_settings::find_decl(&self.integrations, &custom, name).ok_or_else(|| {
            Error::new(
                ErrorKind::AgentUnavailable,
                format!("agent {name} is not installed on this node"),
            )
        })
    }

    fn ensure_agent_available(&self, name: &str) -> Result<()> {
        let (_, decl) = self.require_agent_decl(name)?;
        if agents::on_path(&decl.binary) {
            Ok(())
        } else {
            Err(Error::new(
                ErrorKind::AgentUnavailable,
                format!("agent {name} is not installed on this node"),
            ))
        }
    }

    /// The argv and extra env for an agent session; `None` when the agent cannot resume.
    pub async fn agent_argv(
        &self,
        name: &str,
        mode: LaunchMode,
        prompt: Option<&str>,
        agent_ref: Option<&str>,
        cwd: &Path,
        session_name: Option<String>,
    ) -> Result<Option<(Vec<String>, Vec<(String, String)>)>> {
        let (integration, decl) = self.require_agent_decl(name)?;
        let settings =
            agent_settings::launch_settings(&self.paths, name, mode == LaunchMode::Resume)?;
        match decl.launch {
            LaunchKind::Static => {
                Ok(
                    agents::static_argv(&decl, mode, &settings.args, prompt, agent_ref)
                        .map(|argv| (argv, Vec::new())),
                )
            }
            LaunchKind::Backend => {
                let integration = integration.unwrap_or_default();
                if mode == LaunchMode::Resume && agent_ref.is_none() {
                    return Ok(None);
                }
                let params = PrepareParams {
                    agent: name.to_string(),
                    mode,
                    prompt: prompt.map(String::from),
                    agent_ref: agent_ref.map(String::from),
                    settings,
                    cwd: cwd.display().to_string(),
                    name: session_name,
                };
                let params = serde_json::to_value(params)
                    .map_err(|e| Error::new(ErrorKind::Internal, e.to_string()))?;
                let reply = self
                    .integration_call(
                        &integration,
                        protocol::method::AGENT_PREPARE,
                        params,
                        Some(self.call_timeout()),
                    )
                    .await?;
                let prepared: PrepareResult = serde_json::from_value(reply).map_err(|e| {
                    Error::new(
                        ErrorKind::PluginError,
                        format!("{integration}: unexpected agent.prepare reply: {e}"),
                    )
                })?;
                if prepared.argv.is_empty() {
                    return Err(Error::new(
                        ErrorKind::PluginError,
                        format!("{integration}: agent.prepare returned an empty command"),
                    ));
                }
                Ok(Some((prepared.argv, prepared.env)))
            }
        }
    }

    pub async fn start_session(self: &Arc<Self>, params: SessionStartParams) -> Result<Session> {
        let task = self.task(params.task_id)?;
        if task.archived {
            return Err(Error::new(
                ErrorKind::InvalidParams,
                format!("task {} is archived", task.id),
            ));
        }
        let (argv, extra_env) = match &params.kind {
            SessionKind::Agent { name } => {
                self.ensure_agent_available(name)?;
                let launched = self
                    .agent_argv(
                        name,
                        LaunchMode::Start,
                        params.prompt.as_deref(),
                        None,
                        Path::new(&task.worktree_path),
                        Some(session_name(&task)),
                    )
                    .await?;
                launched.ok_or_else(|| {
                    Error::new(
                        ErrorKind::PluginError,
                        format!("agent {name} has no start command"),
                    )
                })?
            }
            SessionKind::Shell => (
                vec![std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into())],
                Vec::new(),
            ),
            SessionKind::Command { argv } if !argv.is_empty() => (argv.clone(), Vec::new()),
            SessionKind::Command { .. } => {
                return Err(Error::new(
                    ErrorKind::InvalidParams,
                    "command argv must not be empty",
                ));
            }
        };
        let id = self
            .store()
            .insert_session(task.id, &params.kind, SessionStatus::Working)?;
        let cwd = Path::new(&task.worktree_path);
        if let Err(e) = self.spawn_live(id, &task, cwd, argv, extra_env, &params.kind) {
            self.store().set_session_status(id, SessionStatus::Exited)?;
            return Err(e);
        }
        let session = self.session(id)?;
        self.emit(Event::SessionChanged(session.clone()));
        self.touch_task(task.id);
        if let Some(project_id) = task.project_id {
            let daemon = self.clone();
            tokio::spawn(async move {
                let _ = daemon.refresh_prs(project_id).await;
            });
        }
        Ok(session)
    }

    fn spawn_live(
        self: &Arc<Self>,
        id: i64,
        task: &Task,
        cwd: &Path,
        argv: Vec<String>,
        extra_env: Vec<(String, String)>,
        kind: &SessionKind,
    ) -> Result<()> {
        let mut policy = Config::load(&self.paths.config())?.env_policy(config::agent_key(kind));
        policy.set.extend(extra_env);
        let (bin_dir, path) = tool_path()?;
        // Only a typed `claude` needs the shim; inside agents and commands it would claim their session.
        let shims = matches!(kind, SessionKind::Shell).then(|| self.shims_dir());
        let path = std::env::join_paths(shims.into_iter().chain(std::env::split_paths(&path)))
            .map_err(|e| Error::new(ErrorKind::Internal, e.to_string()))?
            .to_string_lossy()
            .into_owned();
        let fixed = [
            ("PATH".to_string(), path),
            (
                "ASTERISM_HOME".to_string(),
                self.paths.home.display().to_string(),
            ),
            (
                "ASTERISM_SOCKET".to_string(),
                self.paths.socket().display().to_string(),
            ),
            (
                "ASTERISM_CLI".to_string(),
                bin_dir.join("asterism").display().to_string(),
            ),
            ("ASTERISM_TASK".to_string(), task.id.to_string()),
            ("ASTERISM_SESSION".to_string(), id.to_string()),
        ];
        let inherited = std::env::vars_os()
            .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)));
        let mut env = config::session_env(inherited, &policy, &fixed);
        let zdotdir = self.zsh_dir();
        let is_zsh = argv
            .first()
            .is_some_and(|a| Path::new(a).file_name() == Some("zsh".as_ref()));
        if matches!(kind, SessionKind::Shell) && is_zsh && zdotdir.join(".zshrc").is_file() {
            use_zsh_integration(&mut env, &zdotdir);
        }
        let pty = Pty::spawn(SpawnSpec {
            argv,
            cwd: cwd.to_path_buf(),
            env,
            rows: DEFAULT_ROWS,
            cols: DEFAULT_COLS,
        })?;
        let (status_tx, mut status_rx) = watch::channel(SessionStatus::Working);
        let live = Arc::new(LiveSession {
            pty: pty.clone(),
            status: Arc::new(status_tx),
            hooks_active: Arc::new(AtomicBool::new(false)),
            last_output: Arc::new(Mutex::new(tokio::time::Instant::now())),
            hibernating: AtomicBool::new(false),
            stopping: AtomicBool::new(false),
        });
        lock(&self.live).insert(id, live.clone());
        let decl = match kind {
            SessionKind::Agent { name } => self.agent_decl(name).map(|(_, d)| d),
            _ => None,
        };
        let waiting_patterns: Arc<[String]> = decl
            .as_ref()
            .map(|d| d.waiting_patterns.clone())
            .unwrap_or_default()
            .into();
        let marker = decl.and_then(|d| d.background_marker);
        let busy = {
            let daemon = self.clone();
            let pty = pty.clone();
            move || {
                daemon.has_running_subagents(id)
                    || marker.as_deref().is_some_and(|m| {
                        pty.pid().is_some_and(|pid| proc_stats::runs_marked(pid, m))
                    })
            }
        };
        tokio::spawn(status::track(
            pty.clone(),
            waiting_patterns,
            live.status.clone(),
            live.hooks_active.clone(),
            live.last_output.clone(),
            Arc::new(busy),
        ));

        let daemon = self.clone();
        tokio::spawn(async move {
            while status_rx.changed().await.is_ok() {
                let mut status = *status_rx.borrow_and_update();
                if status == SessionStatus::Exited {
                    // Stored before leaving `live` so `read` always finds one of the two.
                    let text = last_lines(&pty.history(), SCROLLBACK_LINES);
                    let _ = daemon.store().set_session_last_text(id, &text);
                    // Already taken by `remove_session`, which emits `session.removed`; nothing may follow.
                    let Some(live) = lock(&daemon.live).remove(&id) else {
                        break;
                    };
                    // An agent signalled from outside (OS shutdown, logout) was not quit on purpose; keep it resumable.
                    let killed_outside = !live.stopping.load(Ordering::Relaxed)
                        && pty.killed_by_signal()
                        && daemon.store().session(id).ok().flatten().is_some_and(|s| {
                            matches!(s.session.kind, SessionKind::Agent { .. })
                                && s.agent_ref.is_some()
                        });
                    if live.hibernating.load(Ordering::Relaxed) || killed_outside {
                        status = SessionStatus::Hibernated;
                    }
                    daemon.end_subagents(id);
                }
                daemon.apply_session_status(id, status);
                if matches!(status, SessionStatus::Exited | SessionStatus::Hibernated) {
                    break;
                }
            }
        });
        Ok(())
    }

    /// Records a session's new status and tells clients; shared by local sessions and machine mirrors.
    pub(crate) fn apply_session_status(&self, session_id: i64, status: SessionStatus) {
        let Ok(Some(stored)) = self.store().session(session_id) else {
            return;
        };
        let task_id = stored.session.task_id;
        let _ = self.store().set_session_status(session_id, status);
        self.emit(Event::SessionStatusChanged { session_id, status });
        self.track_waiting(session_id, task_id, status);
        self.touch_task(task_id);
    }

    pub fn notifications(&self) -> Result<Vec<NotificationEntry>> {
        Ok(self.store().notifications()?)
    }

    pub fn read_notification(&self, id: i64) -> Result<()> {
        let read = self.store().mark_notification_read(id)?;
        if let Some(entry) = read {
            self.emit(Event::NotificationChanged(entry));
        }
        Ok(())
    }

    pub fn read_all_notifications(&self) -> Result<()> {
        let read = self.store().mark_all_notifications_read()?;
        for entry in read {
            self.emit(Event::NotificationChanged(entry));
        }
        Ok(())
    }

    /// Best effort like `touch_task`: notification bookkeeping must not break the session.
    fn track_waiting(&self, session_id: i64, task_id: i64, status: SessionStatus) {
        let changed = if status == SessionStatus::WaitingInput {
            self.open_waiting(session_id, task_id)
        } else {
            self.store().resolve_waiting(session_id).map_err(Into::into)
        };
        match changed {
            Ok(Some(entry)) => self.emit(Event::NotificationChanged(entry)),
            Ok(None) => {}
            Err(e) => eprintln!(
                "asterismd: notification for session {session_id}: {}",
                e.message
            ),
        }
    }

    fn open_waiting(&self, session_id: i64, task_id: i64) -> Result<Option<NotificationEntry>> {
        if self.store().active_waiting(session_id)?.is_some() {
            return Ok(None);
        }
        let task = self.task(task_id)?;
        let project = match task.project_id {
            Some(id) => self.store().project(id)?,
            None => None,
        };
        let entry = self.store().insert_notification(
            NOTIFICATION_KIND_WAITING,
            Some(task_id),
            Some(session_id),
            Some(&task.title),
            project.as_ref().map(|p| p.name.as_str()),
        )?;
        Ok(Some(entry))
    }

    /// Best effort: a failed timestamp update must not break the session it reports on.
    fn touch_task(&self, task_id: i64) {
        let touched = {
            let store = self.store();
            store.touch_task(task_id).and_then(|()| store.task(task_id))
        };
        if let Ok(Some(task)) = touched {
            self.emit(Event::TaskChanged(task));
        }
    }

    fn live(&self, id: i64) -> Result<Arc<LiveSession>> {
        lock(&self.live)
            .get(&id)
            .cloned()
            .ok_or_else(|| Error::new(ErrorKind::NotFound, format!("session {id} is not running")))
    }

    pub fn stats(&self, params: NodeStatsParams) -> NodeStats {
        let sessions: Vec<(i64, u32)> = lock(&self.live)
            .iter()
            .filter_map(|(id, live)| Some((*id, live.pty.pid()?)))
            .collect();
        let mut cpu = lock(&self.cpu);
        let mut measure = |pids: &[u32]| {
            let (memory_bytes, cpu_percent) = cpu.measure(pids);
            ProcStats {
                memory_bytes,
                cpu_percent,
            }
        };
        let stats = NodeStats {
            daemon: measure(&[std::process::id()]),
            sessions: sessions
                .into_iter()
                .map(|(session_id, pid)| SessionStats {
                    session_id,
                    stats: measure(&proc_stats::tree(pid)),
                })
                .collect(),
            processes: params
                .pids
                .into_iter()
                .map(|pid| PidStats {
                    pid,
                    stats: measure(&[pid]),
                })
                .collect(),
        };
        cpu.finish();
        stats
    }

    pub fn session(&self, id: i64) -> Result<Session> {
        self.store()
            .session(id)?
            .map(|s| s.session)
            .ok_or_else(|| not_found("session", id))
    }

    pub fn sessions(&self, task_id: Option<i64>) -> Result<Vec<Session>> {
        let store = self.store();
        let mut sessions = Vec::new();
        for StoredSession {
            mut session,
            agent_ref,
            ..
        } in store.sessions(task_id)?
        {
            // What `recover()` resumes.
            let archived = store.task(session.task_id)?.is_none_or(|t| t.archived);
            session.resumable = Some(
                matches!(session.kind, SessionKind::Agent { .. })
                    && agent_ref.is_some()
                    && !archived,
            );
            sessions.push(session);
        }
        Ok(sessions)
    }

    pub fn agent_config(&self, agent: &str) -> Result<AgentConfig> {
        agent_settings::load(&self.paths, &self.integrations, agent)
    }

    pub fn agent_config_raw(&self, agent: &str) -> Result<AgentConfigRaw> {
        agent_settings::load_raw(&self.paths, &self.integrations, agent)
    }

    pub fn set_agent_config(&self, agent: &str, config: &AgentConfig) -> Result<()> {
        agent_settings::save(&self.paths, &self.integrations, agent, config)
    }

    pub fn set_custom_agent(&self, id: &str, agent: &CustomAgent, replace: bool) -> Result<()> {
        agent_settings::set_custom(&self.paths, &self.integrations, id, agent, replace)
    }

    pub fn remove_custom_agent(&self, id: &str) -> Result<()> {
        agent_settings::remove_custom(&self.paths, id)
    }

    /// Stops the session if it still runs, then forgets it entirely.
    pub async fn remove_session(&self, id: i64) -> Result<()> {
        let _waking = self.waking.lock().await;
        let task_id = self.session(id)?.task_id;
        // Taken out first so the status forwarder sees it gone and reports nothing after `session.removed`.
        let live = lock(&self.live).remove(&id);
        if let Some(live) = live {
            let mut status = live.status.subscribe();
            let _ = live.pty.kill();
            let exited = tokio::time::timeout(
                REMOVE_GRACE,
                status.wait_for(|s| *s == SessionStatus::Exited),
            )
            .await
            .is_ok_and(|r| r.is_ok());
            if !exited && !*live.pty.exited().borrow() {
                let _ = live.pty.force_kill();
            }
        }
        self.track_waiting(id, task_id, SessionStatus::Exited);
        self.store().delete_session(id)?;
        lock(&self.subagents).remove(&id);
        self.emit(Event::SessionRemoved { session_id: id });
        Ok(())
    }

    pub async fn kill_session(&self, id: i64) -> Result<()> {
        let live = self.live(id)?;
        live.stopping.store(true, Ordering::Relaxed);
        Ok(live.pty.kill()?)
    }

    pub async fn send(self: &Arc<Self>, params: SessionSendParams) -> Result<()> {
        let woke = self.live(params.session_id).is_err();
        let live = self.live_or_wake(params.session_id).await?;
        if woke {
            let mut status = live.status.subscribe();
            let ready = tokio::time::timeout(
                WAKE_READY_TIMEOUT,
                status.wait_for(|s| matches!(s, SessionStatus::Idle | SessionStatus::Exited)),
            )
            .await
            .is_ok_and(|s| s.is_ok_and(|s| *s == SessionStatus::Idle));
            if !ready {
                return Err(Error::new(
                    ErrorKind::Timeout,
                    "session did not become ready after wake",
                ));
            }
        }
        write_blocking(&live.pty, params.text.into_bytes()).await?;
        if params.submit {
            tokio::time::sleep(SUBMIT_DELAY).await;
            write_blocking(&live.pty, b"\r".to_vec()).await?;
            // Hook sessions stay idle until UserPromptSubmit arrives; a `wait --until idle` right after must not pass.
            if live.hooks_active.load(Ordering::Relaxed) {
                set_unless_exited(&live.status, SessionStatus::Working);
            }
        }
        Ok(())
    }

    pub async fn resize(&self, params: SessionResizeParams) -> Result<()> {
        if params.rows == 0 || params.cols == 0 {
            return Err(Error::new(
                ErrorKind::InvalidParams,
                "rows and cols must be at least 1",
            ));
        }
        Ok(self
            .live(params.session_id)?
            .pty
            .resize(params.rows, params.cols)?)
    }

    pub async fn read(&self, params: SessionReadParams) -> Result<SessionReadResult> {
        let id = params.session_id;
        let text = match self.live(id) {
            Ok(live) => live.pty.history(),
            Err(_) => self
                .store()
                .session_last_text(id)?
                .ok_or_else(|| not_found("session", id))?
                .unwrap_or_default(),
        };
        Ok(SessionReadResult {
            text: last_lines(&text, params.lines),
        })
    }

    pub async fn attach(
        self: &Arc<Self>,
        session_id: i64,
    ) -> Result<(Snapshot, broadcast::Receiver<Vec<u8>>)> {
        Ok(self.live_or_wake(session_id).await?.pty.attach())
    }

    pub async fn wait(&self, params: SessionWaitParams) -> Result<SessionStatus> {
        let mut rx = match self.live(params.session_id) {
            Ok(live) => live.status.subscribe(),
            Err(_) => return Ok(self.session(params.session_id)?.status),
        };
        let until = params.until;
        let reached = rx.wait_for(|s| *s == until || *s == SessionStatus::Exited);
        let outcome = match params.timeout_ms {
            Some(ms) => tokio::time::timeout(Duration::from_millis(ms), reached)
                .await
                .map_err(|_| {
                    Error::new(
                        ErrorKind::Timeout,
                        format!(
                            "session {} did not reach {until:?} within {ms} ms",
                            params.session_id
                        ),
                    )
                })?,
            None => reached.await,
        };
        Ok(outcome.map(|s| *s).unwrap_or(SessionStatus::Exited))
    }

    /// Asks the subscribed apps to open `url` in the user's browser.
    pub fn open_url(&self, params: SessionOpenUrlParams) -> Result<()> {
        // The URL can come from a machine; other schemes would launch arbitrary local handlers.
        if !["http://", "https://"]
            .iter()
            .any(|scheme| params.url.starts_with(scheme))
        {
            return Err(Error::new(
                ErrorKind::InvalidParams,
                "only http and https URLs can be opened",
            ));
        }
        self.emit(Event::SessionOpenUrl {
            session_id: params.session_id,
            url: params.url,
        });
        Ok(())
    }

    pub fn hook(&self, params: SessionHookParams) -> Result<()> {
        let live = self.live(params.session_id)?;
        live.hooks_active
            .store(params.event != HookEvent::SessionEnd, Ordering::Relaxed);
        if let Some(next) = status::hook_status(params.event) {
            set_unless_exited(&live.status, next);
        }
        if let Some(agent_ref) = params.agent_ref {
            self.store()
                .set_session_agent_ref(params.session_id, &agent_ref)?;
        }
        if let Some(subagent) = params.subagent {
            if matches!(
                params.event,
                HookEvent::SubagentStart | HookEvent::SubagentStop
            ) {
                self.subagent_hook(params.session_id, params.event, subagent);
            }
        }
        Ok(())
    }

    /// The agent's name when the session is an agent that supports hibernation.
    fn hibernatable_agent<'a>(&self, kind: &'a SessionKind) -> Option<&'a str> {
        let SessionKind::Agent { name } = kind else {
            return None;
        };
        let (_, decl) = self.agent_decl(name)?;
        decl.settings
            .contains(&AgentSettingKind::Hibernate)
            .then_some(name.as_str())
    }

    fn hibernate_after(&self, config: &Config, kind: &SessionKind) -> Option<Duration> {
        let name = self.hibernatable_agent(kind)?;
        let minutes = config.agents.get(name).and_then(|a| a.hibernate_after_min);
        hibernate::timeout(minutes, self.options.hibernate_minute)
    }

    /// Kills idle, unattached agent processes; their forwarder records them as `Hibernated`.
    pub fn hibernate_idle(&self) -> Result<()> {
        let live: Vec<(i64, Arc<LiveSession>)> = lock(&self.live)
            .iter()
            .map(|(id, live)| (*id, live.clone()))
            .collect();
        if live.is_empty() {
            return Ok(());
        }
        let config = Config::load(&self.paths.config())?;
        let stored: HashMap<i64, StoredSession> = self
            .store()
            .sessions(None)?
            .into_iter()
            .map(|s| (s.session.id, s))
            .collect();
        for (id, session) in live {
            let Some(stored) = stored.get(&id) else {
                continue;
            };
            let quiet_for = lock(&session.last_output).elapsed();
            let candidate = hibernate::should_hibernate(
                *session.status.borrow(),
                quiet_for,
                session.pty.receivers() > 1,
                stored.agent_ref.is_some(),
                self.hibernate_after(&config, &stored.session.kind),
            );
            if candidate {
                // ponytail: a client attaching between this check and the kill sees its stream end; the next attach wakes the session.
                session.hibernating.store(true, Ordering::Relaxed);
                let _ = session.pty.kill();
            }
        }
        Ok(())
    }

    /// Hibernates quiet, unattached shells running an idle agent; they become that agent's session and resume as it.
    pub async fn hibernate_shells(&self) -> Result<()> {
        let live: Vec<(i64, Arc<LiveSession>)> = lock(&self.live)
            .iter()
            .map(|(id, live)| (*id, live.clone()))
            .collect();
        if live.is_empty() {
            return Ok(());
        }
        let config = Config::load(&self.paths.config())?;
        let shells: Vec<i64> = self
            .store()
            .sessions(None)?
            .into_iter()
            .filter(|s| s.session.kind == SessionKind::Shell)
            .map(|s| s.session.id)
            .collect();
        let agents = self.hibernatable_agents();
        for (id, session) in live {
            if !shells.contains(&id) || session.pty.receivers() > 1 {
                continue;
            }
            self.hibernate_shell(id, &session, &agents, Some(&config))
                .await?;
        }
        Ok(())
    }

    /// (integration, agent id, background marker) of every agent that supports hibernation.
    fn hibernatable_agents(&self) -> Vec<(String, String, Option<String>)> {
        self.integrations
            .agents()
            .filter(|(_, decl)| decl.settings.contains(&AgentSettingKind::Hibernate))
            .map(|(integration, decl)| {
                (
                    integration.spec().name.clone(),
                    decl.id.clone(),
                    decl.background_marker.clone(),
                )
            })
            .collect()
    }

    /// Hibernates the shell if it runs an idle agent; with a `config` only once the agent's timeout has passed.
    async fn hibernate_shell(
        &self,
        id: i64,
        session: &LiveSession,
        agents: &[(String, String, Option<String>)],
        config: Option<&Config>,
    ) -> Result<()> {
        let Some(pid) = session.pty.pid() else {
            return Ok(());
        };
        let quiet_for = lock(&session.last_output).elapsed();
        let pids = proc_stats::tree(pid);
        for (integration, agent, marker) in agents {
            let kind = SessionKind::Agent {
                name: agent.clone(),
            };
            if let Some(config) = config {
                let quiet = self
                    .hibernate_after(config, &kind)
                    .is_some_and(|after| quiet_for >= after);
                if !quiet {
                    continue;
                }
            }
            let params = serde_json::to_value(DetectParams {
                agent: agent.clone(),
                pids: pids.clone(),
            })
            .map_err(|e| Error::new(ErrorKind::Internal, e.to_string()))?;
            // Integrations without `agent.detect` answer with an error and simply never match.
            let Ok(reply) = self
                .integration_call(
                    integration,
                    protocol::method::AGENT_DETECT,
                    params,
                    Some(self.call_timeout()),
                )
                .await
            else {
                continue;
            };
            let Ok(Some(detected)) = serde_json::from_value::<Option<Detected>>(reply) else {
                continue;
            };
            if detected.idle
                && !marker
                    .as_deref()
                    .is_some_and(|m| proc_stats::runs_marked(pid, m))
            {
                {
                    let store = self.store();
                    if let Some(cwd) = proc_stats::cwd(pid).as_deref().and_then(Path::to_str) {
                        store.set_session_cwd(id, cwd)?;
                    }
                    store.set_session_shell_origin(id, true)?;
                    store.set_session_kind(id, &kind)?;
                    store.set_session_agent_ref(id, &detected.agent_ref)?;
                }
                session.hibernating.store(true, Ordering::Relaxed);
                let _ = session.pty.kill();
                self.emit(Event::SessionChanged(self.session(id)?));
            }
            break;
        }
        Ok(())
    }

    /// Remembers each live shell's directory so a restart can reopen it there.
    pub fn record_shell_cwds(&self) -> Result<()> {
        let pids: HashMap<i64, u32> = lock(&self.live)
            .iter()
            .filter_map(|(id, live)| Some((*id, live.pty.pid()?)))
            .collect();
        let store = self.store();
        for stored in store.sessions(None)? {
            if stored.session.kind != SessionKind::Shell {
                continue;
            }
            let Some(&pid) = pids.get(&stored.session.id) else {
                continue;
            };
            if let Some(cwd) = proc_stats::cwd(pid).as_deref().and_then(Path::to_str) {
                store.set_session_cwd(stored.session.id, cwd)?;
            }
        }
        Ok(())
    }

    pub async fn hibernate_loop(self: Arc<Self>) {
        loop {
            tokio::time::sleep(self.options.hibernate_minute).await;
            if let Err(e) = self.record_shell_cwds() {
                eprintln!("asterismd: recording shell directories failed: {e}");
            }
            if let Err(e) = self.hibernate_idle() {
                eprintln!("asterismd: hibernation sweep failed: {e}");
            }
            if let Err(e) = self.hibernate_shells().await {
                eprintln!("asterismd: shell hibernation sweep failed: {e}");
            }
        }
    }

    async fn resume_argv(
        &self,
        kind: &SessionKind,
        agent_ref: Option<&str>,
        task: &Task,
        cwd: &Path,
    ) -> Result<Option<(Vec<String>, Vec<(String, String)>)>> {
        match kind {
            SessionKind::Agent { name } => {
                self.agent_argv(
                    name,
                    LaunchMode::Resume,
                    None,
                    agent_ref,
                    cwd,
                    Some(session_name(task)),
                )
                .await
            }
            _ => Ok(None),
        }
    }

    /// Restarts a hibernated session; anything else that is not live stays an error.
    async fn wake(self: &Arc<Self>, id: i64) -> Result<Arc<LiveSession>> {
        // ponytail: one lock for all wakes; per-session locks if many sessions wake at once.
        let _guard = self.waking.lock().await;
        if let Ok(live) = self.live(id) {
            return Ok(live);
        }
        let stored = self
            .store()
            .session(id)?
            .ok_or_else(|| not_found("session", id))?;
        let session = &stored.session;
        if session.status != SessionStatus::Hibernated {
            return self.live(id);
        }
        let task = self.task(session.task_id)?;
        let cwd = session_cwd(&stored, &task);
        let resumed = if task.archived {
            Err(Error::new(
                ErrorKind::InvalidParams,
                format!("task {} is archived", task.id),
            ))
        } else {
            match self
                .resume_argv(&session.kind, stored.agent_ref.as_deref(), &task, &cwd)
                .await
            {
                Ok(Some((argv, env))) => {
                    // The integration call above can take a while; the session may have been removed or archived meanwhile.
                    let still_asleep = self
                        .store()
                        .session(id)?
                        .is_some_and(|s| s.session.status == SessionStatus::Hibernated);
                    if !still_asleep || self.task(task.id)?.archived {
                        return self.live(id);
                    }
                    if stored.shell_origin {
                        self.wake_as_shell(id, &task, &cwd, argv, env)
                    } else {
                        self.spawn_live(id, &task, &cwd, argv, env, &session.kind)
                    }
                }
                Ok(None) => Err(Error::new(
                    ErrorKind::PluginError,
                    format!("session {id} cannot be resumed"),
                )),
                Err(e) => Err(e),
            }
        };
        let status = if resumed.is_ok() {
            SessionStatus::Working
        } else {
            SessionStatus::Exited
        };
        self.store().set_session_status(id, status)?;
        self.emit(Event::SessionStatusChanged {
            session_id: id,
            status,
        });
        if let Err(e) = &resumed {
            eprintln!("asterismd: could not wake session {id}: {e}");
        }
        resumed?;
        self.live(id)
    }

    /// Resumes the agent inside the user's shell, which takes over the pane once the agent quits.
    fn wake_as_shell(
        self: &Arc<Self>,
        id: i64,
        task: &Task,
        cwd: &Path,
        argv: Vec<String>,
        env: Vec<(String, String)>,
    ) -> Result<()> {
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
        let agent: Vec<String> = argv.iter().map(|a| quote(a)).collect();
        let command = format!("{}; exec {}", agent.join(" "), quote(&shell));
        {
            let store = self.store();
            store.set_session_kind(id, &SessionKind::Shell)?;
            store.set_session_shell_origin(id, false)?;
        }
        self.emit(Event::SessionChanged(self.session(id)?));
        let argv = vec![shell, "-c".into(), command];
        self.spawn_live(id, task, cwd, argv, env, &SessionKind::Shell)
    }

    async fn live_or_wake(self: &Arc<Self>, id: i64) -> Result<Arc<LiveSession>> {
        match self.live(id) {
            Ok(live) => Ok(live),
            Err(_) => self.wake(id).await,
        }
    }

    pub async fn subagents(&self, session_id: i64) -> Result<Vec<Subagent>> {
        Ok(lock(&self.subagents)
            .get(&session_id)
            .map(|s| s.list.clone())
            .unwrap_or_default())
    }

    fn subagent_hook(&self, session_id: i64, event: HookEvent, hook: SubagentHook) {
        let changed = {
            let mut all = lock(&self.subagents);
            let state = all.entry(session_id).or_default();
            if let (HookEvent::SubagentStart, Some(alias)) = (event, &hook.alias) {
                state.aliases.insert(alias.clone(), hook.id.clone());
            }
            let id = match event {
                HookEvent::SubagentStop if !state.list.iter().any(|s| s.id == hook.id) => {
                    state.aliases.get(&hook.id).unwrap_or(&hook.id).clone()
                }
                _ => hook.id.clone(),
            };
            let list = &mut state.list;
            let existing = list.iter_mut().find(|s| s.id == id);
            match (event, existing) {
                (HookEvent::SubagentStart, None) => {
                    let subagent = Subagent {
                        id: hook.id,
                        parent_id: hook.parent_id,
                        kind: hook.kind,
                        description: hook.description,
                        status: SubagentStatus::Running,
                        started_at: unix_now(),
                        ended_at: None,
                    };
                    list.push(subagent.clone());
                    Some(Event::SubagentStarted {
                        session_id,
                        subagent,
                    })
                }
                (HookEvent::SubagentStop, Some(s)) if s.status == SubagentStatus::Running => {
                    s.status = if hook.failed {
                        SubagentStatus::Failed
                    } else {
                        SubagentStatus::Done
                    };
                    s.ended_at = Some(unix_now());
                    Some(Event::SubagentUpdated {
                        session_id,
                        subagent: s.clone(),
                    })
                }
                _ => None,
            }
        };
        if let Some(event) = changed {
            self.emit(event);
        }
    }

    // ponytail: one whose end is never reported keeps the session working.
    fn has_running_subagents(&self, session_id: i64) -> bool {
        lock(&self.subagents)
            .get(&session_id)
            .is_some_and(|s| s.list.iter().any(|a| a.status == SubagentStatus::Running))
    }

    fn end_subagents(&self, session_id: i64) {
        let ended: Vec<Subagent> = {
            let mut all = lock(&self.subagents);
            let Some(state) = all.get_mut(&session_id) else {
                return;
            };
            let now = unix_now();
            state
                .list
                .iter_mut()
                .filter(|s| s.status == SubagentStatus::Running)
                .map(|s| {
                    s.status = SubagentStatus::Ended;
                    s.ended_at = Some(now);
                    s.clone()
                })
                .collect()
        };
        for subagent in ended {
            self.emit(Event::SubagentUpdated {
                session_id,
                subagent,
            });
        }
    }

    pub async fn recover(self: &Arc<Self>) -> Result<()> {
        let stored = self.store().sessions(None)?;
        for stored in stored {
            let session = &stored.session;
            if self.respawn_scratch_shell(&stored)? {
                continue;
            }
            if matches!(
                session.status,
                SessionStatus::Exited | SessionStatus::Hibernated
            ) {
                continue;
            }
            let resumed = match self.task(session.task_id) {
                Ok(task) if !task.archived => {
                    let cwd = session_cwd(&stored, &task);
                    let resume = self
                        .resume_argv(&session.kind, stored.agent_ref.as_deref(), &task, &cwd)
                        .await;
                    match resume {
                        Ok(Some((argv, env))) => {
                            let spawned =
                                self.spawn_live(session.id, &task, &cwd, argv, env, &session.kind);
                            if let Err(e) = &spawned {
                                eprintln!(
                                    "asterismd: could not resume session {}: {e}",
                                    session.id
                                );
                            }
                            spawned.is_ok()
                        }
                        Ok(None) => false,
                        Err(e) => {
                            eprintln!("asterismd: could not resume session {}: {e}", session.id);
                            false
                        }
                    }
                }
                Ok(_) => false,
                Err(e) => {
                    eprintln!(
                        "asterismd: could not resume session {}: task lookup failed: {e}",
                        session.id
                    );
                    false
                }
            };
            if !resumed {
                self.store()
                    .set_session_status(session.id, SessionStatus::Exited)?;
                // A hub may have listed this session before the write; its mirror follows the event.
                self.emit(Event::SessionStatusChanged {
                    session_id: session.id,
                    status: SessionStatus::Exited,
                });
            }
        }
        Ok(())
    }

    /// Restarts a scratch area's shell; Exited ones too, since a pane the user closed has no row left.
    fn respawn_scratch_shell(self: &Arc<Self>, stored: &StoredSession) -> Result<bool> {
        let session = &stored.session;
        if session.kind != SessionKind::Shell || session.status == SessionStatus::Hibernated {
            return Ok(false);
        }
        let Ok(task) = self.task(session.task_id) else {
            return Ok(false);
        };
        if task.project_id.is_some() || task.archived {
            return Ok(false);
        }
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
        let cwd = session_cwd(stored, &task);
        let argv = vec![shell];
        if let Err(e) = self.spawn_live(
            session.id,
            &task,
            &cwd,
            argv,
            Vec::new(),
            &SessionKind::Shell,
        ) {
            eprintln!("asterismd: could not respawn shell {}: {e}", session.id);
            return Ok(false);
        }
        self.store()
            .set_session_status(session.id, SessionStatus::Working)?;
        self.emit(Event::SessionStatusChanged {
            session_id: session.id,
            status: SessionStatus::Working,
        });
        Ok(true)
    }
}

/// Where a session resumes: the directory it was hibernated in while that still exists, else its task's worktree.
fn session_cwd(stored: &StoredSession, task: &Task) -> PathBuf {
    stored
        .cwd
        .as_deref()
        .map(PathBuf::from)
        .filter(|dir| dir.is_dir())
        .unwrap_or_else(|| PathBuf::from(&task.worktree_path))
}

fn set_unless_exited(status: &watch::Sender<SessionStatus>, next: SessionStatus) {
    status.send_if_modified(|current| {
        let changed = *current != next && *current != SessionStatus::Exited;
        if changed {
            *current = next;
        }
        changed
    });
}

async fn write_blocking(pty: &Arc<Pty>, data: Vec<u8>) -> Result<()> {
    let pty = pty.clone();
    tokio::task::spawn_blocking(move || pty.write(&data))
        .await
        .map_err(|e| Error::new(ErrorKind::Internal, format!("pty write task failed: {e}")))??;
    Ok(())
}

fn invalid_params(message: impl Into<String>) -> Error {
    Error::new(ErrorKind::InvalidParams, message)
}

fn validated_workspace_text(name: &str, label: &str) -> Result<(String, String)> {
    let (name, label) = (name.trim(), label.trim());
    if name.is_empty() {
        return Err(invalid_params("workspace name must not be empty"));
    }
    if !(1..=2).contains(&label.chars().count()) {
        return Err(invalid_params("workspace label must be 1-2 characters"));
    }
    Ok((name.to_string(), label.to_string()))
}

fn validated_color(color: &str) -> Result<String> {
    let color = color.trim();
    if color.is_empty() || WORKSPACE_COLORS.contains(&color) {
        Ok(color.to_string())
    } else {
        Err(invalid_params(format!("unknown workspace color {color}")))
    }
}

/// Cycles through the palette once every color is taken.
fn next_free_color(existing: &[Workspace]) -> String {
    WORKSPACE_COLORS
        .iter()
        .find(|c| !existing.iter().any(|w| w.color == **c))
        .unwrap_or(&WORKSPACE_COLORS[existing.len() % WORKSPACE_COLORS.len()])
        .to_string()
}

fn not_found(what: &str, id: i64) -> Error {
    Error::new(ErrorKind::NotFound, format!("{what} {id} not found"))
}

/// origin's default branch, else the checked-out branch; `None` when nothing points to a commit.
fn automatic_base(repo: &Path) -> Option<String> {
    git::remote_head(repo, "origin")
        .into_iter()
        .chain(["origin/main".to_string(), "origin/master".to_string()])
        .chain(git::base_ref(repo).ok())
        .find(|b| git::resolves(repo, b))
}

fn default_base(repo: &Path, project: &Project) -> Option<String> {
    project
        .default_base
        .clone()
        .filter(|b| git::resolves(repo, b))
        .or_else(|| automatic_base(repo))
}

fn slug_text(text: &str) -> String {
    let mut slug = String::new();
    for c in text.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            slug.push(c);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    slug.trim_end_matches('-').to_string()
}

/// Removes the directories `branch/with/slashes` left between a removed worktree and `root`, while they are empty.
fn remove_empty_parents(worktree: &Path, root: &Path) {
    for dir in worktree
        .ancestors()
        .skip(1)
        .take_while(|d| *d != root && d.starts_with(root))
    {
        if std::fs::remove_dir(dir).is_err() {
            break;
        }
    }
}

fn checked_out_elsewhere(branch: &str, e: Error) -> Error {
    if e.message.contains("already checked out") || e.message.contains("already used by worktree") {
        Error::new(
            ErrorKind::BranchExists,
            format!("branch `{branch}` is already checked out in another worktree"),
        )
    } else {
        e
    }
}

pub fn slugify(id: i64, title: &str) -> String {
    let slug: String = slug_text(title).chars().take(SLUG_MAX).collect();
    let slug = slug.trim_end_matches('-');
    if slug.is_empty() {
        id.to_string()
    } else {
        format!("{id}-{slug}")
    }
}

pub fn scratch_title(taken: &[String]) -> String {
    (1..)
        .map(|n| format!("Terminal {n}"))
        .find(|title| !taken.contains(title))
        .unwrap_or_default()
}

/// Issue tasks usually carry the key in their title already, so it is only prefixed when missing.
pub fn session_name(task: &Task) -> String {
    match &task.issue {
        Some(issue)
            if !task
                .title
                .to_lowercase()
                .contains(&issue.key.to_lowercase()) =>
        {
            format!("{} {}", issue.key, task.title)
        }
        _ => task.title.clone(),
    }
}

/// `<key>-<title>` as a branch-safe slug; empty when neither has letters or digits.
pub fn issue_name(key: &str, title: &str) -> String {
    let joined = [slug_text(key), slug_text(title)]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let cut: String = joined.chars().take(ISSUE_NAME_MAX).collect();
    cut.trim_end_matches('-').to_string()
}

pub fn issue_prompt(issue: &Issue) -> String {
    let mut description = issue.description.trim();
    if description.len() > PROMPT_DESCRIPTION_MAX {
        let mut end = PROMPT_DESCRIPTION_MAX;
        while !description.is_char_boundary(end) {
            end -= 1;
        }
        description = &description[..end];
    }
    let mut prompt = format!("# {}\n\n{}", issue.title, issue.url);
    if !description.is_empty() {
        prompt.push_str("\n\n");
        prompt.push_str(description);
    }
    prompt
}

pub fn last_lines(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.trim_end().lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

/// git prints worktree paths with symlinks resolved (`/private/var` on macOS), tasks store them as created.
fn same_path(a: &str, b: &str) -> bool {
    let canonical = |p: &str| std::fs::canonicalize(p).unwrap_or_else(|_| PathBuf::from(p));
    a == b || canonical(a) == canonical(b)
}

/// Resolved at start: a service runs the daemon through `bin/current`, which an update re-points later.
fn running_exe() -> String {
    std::env::current_exe()
        .map(|p| {
            std::fs::canonicalize(&p)
                .unwrap_or(p)
                .to_string_lossy()
                .into_owned()
        })
        .unwrap_or_default()
}

/// Debug builds can report the old machine role, so tests can run a daemon as built before managed servers.
fn role() -> Role {
    #[cfg(debug_assertions)]
    if std::env::var("ASTERISM_TEST_ROLE").as_deref() == Ok("machine") {
        return Role::Machine;
    }
    Role::Node
}

/// Debug builds can pretend to be another version, so tests can run an older machine daemon.
fn proto_version() -> u32 {
    #[cfg(debug_assertions)]
    if let Some(version) = std::env::var("ASTERISM_TEST_PROTO_VERSION")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        return version;
    }
    PROTO_VERSION
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zsh_integration_remembers_the_user_zdotdir() {
        let vars = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        let get = |env: &[(String, String)], key: &str| {
            let found: Vec<_> = env.iter().filter(|(k, _)| k == key).collect();
            assert_eq!(found.len(), 1, "{key}");
            found[0].1.clone()
        };
        let mut env = vars(&[("HOME", "/h"), ("ZDOTDIR", "/u")]);
        use_zsh_integration(&mut env, Path::new("/z"));
        assert_eq!(get(&env, "ZDOTDIR"), "/z");
        assert_eq!(get(&env, "ASTERISM_USER_ZDOTDIR"), "/u");
        let mut env = vars(&[("HOME", "/h")]);
        use_zsh_integration(&mut env, Path::new("/z"));
        assert_eq!(get(&env, "ZDOTDIR"), "/z");
        assert_eq!(get(&env, "ASTERISM_USER_ZDOTDIR"), "/h");
        let mut env = vars(&[("HOME", "/h"), ("ZDOTDIR", "/z")]);
        use_zsh_integration(&mut env, Path::new("/z"));
        assert_eq!(get(&env, "ASTERISM_USER_ZDOTDIR"), "/h");
        let mut env = vars(&[
            ("HOME", "/h"),
            ("ZDOTDIR", "/other/shims/zsh"),
            ("ASTERISM_USER_ZDOTDIR", "/u"),
        ]);
        use_zsh_integration(&mut env, Path::new("/z"));
        assert_eq!(get(&env, "ZDOTDIR"), "/z");
        assert_eq!(get(&env, "ASTERISM_USER_ZDOTDIR"), "/u");
    }

    #[test]
    fn mobile_dir_prefers_web_next_to_exe() {
        let tmp = tempfile::tempdir().unwrap();
        let exe = tmp.path().join("bin/asterismd");
        assert_eq!(
            mobile_dir_for(&exe),
            Some(tmp.path().join("Resources/mobile"))
        );
        std::fs::create_dir_all(tmp.path().join("bin/web")).unwrap();
        std::fs::write(tmp.path().join("bin/web/mobile.html"), "").unwrap();
        assert_eq!(mobile_dir_for(&exe), Some(tmp.path().join("bin/web")));
    }

    #[test]
    fn session_name_prefixes_a_missing_issue_key() {
        let mut task: Task = serde_json::from_value(serde_json::json!({
            "id": 1, "project_id": 1, "title": "fix parser", "slug": "s", "branch": "b",
            "base_branch": "main", "worktree_path": "/w", "prompt": null, "archived": false,
        }))
        .unwrap();
        assert_eq!(session_name(&task), "fix parser");
        task.issue = Some(IssueRef {
            source: "linear".into(),
            key: "TRA-1".into(),
            url: "u".into(),
        });
        assert_eq!(session_name(&task), "TRA-1 fix parser");
        task.title = "tra-1-fix-parser".into();
        assert_eq!(session_name(&task), "tra-1-fix-parser");
    }

    #[test]
    fn slugs_are_branch_safe_and_unique_by_id() {
        assert_eq!(slugify(1, "Fix login bug"), "1-fix-login-bug");
        assert_eq!(slugify(2, "  Ünïcode & spaces!! "), "2-n-code-spaces");
        assert_eq!(slugify(3, "!!!"), "3");
        assert_eq!(slugify(4, ""), "4");
        assert_eq!(slugify(5, "a/b..c~d^e:f"), "5-a-b-c-d-e-f");
        let long = slugify(6, &"x".repeat(200));
        assert_eq!(long.len(), "6-".len() + SLUG_MAX);
        assert_eq!(
            slugify(7, &format!("{}-tail", "y".repeat(39))),
            format!("7-{}", "y".repeat(39))
        );
    }

    #[test]
    fn last_lines_trims_trailing_blank_screen() {
        assert_eq!(last_lines("a\nb\nc\n\n\n", 2), "b\nc");
        assert_eq!(last_lines("a", 10), "a");
        assert_eq!(last_lines("", 3), "");
    }
}

// A status error must surface; only a signed-out forge falls back to anonymous HTTPS.
fn forge_clone_wanted(status: Result<ForgeStatus>) -> Result<bool> {
    status.map(|s| s.authenticated)
}

#[cfg(test)]
mod forge_clone_tests {
    use super::*;

    #[test]
    fn only_a_signed_out_status_falls_back() {
        assert!(!forge_clone_wanted(Ok(ForgeStatus::default())).unwrap());
        assert!(forge_clone_wanted(Ok(ForgeStatus {
            authenticated: true,
            ..Default::default()
        }))
        .unwrap());
        assert_eq!(
            forge_clone_wanted(Err(Error::new(ErrorKind::Timeout, "slow")))
                .unwrap_err()
                .kind,
            ErrorKind::Timeout
        );
    }
}
