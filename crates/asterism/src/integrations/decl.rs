use serde::Deserialize;

pub use asterism_proto::types::AgentSettingKind;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForgeDecl {
    pub id: String,
    pub display_name: String,
    #[serde(default)]
    pub hosts: Vec<String>,
    /// The backend answers `forge.pull_requests`.
    #[serde(default)]
    pub pull_requests: bool,
    /// The backend answers `forge.review.*`.
    #[serde(default)]
    pub reviews: bool,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LaunchKind {
    Static,
    Backend,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentDecl {
    pub id: String,
    #[serde(default)]
    pub display_name: Option<String>,
    pub binary: String,
    pub launch: LaunchKind,
    #[serde(default)]
    pub waiting_patterns: Vec<String>,
    /// Command-line text of the agent's tool shells; while one runs, the session counts as working.
    #[serde(default)]
    pub background_marker: Option<String>,
    #[serde(default)]
    pub settings: Vec<AgentSettingKind>,
    /// Flags the user may not pass as args; entries ending in `=` match as prefixes.
    #[serde(default)]
    pub reserved_args: Vec<String>,
    #[serde(default)]
    pub start: Vec<String>,
    #[serde(default)]
    pub prompt: Vec<String>,
    #[serde(default)]
    pub resume: Vec<String>,
}

impl AgentDecl {
    pub fn display_name(&self) -> &str {
        self.display_name.as_deref().unwrap_or(&self.id)
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskSourceDecl {
    pub id: String,
    pub display_name: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MachineProviderDecl {
    pub id: String,
    pub display_name: String,
}
