mod common;

use asterism_core::daemon::{Daemon, DaemonOptions};
use asterism_core::integrations::protocol::LaunchMode;
use asterism_core::paths::Paths;
use asterism_proto::types::*;
use common::init_repo;

fn daemon(home: &std::path::Path) -> std::sync::Arc<Daemon> {
    let paths = Paths {
        home: home.join("h"),
    };
    paths.ensure_dirs().unwrap();
    Daemon::with_options(paths, Default::default()).unwrap()
}

fn echo_agent() -> CustomAgent {
    CustomAgent {
        display_name: Some("Echo agent".into()),
        binary: "sh".into(),
        start: [
            "{binary}",
            "-c",
            "echo started \"$@\"; sleep 30",
            "echo",
            "{args...}",
        ]
        .map(String::from)
        .into(),
        resume: [
            "{binary}",
            "-c",
            "echo resumed \"$1\"; sleep 30",
            "echo",
            "{agent_ref}",
        ]
        .map(String::from)
        .into(),
        waiting_patterns: vec!["(y/n)".into()],
        background_marker: Some("bg-marker".into()),
        ..Default::default()
    }
}

#[tokio::test]
async fn claude_argv_comes_from_the_claude_integration() {
    let home = tempfile::tempdir().unwrap();
    let daemon = daemon(home.path());
    let (argv, _env) = daemon
        .agent_argv(
            "claude",
            LaunchMode::Start,
            Some("fix it"),
            None,
            home.path(),
            None,
        )
        .await
        .unwrap()
        .unwrap();
    let settings = home
        .path()
        .join("h/integrations/claude/claude-settings.json");
    assert_eq!(
        argv[..3],
        [
            "claude".to_string(),
            "--settings".into(),
            settings.display().to_string()
        ]
    );
    assert_eq!(argv[argv.len() - 2..], ["--".to_string(), "fix it".into()]);
    let written = std::fs::read_to_string(&settings).unwrap();
    assert!(written.contains("claude-hook stop"), "{written}");
    assert_eq!(
        daemon
            .agent_argv("claude", LaunchMode::Resume, None, None, home.path(), None)
            .await
            .unwrap(),
        None
    );
}

#[tokio::test]
async fn agents_are_listed_from_integrations() {
    let home = tempfile::tempdir().unwrap();
    let daemon = daemon(home.path());
    daemon
        .set_custom_agent("echo-agent", &echo_agent(), false)
        .unwrap();
    let agents = daemon.agent_infos();
    let claude = agents.iter().find(|a| a.name == "claude").unwrap();
    assert_eq!(
        (claude.display_name.as_str(), claude.plugin.as_str()),
        ("Claude Code", "claude")
    );
    assert_eq!(
        claude.settings,
        [
            AgentSettingKind::Args,
            AgentSettingKind::Mcp,
            AgentSettingKind::Hooks,
            AgentSettingKind::Hibernate
        ]
    );
    let echo = agents.iter().find(|a| a.name == "echo-agent").unwrap();
    assert!(echo.available && echo.custom, "sh is on PATH");
    assert!(!claude.custom);
    assert_eq!(claude.custom_agent, None);
    assert_eq!(echo.custom_agent, Some(echo_agent()));
    assert_eq!(
        echo.settings,
        [AgentSettingKind::Args, AgentSettingKind::Hibernate]
    );
}

#[tokio::test]
async fn static_agents_start_from_their_template_with_configured_args() {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    init_repo(repo.path());
    let daemon = daemon(home.path());
    daemon
        .set_custom_agent("echo-agent", &echo_agent(), false)
        .unwrap();
    let config = AgentConfig {
        args: vec!["hello".into()],
        ..Default::default()
    };
    daemon.set_agent_config("echo-agent", &config).unwrap();
    let project = daemon
        .add_project(&repo.path().display().to_string())
        .unwrap();
    let params = TaskCreateParams {
        project_id: project.id,
        title: "t".into(),
        prompt: None,
        agent: Some("echo-agent".into()),
        base: None,
        issue: None,
        ..Default::default()
    };
    let session = daemon.create_task(params).await.unwrap().session.unwrap();
    let mut text = String::new();
    for _ in 0..100 {
        text = daemon
            .read(SessionReadParams {
                session_id: session.id,
                lines: 5,
            })
            .await
            .unwrap()
            .text;
        if text.contains("started hello") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(text.contains("started hello"), "{text}");
    let activity = &daemon.activities()[0];
    let labels: Vec<_> = activity.steps.iter().map(|s| s.label.as_str()).collect();
    assert_eq!(labels, ["Create worktree", "Start agent"]);
    assert_eq!(activity.status, ActivityStatus::Done);
    daemon.kill_session(session.id).await.unwrap();

    let err = daemon
        .set_agent_config(
            "echo-agent",
            &AgentConfig {
                mcp: Some(serde_json::json!({})),
                ..Default::default()
            },
        )
        .unwrap_err();
    assert_eq!(err.kind, asterism_proto::rpc::ErrorKind::InvalidParams);
}

#[tokio::test]
async fn claude_resume_argv_ends_with_the_agent_ref() {
    let home = tempfile::tempdir().unwrap();
    let daemon = daemon(home.path());
    let (argv, _env) = daemon
        .agent_argv(
            "claude",
            LaunchMode::Resume,
            None,
            Some("abc"),
            home.path(),
            None,
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        argv[argv.len() - 2..],
        ["--resume".to_string(), "abc".into()]
    );
}

#[cfg(feature = "test-fixtures")]
#[tokio::test]
async fn sessions_of_a_removed_agent_are_marked_exited_on_recover() {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    init_repo(repo.path());
    let paths = Paths {
        home: home.path().join("h"),
    };
    paths.ensure_dirs().unwrap();
    let options = DaemonOptions {
        integrations: common::with_echo(&paths, Default::default()),
        ..Default::default()
    };
    let first = Daemon::with_options(paths, options).unwrap();
    let project = first
        .add_project(&repo.path().display().to_string())
        .unwrap();
    let params = TaskCreateParams {
        project_id: project.id,
        title: "t".into(),
        prompt: None,
        agent: Some("echo-agent".into()),
        base: None,
        issue: None,
        ..Default::default()
    };
    let session = first.create_task(params).await.unwrap().session.unwrap();

    let paths = Paths {
        home: home.path().join("h"),
    };
    let second = Daemon::with_options(paths, Default::default()).unwrap();
    second.recover().await.unwrap();
    assert_eq!(
        second.session(session.id).unwrap().status,
        SessionStatus::Exited
    );
    assert!(second
        .read(SessionReadParams {
            session_id: session.id,
            lines: 5
        })
        .await
        .is_ok());
    first.kill_session(session.id).await.unwrap();
}

#[tokio::test]
async fn hibernate_setting_is_stored_and_only_allowed_where_declared() {
    let home = tempfile::tempdir().unwrap();
    let daemon = daemon(home.path());
    daemon
        .set_custom_agent("echo-agent", &echo_agent(), false)
        .unwrap();
    let config = AgentConfig {
        hibernate_after_min: Some(5),
        ..Default::default()
    };
    daemon.set_agent_config("echo-agent", &config).unwrap();
    assert_eq!(
        daemon
            .agent_config("echo-agent")
            .unwrap()
            .hibernate_after_min,
        Some(5)
    );
    let err = daemon.set_agent_config("shell", &config).unwrap_err();
    assert_eq!(err.kind, asterism_proto::rpc::ErrorKind::InvalidParams);
}

fn sh_agent() -> CustomAgent {
    CustomAgent {
        binary: "sh".into(),
        start: ["{binary}", "-c", "echo started; sleep 30"]
            .map(String::from)
            .into(),
        ..Default::default()
    }
}

async fn screen(daemon: &Daemon, session: i64) -> String {
    daemon
        .read(SessionReadParams {
            session_id: session,
            lines: 20,
        })
        .await
        .unwrap()
        .text
}

#[tokio::test]
async fn custom_agent_starts_with_template() {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    init_repo(repo.path());
    let daemon = daemon(home.path());
    daemon
        .set_custom_agent("sh-agent", &sh_agent(), false)
        .unwrap();
    let project = daemon
        .add_project(&repo.path().display().to_string())
        .unwrap();
    let params = TaskCreateParams {
        project_id: project.id,
        title: "t".into(),
        agent: Some("sh-agent".into()),
        ..Default::default()
    };
    let session = daemon.create_task(params).await.unwrap().session.unwrap();
    assert!(
        common::eventually_async(async || screen(&daemon, session.id).await.contains("started"))
            .await
    );
    daemon.kill_session(session.id).await.unwrap();
}

#[tokio::test]
async fn custom_agent_resumes_with_agent_ref() {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    init_repo(repo.path());
    let options = || DaemonOptions {
        hibernate_minute: std::time::Duration::from_millis(10),
        ..Default::default()
    };
    let paths = Paths {
        home: home.path().join("h"),
    };
    paths.ensure_dirs().unwrap();
    let first = Daemon::with_options(paths.clone(), options()).unwrap();
    let mut agent = echo_agent();
    agent.start = sh_agent().start;
    first.set_custom_agent("sh-agent", &agent, false).unwrap();
    first
        .set_agent_config(
            "sh-agent",
            &AgentConfig {
                hibernate_after_min: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
    let project = first
        .add_project(&repo.path().display().to_string())
        .unwrap();
    let params = TaskCreateParams {
        project_id: project.id,
        title: "t".into(),
        agent: Some("sh-agent".into()),
        ..Default::default()
    };
    let session = first.create_task(params).await.unwrap().session.unwrap().id;
    first
        .hook(SessionHookParams {
            session_id: session,
            event: HookEvent::Stop,
            agent_ref: Some("r1".into()),
            subagent: None,
        })
        .unwrap();
    let status = |d: &Daemon, want| d.session(session).unwrap().status == want;
    assert!(common::eventually(|| status(&first, SessionStatus::Idle)).await);
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    first.hibernate_idle().unwrap();
    assert!(common::eventually(|| status(&first, SessionStatus::Hibernated)).await);

    let second = Daemon::with_options(paths, options()).unwrap();
    second.recover().await.unwrap();
    second.attach(session).await.unwrap();
    assert!(
        common::eventually_async(async || screen(&second, session).await.contains("resumed r1"))
            .await
    );
    second.kill_session(session).await.unwrap();
}

#[tokio::test]
async fn custom_agent_set_rejects_invalid() {
    let home = tempfile::tempdir().unwrap();
    let daemon = daemon(home.path());
    daemon.set_custom_agent("good", &sh_agent(), false).unwrap();
    let config = std::fs::read_to_string(home.path().join("h/config.toml")).unwrap();
    let with = |f: fn(&mut CustomAgent)| {
        let mut agent = sh_agent();
        f(&mut agent);
        agent
    };
    let cases = [
        ("Bad Id", sh_agent()),
        ("-x", sh_agent()),
        ("claude", sh_agent()),
        ("shell", sh_agent()),
        ("a", with(|a| a.binary.clear())),
        ("a", with(|a| a.start.clear())),
        ("a", with(|a| a.start.push("{nope}".into()))),
        ("a", with(|a| a.prompt = vec!["{agent}".into()])),
        (
            "a",
            with(|a| a.resume = vec!["{binary}".into(), "--resume".into()]),
        ),
    ];
    for (id, agent) in cases {
        let err = daemon.set_custom_agent(id, &agent, false).unwrap_err();
        assert_eq!(
            err.kind,
            asterism_proto::rpc::ErrorKind::InvalidParams,
            "{id} {agent:?}"
        );
    }
    assert_eq!(
        std::fs::read_to_string(home.path().join("h/config.toml")).unwrap(),
        config
    );
}

#[tokio::test]
async fn custom_agent_set_needs_replace_for_an_existing_id() {
    let home = tempfile::tempdir().unwrap();
    let daemon = daemon(home.path());
    daemon
        .set_custom_agent("sh-agent", &sh_agent(), false)
        .unwrap();
    let changed = CustomAgent {
        display_name: Some("Changed".into()),
        ..sh_agent()
    };
    let err = daemon
        .set_custom_agent("sh-agent", &changed, false)
        .unwrap_err();
    assert_eq!(err.kind, asterism_proto::rpc::ErrorKind::InvalidParams);
    assert_eq!(err.message, "agent sh-agent already exists");
    daemon.set_custom_agent("sh-agent", &changed, true).unwrap();
    let info = daemon
        .agent_infos()
        .into_iter()
        .find(|a| a.name == "sh-agent")
        .unwrap();
    assert_eq!(info.custom_agent, Some(changed));
}

#[tokio::test]
async fn opencode_store_plugin_becomes_custom_agent() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path().join("h");
    std::fs::create_dir_all(h.join("plugins")).unwrap();
    let installed = "[plugins.opencode]\nversion = \"0.3.0\"\nstore = \"official\"\n";
    std::fs::write(h.join("plugins/installed.toml"), installed).unwrap();
    std::fs::write(
        h.join("config.toml"),
        "[agents.opencode]\nargs = [\"--model\", \"m\"]\n",
    )
    .unwrap();
    let daemon = daemon(home.path());
    let opencode = daemon
        .agent_infos()
        .into_iter()
        .find(|a| a.name == "opencode")
        .expect("opencode is listed");
    assert!(opencode.custom);
    assert_eq!(
        daemon.agent_config("opencode").unwrap().args,
        ["--model", "m"]
    );
    assert_eq!(
        std::fs::read_to_string(h.join("plugins/installed.toml")).unwrap(),
        installed
    );
}

#[test]
fn agent_presets_lists_opencode() {
    let presets = asterism_core::integrations::presets::agent_presets();
    assert_eq!(presets[0].id, "opencode");
    assert_eq!(presets[0].agent.display_name.as_deref(), Some("OpenCode"));
    assert_eq!(presets[0].agent.prompt, ["--prompt", "{prompt}"]);
    assert_eq!(presets[0].agent.reserved_args, ["--prompt", "--prompt="]);
}

#[tokio::test]
async fn custom_agent_remove_drops_settings() {
    let home = tempfile::tempdir().unwrap();
    let daemon = daemon(home.path());
    daemon
        .set_custom_agent("sh-agent", &sh_agent(), false)
        .unwrap();
    let config = AgentConfig {
        args: vec!["x".into()],
        ..Default::default()
    };
    daemon.set_agent_config("sh-agent", &config).unwrap();
    daemon.remove_custom_agent("sh-agent").unwrap();
    assert!(daemon.agent_infos().iter().all(|a| a.name != "sh-agent"));
    let text = std::fs::read_to_string(home.path().join("h/config.toml")).unwrap();
    assert!(!text.contains("sh-agent"), "{text}");
    assert!(daemon.agent_config("sh-agent").is_err());
}

#[tokio::test]
async fn custom_agent_without_resume_has_no_hibernate_setting() {
    let home = tempfile::tempdir().unwrap();
    let daemon = daemon(home.path());
    daemon
        .set_custom_agent("sh-agent", &sh_agent(), false)
        .unwrap();
    let info = daemon
        .agent_infos()
        .into_iter()
        .find(|a| a.name == "sh-agent")
        .unwrap();
    assert_eq!(info.settings, [AgentSettingKind::Args]);
    let err = daemon
        .set_agent_config(
            "sh-agent",
            &AgentConfig {
                hibernate_after_min: Some(5),
                ..Default::default()
            },
        )
        .unwrap_err();
    assert_eq!(err.kind, asterism_proto::rpc::ErrorKind::InvalidParams);
}

#[tokio::test]
async fn broken_config_fails_agent_launch_with_the_config_error() {
    let home = tempfile::tempdir().unwrap();
    let daemon = daemon(home.path());
    daemon
        .set_custom_agent("sh-agent", &sh_agent(), false)
        .unwrap();
    std::fs::write(
        home.path().join("h/config.toml"),
        "[custom_agents.sh-agent\n",
    )
    .unwrap();
    let err = daemon
        .agent_argv("sh-agent", LaunchMode::Start, None, None, home.path(), None)
        .await
        .unwrap_err();
    assert!(err.message.contains("config.toml"), "{}", err.message);
    assert!(!err.message.contains("not installed"), "{}", err.message);
}
