mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use asterism_core::paths::Paths;
use asterism_proto::client::{Client, ClientError};
use asterism_proto::rpc::ErrorKind;
use asterism_proto::types::{method, *};
use asterism_proto::PROTO_VERSION;
use base64::Engine;
use common::init_repo;
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

async fn start_daemon() -> (TempDir, PathBuf) {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths {
        home: home.path().to_path_buf(),
    };
    let socket = paths.socket();
    tokio::spawn(asterism_core::run(paths));
    for _ in 0..100 {
        if UnixStream::connect(&socket).await.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    (home, socket)
}

async fn client(socket: &Path) -> Client {
    let client = Client::connect_unix(socket).await.unwrap();
    let _: HelloResult = client
        .call(
            method::HELLO,
            HelloParams {
                proto_version: PROTO_VERSION,
                client_kind: ClientKind::Cli,
            },
        )
        .await
        .unwrap();
    client
}

async fn shell_session(client: &Client, repo: &Path) -> Session {
    let project: Project = client
        .call(
            method::PROJECT_ADD,
            ProjectAddParams {
                path: repo.display().to_string(),
                workspace_id: None,
            },
        )
        .await
        .unwrap();
    let created: TaskCreateResult = client
        .call(
            method::TASK_CREATE,
            TaskCreateParams {
                project_id: project.id,
                title: "rpc".into(),
                prompt: None,
                agent: None,
                base: None,
                issue: None,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let kind = SessionKind::Command {
        argv: vec!["sh".into(), "-c".into(), "echo ready; cat".into()],
    };
    client
        .call(
            method::SESSION_START,
            SessionStartParams {
                task_id: created.task.id,
                kind,
                prompt: None,
            },
        )
        .await
        .unwrap()
}

fn rpc_kind(err: ClientError) -> ErrorKind {
    match err {
        ClientError::Rpc(e) => e.kind(),
        other => panic!("expected an rpc error, got {other}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn hello_reports_node_and_rejects_other_protocol_versions() {
    let (_home, socket) = start_daemon().await;
    let client = Client::connect_unix(&socket).await.unwrap();
    let hello: HelloResult = client
        .call(
            method::HELLO,
            HelloParams {
                proto_version: PROTO_VERSION,
                client_kind: ClientKind::App,
            },
        )
        .await
        .unwrap();
    assert_eq!(hello.proto_version, PROTO_VERSION);
    assert!(hello.agents.iter().any(|a| a.name == "claude"));

    let err = client
        .call::<_, HelloResult>(
            method::HELLO,
            HelloParams {
                proto_version: 999,
                client_kind: ClientKind::App,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(rpc_kind(err), ErrorKind::IncompatibleVersion);
}

#[tokio::test(flavor = "multi_thread")]
async fn attach_streams_output_after_the_snapshot() {
    let (_home, socket) = start_daemon().await;
    let repo = tempfile::tempdir().unwrap();
    init_repo(repo.path());
    let client = client(&socket).await;
    let mut events = client.take_events().unwrap();
    let session = shell_session(&client, repo.path()).await;

    tokio::time::sleep(Duration::from_millis(300)).await;
    let attached: SessionAttachResult = client
        .call(
            method::SESSION_ATTACH,
            SessionIdParams {
                session_id: session.id,
            },
        )
        .await
        .unwrap();
    let snapshot = base64::engine::general_purpose::STANDARD
        .decode(attached.snapshot)
        .unwrap();
    assert!(String::from_utf8_lossy(&snapshot).contains("ready"));

    let _: () = client
        .call(
            method::SESSION_SEND,
            SessionSendParams {
                session_id: session.id,
                text: "ping\n".into(),
                submit: false,
            },
        )
        .await
        .unwrap();
    let mut seen = String::new();
    while !seen.contains("ping") {
        let event = tokio::time::timeout(Duration::from_secs(5), events.recv())
            .await
            .unwrap()
            .unwrap();
        if let Event::SessionOutput { session_id, data } = event {
            assert_eq!(session_id, session.id);
            seen.push_str(&String::from_utf8_lossy(
                &base64::engine::general_purpose::STANDARD
                    .decode(data)
                    .unwrap(),
            ));
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn subscribe_delivers_change_events() {
    let (_home, socket) = start_daemon().await;
    let repo = tempfile::tempdir().unwrap();
    init_repo(repo.path());
    let client = client(&socket).await;
    let mut events = client.take_events().unwrap();
    let _: () = client.call(method::SUBSCRIBE, ()).await.unwrap();
    let _: Project = client
        .call(
            method::PROJECT_ADD,
            ProjectAddParams {
                path: repo.path().display().to_string(),
                workspace_id: None,
            },
        )
        .await
        .unwrap();
    let event = tokio::time::timeout(Duration::from_secs(5), events.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(event, Event::ProjectChanged(_)), "{event:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn open_url_broadcasts_only_http_urls() {
    let (_home, socket) = start_daemon().await;
    let repo = tempfile::tempdir().unwrap();
    init_repo(repo.path());
    let client = client(&socket).await;
    let mut events = client.take_events().unwrap();
    let _: () = client.call(method::SUBSCRIBE, ()).await.unwrap();
    let session = shell_session(&client, repo.path()).await;
    let open = |url: &str| {
        client.call::<_, ()>(
            method::SESSION_OPEN_URL,
            SessionOpenUrlParams {
                session_id: session.id,
                url: url.into(),
            },
        )
    };

    for url in ["file:///etc/passwd", "javascript:alert(1)", "example.com"] {
        assert_eq!(
            rpc_kind(open(url).await.unwrap_err()),
            ErrorKind::InvalidParams,
            "{url}"
        );
    }
    open("https://example.com/a").await.unwrap();

    let opened = loop {
        let event = tokio::time::timeout(Duration::from_secs(5), events.recv())
            .await
            .unwrap()
            .unwrap();
        if let Event::SessionOpenUrl { session_id, url } = event {
            break (session_id, url);
        }
    };
    assert_eq!(opened, (session.id, "https://example.com/a".to_string()));
}

#[tokio::test(flavor = "multi_thread")]
async fn bad_requests_get_structured_errors() {
    let (_home, socket) = start_daemon().await;
    let client = client(&socket).await;
    assert_eq!(
        rpc_kind(client.call::<_, ()>("nope", ()).await.unwrap_err()),
        ErrorKind::MethodNotFound
    );
    assert_eq!(
        rpc_kind(
            client
                .call::<_, ()>(method::SESSION_KILL, serde_json::json!({"wrong": 1}))
                .await
                .unwrap_err()
        ),
        ErrorKind::InvalidParams
    );

    let mut raw = UnixStream::connect(&socket).await.unwrap();
    raw.write_all(b"this is not json\n").await.unwrap();
    let mut line = String::new();
    BufReader::new(raw).read_line(&mut line).await.unwrap();
    assert!(line.contains("parse_error"), "{line}");
}

#[tokio::test(flavor = "multi_thread")]
async fn disconnecting_mid_attach_keeps_daemon_and_session_alive() {
    let (_home, socket) = start_daemon().await;
    let repo = tempfile::tempdir().unwrap();
    init_repo(repo.path());
    let first = client(&socket).await;
    let session = shell_session(&first, repo.path()).await;
    let _: SessionAttachResult = first
        .call(
            method::SESSION_ATTACH,
            SessionIdParams {
                session_id: session.id,
            },
        )
        .await
        .unwrap();
    drop(first);

    let second = client(&socket).await;
    let _: () = second
        .call(
            method::SESSION_SEND,
            SessionSendParams {
                session_id: session.id,
                text: "still here\n".into(),
                submit: false,
            },
        )
        .await
        .unwrap();
    for _ in 0..100 {
        let read: SessionReadResult = second
            .call(
                method::SESSION_READ,
                SessionReadParams {
                    session_id: session.id,
                    lines: 10,
                },
            )
            .await
            .unwrap();
        if read.text.contains("still here") {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("session stopped responding after the first client disconnected");
}

#[tokio::test(flavor = "multi_thread")]
async fn home_is_private_and_second_daemon_refuses() {
    let parent = tempfile::tempdir().unwrap();
    let home = parent.path().join("home");
    std::fs::create_dir(&home).unwrap();
    std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o755)).unwrap();
    let paths = Paths { home: home.clone() };
    let socket = paths.socket();
    tokio::spawn(asterism_core::run(paths));
    for _ in 0..100 {
        if UnixStream::connect(&socket).await.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let mode = std::fs::metadata(&home).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o700);

    let err = asterism_core::run(Paths { home: home.clone() })
        .await
        .unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::AddrInUse);
    client(&socket).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stalled_attached_client_does_not_block_others() {
    let (_home, socket) = start_daemon().await;
    let repo = tempfile::tempdir().unwrap();
    init_repo(repo.path());
    let good = client(&socket).await;
    let project: Project = good
        .call(
            method::PROJECT_ADD,
            ProjectAddParams {
                path: repo.path().display().to_string(),
                workspace_id: None,
            },
        )
        .await
        .unwrap();
    let created: TaskCreateResult = good
        .call(
            method::TASK_CREATE,
            TaskCreateParams {
                project_id: project.id,
                title: "yes".into(),
                prompt: None,
                agent: None,
                base: None,
                issue: None,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let kind = SessionKind::Command {
        argv: vec!["yes".into()],
    };
    let session: Session = good
        .call(
            method::SESSION_START,
            SessionStartParams {
                task_id: created.task.id,
                kind,
                prompt: None,
            },
        )
        .await
        .unwrap();

    let mut raw = UnixStream::connect(&socket).await.unwrap();
    let attach = serde_json::json!({"jsonrpc":"2.0","id":1,"method":method::SESSION_ATTACH,"params":{"session_id":session.id}});
    raw.write_all(format!("{attach}\n").as_bytes())
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;

    let sessions: Vec<Session> = tokio::time::timeout(
        Duration::from_secs(2),
        good.call(method::SESSION_LIST, SessionListParams { task_id: None }),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(sessions.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn stale_socket_file_is_replaced() {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths {
        home: home.path().to_path_buf(),
    };
    std::fs::write(paths.socket(), "").unwrap();
    let socket = paths.socket();
    tokio::spawn(asterism_core::run(paths));
    let mut connected = false;
    for _ in 0..100 {
        if UnixStream::connect(&socket).await.is_ok() {
            connected = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(connected);
}

#[tokio::test(flavor = "multi_thread")]
async fn shutdown_stops_the_server() {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths {
        home: home.path().to_path_buf(),
    };
    let socket = paths.socket();
    let server = tokio::spawn(asterism_core::run(paths));
    for _ in 0..100 {
        if UnixStream::connect(&socket).await.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let client = client(&socket).await;
    let _: () = client.call(method::SHUTDOWN, ()).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(!socket.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_daemons_start_exactly_once() {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths {
        home: home.path().to_path_buf(),
    };
    let socket = paths.socket();
    let mut a = tokio::spawn(asterism_core::run(paths.clone()));
    let mut b = tokio::spawn(asterism_core::run(paths));
    let (loser, winner) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::select! {
            res = &mut a => (res, b),
            res = &mut b => (res, a),
        }
    })
    .await
    .unwrap();
    assert_eq!(
        loser.unwrap().unwrap_err().kind(),
        std::io::ErrorKind::AddrInUse
    );
    for _ in 0..100 {
        if UnixStream::connect(&socket).await.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!winner.is_finished());
    let _: () = client(&socket)
        .await
        .call(method::SHUTDOWN, ())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), winner)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn held_daemon_lock_refuses_to_start() {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths {
        home: home.path().to_path_buf(),
    };
    paths.ensure_dirs().unwrap();
    let held = std::fs::File::create(paths.lock()).unwrap();
    held.try_lock().unwrap();
    let err = asterism_core::run(paths.clone()).await.unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::AddrInUse);
    assert!(!paths.socket().exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn agent_config_and_session_remove_are_routed() {
    let (_home, socket) = start_daemon().await;
    let client = client(&socket).await;
    let config: AgentConfig = client
        .call(
            method::AGENT_CONFIG_GET,
            AgentParams {
                agent: "claude".into(),
            },
        )
        .await
        .unwrap();
    assert_eq!(config, AgentConfig::default());
    let err = client
        .call::<_, ()>(
            method::AGENT_CONFIG_SET,
            AgentConfigSetParams {
                agent: "claude".into(),
                config: AgentConfig {
                    mcp: Some(serde_json::json!([])),
                    ..Default::default()
                },
            },
        )
        .await
        .unwrap_err();
    assert_eq!(rpc_kind(err), ErrorKind::InvalidParams);
    let raw: AgentConfigRaw = client
        .call(
            method::AGENT_CONFIG_GET_RAW,
            AgentParams {
                agent: "claude".into(),
            },
        )
        .await
        .unwrap();
    assert_eq!(raw, AgentConfigRaw::default());
    let err = client
        .call::<_, ()>(method::SESSION_REMOVE, SessionIdParams { session_id: 42 })
        .await
        .unwrap_err();
    assert_eq!(rpc_kind(err), ErrorKind::NotFound);
}

#[tokio::test(flavor = "multi_thread")]
async fn custom_agent_methods_are_routed() {
    let (_home, socket) = start_daemon().await;
    let client = client(&socket).await;
    let presets: serde_json::Value = client
        .call(method::AGENT_PRESETS, serde_json::Value::Null)
        .await
        .unwrap();
    assert_eq!(presets[0]["id"], "opencode");
    let agent = CustomAgent {
        binary: "sh".into(),
        start: vec!["{binary}".into()],
        ..Default::default()
    };
    let set = |id: &str| CustomAgentSetParams {
        id: id.into(),
        agent: agent.clone(),
        replace: false,
    };
    client
        .call::<_, ()>(method::CUSTOM_AGENT_SET, set("mine"))
        .await
        .unwrap();
    let err = client
        .call::<_, ()>(method::CUSTOM_AGENT_SET, set("claude"))
        .await
        .unwrap_err();
    assert_eq!(rpc_kind(err), ErrorKind::InvalidParams);
    let agents: Vec<AgentInfo> = client
        .call(method::AGENT_LIST, serde_json::Value::Null)
        .await
        .unwrap();
    assert!(agents.iter().any(|a| a.name == "mine" && a.custom));
    client
        .call::<_, ()>(
            method::CUSTOM_AGENT_REMOVE,
            CustomAgentRemoveParams { id: "mine".into() },
        )
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn project_and_path_methods_are_routed() {
    let (_home, socket) = start_daemon().await;
    let client = client(&socket).await;
    let info: NodeConfigInfo = client
        .call(method::NODE_CONFIG_GET, serde_json::Value::Null)
        .await
        .unwrap();
    assert_eq!(info.config.paths, info.defaults);
    let err = client
        .call::<_, ()>(
            method::NODE_CONFIG_SET,
            NodeConfigSetParams {
                config: NodeConfig {
                    paths: PathSettings {
                        repos: "rel".into(),
                        worktrees: "rel".into(),
                    },
                    ..Default::default()
                },
            },
        )
        .await
        .unwrap_err();
    assert_eq!(rpc_kind(err), ErrorKind::InvalidParams);
    let err = client
        .call::<_, Project>(
            method::PROJECT_CLONE,
            ProjectCloneParams {
                workspace_id: None,
                source: "nope".into(),
                forge: None,
                activity_token: None,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(rpc_kind(err), ErrorKind::InvalidParams);
    let err = client
        .call::<_, Vec<ForgeRepo>>(
            method::FORGE_REPOS,
            ForgeOwnerParams {
                forge: "github".into(),
                owner: "-x".into(),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(rpc_kind(err), ErrorKind::InvalidParams);
    let err = client
        .call::<_, ProjectCreateResult>(
            method::PROJECT_CREATE,
            ProjectCreateParams {
                workspace_id: None,
                name: "../x".into(),
                remote: None,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(rpc_kind(err), ErrorKind::InvalidParams);
}

#[tokio::test]
async fn project_branches_and_update_over_rpc() {
    let (_home, socket) = start_daemon().await;
    let repo = tempfile::tempdir().unwrap();
    init_repo(repo.path());
    let client = client(&socket).await;
    let project: Project = client
        .call(
            method::PROJECT_ADD,
            ProjectAddParams {
                path: repo.path().display().to_string(),
                workspace_id: None,
            },
        )
        .await
        .unwrap();
    let branches: ProjectBranches = client
        .call(
            method::PROJECT_BRANCHES,
            ProjectIdParams {
                project_id: project.id,
            },
        )
        .await
        .unwrap();
    assert_eq!(branches.default.as_deref(), Some("main"));
    let updated: Project = client
        .call(
            method::PROJECT_UPDATE,
            ProjectUpdateParams {
                project_id: project.id,
                default_base: Some("main".into()),
            },
        )
        .await
        .unwrap();
    assert_eq!(updated.default_base.as_deref(), Some("main"));
}

fn create_params(name: &str, label: &str, repos: Option<String>) -> WorkspaceCreateParams {
    WorkspaceCreateParams {
        name: name.into(),
        label: label.into(),
        repos,
        worktrees: None,
        color: None,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn workspaces_over_rpc() {
    let (home, socket) = start_daemon().await;
    let repo = tempfile::tempdir().unwrap();
    init_repo(repo.path());
    let client = client(&socket).await;
    let kind = |e| rpc_kind(e);

    let list: Vec<Workspace> = client.call(method::WORKSPACE_LIST, ()).await.unwrap();
    assert_eq!(list.len(), 1);
    let default = list[0].clone();
    assert_eq!(default.name, "Default");
    assert!(default.repos.is_empty() && default.worktrees.is_empty());

    let work: Workspace = client
        .call(
            method::WORKSPACE_CREATE,
            create_params(" Work Stuff ", "W", None),
        )
        .await
        .unwrap();
    assert_eq!(work.name, "Work Stuff");
    assert_eq!(
        work.repos,
        home.path().join("work-stuff/repos").display().to_string()
    );
    assert_eq!(
        work.worktrees,
        home.path()
            .join("work-stuff/worktrees")
            .display()
            .to_string()
    );

    for bad in [
        create_params("X", "ABC", None),
        create_params("  ", "X", None),
    ] {
        let err = client
            .call::<_, Workspace>(method::WORKSPACE_CREATE, bad)
            .await
            .unwrap_err();
        assert_eq!(kind(err), ErrorKind::InvalidParams);
    }
    let err = client
        .call::<_, Workspace>(
            method::WORKSPACE_CREATE,
            create_params("Dup", "X", Some(work.repos.clone())),
        )
        .await
        .unwrap_err();
    assert_eq!(kind(err), ErrorKind::InvalidParams);

    let emoji: Workspace = client
        .call(method::WORKSPACE_CREATE, create_params("🚀", "R", None))
        .await
        .unwrap();
    assert_eq!(
        emoji.repos,
        home.path().join("workspace/repos").display().to_string()
    );

    let project: Project = client
        .call(
            method::PROJECT_ADD,
            ProjectAddParams {
                path: repo.path().display().to_string(),
                workspace_id: None,
            },
        )
        .await
        .unwrap();
    let moved: Project = client
        .call(
            method::PROJECT_MOVE,
            ProjectMoveParams {
                project_id: project.id,
                workspace_id: work.id,
            },
        )
        .await
        .unwrap();
    assert_eq!(moved.workspace_id, work.id);
    for (project_id, workspace_id) in [(project.id, 9999), (9999, work.id)] {
        let err = client
            .call::<_, Project>(
                method::PROJECT_MOVE,
                ProjectMoveParams {
                    project_id,
                    workspace_id,
                },
            )
            .await
            .unwrap_err();
        assert_eq!(kind(err), ErrorKind::NotFound);
    }

    let updated: Workspace = client
        .call(
            method::WORKSPACE_UPDATE,
            WorkspaceUpdateParams {
                workspace_id: work.id,
                name: "Job".into(),
                label: "J".into(),
                repos: work.repos.clone(),
                worktrees: work.worktrees.clone(),
                color: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(updated.label, "J");
    let err = client
        .call::<_, Workspace>(
            method::WORKSPACE_UPDATE,
            WorkspaceUpdateParams {
                workspace_id: work.id,
                name: "Job".into(),
                label: "J".into(),
                repos: emoji.repos.clone(),
                worktrees: work.worktrees.clone(),
                color: None,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(kind(err), ErrorKind::InvalidParams);

    let err = client
        .call::<_, Workspace>(
            method::WORKSPACE_UPDATE,
            WorkspaceUpdateParams {
                workspace_id: work.id,
                name: "Job".into(),
                label: "J".into(),
                repos: work.repos.clone(),
                worktrees: work.repos.clone(),
                color: None,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(kind(err), ErrorKind::InvalidParams);

    let delete = |workspace_id, move_to| {
        client.call::<_, ()>(
            method::WORKSPACE_DELETE,
            WorkspaceDeleteParams {
                workspace_id,
                move_to,
            },
        )
    };
    assert_eq!(
        kind(delete(work.id, work.id).await.unwrap_err()),
        ErrorKind::InvalidParams
    );
    assert_eq!(
        kind(delete(work.id, 9999).await.unwrap_err()),
        ErrorKind::InvalidParams
    );
    delete(work.id, default.id).await.unwrap();
    delete(emoji.id, default.id).await.unwrap();
    let projects: Vec<Project> = client.call(method::PROJECT_LIST, ()).await.unwrap();
    assert_eq!(projects[0].workspace_id, default.id);
    let list: Vec<Workspace> = client.call(method::WORKSPACE_LIST, ()).await.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(
        kind(delete(default.id, default.id).await.unwrap_err()),
        ErrorKind::InvalidParams
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn workspace_events_are_broadcast() {
    let (_home, socket) = start_daemon().await;
    let repo = tempfile::tempdir().unwrap();
    init_repo(repo.path());
    let client = client(&socket).await;
    let mut events = client.take_events().unwrap();
    let _: () = client.call(method::SUBSCRIBE, ()).await.unwrap();
    let default: Vec<Workspace> = client.call(method::WORKSPACE_LIST, ()).await.unwrap();
    let work: Workspace = client
        .call(method::WORKSPACE_CREATE, create_params("Work", "W", None))
        .await
        .unwrap();
    let next = async |events: &mut tokio::sync::mpsc::UnboundedReceiver<Event>| {
        tokio::time::timeout(Duration::from_secs(5), events.recv())
            .await
            .unwrap()
            .unwrap()
    };
    let event = next(&mut events).await;
    assert!(matches!(event, Event::WorkspaceChanged(_)), "{event:?}");
    let project: Project = client
        .call(
            method::PROJECT_ADD,
            ProjectAddParams {
                path: repo.path().display().to_string(),
                workspace_id: None,
            },
        )
        .await
        .unwrap();
    let event = next(&mut events).await;
    assert!(matches!(event, Event::ProjectChanged(_)), "{event:?}");
    let _: Project = client
        .call(
            method::PROJECT_MOVE,
            ProjectMoveParams {
                project_id: project.id,
                workspace_id: work.id,
            },
        )
        .await
        .unwrap();
    let event = next(&mut events).await;
    assert!(matches!(event, Event::ProjectChanged(_)), "{event:?}");
    let _: () = client
        .call(
            method::WORKSPACE_DELETE,
            WorkspaceDeleteParams {
                workspace_id: work.id,
                move_to: default[0].id,
            },
        )
        .await
        .unwrap();
    let event = next(&mut events).await;
    assert!(matches!(event, Event::ProjectChanged(_)), "{event:?}");
    let event = next(&mut events).await;
    assert!(matches!(event, Event::WorkspaceRemoved { .. }), "{event:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn workspace_colors_are_picked_validated_and_kept() {
    let (_home, socket) = start_daemon().await;
    let client = client(&socket).await;

    let first: Workspace = client
        .call(method::WORKSPACE_CREATE, create_params("One", "1", None))
        .await
        .unwrap();
    let second: Workspace = client
        .call(method::WORKSPACE_CREATE, create_params("Two", "2", None))
        .await
        .unwrap();
    assert_eq!(
        (first.color.as_str(), second.color.as_str()),
        ("blue", "green")
    );

    let err = client
        .call::<_, Workspace>(
            method::WORKSPACE_CREATE,
            WorkspaceCreateParams {
                color: Some("nope".into()),
                ..create_params("Three", "3", None)
            },
        )
        .await
        .unwrap_err();
    assert_eq!(rpc_kind(err), ErrorKind::InvalidParams);

    let update = |color: Option<String>| WorkspaceUpdateParams {
        workspace_id: first.id,
        name: first.name.clone(),
        label: "X".into(),
        repos: first.repos.clone(),
        worktrees: first.worktrees.clone(),
        color,
    };
    let kept: Workspace = client
        .call(method::WORKSPACE_UPDATE, update(None))
        .await
        .unwrap();
    assert_eq!((kept.label.as_str(), kept.color.as_str()), ("X", "blue"));
    let cleared: Workspace = client
        .call(method::WORKSPACE_UPDATE, update(Some(String::new())))
        .await
        .unwrap();
    assert_eq!(cleared.color, "");
}
