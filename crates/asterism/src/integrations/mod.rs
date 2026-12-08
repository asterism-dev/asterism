pub mod claude;
pub mod decl;
#[cfg(feature = "test-fixtures")]
pub mod fixtures;
pub mod github;
pub mod linear;
pub mod observatory;
pub mod presets;
pub mod protocol;

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;

use asterism_proto::paths::Paths;
use asterism_proto::rpc::{ErrorKind, RpcError};
use asterism_proto::types::SettingSpec;
use serde_json::{Map, Value};

pub use decl::{AgentDecl, ForgeDecl, MachineProviderDecl, TaskSourceDecl};

pub type CallFuture<'a> = Pin<Box<dyn Future<Output = Result<Value, RpcError>> + Send + 'a>>;

pub trait Integration: Send + Sync {
    fn spec(&self) -> &IntegrationSpec;
    fn call<'a>(
        &'a self,
        method: &'a str,
        params: Value,
        settings: Map<String, Value>,
    ) -> CallFuture<'a>;
    /// Why the integration's tool is missing, found without running it.
    fn unavailable(&self) -> Option<String> {
        None
    }
}

#[derive(Debug, Clone)]
pub struct IntegrationSpec {
    pub name: String,
    pub display_name: String,
    pub description: String,
    pub settings: Vec<SettingSpec>,
    pub agents: Vec<AgentDecl>,
    pub forges: Vec<ForgeDecl>,
    pub task_sources: Vec<TaskSourceDecl>,
    pub machine_providers: Vec<MachineProviderDecl>,
}

pub(crate) async fn blocking<F>(f: F) -> Result<Value, RpcError>
where
    F: FnOnce() -> Result<Value, RpcError> + Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| RpcError::new(ErrorKind::Internal, e.to_string()))?
}

pub(crate) fn unknown_method(method: &str) -> RpcError {
    RpcError::new(
        ErrorKind::MethodNotFound,
        format!("unknown method {method}"),
    )
}

#[derive(Clone, Default)]
pub struct Integrations {
    list: Vec<Arc<dyn Integration>>,
}

type Found<'a, D> = Option<(&'a Arc<dyn Integration>, &'a D)>;

impl Integrations {
    pub fn builtin(cli: PathBuf, paths: &Paths) -> Self {
        Self::with(vec![
            Arc::new(claude::Claude::new(cli, paths.integration_data("claude"))),
            Arc::new(github::GitHub::default()),
            Arc::new(linear::Linear),
            Arc::new(observatory::Observatory::new()),
        ])
    }

    pub fn with(list: Vec<Arc<dyn Integration>>) -> Self {
        Self { list }
    }

    pub fn agents_only(self) -> Self {
        Self {
            list: self
                .list
                .into_iter()
                .filter(|i| !i.spec().agents.is_empty())
                .collect(),
        }
    }

    pub fn all(&self) -> &[Arc<dyn Integration>] {
        &self.list
    }

    pub fn get(&self, name: &str) -> Option<&Arc<dyn Integration>> {
        self.list.iter().find(|i| i.spec().name == name)
    }

    pub fn agents(&self) -> impl Iterator<Item = (&Arc<dyn Integration>, &AgentDecl)> {
        self.list
            .iter()
            .flat_map(|i| i.spec().agents.iter().map(move |d| (i, d)))
    }

    pub fn forges(&self) -> impl Iterator<Item = (&Arc<dyn Integration>, &ForgeDecl)> {
        self.list
            .iter()
            .flat_map(|i| i.spec().forges.iter().map(move |d| (i, d)))
    }

    pub fn task_sources(&self) -> impl Iterator<Item = (&Arc<dyn Integration>, &TaskSourceDecl)> {
        self.list
            .iter()
            .flat_map(|i| i.spec().task_sources.iter().map(move |d| (i, d)))
    }

    pub fn machine_providers(
        &self,
    ) -> impl Iterator<Item = (&Arc<dyn Integration>, &MachineProviderDecl)> {
        self.list
            .iter()
            .flat_map(|i| i.spec().machine_providers.iter().map(move |d| (i, d)))
    }

    pub fn agent(&self, id: &str) -> Found<'_, AgentDecl> {
        self.agents().find(|(_, d)| d.id == id)
    }

    pub fn forge(&self, id: &str) -> Found<'_, ForgeDecl> {
        self.forges().find(|(_, d)| d.id == id)
    }

    pub fn task_source(&self, id: &str) -> Found<'_, TaskSourceDecl> {
        self.task_sources().find(|(_, d)| d.id == id)
    }

    pub fn machine_provider(&self, id: &str) -> Found<'_, MachineProviderDecl> {
        self.machine_providers().find(|(_, d)| d.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::method;
    use serde_json::json;

    fn builtin() -> Integrations {
        let paths = Paths {
            home: PathBuf::from("/x/home"),
        };
        Integrations::builtin(PathBuf::from("/x/asterism"), &paths)
    }

    #[tokio::test]
    async fn builtin_lists_claude_github_linear() {
        let all = builtin();
        let names: Vec<_> = all.all().iter().map(|i| i.spec().name.clone()).collect();
        assert_eq!(names, ["claude", "github", "linear", "observatory"]);
        assert!(all.agent("claude").is_some());
        assert!(all.forge("github").is_some());
        assert!(all.task_source("github-issues").is_some());
        assert!(all.task_source("linear").is_some());
    }

    #[tokio::test]
    async fn linear_without_key_needs_setup() {
        let err = builtin()
            .get("linear")
            .unwrap()
            .call(
                method::TASK_SOURCE_SEARCH,
                json!({"source": "linear", "query": "x", "assigned_to_me": false, "project_path": "/p"}),
                Map::new(),
            )
            .await
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::NeedsSetup);
    }

    #[test]
    fn agents_only_keeps_claude() {
        assert_eq!(builtin().agents_only().all().len(), 1);
    }
}
