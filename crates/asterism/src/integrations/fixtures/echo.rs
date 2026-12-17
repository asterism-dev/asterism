use std::io::Write;
use std::path::PathBuf;
use std::sync::OnceLock;

use asterism_proto::rpc::{ErrorKind, RpcError};
use asterism_proto::types::{SettingSpec, SettingType};
use serde_json::{json, Map, Value};

use super::super::decl::LaunchKind;
use super::super::protocol::method;
use super::super::{
    blocking, unknown_method, AgentDecl, CallFuture, ForgeDecl, Integration, IntegrationSpec,
    TaskSourceDecl,
};

#[derive(Clone, Default)]
pub struct Echo {
    pub log: Option<PathBuf>,
    pub mode: String,
    pub prs: Option<PathBuf>,
    pub review: Option<PathBuf>,
}

fn spec() -> &'static IntegrationSpec {
    static SPEC: OnceLock<IntegrationSpec> = OnceLock::new();
    SPEC.get_or_init(|| IntegrationSpec {
        name: "echo".into(),
        display_name: "Echo".into(),
        description: "Test fixture".into(),
        settings: vec![
            SettingSpec {
                key: "token".into(),
                title: "Token".into(),
                kind: SettingType::Secret,
                required: true,
                description: None,
                default: None,
                options: Vec::new(),
            },
            SettingSpec {
                key: "region".into(),
                title: "Region".into(),
                kind: SettingType::Enum,
                required: false,
                description: None,
                default: Some(json!("eu")),
                options: vec!["eu".into(), "us".into()],
            },
        ],
        agents: vec![AgentDecl {
            id: "echo-agent".into(),
            display_name: Some("Echo agent".into()),
            binary: "sh".into(),
            launch: LaunchKind::Static,
            waiting_patterns: vec!["(y/n)".into()],
            background_marker: Some("bg-marker".into()),
            settings: vec![
                asterism_proto::types::AgentSettingKind::Args,
                asterism_proto::types::AgentSettingKind::Hibernate,
            ],
            reserved_args: Vec::new(),
            start: [
                "{binary}",
                "-c",
                "echo started \"$@\"; sleep 30",
                "echo",
                "{args...}",
            ]
            .map(String::from)
            .to_vec(),
            prompt: Vec::new(),
            resume: [
                "{binary}",
                "-c",
                "echo resumed \"$1\"; sleep 30",
                "echo",
                "{agent_ref}",
            ]
            .map(String::from)
            .to_vec(),
        }],
        forges: vec![ForgeDecl {
            id: "echo-forge".into(),
            display_name: "Echo".into(),
            hosts: vec!["echo.test".into()],
            pull_requests: true,
            reviews: true,
        }],
        task_sources: vec![TaskSourceDecl {
            id: "echo-issues".into(),
            display_name: "Echo issues".into(),
        }],
        machine_providers: Vec::new(),
    })
}

struct Issue {
    key: &'static str,
    title: &'static str,
    description: &'static str,
    branch: Option<&'static str>,
}

const ISSUES: [Issue; 5] = [
    Issue {
        key: "ECH-1",
        title: "Fix login timeout",
        description: "Users get logged out.",
        branch: Some("feature/ech-1-fix-login-timeout"),
    },
    Issue {
        key: "ECH-2",
        title: "Add dark mode",
        description: "",
        branch: None,
    },
    Issue {
        key: "ECH-3",
        title: "Bad branch",
        description: "",
        branch: Some("bad..branch"),
    },
    Issue {
        key: "ECH-4",
        title: "!!!",
        description: "",
        branch: None,
    },
    Issue {
        key: "%%",
        title: "%%",
        description: "",
        branch: None,
    },
];

fn err(kind: ErrorKind, message: impl Into<String>) -> RpcError {
    RpcError::new(kind, message)
}

fn str_of<'a>(params: &'a Value, key: &str) -> &'a str {
    params.get(key).and_then(Value::as_str).unwrap_or("")
}

fn read_json(path: &Option<PathBuf>) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(path.as_ref()?).ok()?).ok()
}

fn write_json(path: &Option<PathBuf>, data: &Value) {
    if let Some(path) = path {
        let _ = std::fs::write(path, data.to_string());
    }
}

fn items<'a>(data: &'a mut Value, key: &str) -> Result<&'a mut Vec<Value>, RpcError> {
    data[key].as_array_mut().ok_or_else(|| {
        err(
            ErrorKind::PluginError,
            format!("review fixture has no {key}"),
        )
    })
}

impl Echo {
    fn record(&self, line: &str) {
        let Some(path) = &self.log else { return };
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = writeln!(f, "{line}");
        }
    }

    fn handle(&self, method_name: &str, params: &Value) -> Result<Value, RpcError> {
        match method_name {
            method::FORGE_STATUS => Ok(json!({
                "available": true, "authenticated": true, "account": "me",
                "owners": ["acme"], "error": null,
            })),
            method::TASK_SOURCE_CHECK => {
                self.record(&format!("check {}", str_of(params, "project_path")));
                if self.mode == "no-repo" {
                    Ok(json!({"available": false, "reason": "project has no echo repository"}))
                } else {
                    Ok(json!({"available": true}))
                }
            }
            method::TASK_SOURCE_SEARCH => {
                let query = str_of(params, "query");
                let mine = params
                    .get("assigned_to_me")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                self.record(&format!(
                    "search {query} {}",
                    if mine { "True" } else { "False" }
                ));
                let q = query.to_lowercase();
                Ok(Value::Array(
                    ISSUES
                        .iter()
                        .enumerate()
                        .filter(|(_, i)| i.title.to_lowercase().contains(&q))
                        .map(|(n, i)| {
                            json!({
                                "key": i.key, "title": i.title,
                                "url": format!("https://echo.test/{}", i.key), "state": "open",
                                "assignee": if mine { json!("me") } else { Value::Null },
                                "updated_at": format!("2026-10-0{}T00:00:00Z", n + 1),
                            })
                        })
                        .collect(),
                ))
            }
            method::TASK_SOURCE_GET => {
                let key = str_of(params, "key");
                let issue = ISSUES
                    .iter()
                    .find(|i| i.key == key)
                    .ok_or_else(|| err(ErrorKind::NotFound, format!("no issue {key}")))?;
                Ok(json!({
                    "key": key, "title": issue.title, "url": format!("https://echo.test/{key}"),
                    "description": issue.description, "branch": issue.branch,
                }))
            }
            method::FORGE_PULL_REQUESTS => {
                let branches: Vec<&str> = params
                    .get("branches")
                    .and_then(Value::as_array)
                    .map(|b| b.iter().filter_map(Value::as_str).collect())
                    .unwrap_or_default();
                self.record(&format!("prs {}", branches.join(",")));
                let data = read_json(&self.prs).unwrap_or_else(|| json!({}));
                if let Some(e) = data.get("error") {
                    return Err(err(ErrorKind::Git, e.as_str().unwrap_or_default()));
                }
                Ok(Value::Array(
                    branches
                        .iter()
                        .filter_map(|b| data.get(*b).map(|pr| json!({"branch": b, "pr": pr})))
                        .collect(),
                ))
            }
            method::FORGE_SEARCH_PULL_REQUESTS => {
                let state = params
                    .get("state")
                    .and_then(Value::as_str)
                    .unwrap_or("open");
                self.record(&format!("search {state} {}", str_of(params, "query")));
                Ok(json!([{
                    "number": 7, "title": "Add search", "url": "https://echo.test/pr/7",
                    "author": "octo", "head_branch": "feature/search", "draft": false,
                    "from_fork": false,
                }]))
            }
            m if m.starts_with("forge.review.") => self.review(&m["forge.review.".len()..], params),
            m if m.starts_with("forge.checks.") => self.checks(&m["forge.checks.".len()..], params),
            method::AGENT_DETECT => {
                let pids = params.get("pids").and_then(Value::as_array);
                let commands: Vec<String> = pids
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_u64)
                    .map(command_of)
                    .collect();
                let runs = |name: &str| commands.iter().any(|c| c.contains(name));
                Ok(if runs("fake-agent") {
                    json!({"agent_ref": "r9", "idle": true})
                } else if runs("busy-agent") {
                    json!({"agent_ref": "r9", "idle": false})
                } else {
                    Value::Null
                })
            }
            other => Err(unknown_method(other)),
        }
    }

    fn review(&self, kind: &str, params: &Value) -> Result<Value, RpcError> {
        self.record(&format!("review {kind} {}", params));
        let mut data = match read_json(&self.review) {
            Some(d) if d.get("error").is_none() => d,
            other => {
                let message = other
                    .as_ref()
                    .and_then(|d| d["error"].as_str())
                    .unwrap_or("no review fixture");
                return Err(err(ErrorKind::PluginError, message));
            }
        };
        let threads = data["threads"].as_array().cloned().unwrap_or_default();
        match kind {
            "comment" => {
                let review = str_of(params, "mode") == "review";
                items(&mut data, "threads")?.push(json!({
                    "id": format!("F{}", threads.len() + 1), "path": params["path"],
                    "line": params["line"], "side": params["side"], "outdated": false,
                    "resolved": false, "pending": review,
                    "comments": [{"id": "c", "author": "me", "body": params["body"], "created_at": ""}],
                }));
                if review {
                    let pending = items(&mut data, "threads")?
                        .iter()
                        .filter(|t| t["pending"] == true)
                        .count();
                    data["pending_review"] = json!({"id": "R1", "comments": pending});
                }
            }
            "resolve" => {
                for t in items(&mut data, "threads")? {
                    if t["id"] == params["thread_id"] {
                        t["resolved"] = params["resolved"].clone();
                    }
                }
            }
            "set_viewed" => {
                let mut files: Vec<String> = data["viewed_files"]
                    .as_array()
                    .map(|f| {
                        f.iter()
                            .filter_map(|v| v.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default();
                let path = str_of(params, "path").to_string();
                files.retain(|f| *f != path);
                if params["viewed"] == true {
                    files.push(path);
                }
                files.sort();
                data["viewed_files"] = json!(files);
            }
            "add_comment" => {
                let n = data["conversation"].as_array().map_or(0, Vec::len) + 1;
                items(&mut data, "conversation")?.push(json!({
                    "id": format!("I{n}"), "kind": "comment", "author": "me",
                    "body": params["body"], "created_at": "", "state": null,
                }));
            }
            "submit" => {
                data["pending_review"] = Value::Null;
                for t in items(&mut data, "threads")? {
                    t["pending"] = json!(false);
                }
            }
            _ => {}
        }
        if kind == "get" {
            return Ok(data);
        }
        write_json(&self.review, &data);
        Ok(Value::Null)
    }

    fn checks(&self, kind: &str, params: &Value) -> Result<Value, RpcError> {
        self.record(&format!("checks {kind} {}", params));
        let mut data = read_json(&self.review).unwrap_or_else(|| json!({}));
        let id = str_of(params, "check_id").to_string();
        let no_log = || err(ErrorKind::PluginError, format!("no log for {id}"));
        let check = data["checks"]
            .as_array_mut()
            .and_then(|c| c.iter_mut().find(|c| c["id"] == id.as_str()))
            .ok_or_else(no_log)?;
        if kind == "log" {
            let url = check["url"].clone();
            let text = data["logs"].get(&id).cloned().ok_or_else(no_log)?;
            return Ok(json!({"text": text, "truncated": false, "url": url}));
        }
        check["status"] = json!("queued");
        check["conclusion"] = Value::Null;
        write_json(&self.review, &data);
        Ok(Value::Null)
    }
}

fn command_of(pid: u64) -> String {
    std::process::Command::new("ps")
        .args(["-o", "command=", "-p", &pid.to_string()])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

impl Integration for Echo {
    fn spec(&self) -> &IntegrationSpec {
        spec()
    }

    fn call<'a>(
        &'a self,
        method_name: &'a str,
        params: Value,
        _settings: Map<String, Value>,
    ) -> CallFuture<'a> {
        Box::pin(async move {
            if method_name == "echo.sleep" {
                let ms = params.get("ms").and_then(Value::as_f64).unwrap_or(0.0)
                    + params.get("seconds").and_then(Value::as_f64).unwrap_or(0.0) * 1000.0;
                tokio::time::sleep(std::time::Duration::from_millis(ms as u64)).await;
                return Ok(params);
            }
            blocking_handle(self, method_name, &params).await
        })
    }
}

async fn blocking_handle(
    echo: &Echo,
    method_name: &str,
    params: &Value,
) -> Result<Value, RpcError> {
    let me = echo.clone();
    let (m, p) = (method_name.to_string(), params.clone());
    blocking(move || me.handle(&m, &p)).await
}
