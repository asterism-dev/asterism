use asterism_proto::types::CustomAgent;
use serde::Serialize;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct AgentPreset {
    pub id: String,
    pub agent: CustomAgent,
}

pub fn agent_presets() -> Vec<AgentPreset> {
    vec![AgentPreset {
        id: "opencode".into(),
        agent: CustomAgent {
            display_name: Some("OpenCode".into()),
            binary: "opencode".into(),
            start: vec!["{binary}".into(), "{args...}".into()],
            prompt: vec!["--prompt".into(), "{prompt}".into()],
            reserved_args: vec!["--prompt".into(), "--prompt=".into()],
            ..Default::default()
        },
    }]
}
