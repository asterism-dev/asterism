use std::sync::Arc;

use asterism_node::{CallError, LocalNode, LocalNodeConfig, NodeSink, NodeStatus, PathEnv};
use asterism_proto::paths::Paths;
use asterism_proto::types::{Event, SessionAttachResult};
use serde_json::Value;
use tauri::ipc::Channel;
#[cfg(target_os = "macos")]
use tauri::menu::{AboutMetadata, Menu, MenuItem, PredefinedMenuItem, Submenu};
#[cfg(target_os = "macos")]
use tauri::Wry;
use tauri::{AppHandle, Emitter, Manager, State, WindowEvent};

const QUIT_MENU_ID: &str = "quit";

struct TauriSink(AppHandle);

impl NodeSink for TauriSink {
    fn status(&self, status: &NodeStatus) {
        let _ = self.0.emit("node-status", status);
    }

    fn event(&self, event: &Event) {
        let _ = self.0.emit("node-event", event);
    }
}

#[tauri::command]
fn node_status(node: State<'_, Arc<LocalNode>>) -> NodeStatus {
    node.status()
}

#[tauri::command]
async fn node_call(
    node: State<'_, Arc<LocalNode>>,
    method: String,
    params: Value,
) -> Result<Value, CallError> {
    node.call(&method, params).await
}

#[tauri::command]
async fn session_attach(
    node: State<'_, Arc<LocalNode>>,
    session_id: i64,
    on_output: Channel<String>,
) -> Result<SessionAttachResult, CallError> {
    node.attach(
        session_id,
        Box::new(move |data| {
            let _ = on_output.send(data);
        }),
    )
    .await
}

#[tauri::command]
async fn session_detach(node: State<'_, Arc<LocalNode>>, session_id: i64) -> Result<(), CallError> {
    node.detach(session_id).await
}

#[tauri::command]
async fn restart_daemon(node: State<'_, Arc<LocalNode>>) -> Result<(), CallError> {
    node.restart_daemon().await
}

#[tauri::command]
async fn quit(
    app: AppHandle,
    node: State<'_, Arc<LocalNode>>,
    stop_daemon: bool,
) -> Result<(), ()> {
    if stop_daemon {
        // An unreachable daemon is as good as stopped.
        let _ = node
            .call(asterism_proto::types::method::SHUTDOWN, Value::Null)
            .await;
    }
    app.exit(0);
    Ok(())
}

const OPEN_IN_APPS: &[&str] = &[
    "Finder",
    "Terminal",
    "iTerm",
    "Ghostty",
    "Zed",
    "Visual Studio Code",
    "Cursor",
    "Xcode",
    "IntelliJ IDEA",
    "PyCharm",
    "WebStorm",
    "GoLand",
    "RustRover",
];

#[tauri::command]
fn installed_apps(candidates: Vec<String>) -> Vec<String> {
    let mut dirs: Vec<std::path::PathBuf> = [
        "/Applications",
        "/System/Applications",
        "/System/Applications/Utilities",
        "/System/Library/CoreServices",
    ]
    .iter()
    .map(Into::into)
    .collect();
    if let Some(home) = std::env::var_os("HOME") {
        dirs.push(std::path::Path::new(&home).join("Applications"));
    }
    candidates
        .into_iter()
        .filter(|name| {
            OPEN_IN_APPS.contains(&name.as_str())
                && dirs.iter().any(|d| d.join(format!("{name}.app")).exists())
        })
        .collect()
}

#[tauri::command]
fn open_in(app: String, path: String) -> Result<(), String> {
    if !OPEN_IN_APPS.contains(&app.as_str()) {
        return Err(format!("Unsupported app: {app}"));
    }
    let status = std::process::Command::new("open")
        .arg("-a")
        .arg(&app)
        .arg(&path)
        .status()
        .map_err(|e| e.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("Could not open {path} in {app}"))
    }
}

#[cfg(target_os = "macos")]
fn keychain_entry(id: &str) -> Result<keyring::Entry, String> {
    keyring::Entry::new("dev.asterism.desktop", id).map_err(|e| e.to_string())
}

#[cfg(not(target_os = "macos"))]
const KEYCHAIN_UNAVAILABLE: &str = "keychain unavailable";

// Async so a keychain access prompt blocks a worker thread, not the main thread.
#[tauri::command]
async fn server_token_get(id: String) -> Result<Option<String>, String> {
    #[cfg(target_os = "macos")]
    {
        match keychain_entry(&id)?.get_password() {
            Ok(token) => Ok(Some(token)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = id;
        Err(KEYCHAIN_UNAVAILABLE.into())
    }
}

#[tauri::command]
async fn server_token_set(id: String, token: String) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        keychain_entry(&id)?
            .set_password(&token)
            .map_err(|e| e.to_string())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (id, token);
        Err(KEYCHAIN_UNAVAILABLE.into())
    }
}

#[tauri::command]
async fn server_token_delete(id: String) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        match keychain_entry(&id)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = id;
        Err(KEYCHAIN_UNAVAILABLE.into())
    }
}

#[tauri::command]
fn app_pid() -> u32 {
    std::process::id()
}

/// The default macOS Quit item terminates the app outright, so ⌘Q gets an item that asks first.
#[cfg(target_os = "macos")]
fn app_menu(app: &AppHandle) -> tauri::Result<Menu<Wry>> {
    let menu = Menu::default(app)?;
    let app_submenu = Submenu::with_items(
        app,
        "asterism",
        true,
        &[
            &PredefinedMenuItem::about(app, None, Some(AboutMetadata::default()))?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::services(app, None)?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::hide(app, None)?,
            &PredefinedMenuItem::hide_others(app, None)?,
            &PredefinedMenuItem::show_all(app, None)?,
            &PredefinedMenuItem::separator(app)?,
            &MenuItem::with_id(
                app,
                QUIT_MENU_ID,
                "Quit asterism",
                true,
                Some("CmdOrCtrl+Q"),
            )?,
        ],
    )?;
    menu.remove_at(0)?;
    menu.prepend(&app_submenu)?;
    Ok(menu)
}

fn main() {
    let builder = tauri::Builder::default();
    #[cfg(target_os = "macos")]
    let builder = builder.menu(app_menu);
    let result = builder
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .setup(|app| {
            let config = LocalNodeConfig {
                paths: Paths::from_env(),
                // Tauri places externalBin sidecars next to the app executable.
                daemon_bin: std::env::current_exe()?.with_file_name("asterismd"),
                path_env: PathEnv::LoginShell,
                bundled_version: env!("CARGO_PKG_VERSION").into(),
                bundled_build: asterism_proto::BUILD_ID.into(),
            };
            let node = LocalNode::new(config, Arc::new(TauriSink(app.handle().clone())));
            app.manage(node.clone());
            tauri::async_runtime::spawn(node.run());
            Ok(())
        })
        // Closing and ⌘Q ask the frontend whether to stop the daemon; it then calls `quit`.
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.emit("quit-requested", ());
            }
        })
        .on_menu_event(|app, event| {
            if event.id() == QUIT_MENU_ID {
                let _ = app.emit("quit-requested", ());
            }
        })
        .invoke_handler(tauri::generate_handler![
            node_status,
            node_call,
            session_attach,
            session_detach,
            restart_daemon,
            quit,
            app_pid,
            installed_apps,
            open_in,
            server_token_get,
            server_token_set,
            server_token_delete
        ])
        .run(tauri::generate_context!());
    if let Err(e) = result {
        eprintln!("asterism: {e}");
        std::process::exit(1);
    }
}
