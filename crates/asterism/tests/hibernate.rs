#![cfg(feature = "test-fixtures")]

mod common;

use std::sync::Arc;
use std::time::Duration;

use asterism_core::daemon::{Daemon, DaemonOptions};
use asterism_core::paths::Paths;
use asterism_proto::types::*;
use common::{eventually, eventually_async, init_repo};

struct Fixture {
    home: tempfile::TempDir,
    _repo: tempfile::TempDir,
    daemon: Arc<Daemon>,
    session: i64,
}

fn open(home: &std::path::Path) -> Arc<Daemon> {
    let paths = Paths {
        home: home.join("h"),
    };
    let options = DaemonOptions {
        hibernate_minute: Duration::from_millis(10),
        integrations: common::with_echo(&paths, Default::default()),
        ..Default::default()
    };
    Daemon::with_options(paths, options).unwrap()
}

/// A daemon with the echo fixture, hibernating echo-agent after one (shortened) minute.
fn setup() -> (tempfile::TempDir, tempfile::TempDir, Arc<Daemon>, Project) {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    init_repo(repo.path());
    let paths = Paths {
        home: home.path().join("h"),
    };
    paths.ensure_dirs().unwrap();
    common::set_echo_token(&paths);
    let daemon = open(home.path());
    // The home path in the agent's argv lets tests signal exactly this test's process.
    let config = AgentConfig {
        args: vec![home.path().display().to_string()],
        hibernate_after_min: Some(1),
        ..Default::default()
    };
    daemon.set_agent_config("echo-agent", &config).unwrap();
    let project = daemon
        .add_project(&repo.path().display().to_string())
        .unwrap();
    (home, repo, daemon, project)
}

/// Starts an echo-agent session that reported agent ref "r1" and has gone idle.
async fn idle_session() -> Fixture {
    let (home, repo, daemon, project) = setup();
    let params = TaskCreateParams {
        project_id: project.id,
        title: "t".into(),
        agent: Some("echo-agent".into()),
        ..Default::default()
    };
    let session = daemon
        .create_task(params)
        .await
        .unwrap()
        .session
        .unwrap()
        .id;
    daemon
        .hook(SessionHookParams {
            session_id: session,
            event: HookEvent::Stop,
            agent_ref: Some("r1".into()),
            subagent: None,
        })
        .unwrap();
    wait_status(&daemon, session, SessionStatus::Idle).await;
    Fixture {
        home,
        _repo: repo,
        daemon,
        session,
    }
}

async fn wait_status(daemon: &Daemon, session: i64, status: SessionStatus) {
    assert!(
        eventually(|| daemon.session(session).unwrap().status == status).await,
        "session never became {status:?}, is {:?}",
        daemon.session(session).unwrap().status
    );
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

fn running(daemon: &Daemon) -> usize {
    daemon.stats(NodeStatsParams::default()).sessions.len()
}

#[tokio::test]
async fn idle_unattached_session_hibernates_and_stays_asleep_across_restart() {
    let f = idle_session().await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    f.daemon.hibernate_idle().unwrap();
    wait_status(&f.daemon, f.session, SessionStatus::Hibernated).await;
    assert_eq!(running(&f.daemon), 0);
    assert!(screen(&f.daemon, f.session).await.contains("started"));

    let restarted = open(f.home.path());
    restarted.recover().await.unwrap();
    assert_eq!(
        restarted.session(f.session).unwrap().status,
        SessionStatus::Hibernated
    );
    assert_eq!(running(&restarted), 0);
}

#[tokio::test]
async fn attached_session_is_not_hibernated() {
    let f = idle_session().await;
    let _attached = f.daemon.attach(f.session).await.unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    f.daemon.hibernate_idle().unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        f.daemon.session(f.session).unwrap().status,
        SessionStatus::Idle
    );
}

fn subagent(f: &Fixture, event: HookEvent) {
    f.daemon
        .hook(SessionHookParams {
            session_id: f.session,
            event,
            agent_ref: None,
            subagent: Some(SubagentHook {
                id: "a".into(),
                parent_id: None,
                kind: "Explore".into(),
                description: "d".into(),
                failed: false,
                alias: None,
            }),
        })
        .unwrap();
}

#[tokio::test]
async fn session_with_a_running_subagent_stays_working_and_awake() {
    let f = idle_session().await;
    subagent(&f, HookEvent::SubagentStart);
    wait_status(&f.daemon, f.session, SessionStatus::Working).await;
    // Hook-driven Working only ends after output falls silent, so let the echo agent print once.
    f.daemon
        .send(SessionSendParams {
            session_id: f.session,
            text: "x".into(),
            submit: false,
        })
        .await
        .unwrap();
    tokio::time::sleep(asterism_core::status::IDLE_AFTER + Duration::from_millis(500)).await;
    assert_eq!(
        f.daemon.session(f.session).unwrap().status,
        SessionStatus::Working
    );
    f.daemon.hibernate_idle().unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(running(&f.daemon), 1);

    subagent(&f, HookEvent::SubagentStop);
    let limit = asterism_core::status::BUSY_RECHECK + Duration::from_secs(2);
    assert!(
        common::eventually_within(limit, || {
            f.daemon.session(f.session).unwrap().status == SessionStatus::Idle
        })
        .await
    );
    f.daemon.hibernate_idle().unwrap();
    wait_status(&f.daemon, f.session, SessionStatus::Hibernated).await;
}

async fn hibernated() -> Fixture {
    let f = idle_session().await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    f.daemon.hibernate_idle().unwrap();
    wait_status(&f.daemon, f.session, SessionStatus::Hibernated).await;
    f
}

#[tokio::test]
async fn attach_wakes_with_the_agent_ref() {
    let f = hibernated().await;
    f.daemon.attach(f.session).await.unwrap();
    assert!(
        eventually_async(async || screen(&f.daemon, f.session).await.contains("resumed r1")).await
    );
    assert_ne!(
        f.daemon.session(f.session).unwrap().status,
        SessionStatus::Hibernated
    );
    assert_eq!(running(&f.daemon), 1);
}

#[tokio::test]
async fn send_wakes_and_delivers() {
    let f = hibernated().await;
    f.daemon
        .send(SessionSendParams {
            session_id: f.session,
            text: "ping".into(),
            submit: false,
        })
        .await
        .unwrap();
    assert!(eventually_async(async || screen(&f.daemon, f.session).await.contains("ping")).await);
}

#[tokio::test]
async fn concurrent_wakes_spawn_one_process() {
    let f = hibernated().await;
    let (a, b) = tokio::join!(f.daemon.attach(f.session), f.daemon.attach(f.session));
    a.unwrap();
    b.unwrap();
    assert_eq!(running(&f.daemon), 1);
}

#[tokio::test]
async fn archived_task_does_not_wake() {
    let f = hibernated().await;
    let task = f.daemon.session(f.session).unwrap().task_id;
    f.daemon.archive_task(task).await.unwrap();
    assert!(f.daemon.attach(f.session).await.is_err());
    assert_eq!(
        f.daemon.session(f.session).unwrap().status,
        SessionStatus::Exited
    );
}

fn signal_agent(f: &Fixture, signal: &str) {
    let marker = f.home.path().display().to_string();
    let status = std::process::Command::new("pkill")
        .args([&format!("-{signal}"), "-f", &marker])
        .status()
        .unwrap();
    assert!(status.success(), "no agent process matched {marker}");
}

#[tokio::test]
async fn agent_killed_from_outside_hibernates_and_wakes() {
    let f = idle_session().await;
    signal_agent(&f, "TERM");
    wait_status(&f.daemon, f.session, SessionStatus::Hibernated).await;

    f.daemon.attach(f.session).await.unwrap();
    assert!(
        eventually_async(async || screen(&f.daemon, f.session).await.contains("resumed r1")).await
    );
}

#[tokio::test]
async fn killed_session_stays_exited() {
    let f = idle_session().await;
    f.daemon.kill_session(f.session).await.unwrap();
    wait_status(&f.daemon, f.session, SessionStatus::Exited).await;
}

/// A shell session running a process named `name` that does `work`, quiet long enough to hibernate.
async fn quiet_shell(name: &str, work: &str) -> Fixture {
    let (home, repo, daemon, project) = setup();
    let task = daemon
        .create_task(TaskCreateParams {
            project_id: project.id,
            title: "t".into(),
            ..Default::default()
        })
        .await
        .unwrap()
        .task;
    let session = daemon
        .start_session(SessionStartParams {
            task_id: task.id,
            kind: SessionKind::Shell,
            prompt: None,
        })
        .await
        .unwrap()
        .id;
    daemon
        .send(SessionSendParams {
            session_id: session,
            text: format!("sh -c 'echo $0-ok; {work}' {name}"),
            submit: true,
        })
        .await
        .unwrap();
    let ready = format!("{name}-ok");
    assert!(eventually_async(async || screen(&daemon, session).await.contains(&ready)).await);
    tokio::time::sleep(Duration::from_millis(20)).await;
    Fixture {
        home,
        _repo: repo,
        daemon,
        session,
    }
}

#[tokio::test]
async fn idle_agent_in_a_shell_hibernates_as_an_agent_session() {
    let f = quiet_shell("fake-agent", "sleep 30").await;
    f.daemon.hibernate_shells().await.unwrap();
    wait_status(&f.daemon, f.session, SessionStatus::Hibernated).await;
    assert_eq!(
        f.daemon.session(f.session).unwrap().kind,
        SessionKind::Agent {
            name: "echo-agent".into()
        }
    );
    assert_eq!(running(&f.daemon), 0);

    f.daemon.attach(f.session).await.unwrap();
    assert!(
        eventually_async(async || screen(&f.daemon, f.session).await.contains("resumed r9")).await
    );
}

#[tokio::test]
async fn shell_without_an_agent_keeps_running() {
    let f = quiet_shell("plain", "sleep 30").await;
    f.daemon.hibernate_shells().await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(running(&f.daemon), 1);
    assert_eq!(
        f.daemon.session(f.session).unwrap().kind,
        SessionKind::Shell
    );
}

#[tokio::test]
async fn idle_agent_running_a_shell_keeps_running() {
    let f = quiet_shell("fake-agent", "sh -c \"sleep 30; : bg-marker\"").await;
    f.daemon.hibernate_shells().await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(running(&f.daemon), 1);
    assert_eq!(
        f.daemon.session(f.session).unwrap().kind,
        SessionKind::Shell
    );
}
