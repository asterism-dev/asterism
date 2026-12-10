mod common;

use std::path::PathBuf;
use std::sync::Arc;

use asterism_core::daemon::{scratch_title, Daemon};
use asterism_core::paths::Paths;
use asterism_proto::rpc::ErrorKind;
use asterism_proto::types::*;
use common::eventually;
use tempfile::TempDir;

fn open() -> (TempDir, Arc<Daemon>) {
    let home = tempfile::tempdir().unwrap();
    let daemon = Daemon::with_options(
        Paths {
            home: home.path().to_path_buf(),
        },
        Default::default(),
    )
    .unwrap();
    (home, daemon)
}

fn home() -> String {
    std::env::var("HOME").unwrap()
}

#[test]
fn scratch_titles_take_the_lowest_free_number() {
    assert_eq!(scratch_title(&[]), "Terminal 1");
    assert_eq!(
        scratch_title(&["Terminal 1".into(), "Terminal 3".into()]),
        "Terminal 2"
    );
    assert_eq!(scratch_title(&["renamed".into()]), "Terminal 1");
}

#[tokio::test]
async fn create_scratch_opens_a_shell_in_home_without_a_project() {
    let (_home, daemon) = open();
    let r = daemon.create_scratch().await.unwrap();
    assert_eq!(r.task.project_id, None);
    assert_eq!(r.task.branch, "");
    assert_eq!(r.task.base_branch, "");
    assert_eq!(r.task.worktree_path, home());
    assert_eq!(r.task.title, "Terminal 1");
    assert_eq!(r.session.unwrap().kind, SessionKind::Shell);
    assert_eq!(r.warning, None);
    let json = serde_json::to_value(&r.task).unwrap();
    assert!(json["project_id"].is_null());

    let second = daemon.create_scratch().await.unwrap();
    assert_eq!(second.task.title, "Terminal 2");
}

#[tokio::test]
async fn git_calls_on_a_scratch_task_are_invalid_params() {
    let (_home, daemon) = open();
    let t = daemon.create_scratch().await.unwrap().task;
    assert_eq!(
        daemon.diff(t.id).await.unwrap_err().kind,
        ErrorKind::InvalidParams
    );
    assert_eq!(
        daemon.diff_stat(t.id).await.unwrap_err().kind,
        ErrorKind::InvalidParams
    );
    let listed = daemon
        .list_dir(TaskListDirParams {
            task_id: t.id,
            path: "".into(),
        })
        .await;
    assert_eq!(listed.unwrap_err().kind, ErrorKind::InvalidParams);
}

#[tokio::test]
async fn deleting_and_archiving_a_scratch_task_leaves_home_alone() {
    let (_home, daemon) = open();
    let mut config = daemon.node_config().unwrap().config;
    config.archive = ArchiveSettings {
        auto_delete_after_hours: Some(1),
        delete_branch: true,
        force: true,
    };
    daemon.set_node_config(&config).unwrap();
    let t = daemon.create_scratch().await.unwrap().task;
    daemon.archive_task(t.id).await.unwrap();
    assert!(daemon.task(t.id).unwrap().archived);
    let check = daemon.delete_check(t.id).await.unwrap();
    assert!(!check.dirty && !check.branch_exists && check.shared_with.is_empty());
    daemon.delete_task(t.id, true).await.unwrap();
    assert!(PathBuf::from(home()).is_dir());
    let all = daemon
        .tasks(TaskListParams {
            project_id: None,
            include_archived: true,
        })
        .unwrap();
    assert!(all.iter().all(|task| task.id != t.id));
}

#[tokio::test]
async fn waiting_notification_for_a_scratch_task_is_listed() {
    let (_home, daemon) = open();
    let r = daemon.create_scratch().await.unwrap();
    daemon
        .hook(SessionHookParams {
            session_id: r.session.unwrap().id,
            event: HookEvent::Notification,
            agent_ref: None,
            subagent: None,
        })
        .unwrap();
    assert!(eventually(|| !daemon.notifications().unwrap().is_empty()).await);
    let entry = &daemon.notifications().unwrap()[0];
    assert_eq!(entry.task_id, Some(r.task.id));
    assert_eq!(entry.project_name.as_deref().unwrap_or(""), "");
}

#[tokio::test]
async fn rename_trims_and_rejects_empty() {
    let (_home, daemon) = open();
    let t = daemon.create_scratch().await.unwrap().task;
    let renamed = daemon
        .rename_task(TaskRenameParams {
            task_id: t.id,
            title: "  notes ".into(),
        })
        .unwrap();
    assert_eq!(renamed.title, "notes");
    assert_eq!(renamed.slug, t.slug);
    assert_eq!(daemon.task(t.id).unwrap().title, "notes");
    let err = daemon
        .rename_task(TaskRenameParams {
            task_id: t.id,
            title: "  ".into(),
        })
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::InvalidParams);
    assert_eq!(
        daemon.create_scratch().await.unwrap().task.title,
        "Terminal 1"
    );
}

#[tokio::test]
async fn sweeping_forgets_archived_scratch_tasks_and_keeps_home() {
    let (_home, daemon) = open();
    let mut config = daemon.node_config().unwrap().config;
    config.archive.auto_delete_after_hours = Some(1);
    daemon.set_node_config(&config).unwrap();
    let t = daemon.create_scratch().await.unwrap().task;
    daemon.archive_task(t.id).await.unwrap();
    daemon.sweep_archived(i64::MAX).await.unwrap();
    assert!(daemon.task(t.id).is_err());
    assert!(PathBuf::from(home()).is_dir());
}

#[tokio::test]
async fn typed_claude_in_a_shell_reports_waiting() {
    let (home, daemon) = open();
    assert!(home.path().join("shims/claude").is_file());
    assert!(home.path().join("shims/claude-settings.json").is_file());
    let session = daemon.create_scratch().await.unwrap().session.unwrap();
    daemon
        .hook(SessionHookParams {
            session_id: session.id,
            event: HookEvent::Notification,
            agent_ref: None,
            subagent: None,
        })
        .unwrap();
    assert!(
        eventually(|| daemon.session(session.id).unwrap().status == SessionStatus::WaitingInput)
            .await
    );
    assert!(eventually(|| daemon.notifications().unwrap().len() == 1).await);
}
