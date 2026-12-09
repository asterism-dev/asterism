mod common;

use std::path::Path;
use std::sync::Arc;

use asterism_core::daemon::Daemon;
use asterism_core::paths::Paths;
use asterism_proto::rpc::ErrorKind;
use asterism_proto::types::*;
use common::{eventually, eventually_async, init_repo, run_git};
use tempfile::TempDir;

struct Env {
    home: TempDir,
    repo: TempDir,
    daemon: Arc<Daemon>,
}

fn setup() -> Env {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    init_repo(repo.path());
    let daemon = Daemon::with_options(
        Paths {
            home: home.path().to_path_buf(),
        },
        Default::default(),
    )
    .unwrap();
    Env { home, repo, daemon }
}

fn sh(script: &str) -> SessionKind {
    SessionKind::Command {
        argv: vec!["sh".into(), "-c".into(), script.into()],
    }
}

async fn new_task(env: &Env, title: &str) -> Task {
    let project = env
        .daemon
        .add_project(&env.repo.path().display().to_string())
        .unwrap();
    let params = TaskCreateParams {
        project_id: project.id,
        title: title.into(),
        prompt: None,
        agent: None,
        base: None,
        issue: None,
        ..Default::default()
    };
    env.daemon.create_task(params).await.unwrap().task
}

async fn start(env: &Env, task: &Task, kind: SessionKind) -> Session {
    env.daemon
        .start_session(SessionStartParams {
            task_id: task.id,
            kind,
            prompt: None,
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn projects_are_idempotent_and_must_be_repos() {
    let env = setup();
    let path = env.repo.path().display().to_string();
    let a = env.daemon.add_project(&path).unwrap();
    let b = env.daemon.add_project(&path).unwrap();
    assert_eq!(a, b);

    let plain = tempfile::tempdir().unwrap();
    let err = env
        .daemon
        .add_project(&plain.path().display().to_string())
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::NotARepo);
}

#[tokio::test]
async fn create_task_makes_branch_and_worktree() {
    let env = setup();
    let task = new_task(&env, "Fix login").await;
    assert_eq!(task.branch, "asterism/1-fix-login");
    assert_eq!(task.base_branch, "main");
    assert!(Path::new(&task.worktree_path).join("README.md").exists());
    assert!(Path::new(&task.worktree_path).starts_with(env.home.path().join("worktrees")));
    run_git(
        env.repo.path(),
        &["rev-parse", "--verify", "asterism/1-fix-login"],
    );
}

#[tokio::test]
async fn unknown_agent_fails_before_creating_anything() {
    let env = setup();
    let project = env
        .daemon
        .add_project(&env.repo.path().display().to_string())
        .unwrap();
    let params = TaskCreateParams {
        project_id: project.id,
        title: "t".into(),
        prompt: None,
        agent: Some("nope".into()),
        base: None,
        issue: None,
        ..Default::default()
    };
    assert_eq!(
        env.daemon.create_task(params).await.unwrap_err().kind,
        ErrorKind::AgentUnavailable
    );
    assert!(env
        .daemon
        .tasks(TaskListParams::default())
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn session_send_read_wait_and_kill() {
    let env = setup();
    let task = new_task(&env, "shell work").await;
    let session = start(&env, &task, sh("echo ready; cat")).await;
    assert_eq!(session.status, SessionStatus::Working);

    let idle = env
        .daemon
        .wait(SessionWaitParams {
            session_id: session.id,
            until: SessionStatus::Idle,
            timeout_ms: Some(10_000),
        })
        .await
        .unwrap();
    assert_eq!(idle, SessionStatus::Idle);

    env.daemon
        .send(SessionSendParams {
            session_id: session.id,
            text: "ping\n".into(),
            submit: false,
        })
        .await
        .unwrap();
    let read = async |d: &Daemon| {
        d.read(SessionReadParams {
            session_id: session.id,
            lines: 5,
        })
        .await
        .unwrap()
        .text
    };
    assert!(eventually_async(async || read(&env.daemon).await.contains("ping")).await);

    env.daemon.kill_session(session.id).await.unwrap();
    let status = env
        .daemon
        .wait(SessionWaitParams {
            session_id: session.id,
            until: SessionStatus::Exited,
            timeout_ms: Some(5_000),
        })
        .await
        .unwrap();
    assert_eq!(status, SessionStatus::Exited);
    assert!(
        eventually(|| env.daemon.session(session.id).unwrap().status == SessionStatus::Exited)
            .await
    );
    assert_eq!(
        env.daemon.kill_session(session.id).await.unwrap_err().kind,
        ErrorKind::NotFound
    );
}

#[tokio::test]
async fn wait_times_out_while_busy() {
    let env = setup();
    let task = new_task(&env, "busy").await;
    let session = start(&env, &task, sh("while true; do echo x; sleep 0.2; done")).await;
    let err = env
        .daemon
        .wait(SessionWaitParams {
            session_id: session.id,
            until: SessionStatus::Idle,
            timeout_ms: Some(1_000),
        })
        .await
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::Timeout);
}

fn subagent_hook(session_id: i64, event: HookEvent, id: &str, failed: bool) -> SessionHookParams {
    SessionHookParams {
        session_id,
        event,
        agent_ref: None,
        subagent: Some(SubagentHook {
            id: id.into(),
            parent_id: None,
            kind: "Explore".into(),
            description: "look around".into(),
            failed,
            alias: None,
        }),
    }
}

fn aliased(mut params: SessionHookParams, alias: &str) -> SessionHookParams {
    if let Some(subagent) = params.subagent.as_mut() {
        subagent.alias = Some(alias.into());
    }
    params
}

#[tokio::test]
async fn async_subagents_finish_through_their_alias() {
    let env = setup();
    let task = new_task(&env, "async").await;
    let session = start(&env, &task, sh("sleep 30")).await;
    let mut events = env.daemon.subscribe();
    let id = session.id;
    for params in [
        subagent_hook(id, HookEvent::SubagentStart, "t1", false),
        aliased(
            subagent_hook(id, HookEvent::SubagentStart, "t1", false),
            "a1",
        ),
        aliased(
            subagent_hook(id, HookEvent::SubagentStart, "t1", false),
            "a1",
        ),
    ] {
        env.daemon.hook(params).unwrap();
    }
    assert_eq!(
        env.daemon.subagents(id).await.unwrap()[0].status,
        SubagentStatus::Running
    );
    for stop in ["unknown", "a1", "a1"] {
        env.daemon
            .hook(subagent_hook(id, HookEvent::SubagentStop, stop, false))
            .unwrap();
    }

    let list = env.daemon.subagents(id).await.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, "t1");
    assert_eq!(list[0].status, SubagentStatus::Done);
    let (mut started, mut updated) = (0, 0);
    while let Ok(event) = events.try_recv() {
        match event {
            Event::SubagentStarted { session_id, .. } if session_id == id => started += 1,
            Event::SubagentUpdated { session_id, .. } if session_id == id => updated += 1,
            _ => {}
        }
    }
    assert_eq!((started, updated), (1, 1));
}

#[tokio::test]
async fn subagents_are_tracked_per_session() {
    let env = setup();
    let task = new_task(&env, "subagents").await;
    let session = start(&env, &task, sh("sleep 30")).await;
    let mut events = env.daemon.subscribe();
    let id = session.id;
    env.daemon
        .hook(subagent_hook(id, HookEvent::SubagentStart, "a", false))
        .unwrap();
    env.daemon
        .hook(subagent_hook(id, HookEvent::SubagentStart, "a", false))
        .unwrap();
    env.daemon
        .hook(subagent_hook(id, HookEvent::SubagentStart, "b", false))
        .unwrap();
    env.daemon
        .hook(subagent_hook(id, HookEvent::SubagentStop, "a", false))
        .unwrap();
    env.daemon
        .hook(subagent_hook(id, HookEvent::SubagentStop, "b", true))
        .unwrap();
    env.daemon
        .hook(subagent_hook(id, HookEvent::SubagentStop, "nope", false))
        .unwrap();

    let list = env.daemon.subagents(id).await.unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].status, SubagentStatus::Done);
    assert!(list[0].ended_at.is_some());
    assert_eq!(list[1].status, SubagentStatus::Failed);

    let (mut started, mut updated) = (0, 0);
    while let Ok(event) = events.try_recv() {
        match event {
            Event::SubagentStarted { session_id, .. } if session_id == id => started += 1,
            Event::SubagentUpdated { session_id, .. } if session_id == id => updated += 1,
            _ => {}
        }
    }
    assert_eq!((started, updated), (2, 2));
    assert!(env.daemon.subagents(999_999).await.unwrap().is_empty());
}

#[tokio::test]
async fn running_subagents_end_with_their_session_and_go_with_it() {
    let env = setup();
    let task = new_task(&env, "ends").await;
    let session = start(&env, &task, sh("sleep 1")).await;
    env.daemon
        .hook(subagent_hook(
            session.id,
            HookEvent::SubagentStart,
            "a",
            false,
        ))
        .unwrap();
    assert!(
        eventually_async(async || env
            .daemon
            .subagents(session.id)
            .await
            .unwrap()
            .first()
            .is_some_and(|s| s.status == SubagentStatus::Ended))
        .await
    );
    env.daemon.remove_session(session.id).await.unwrap();
    assert!(env.daemon.subagents(session.id).await.unwrap().is_empty());
}

#[tokio::test]
async fn hooks_override_the_heuristic() {
    let env = setup();
    let task = new_task(&env, "hooked").await;
    let session = start(&env, &task, sh("echo x; sleep 30")).await;
    env.daemon
        .hook(SessionHookParams {
            session_id: session.id,
            event: HookEvent::Notification,
            agent_ref: Some("abc".into()),
            subagent: None,
        })
        .unwrap();
    let err = env
        .daemon
        .wait(SessionWaitParams {
            session_id: session.id,
            until: SessionStatus::Idle,
            timeout_ms: Some(3_000),
        })
        .await
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::Timeout);
    assert!(eventually(|| env.daemon.session(session.id).unwrap().status == SessionStatus::WaitingInput).await);
}

#[tokio::test]
async fn archive_keeps_worktree_changes_and_restore_brings_the_task_back() {
    let env = setup();
    let task = new_task(&env, "dirty").await;
    let scratch = Path::new(&task.worktree_path).join("scratch.txt");
    std::fs::write(&scratch, "wip").unwrap();

    let archived = env.daemon.archive_task(task.id).await.unwrap();
    assert!(archived.archived);
    assert_eq!(std::fs::read_to_string(&scratch).unwrap(), "wip");

    let restored = env.daemon.restore_task(task.id).await.unwrap();
    assert!(!restored.archived);
    assert_eq!(std::fs::read_to_string(&scratch).unwrap(), "wip");
}

#[tokio::test]
async fn restore_recreates_a_removed_worktree_from_its_branch() {
    let env = setup();
    let task = new_task(&env, "legacy").await;
    env.daemon.archive_task(task.id).await.unwrap();
    run_git(
        env.repo.path(),
        &["worktree", "remove", "--force", &task.worktree_path],
    );

    env.daemon.restore_task(task.id).await.unwrap();
    assert!(Path::new(&task.worktree_path).join("README.md").exists());
}

#[tokio::test]
async fn restore_fails_cleanly_without_the_branch() {
    let env = setup();
    let task = new_task(&env, "gone").await;
    env.daemon.archive_task(task.id).await.unwrap();
    run_git(
        env.repo.path(),
        &["worktree", "remove", "--force", &task.worktree_path],
    );
    run_git(env.repo.path(), &["branch", "-D", &task.branch]);

    assert_eq!(
        env.daemon.restore_task(task.id).await.unwrap_err().kind,
        ErrorKind::NotFound
    );
    assert!(env.daemon.task(task.id).unwrap().archived);
}

#[tokio::test]
async fn delete_check_reports_dirty_and_unmerged_work() {
    let env = setup();
    let task = new_task(&env, "check").await;
    let clean = env.daemon.delete_check(task.id).await.unwrap();
    assert_eq!(
        clean,
        TaskDeleteCheck {
            dirty: false,
            branch: task.branch.clone(),
            branch_exists: true,
            unmerged_commits: 0,
            shared_with: vec![],
        }
    );

    let wt = Path::new(&task.worktree_path);
    std::fs::write(wt.join("new.txt"), "x").unwrap();
    run_git(wt, &["add", "."]);
    run_git(wt, &["commit", "-qm", "work"]);
    std::fs::write(wt.join("more.txt"), "y").unwrap();
    let busy = env.daemon.delete_check(task.id).await.unwrap();
    assert!(busy.dirty);
    assert_eq!(busy.unmerged_commits, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn delete_removes_sessions_worktree_and_optionally_the_branch() {
    let env = setup();
    let keep = new_task(&env, "keep branch").await;
    let session = start(&env, &keep, sh("sleep 30")).await;
    let mut events = env.daemon.subscribe();
    assert_eq!(
        env.daemon.delete_task(keep.id, false).await.unwrap(),
        TaskDeleteResult { warning: None }
    );
    assert!(!Path::new(&keep.worktree_path).exists());
    run_git(env.repo.path(), &["rev-parse", "--verify", &keep.branch]);
    assert_eq!(
        env.daemon.task(keep.id).unwrap_err().kind,
        ErrorKind::NotFound
    );
    assert!(env.daemon.sessions(Some(keep.id)).unwrap().is_empty());
    let mut saw = (false, false);
    while let Ok(event) = events.try_recv() {
        saw.0 |= matches!(event, Event::SessionRemoved { session_id } if session_id == session.id);
        saw.1 |= matches!(event, Event::TaskRemoved { task_id } if task_id == keep.id);
    }
    assert_eq!(saw, (true, true));

    let drop = new_task(&env, "drop branch").await;
    env.daemon.delete_task(drop.id, true).await.unwrap();
    let out = std::process::Command::new("git")
        .args([
            "-C",
            &env.repo.path().display().to_string(),
            "rev-parse",
            "--verify",
            "--quiet",
            &drop.branch,
        ])
        .output()
        .unwrap();
    assert!(!out.status.success());
}

#[tokio::test(flavor = "multi_thread")]
async fn delete_many_reports_each_task_as_an_activity_step() {
    let env = setup();
    let a = new_task(&env, "first").await;
    let b = new_task(&env, "second").await;
    // The second delete of `a` fails, but the activity still runs on to `b`.
    let id = env.daemon.delete_tasks(&[a.id, a.id, b.id], false).unwrap();
    assert!(eventually(|| env.daemon.activities()[0].finished_at.is_some()).await);
    let activity = &env.daemon.activities()[0];
    assert_eq!(activity.id, id);
    assert_eq!(activity.kind, ActivityKind::DeleteTasks);
    assert_eq!(activity.status, ActivityStatus::Done);
    let steps: Vec<_> = activity
        .steps
        .iter()
        .map(|s| (s.label.as_str(), s.status))
        .collect();
    assert_eq!(
        steps,
        [
            ("first", ActivityStatus::Done),
            ("first", ActivityStatus::Failed),
            ("second", ActivityStatus::Done)
        ]
    );
    assert!(env.daemon.task(b.id).is_err());
}

#[tokio::test]
async fn diff_shows_worktree_changes() {
    let env = setup();
    let task = new_task(&env, "diff me").await;
    std::fs::write(
        Path::new(&task.worktree_path).join("added.txt"),
        "new line\n",
    )
    .unwrap();
    let patch = env.daemon.diff(task.id).await.unwrap().patch;
    assert!(patch.contains("+new line"), "{patch}");
}

#[tokio::test]
async fn changes_are_published_as_events() {
    let env = setup();
    let mut events = env.daemon.subscribe();
    let task = new_task(&env, "evented").await;
    let mut saw_task = false;
    while let Ok(event) = events.try_recv() {
        saw_task |= matches!(event, Event::TaskChanged(t) if t.id == task.id);
    }
    assert!(saw_task);
}

#[tokio::test]
async fn project_with_active_tasks_cannot_be_removed() {
    let env = setup();
    let task = new_task(&env, "keep").await;
    assert_eq!(
        env.daemon.remove_project(task.project_id).unwrap_err().kind,
        ErrorKind::InvalidParams
    );
    env.daemon.archive_task(task.id).await.unwrap();
    env.daemon.remove_project(task.project_id).unwrap();
}

#[tokio::test]
async fn task_ids_are_not_reused_after_project_removal() {
    let env = setup();
    let first = new_task(&env, "again").await;
    env.daemon.archive_task(first.id).await.unwrap();
    env.daemon.remove_project(first.project_id).unwrap();
    let second = new_task(&env, "again").await;
    assert_ne!(first.branch, second.branch);
}

#[tokio::test]
async fn restart_marks_non_resumable_sessions_exited() {
    let env = setup();
    let task = new_task(&env, "restart").await;
    let session = start(&env, &task, sh("sleep 30")).await;
    assert_eq!(
        env.daemon.session(session.id).unwrap().status,
        SessionStatus::Working
    );

    let restarted = Daemon::with_options(
        Paths {
            home: env.home.path().to_path_buf(),
        },
        Default::default(),
    )
    .unwrap();
    let mut events = restarted.subscribe();
    restarted.recover().await.unwrap();
    assert_eq!(
        restarted.session(session.id).unwrap().status,
        SessionStatus::Exited
    );
    // A hub mirroring this daemon may have listed the session before recover marked it.
    let mut announced = false;
    while let Ok(event) = events.try_recv() {
        announced |= matches!(
            event,
            Event::SessionStatusChanged { session_id, status: SessionStatus::Exited } if session_id == session.id
        );
    }
    assert!(announced, "recover did not announce the exited session");
    env.daemon.kill_session(session.id).await.unwrap();
}

#[tokio::test]
async fn zero_sized_resize_is_rejected() {
    let env = setup();
    let task = new_task(&env, "resize").await;
    let session = start(&env, &task, sh("echo alive; cat")).await;
    let resize = async |rows, cols| {
        env.daemon
            .resize(SessionResizeParams {
                session_id: session.id,
                rows,
                cols,
            })
            .await
    };
    assert_eq!(
        resize(0, 80).await.unwrap_err().kind,
        ErrorKind::InvalidParams
    );
    assert_eq!(
        resize(24, 0).await.unwrap_err().kind,
        ErrorKind::InvalidParams
    );
    let read = async || {
        env.daemon
            .read(SessionReadParams {
                session_id: session.id,
                lines: 5,
            })
            .await
            .unwrap()
            .text
    };
    assert!(eventually_async(async || read().await.contains("alive")).await);
}

#[tokio::test]
async fn read_includes_scrollback() {
    let env = setup();
    let task = new_task(&env, "scroll").await;
    let session = start(
        &env,
        &task,
        sh("read go; i=1; while [ $i -le 100 ]; do echo line$i; i=$((i+1)); done; cat"),
    )
    .await;
    env.daemon
        .resize(SessionResizeParams {
            session_id: session.id,
            rows: 24,
            cols: 80,
        })
        .await
        .unwrap();
    env.daemon
        .send(SessionSendParams {
            session_id: session.id,
            text: "go".into(),
            submit: true,
        })
        .await
        .unwrap();
    let read = async || {
        env.daemon
            .read(SessionReadParams {
                session_id: session.id,
                lines: 60,
            })
            .await
            .unwrap()
            .text
    };
    assert!(eventually_async(async || read().await.contains("line100")).await);
    let text = read().await;
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 60, "{text}");
    assert_eq!(lines[0], "line41");
    assert_eq!(lines[59], "line100");
}

#[tokio::test]
async fn exited_sessions_stay_readable() {
    let env = setup();
    let task = new_task(&env, "exited").await;
    let session = start(&env, &task, sh("echo done-marker")).await;
    let status = env
        .daemon
        .wait(SessionWaitParams {
            session_id: session.id,
            until: SessionStatus::Exited,
            timeout_ms: Some(5_000),
        })
        .await
        .unwrap();
    assert_eq!(status, SessionStatus::Exited);
    let read = async || {
        env.daemon
            .read(SessionReadParams {
                session_id: session.id,
                lines: 10,
            })
            .await
    };
    assert!(
        eventually_async(async || read().await.is_ok_and(|r| r.text.contains("done-marker"))).await
    );
    let missing = env
        .daemon
        .read(SessionReadParams {
            session_id: session.id + 100,
            lines: 10,
        })
        .await
        .unwrap_err();
    assert_eq!(missing.kind, ErrorKind::NotFound);
}

#[tokio::test]
async fn submit_marks_hooked_sessions_working() {
    let env = setup();
    let task = new_task(&env, "submit").await;
    let session = start(&env, &task, sh("cat")).await;
    env.daemon
        .hook(SessionHookParams {
            session_id: session.id,
            event: HookEvent::Stop,
            agent_ref: None,
            subagent: None,
        })
        .unwrap();
    env.daemon
        .send(SessionSendParams {
            session_id: session.id,
            text: "hi".into(),
            submit: true,
        })
        .await
        .unwrap();
    let err = env
        .daemon
        .wait(SessionWaitParams {
            session_id: session.id,
            until: SessionStatus::Idle,
            timeout_ms: Some(1_500),
        })
        .await
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::Timeout);
}

#[tokio::test]
async fn agent_env_policy_from_node_config_applies_to_sessions() {
    let env = setup();
    std::fs::write(
        env.home.path().join("config.toml"),
        "[agents.command.env]\nremove = [\"HOME\"]\nset = { FOO = \"bar\", ANTHROPIC_BASE_URL = \"http://proxy\" }\n",
    )
    .unwrap();
    let task = new_task(&env, "env policy").await;
    let session = start(
        &env,
        &task,
        sh("echo \"foo=$FOO home=[$HOME] base=$ANTHROPIC_BASE_URL task=$ASTERISM_TASK\"; sleep 30"),
    )
    .await;
    let read = async || {
        env.daemon
            .read(SessionReadParams {
                session_id: session.id,
                lines: 5,
            })
            .await
            .unwrap()
            .text
    };
    let expected = format!("foo=bar home=[] base=http://proxy task={}", task.id);
    assert!(
        eventually_async(async || read().await.contains(&expected)).await,
        "{}",
        read().await
    );
    env.daemon.kill_session(session.id).await.unwrap();
}

#[tokio::test]
async fn broken_node_config_fails_session_start_with_a_clear_error() {
    let env = setup();
    let task = new_task(&env, "broken config").await;
    std::fs::write(env.home.path().join("config.toml"), "[agents.command\n").unwrap();
    let err = env
        .daemon
        .start_session(SessionStartParams {
            task_id: task.id,
            kind: sh("true"),
            prompt: None,
        })
        .await
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::InvalidParams);
    assert!(err.message.contains("config.toml"), "{}", err.message);
}

#[tokio::test]
async fn agent_config_roundtrips_through_the_daemon() {
    let env = setup();
    let config = AgentConfig {
        args: vec!["--model".into(), "opus".into()],
        hooks: Some(
            serde_json::json!({"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "say done"}]}]}}),
        ),
        ..Default::default()
    };
    env.daemon.set_agent_config("claude", &config).unwrap();
    assert_eq!(env.daemon.agent_config("claude").unwrap(), config);
    assert_eq!(
        env.daemon
            .set_agent_config("shell", &config)
            .unwrap_err()
            .kind,
        ErrorKind::InvalidParams
    );
}

#[tokio::test]
async fn shell_env_settings_reach_new_sessions() {
    let env = setup();
    let config = AgentConfig {
        env: EnvSettings {
            set: [("FROM_SETTINGS".to_string(), "yes".to_string())].into(),
            ..Default::default()
        },
        ..Default::default()
    };
    env.daemon.set_agent_config("command", &config).unwrap();
    let task = new_task(&env, "settings env").await;
    let session = start(&env, &task, sh("echo \"value=$FROM_SETTINGS\"; sleep 30")).await;
    let read = async || {
        env.daemon
            .read(SessionReadParams {
                session_id: session.id,
                lines: 5,
            })
            .await
            .unwrap()
            .text
    };
    assert!(
        eventually_async(async || read().await.contains("value=yes")).await,
        "{}",
        read().await
    );
    env.daemon.remove_session(session.id).await.unwrap();
}

#[tokio::test]
async fn remove_session_stops_live_sessions_and_deletes_them() {
    let env = setup();
    let task = new_task(&env, "remove").await;
    let live = start(&env, &task, sh("sleep 30")).await;
    let mut events = env.daemon.subscribe();
    env.daemon.remove_session(live.id).await.unwrap();
    assert_eq!(
        env.daemon.session(live.id).unwrap_err().kind,
        ErrorKind::NotFound
    );
    // Give the status forwarder time to (wrongly) report the exit.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let mut removed = false;
    while let Ok(event) = events.try_recv() {
        assert!(
            !matches!(event, Event::SessionStatusChanged { session_id, .. } if session_id == live.id),
            "{event:?}"
        );
        removed |= matches!(event, Event::SessionRemoved { session_id } if session_id == live.id);
    }
    assert!(removed);

    let exited = start(&env, &task, sh("exit 0")).await;
    env.daemon
        .wait(SessionWaitParams {
            session_id: exited.id,
            until: SessionStatus::Exited,
            timeout_ms: Some(5_000),
        })
        .await
        .unwrap();
    env.daemon.remove_session(exited.id).await.unwrap();
    assert!(env.daemon.sessions(Some(task.id)).unwrap().is_empty());
    assert_eq!(
        env.daemon.remove_session(9_999).await.unwrap_err().kind,
        ErrorKind::NotFound
    );
}

#[tokio::test]
async fn remove_force_kills_stubborn_sessions() {
    let env = setup();
    let task = new_task(&env, "stubborn").await;
    let session = start(
        &env,
        &task,
        sh("trap '' HUP TERM INT; (while true; do sleep 1; done) & echo pid=$$ child=$!; while true; do sleep 1; done"),
    )
    .await;
    let read = async || {
        env.daemon
            .read(SessionReadParams {
                session_id: session.id,
                lines: 5,
            })
            .await
            .unwrap()
            .text
    };
    assert!(eventually_async(async || read().await.contains("child=")).await);
    let text = read().await;
    let field = |name: &str| {
        text.split(name)
            .nth(1)
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap()
            .to_string()
    };
    let (pid, child) = (field("pid="), field("child="));
    let alive = |pid: &str| {
        std::process::Command::new("kill")
            .args(["-0", pid])
            .output()
            .unwrap()
            .status
            .success()
    };
    assert!(alive(&pid) && alive(&child));
    let started = std::time::Instant::now();
    env.daemon.remove_session(session.id).await.unwrap();
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
    assert_eq!(
        env.daemon.session(session.id).unwrap_err().kind,
        ErrorKind::NotFound
    );
    assert!(
        eventually(|| !alive(&pid)).await,
        "process {pid} survived remove"
    );
    // Only a kill of the whole process group ends the child; procps `kill -KILL -<pgid>` is unreliable.
    assert!(
        eventually(|| !alive(&child)).await,
        "child {child} of the session survived remove"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn stats_cover_running_sessions_and_requested_pids() {
    let env = setup();
    let task = new_task(&env, "Stats").await;
    let session = start(&env, &task, sh("sleep 30")).await;
    let me = std::process::id();
    let stats = env.daemon.stats(NodeStatsParams { pids: vec![me] });
    assert!(stats.daemon.memory_bytes > 0);
    let entry = stats
        .sessions
        .iter()
        .find(|s| s.session_id == session.id)
        .expect("running session is measured");
    assert!(entry.stats.memory_bytes > 0);
    assert_eq!(stats.processes.len(), 1);
    assert_eq!(stats.processes[0].pid, me);
    env.daemon.kill_session(session.id).await.ok();
}

#[tokio::test]
async fn worktrees_cover_main_linked_and_foreign_checkouts() {
    let env = setup();
    let project = env
        .daemon
        .add_project(&env.repo.path().display().to_string())
        .unwrap();
    let task = new_task(&env, "listed").await;
    let foreign = tempfile::tempdir().unwrap();
    let foreign_path = foreign.path().join("hand-made");
    run_git(
        env.repo.path(),
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "hand",
            &foreign_path.display().to_string(),
        ],
    );

    let list = env.daemon.project_worktrees(project.id).unwrap();
    assert_eq!(list.len(), 3);
    assert!(list[0].is_main);
    let linked = list
        .iter()
        .find(|w| w.task_ids == vec![task.id])
        .expect("task worktree is linked despite symlinked tmp paths");
    assert_eq!(
        linked.base_branch.as_deref(),
        Some(task.base_branch.as_str())
    );
    let hand = list
        .iter()
        .find(|w| w.branch.as_deref() == Some("hand"))
        .unwrap();
    assert_eq!(
        (hand.task_ids.is_empty(), hand.base_branch.as_ref()),
        (true, None)
    );

    let sizes = env.daemon.project_worktree_sizes(project.id).unwrap();
    assert_eq!(sizes.len(), 3);
    assert!(sizes.iter().all(|s| s.bytes > 0));
}

#[tokio::test]
async fn worktree_remove_only_takes_unlinked_listed_worktrees() {
    let env = setup();
    let project = env
        .daemon
        .add_project(&env.repo.path().display().to_string())
        .unwrap();
    let task = new_task(&env, "linked").await;
    let foreign = tempfile::tempdir().unwrap();
    let foreign_path = foreign.path().join("hand-made");
    run_git(
        env.repo.path(),
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "hand",
            &foreign_path.display().to_string(),
        ],
    );
    let list = env.daemon.project_worktrees(project.id).unwrap();
    let main = list.iter().find(|w| w.is_main).unwrap().path.clone();
    let hand = list
        .iter()
        .find(|w| w.branch.as_deref() == Some("hand"))
        .unwrap()
        .path
        .clone();

    for refused in [
        main,
        task.worktree_path.clone(),
        "/not/a/worktree".to_string(),
    ] {
        assert_eq!(
            env.daemon
                .remove_worktree(project.id, &refused)
                .unwrap_err()
                .kind,
            ErrorKind::InvalidParams,
            "{refused}"
        );
    }
    env.daemon.remove_worktree(project.id, &hand).unwrap();
    assert!(!foreign_path.exists());
    env.daemon.prune_worktrees(project.id).unwrap();
}

#[tokio::test]
async fn restore_refuses_an_occupied_worktree_path() {
    let env = setup();
    let task = new_task(&env, "occupied").await;
    env.daemon.archive_task(task.id).await.unwrap();
    run_git(
        env.repo.path(),
        &["worktree", "remove", "--force", &task.worktree_path],
    );
    std::fs::create_dir_all(&task.worktree_path).unwrap();

    let err = env.daemon.restore_task(task.id).await.unwrap_err();
    assert_eq!(err.kind, ErrorKind::InvalidParams);
    assert!(err.message.contains(&task.worktree_path), "{}", err.message);
    assert!(env.daemon.task(task.id).unwrap().archived);
}

#[test]
fn hello_reports_the_configured_node_name() {
    let home = tempfile::tempdir().unwrap();
    let daemon = Daemon::with_options(
        Paths {
            home: home.path().to_path_buf(),
        },
        asterism_core::daemon::DaemonOptions {
            node_name: Some("test-node".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let hello = daemon
        .hello(HelloParams {
            proto_version: asterism_proto::PROTO_VERSION,
            client_kind: ClientKind::Cli,
        })
        .unwrap();
    assert_eq!(hello.hostname, "test-node");
}

fn hello_with(options: asterism_core::daemon::DaemonOptions) -> HelloResult {
    let home = tempfile::tempdir().unwrap();
    let daemon = Daemon::with_options(
        Paths {
            home: home.path().to_path_buf(),
        },
        options,
    )
    .unwrap();
    daemon
        .hello(HelloParams {
            proto_version: asterism_proto::PROTO_VERSION,
            client_kind: ClientKind::Cli,
        })
        .unwrap()
}

fn hello_at(daemon: &Daemon, proto_version: u32) -> asterism_core::error::Result<HelloResult> {
    daemon.hello(HelloParams {
        proto_version,
        client_kind: ClientKind::Cli,
    })
}

#[test]
fn hello_returns_server_id() {
    let home = tempfile::tempdir().unwrap();
    let open = || {
        Daemon::new(Paths {
            home: home.path().to_path_buf(),
        })
        .unwrap()
    };
    let id = hello_at(&open(), asterism_proto::PROTO_VERSION)
        .unwrap()
        .server_id;
    assert!(!id.is_empty());
    let again = hello_at(&open(), asterism_proto::PROTO_VERSION)
        .unwrap()
        .server_id;
    assert_eq!(id, again);
}

#[test]
fn hello_accepts_previous_protocol() {
    let home = tempfile::tempdir().unwrap();
    let daemon = Daemon::new(Paths {
        home: home.path().to_path_buf(),
    })
    .unwrap();
    let hello = hello_at(&daemon, asterism_proto::PROTO_VERSION_PREVIOUS).unwrap();
    assert_eq!(hello.proto_version, asterism_proto::PROTO_VERSION_PREVIOUS);
}

#[test]
fn hello_refuses_older_protocol() {
    let home = tempfile::tempdir().unwrap();
    let daemon = Daemon::new(Paths {
        home: home.path().to_path_buf(),
    })
    .unwrap();
    let err = hello_at(&daemon, 1).unwrap_err();
    assert_eq!(err.kind, ErrorKind::IncompatibleVersion);
    assert!(
        err.message.contains('3') && err.message.contains('1'),
        "{}",
        err.message
    );
}

#[test]
fn hello_reports_role_and_executable() {
    let hello = hello_with(asterism_core::daemon::DaemonOptions {
        role: Role::Machine,
        ..Default::default()
    });
    assert_eq!(hello.role, Role::Machine);
    assert_eq!(
        hello.exe,
        std::env::current_exe().unwrap().to_string_lossy()
    );
}

#[cfg(feature = "test-fixtures")]
#[test]
fn machine_role_keeps_only_agent_integrations() {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths {
        home: home.path().to_path_buf(),
    };
    let integrations = asterism_core::integrations::Integrations::with(vec![
        Arc::new(asterism_core::integrations::fixtures::VmFake::default()),
        Arc::new(asterism_core::integrations::fixtures::Echo::default()),
    ]);
    let daemon = Daemon::with_options(
        paths,
        asterism_core::daemon::DaemonOptions {
            role: Role::Machine,
            integrations: Some(integrations),
            ..Default::default()
        },
    )
    .unwrap();
    let names: Vec<String> = daemon
        .integration_list()
        .unwrap()
        .into_iter()
        .map(|i| i.name)
        .collect();
    assert_eq!(names, ["echo"]);
}

#[test]
fn machine_role_runs_only_claude_by_default() {
    let home = tempfile::tempdir().unwrap();
    let daemon = Daemon::with_options(
        Paths {
            home: home.path().to_path_buf(),
        },
        asterism_core::daemon::DaemonOptions {
            role: Role::Machine,
            ..Default::default()
        },
    )
    .unwrap();
    let names: Vec<String> = daemon
        .integration_list()
        .unwrap()
        .into_iter()
        .map(|i| i.name)
        .collect();
    assert_eq!(names, ["claude"]);
}

#[test]
fn hello_defaults_to_node_role() {
    assert_eq!(hello_with(Default::default()).role, Role::Node);
}

fn hook(env: &Env, session: &Session, event: HookEvent) {
    env.daemon
        .hook(SessionHookParams {
            session_id: session.id,
            event,
            agent_ref: None,
            subagent: None,
        })
        .unwrap();
}

async fn wait_for_entries(env: &Env, count: usize) -> Vec<NotificationEntry> {
    assert!(eventually(|| env.daemon.notifications().unwrap().len() == count).await);
    env.daemon.notifications().unwrap()
}

#[tokio::test]
async fn waiting_hook_creates_one_entry_with_names() {
    let env = setup();
    let task = new_task(&env, "notify me").await;
    let session = start(&env, &task, sh("sleep 30")).await;
    hook(&env, &session, HookEvent::Notification);
    let entries = wait_for_entries(&env, 1).await;
    let project = &env.daemon.projects().unwrap()[0];
    assert_eq!(entries[0].kind, NOTIFICATION_KIND_WAITING);
    assert_eq!(entries[0].session_id, Some(session.id));
    assert_eq!(entries[0].task_title.as_deref(), Some(task.title.as_str()));
    assert_eq!(
        entries[0].project_name.as_deref(),
        Some(project.name.as_str())
    );
    assert_eq!(entries[0].resolved_at, None);
}

#[tokio::test]
async fn waiting_episodes_each_get_one_entry() {
    let env = setup();
    let task = new_task(&env, "flip").await;
    let session = start(&env, &task, sh("sleep 30")).await;
    hook(&env, &session, HookEvent::Notification);
    wait_for_entries(&env, 1).await;
    hook(&env, &session, HookEvent::PromptSubmit);
    assert!(eventually(|| env.daemon.notifications().unwrap()[0].resolved_at.is_some()).await);
    hook(&env, &session, HookEvent::Notification);
    let entries = wait_for_entries(&env, 2).await;
    assert_eq!(
        entries.iter().filter(|n| n.resolved_at.is_none()).count(),
        1
    );
}

#[tokio::test]
async fn removing_a_waiting_session_resolves_its_entry() {
    let env = setup();
    let task = new_task(&env, "remove").await;
    let session = start(&env, &task, sh("sleep 30")).await;
    hook(&env, &session, HookEvent::Notification);
    wait_for_entries(&env, 1).await;
    env.daemon.remove_session(session.id).await.unwrap();
    assert!(env.daemon.notifications().unwrap()[0].resolved_at.is_some());
}

#[tokio::test]
async fn deleting_a_task_deletes_its_notifications() {
    let env = setup();
    let task = new_task(&env, "delete").await;
    let session = start(&env, &task, sh("sleep 30")).await;
    hook(&env, &session, HookEvent::Notification);
    let id = wait_for_entries(&env, 1).await[0].id;
    let mut events = env.daemon.subscribe();
    env.daemon.delete_task(task.id, false).await.unwrap();
    assert!(env.daemon.notifications().unwrap().is_empty());
    let mut removed = false;
    while let Ok(event) = events.try_recv() {
        removed |= event == Event::NotificationRemoved { id };
    }
    assert!(removed);
}

#[tokio::test]
async fn read_all_skips_active_waiting() {
    let env = setup();
    let task = new_task(&env, "read").await;
    let session = start(&env, &task, sh("sleep 30")).await;
    hook(&env, &session, HookEvent::Notification);
    wait_for_entries(&env, 1).await;
    env.daemon.read_all_notifications().unwrap();
    assert_eq!(env.daemon.notifications().unwrap()[0].read_at, None);
}

#[tokio::test]
async fn reopening_the_daemon_resolves_waiting_entries_before_recover() {
    let env = setup();
    let task = new_task(&env, "restart").await;
    let session = start(&env, &task, sh("sleep 30")).await;
    hook(&env, &session, HookEvent::Notification);
    wait_for_entries(&env, 1).await;
    let reopened = Daemon::with_options(
        Paths {
            home: env.home.path().to_path_buf(),
        },
        Default::default(),
    )
    .unwrap();
    assert!(reopened.notifications().unwrap()[0].resolved_at.is_some());
}

fn later(hours: i64) -> i64 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    now + hours * 3600 + 60
}

fn auto_delete(env: &Env, hours: u32, delete_branch: bool, force: bool) {
    let mut config = env.daemon.node_config().unwrap().config;
    config.archive = ArchiveSettings {
        auto_delete_after_hours: Some(hours),
        delete_branch,
        force,
    };
    env.daemon.set_node_config(&config).unwrap();
}

async fn archived_task(env: &Env, title: &str) -> Task {
    let task = new_task(env, title).await;
    env.daemon.archive_task(task.id).await.unwrap();
    task
}

fn gone(env: &Env, task: &Task) -> bool {
    env.daemon.task(task.id).is_err() && !Path::new(&task.worktree_path).exists()
}

fn branch_exists(env: &Env, task: &Task) -> bool {
    asterism_core::git::branch_exists(env.repo.path(), &task.branch)
}

#[tokio::test]
async fn sweep_does_nothing_when_disabled() {
    let env = setup();
    let task = archived_task(&env, "off").await;
    env.daemon.sweep_archived(later(1000 * 24)).await.unwrap();
    assert!(env.daemon.task(task.id).unwrap().archived);
}

#[tokio::test]
async fn sweep_ignores_tasks_not_yet_due() {
    let env = setup();
    auto_delete(&env, 14 * 24, true, false);
    let task = archived_task(&env, "young").await;
    env.daemon.sweep_archived(later(13 * 24)).await.unwrap();
    assert!(env.daemon.task(task.id).unwrap().archived);
    assert!(Path::new(&task.worktree_path).exists());
}

#[tokio::test]
async fn sweep_deletes_task_worktree_and_branch() {
    let env = setup();
    auto_delete(&env, 24, true, false);
    let task = archived_task(&env, "old").await;
    env.daemon.sweep_archived(later(24)).await.unwrap();
    assert!(gone(&env, &task));
    assert!(!branch_exists(&env, &task));
}

#[tokio::test]
async fn sweep_keeps_branch_when_not_configured() {
    let env = setup();
    auto_delete(&env, 24, false, false);
    let task = archived_task(&env, "keep branch").await;
    env.daemon.sweep_archived(later(24)).await.unwrap();
    assert!(gone(&env, &task));
    assert!(branch_exists(&env, &task));
}

#[tokio::test]
async fn sweep_skips_dirty_and_deletes_the_rest() {
    let env = setup();
    auto_delete(&env, 24, true, false);
    let dirty = new_task(&env, "dirty").await;
    let scratch = Path::new(&dirty.worktree_path).join("scratch.txt");
    std::fs::write(&scratch, "wip").unwrap();
    env.daemon.archive_task(dirty.id).await.unwrap();
    let clean = archived_task(&env, "clean").await;
    env.daemon.sweep_archived(later(24)).await.unwrap();
    assert!(env.daemon.task(dirty.id).unwrap().archived);
    assert_eq!(std::fs::read_to_string(&scratch).unwrap(), "wip");
    assert!(gone(&env, &clean));
}

#[tokio::test]
async fn sweep_keeps_unmerged_branch_unless_forced() {
    let env = setup();
    auto_delete(&env, 24, true, false);
    let task = new_task(&env, "unmerged").await;
    let wt = Path::new(&task.worktree_path);
    std::fs::write(wt.join("new.txt"), "x").unwrap();
    common::commit_all(wt, "work");
    env.daemon.archive_task(task.id).await.unwrap();
    env.daemon.sweep_archived(later(24)).await.unwrap();
    assert!(gone(&env, &task));
    assert!(branch_exists(&env, &task));

    auto_delete(&env, 24, true, true);
    let forced = new_task(&env, "unmerged forced").await;
    let wt = Path::new(&forced.worktree_path);
    std::fs::write(wt.join("new.txt"), "x").unwrap();
    common::commit_all(wt, "work");
    env.daemon.archive_task(forced.id).await.unwrap();
    env.daemon.sweep_archived(later(24)).await.unwrap();
    assert!(gone(&env, &forced));
    assert!(!branch_exists(&env, &forced));
}

#[tokio::test]
async fn sweep_force_deletes_dirty_worktree() {
    let env = setup();
    auto_delete(&env, 24, false, true);
    let task = new_task(&env, "dirty forced").await;
    std::fs::write(Path::new(&task.worktree_path).join("scratch.txt"), "wip").unwrap();
    env.daemon.archive_task(task.id).await.unwrap();
    env.daemon.sweep_archived(later(24)).await.unwrap();
    assert!(gone(&env, &task));
}

#[tokio::test]
async fn sweep_skips_worktree_whose_status_cannot_be_read() {
    let env = setup();
    auto_delete(&env, 24, false, false);
    let task = new_task(&env, "unreadable").await;
    let wt = Path::new(&task.worktree_path);
    let git_dir = run_git(wt, &["rev-parse", "--absolute-git-dir"]);
    std::fs::write(Path::new(git_dir.trim()).join("index"), "garbage").unwrap();
    env.daemon.archive_task(task.id).await.unwrap();
    env.daemon.sweep_archived(later(24)).await.unwrap();
    assert!(env.daemon.task(task.id).unwrap().archived);
}

#[tokio::test]
async fn sweep_counts_hours() {
    let env = setup();
    auto_delete(&env, 2, false, false);
    let task = archived_task(&env, "hours").await;
    env.daemon.sweep_archived(later(1)).await.unwrap();
    assert!(env.daemon.task(task.id).unwrap().archived);
    env.daemon.sweep_archived(later(2)).await.unwrap();
    assert!(gone(&env, &task));
}

#[cfg(feature = "test-fixtures")]
fn echo_daemon(home: &Path, call_timeout: std::time::Duration) -> Arc<Daemon> {
    use asterism_core::integrations::{fixtures::Echo, Integrations};
    Daemon::with_options(
        Paths {
            home: home.to_path_buf(),
        },
        asterism_core::daemon::DaemonOptions {
            integrations: Some(Integrations::with(vec![Arc::new(Echo::default())])),
            integration_call_timeout: call_timeout,
            ..Default::default()
        },
    )
    .unwrap()
}

#[cfg(feature = "test-fixtures")]
#[tokio::test]
async fn integration_call_needs_setup_without_token() {
    let home = tempfile::tempdir().unwrap();
    let daemon = echo_daemon(home.path(), std::time::Duration::from_secs(20));
    let err = daemon
        .integration_call("echo", "forge.status", serde_json::json!({}), None)
        .await
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::NeedsSetup);
    assert!(
        err.message
            .contains("Token is not set, see Settings → Integrations"),
        "{}",
        err.message
    );
    let err = daemon
        .integration_call("nope", "forge.status", serde_json::json!({}), None)
        .await
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::PluginError);
    assert_eq!(err.message, "integration nope is not available");
}

#[cfg(feature = "test-fixtures")]
#[tokio::test]
async fn integration_call_times_out() {
    let home = tempfile::tempdir().unwrap();
    let daemon = echo_daemon(home.path(), std::time::Duration::from_millis(200));
    daemon
        .set_integration_settings("echo", &[("token".into(), serde_json::json!("t"))].into())
        .unwrap();
    let started = std::time::Instant::now();
    let timeout = Some(daemon.call_timeout());
    let (slow, status) = tokio::join!(
        daemon.integration_call(
            "echo",
            "echo.sleep",
            serde_json::json!({"seconds": 5}),
            timeout
        ),
        daemon.integration_call("echo", "forge.status", serde_json::json!({}), timeout),
    );
    let err = slow.unwrap_err();
    assert_eq!(err.kind, ErrorKind::Timeout);
    assert_eq!(err.message, "integration echo did not answer within 0.2 s");
    assert!(started.elapsed() < std::time::Duration::from_secs(1));
    assert_eq!(status.unwrap()["authenticated"], true);
}

#[cfg(feature = "test-fixtures")]
#[tokio::test]
async fn integration_list_reports_needs_setup() {
    let home = tempfile::tempdir().unwrap();
    let daemon = echo_daemon(home.path(), std::time::Duration::from_secs(20));
    let list = daemon.integration_list().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].name, "echo");
    assert_eq!(list[0].needs_setup, ["Token"]);
    assert!(list[0]
        .capabilities
        .contains(&"forge:echo-forge".to_string()));
    daemon
        .set_integration_settings("echo", &[("token".into(), serde_json::json!("t"))].into())
        .unwrap();
    assert!(daemon.integration_list().unwrap()[0].needs_setup.is_empty());
}

#[tokio::test]
async fn removed_plugin_methods_are_unknown() {
    let env = setup();
    for removed in ["plugin.install", "plugin.list", "store.add"] {
        let err =
            asterism_core::rpc::dispatch_method(&env.daemon, removed, serde_json::Value::Null)
                .await
                .unwrap_err();
        assert_eq!(err.kind, ErrorKind::MethodNotFound, "{removed}");
    }
}
