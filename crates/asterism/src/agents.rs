use asterism_proto::rpc::ErrorKind;
use asterism_proto::types::{AgentSettingKind, CustomAgent};

use crate::error::{Error, Result};
use crate::integrations::decl::{AgentDecl, LaunchKind};
use crate::integrations::protocol::LaunchMode;

const PLACEHOLDERS: &[&str] = &["{binary}", "{args...}", "{prompt}", "{agent_ref}"];

pub fn custom_decl(id: &str, agent: &CustomAgent) -> AgentDecl {
    let mut settings = vec![AgentSettingKind::Args];
    if !agent.resume.is_empty() {
        settings.push(AgentSettingKind::Hibernate);
    }
    AgentDecl {
        id: id.to_string(),
        display_name: agent.display_name.clone(),
        binary: agent.binary.clone(),
        launch: LaunchKind::Static,
        waiting_patterns: agent.waiting_patterns.clone(),
        background_marker: agent.background_marker.clone(),
        settings,
        reserved_args: agent.reserved_args.clone(),
        start: agent.start.clone(),
        prompt: agent.prompt.clone(),
        resume: agent.resume.clone(),
    }
}

/// `builtin` is whether `id` already names a shipped agent or session kind.
pub fn validate_custom(id: &str, agent: &CustomAgent, builtin: bool) -> Result<()> {
    let invalid = |message: String| Error::new(ErrorKind::InvalidParams, message);
    if !is_slug(id) || builtin {
        return Err(invalid(format!("invalid agent id {id:?}")));
    }
    if agent.binary.trim().is_empty() {
        return Err(invalid("binary must not be empty".into()));
    }
    if agent.start.is_empty() {
        return Err(invalid("start template must not be empty".into()));
    }
    let tokens = agent.start.iter().chain(&agent.prompt).chain(&agent.resume);
    for token in tokens {
        if token.starts_with('{') && token.ends_with('}') && !PLACEHOLDERS.contains(&token.as_str())
        {
            return Err(invalid(format!("unknown placeholder {token}")));
        }
    }
    if !agent.resume.is_empty() && !agent.resume.iter().any(|t| t == "{agent_ref}") {
        return Err(invalid("resume template needs {agent_ref}".into()));
    }
    Ok(())
}

fn is_slug(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('-')
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

pub fn on_path(binary: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join(binary).is_file()))
}

/// Expands a static agent's templates; `None` when it cannot resume.
pub fn static_argv(
    agent: &AgentDecl,
    mode: LaunchMode,
    args: &[String],
    prompt: Option<&str>,
    agent_ref: Option<&str>,
) -> Option<Vec<String>> {
    let mut argv = Vec::new();
    let mut expand = |tokens: &[String]| {
        for token in tokens {
            match token.as_str() {
                "{binary}" => argv.push(agent.binary.clone()),
                "{args...}" => argv.extend(args.iter().cloned()),
                "{prompt}" => argv.push(prompt.unwrap_or_default().to_string()),
                "{agent_ref}" => argv.push(agent_ref.unwrap_or_default().to_string()),
                other => argv.push(other.to_string()),
            }
        }
    };
    match mode {
        LaunchMode::Start => {
            expand(&agent.start);
            if prompt.is_some() {
                expand(&agent.prompt);
            }
        }
        LaunchMode::Resume => {
            if agent.resume.is_empty() || agent_ref.is_none() {
                return None;
            }
            expand(&agent.resume);
        }
    }
    Some(argv)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn aider() -> AgentDecl {
        AgentDecl {
            id: "aider".into(),
            display_name: None,
            binary: "aider".into(),
            launch: LaunchKind::Static,
            waiting_patterns: vec![],
            background_marker: None,
            settings: vec![],
            reserved_args: vec![],
            start: vec!["{binary}".into(), "{args...}".into()],
            prompt: vec!["--message".into(), "{prompt}".into()],
            resume: vec!["{binary}".into(), "--restore".into(), "{agent_ref}".into()],
        }
    }

    #[test]
    fn static_templates_expand_args_prompt_and_resume() {
        let args = ["--model".to_string(), "x".into()];
        assert_eq!(
            static_argv(&aider(), LaunchMode::Start, &args, Some("go"), None).unwrap(),
            ["aider", "--model", "x", "--message", "go"]
        );
        assert_eq!(
            static_argv(&aider(), LaunchMode::Start, &[], None, None).unwrap(),
            ["aider"]
        );
        assert_eq!(
            static_argv(&aider(), LaunchMode::Resume, &[], None, Some("r1")).unwrap(),
            ["aider", "--restore", "r1"]
        );
        let no_resume = AgentDecl {
            resume: vec![],
            ..aider()
        };
        assert_eq!(
            static_argv(&no_resume, LaunchMode::Resume, &[], None, Some("r1")),
            None
        );
    }

    #[test]
    fn placeholders_are_whole_tokens_only() {
        let prompt = "use {agent_ref} and {binary}";
        assert_eq!(
            static_argv(&aider(), LaunchMode::Start, &[], Some(prompt), Some("r1")).unwrap(),
            ["aider", "--message", prompt]
        );
    }

    #[test]
    fn on_path_finds_sh() {
        assert!(on_path("sh"));
        assert!(!on_path("definitely-not-a-binary-asterism"));
    }
}
