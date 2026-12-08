use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use asterism_core::integrations::claude::{detect, hook, launch};
use asterism_core::integrations::protocol::{
    method, params, to_value, DetectParams, PrepareParams,
};
use asterism_plugin::protocol::{
    method as lifecycle, InitializeParams, InitializeResult, SettingsChangedParams,
};
use asterism_plugin::{serve, ErrorKind, Host, RpcError};
use serde_json::{Map, Value};

#[derive(Default)]
struct State {
    data_dir: OnceLock<PathBuf>,
    trust_workspaces: AtomicBool,
    name_sessions: AtomicBool,
}

impl State {
    fn apply(&self, settings: &Map<String, Value>) {
        let trust = settings
            .get("trust_workspaces")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        self.trust_workspaces.store(trust, Ordering::Relaxed);
        let name = settings
            .get("name_sessions")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        self.name_sessions.store(name, Ordering::Relaxed);
    }
}

/// Where Claude Code records its running processes.
fn claude_sessions() -> Option<PathBuf> {
    match std::env::var_os("CLAUDE_CONFIG_DIR") {
        Some(dir) => Some(PathBuf::from(dir).join("sessions")),
        None => std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".claude/sessions")),
    }
}

/// Where Claude Code keeps its global config, including per-folder trust.
fn claude_config() -> Option<PathBuf> {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .or_else(|| std::env::var_os("HOME"))
        .map(|dir| PathBuf::from(dir).join(".claude.json"))
}

fn handle(state: &State, method_name: &str, raw: Value) -> Result<Value, RpcError> {
    match method_name {
        lifecycle::INITIALIZE => {
            let p: InitializeParams = params(raw)?;
            let _ = state.data_dir.set(PathBuf::from(p.data_dir));
            state.apply(&p.settings);
            to_value(InitializeResult {
                capabilities: vec!["agent".into()],
            })
        }
        lifecycle::SETTINGS_CHANGED => {
            state.apply(&params::<SettingsChangedParams>(raw)?.settings);
            Ok(Value::Null)
        }
        method::AGENT_PREPARE => {
            let mut p: PrepareParams = params(raw)?;
            if !state.name_sessions.load(Ordering::Relaxed) {
                p.name = None;
            }
            // A failed trust write only means Claude asks itself, so the launch goes ahead.
            if state.trust_workspaces.load(Ordering::Relaxed) {
                match claude_config() {
                    Some(config) => {
                        if let Err(e) = launch::trust_workspace(&config, &p.cwd) {
                            eprintln!("asterism-plugin-claude: could not trust {}: {e}", p.cwd);
                        }
                    }
                    None => eprintln!(
                        "asterism-plugin-claude: HOME is not set, cannot trust {}",
                        p.cwd
                    ),
                }
            }
            let dir = state
                .data_dir
                .get()
                .ok_or_else(|| RpcError::new(ErrorKind::Internal, "not initialized"))?;
            let exe = std::env::current_exe()
                .map_err(|e| RpcError::new(ErrorKind::Internal, e.to_string()))?;
            to_value(launch::prepare(dir, &exe, &p)?)
        }
        method::AGENT_DETECT => {
            let p: DetectParams = params(raw)?;
            to_value(claude_sessions().and_then(|dir| detect::detect(&dir, &p.pids)))
        }
        other => Err(RpcError::new(
            ErrorKind::MethodNotFound,
            format!("unknown method {other}"),
        )),
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if matches!(
        args.first().map(String::as_str),
        Some("hook" | "claude-hook")
    ) {
        hook::run(args.get(1).map(String::as_str).unwrap_or_default());
    }
    let state = Arc::new(State::default());
    let served = serve(move |_host: Host, method_name: String, raw: Value| {
        let state = state.clone();
        async move { handle(&state, &method_name, raw) }
    })
    .await;
    if let Err(e) = served {
        eprintln!("asterism-plugin-claude: {e}");
        std::process::exit(1);
    }
}
