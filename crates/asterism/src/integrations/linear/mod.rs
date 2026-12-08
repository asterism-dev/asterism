pub mod api;

use asterism_proto::rpc::{ErrorKind, RpcError};
use asterism_proto::types::{SettingSpec, SettingType};
use serde_json::{Map, Value};

use super::protocol::{
    method, params, to_value, GetIssueParams, SearchIssuesParams, TaskSourceCheck,
};
use super::{blocking, unknown_method, CallFuture, Integration, IntegrationSpec, TaskSourceDecl};

pub struct Linear;

fn spec() -> &'static IntegrationSpec {
    static SPEC: std::sync::OnceLock<IntegrationSpec> = std::sync::OnceLock::new();
    SPEC.get_or_init(|| IntegrationSpec {
        name: "linear".into(),
        display_name: "Linear".into(),
        description: "Linear issues as a task source".into(),
        settings: vec![SettingSpec {
            key: "api_key".into(),
            title: "API key".into(),
            kind: SettingType::Secret,
            required: true,
            description: Some("Personal API key from Linear → Settings → Security & access".into()),
            default: None,
            options: Vec::new(),
        }],
        agents: Vec::new(),
        forges: Vec::new(),
        task_sources: vec![TaskSourceDecl {
            id: "linear".into(),
            display_name: "Linear".into(),
        }],
        machine_providers: Vec::new(),
    })
}

fn api_key(settings: &Map<String, Value>) -> Result<String, RpcError> {
    settings
        .get("api_key")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|k| !k.is_empty())
        .map(String::from)
        .ok_or_else(|| RpcError::new(ErrorKind::NeedsSetup, "Linear API key is not set"))
}

impl Integration for Linear {
    fn spec(&self) -> &IntegrationSpec {
        spec()
    }

    fn call<'a>(
        &'a self,
        method_name: &'a str,
        raw: Value,
        settings: Map<String, Value>,
    ) -> CallFuture<'a> {
        Box::pin(async move {
            match method_name {
                method::TASK_SOURCE_CHECK => to_value(TaskSourceCheck {
                    available: true,
                    reason: None,
                }),
                method::TASK_SOURCE_SEARCH => {
                    let p: SearchIssuesParams = params(raw)?;
                    let key = api_key(&settings)?;
                    blocking(move || {
                        to_value(api::parse_hits(&api::post(
                            &key,
                            &api::search_request(&p.query, p.assigned_to_me),
                        )?)?)
                    })
                    .await
                }
                method::TASK_SOURCE_GET => {
                    let p: GetIssueParams = params(raw)?;
                    let key = api_key(&settings)?;
                    blocking(move || {
                        to_value(api::parse_issue(
                            &api::post(&key, &api::get_request(&p.key))?,
                            &p.key,
                        )?)
                    })
                    .await
                }
                other => Err(unknown_method(other)),
            }
        })
    }
}
