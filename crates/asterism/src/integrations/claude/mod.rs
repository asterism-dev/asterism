pub mod detect;
pub mod hook;
pub mod launch;
pub mod shim;

use std::path::{Path, PathBuf};

use asterism_proto::types::{AgentSettingKind, SettingSpec, SettingType};
use serde_json::{json, Map, Value};

use super::decl::LaunchKind;
use super::protocol::{method, params, to_value, DetectParams, PrepareParams};
use super::{blocking, unknown_method, AgentDecl, CallFuture, Integration, IntegrationSpec};

pub struct Claude {
    cli: PathBuf,
    data_dir: PathBuf,
    spec: IntegrationSpec,
}

impl Claude {
    pub fn new(cli: PathBuf, data_dir: PathBuf) -> Self {
        Self {
            cli,
            data_dir,
            spec: IntegrationSpec {
                name: "claude".into(),
                display_name: "Claude Code".into(),
                description: "Claude Code with asterism's status hooks".into(),
                settings: vec![
                    SettingSpec {
                        key: "trust_workspaces".into(),
                        title: "Trust task worktrees".into(),
                        kind: SettingType::Bool,
                        required: false,
                        description: Some("Skip Claude's folder trust prompt in new task worktrees. The repository's Claude settings, hooks and MCP servers then load without asking.".into()),
                        default: Some(json!(false)),
                        options: Vec::new(),
                    },
                    SettingSpec {
                        key: "name_sessions".into(),
                        title: "Name sessions after the task".into(),
                        kind: SettingType::Bool,
                        required: false,
                        description: Some("Start Claude with the task's title as session name, prefixed with the issue key when the task has one. It shows in /resume and the terminal title.".into()),
                        default: Some(json!(true)),
                        options: Vec::new(),
                    },
                ],
                agents: vec![AgentDecl {
                    id: "claude".into(),
                    display_name: Some("Claude Code".into()),
                    binary: "claude".into(),
                    launch: LaunchKind::Backend,
                    waiting_patterns: vec!["Do you want to".into(), "❯ 1. Yes".into()],
                    background_marker: Some("shell-snapshots/snapshot-".into()),
                    settings: vec![
                        AgentSettingKind::Args,
                        AgentSettingKind::Mcp,
                        AgentSettingKind::Hooks,
                        AgentSettingKind::Hibernate,
                    ],
                    reserved_args: [
                        "--", "--settings", "--mcp-config", "--resume", "-r", "--continue", "-c",
                        "--print", "-p", "--settings=", "--mcp-config=", "--resume=", "--name",
                        "-n", "--name=",
                    ]
                    .map(String::from)
                    .to_vec(),
                    start: Vec::new(),
                    prompt: Vec::new(),
                    resume: Vec::new(),
                }],
                forges: Vec::new(),
                task_sources: Vec::new(),
                machine_providers: Vec::new(),
            },
        }
    }
}

// Sessions never see the daemon's CLAUDE_CONFIG_DIR (`DEFAULT_REMOVE`), so Claude uses $HOME and so must we.
fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

/// Where Claude Code records its running processes.
fn claude_sessions(home: &Path) -> PathBuf {
    home.join(".claude/sessions")
}

/// Where Claude Code keeps its global config, including per-folder trust.
fn claude_config(home: &Path) -> PathBuf {
    home.join(".claude.json")
}

/// Never the home dir itself: scratch areas run there, and trusting it would trust everything below.
fn trust_cwd(home: &Path, cwd: &str) {
    if Path::new(cwd) == home {
        return;
    }
    if let Err(e) = launch::trust_workspace(&claude_config(home), cwd) {
        eprintln!("claude: could not trust {cwd}: {e}");
    }
}

fn flag(settings: &Map<String, Value>, key: &str, default: bool) -> bool {
    settings
        .get(key)
        .and_then(Value::as_bool)
        .unwrap_or(default)
}

impl Integration for Claude {
    fn spec(&self) -> &IntegrationSpec {
        &self.spec
    }

    fn call<'a>(
        &'a self,
        method_name: &'a str,
        raw: Value,
        settings: Map<String, Value>,
    ) -> CallFuture<'a> {
        Box::pin(async move {
            match method_name {
                method::AGENT_PREPARE => {
                    let mut p: PrepareParams = params(raw)?;
                    if !flag(&settings, "name_sessions", true) {
                        p.name = None;
                    }
                    let trust = flag(&settings, "trust_workspaces", false);
                    let (cli, data_dir) = (self.cli.clone(), self.data_dir.clone());
                    blocking(move || {
                        // A failed trust write only means Claude asks itself, so the launch goes ahead.
                        if trust {
                            match home() {
                                Some(home) => trust_cwd(&home, &p.cwd),
                                None => {
                                    eprintln!("claude: HOME is not set, cannot trust {}", p.cwd)
                                }
                            }
                        }
                        to_value(launch::prepare(&data_dir, &cli, &p)?)
                    })
                    .await
                }
                method::AGENT_DETECT => {
                    let p: DetectParams = params(raw)?;
                    blocking(move || {
                        to_value(home().and_then(|h| detect::detect(&claude_sessions(&h), &p.pids)))
                    })
                    .await
                }
                other => Err(unknown_method(other)),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_paths_ignore_daemon_claude_config_dir() {
        let home = Path::new("/home/u");
        assert_eq!(claude_sessions(home), Path::new("/home/u/.claude/sessions"));
        assert_eq!(claude_config(home), Path::new("/home/u/.claude.json"));
    }

    #[test]
    fn trust_skips_the_home_dir() {
        let home = tempfile::tempdir().unwrap();
        let home_str = home.path().to_str().unwrap();
        trust_cwd(home.path(), &format!("{home_str}/"));
        trust_cwd(home.path(), home_str);
        assert!(!claude_config(home.path()).exists());
        trust_cwd(home.path(), "/w/a");
        assert!(claude_config(home.path()).exists());
    }
}
