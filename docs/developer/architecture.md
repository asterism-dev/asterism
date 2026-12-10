# Architecture

Asterism is split into a long-running per-user daemon, `asterismd`, and thin clients that talk to it: the desktop app and the `asterism` CLI. The daemon owns everything stateful: projects, tasks, git worktrees, terminal sessions and integrations. Clients only send requests and render what the daemon reports.

## Overview

```mermaid
flowchart LR
  UI["Desktop frontend<br/>Vue + xterm.js"] -- "Tauri commands<br/>(node_call, session_attach, ...)" --> SHELL["Desktop shell<br/>Tauri + asterism-node"]
  SHELL -- "JSON-RPC over unix socket<br/>(spawns asterismd if absent)" --> D["asterismd"]
  CLI["asterism CLI"] -- "JSON-RPC over unix socket<br/>(spawns asterismd if absent)" --> D
  M["Mobile app<br/>browser"] -- "JSON-RPC over WebSocket<br/>(remote listener)" --> D
  D -- "PTY" --> S["Sessions<br/>agent / shell / command"]
  S -- "asterism hook → session.hook" --> D
  D -- "Integration trait<br/>(in process)" --> P["Integrations<br/>claude / github / linear / observatory"]
  P -- "gh, observatory CLIs" --> X["External tools"]
  D --> DB[("state.db<br/>SQLite")]
  D -- "git" --> W["Git worktrees"]
```

- The frontend never opens the socket itself. It calls Tauri commands (`node_call`, `session_attach`, `session_detach`, `node_status`, `restart_daemon`, `quit`, `app_pid`, see `apps/desktop/src-tauri/src/main.rs`); `apps/desktop/src/api.ts` wraps them. The Rust side forwards calls to the daemon and emits `node-status` and `node-event` events back to the frontend.
- Both the app and the CLI connect to `asterismd.sock` and start `asterismd` (the binary next to their own executable) when nothing listens there. The daemon runs in its own process group, so quitting the app or closing the terminal leaves it and its sessions running.
- Sessions run in pseudo-terminals spawned by the daemon, with the task's worktree as working directory. Agents can report status through `asterism hook <event>`, which reads `ASTERISM_SESSION` from its environment and calls `session.hook`.
- Integrations run inside the daemon process: each implements the `Integration` trait (`src/integrations/mod.rs`) and the daemon calls it through `Daemon::integration_call`, which refuses a call with `needs_setup` while a required setting is missing and applies an optional timeout. Integrations talk to external services by running CLIs such as `gh` and `observatory` or by calling an HTTP API. There is no plugin protocol and nothing is installed at runtime.

## Crates

The Cargo workspace (`Cargo.toml`) has four members. `apps/desktop/src-tauri` is excluded from the default members because it needs the built frontend and sidecars; build it through npm (see [Building from source](building.md)).

### `asterism-proto`

The wire protocol shared by every other crate:

- `rpc.rs`: JSON-RPC 2.0 `Request`, `Response`, `Notification` and `RpcError`. Every error carries a machine-readable `data.kind` (`not_found`, `git`, `plugin_error` (an integration failed), `needs_setup`, ...) next to its numeric code.
- `types.rs`: all method names (the `method` module) and their parameter and result types, plus the `Event` notifications the daemon pushes to subscribed clients.
- `client.rs`: an async client over a unix stream that matches responses to requests and hands out notifications as an event stream.
- `paths.rs`: the layout of `ASTERISM_HOME` (see [Where state lives](#where-state-lives)).
- `PROTO_VERSION` (currently 3) and `BUILD_ID`. Clients send `PROTO_VERSION` in `hello`; `BUILD_ID` is `git describe --always --dirty` at build time, used to tell two builds of the same version apart.
- **Server id and negotiation.** Each daemon stores a random `server_id` (the `meta` table) and returns it in `hello`, so clients can tell servers apart. A daemon accepts `PROTO_VERSION` and `PROTO_VERSION_PREVIOUS` and echoes the client's version; protocol-2 daemons return an empty `server_id`. Clients try `PROTO_VERSION` first and retry once with the previous version on `incompatible_version`.

Messages are newline-delimited JSON, one message per line.

### `asterism` (library `asterism_core`)

The daemon, the CLI and the built-in integrations:

| Path | Role |
|---|---|
| `src/bin/asterismd.rs` | Daemon entry point; calls `asterism_core::run`. |
| `src/bin/asterism/` | The `asterism` CLI. |
| `src/lib.rs` | `run`: takes `asterismd.lock`, binds the socket, recovers sessions, starts the pull request polling loop. |
| `src/rpc.rs` | Connection handling shared by the socket and the remote listener (`run_conn`) and session output forwarding. |
| `src/remote/` | Remote access: `mod.rs` (the `Hub`: config, interfaces, devices, pairing URL), `server.rs` (the HTTP and WebSocket listener) and `tailscale.rs` (the Tailscale CLI calls for `tailscale serve`). |
| `src/daemon.rs` | `Daemon`: projects, tasks, sessions, integrations and pull request status. |
| `src/session.rs` | `Pty`: a pseudo-terminal (`portable-pty`) with a `vt100` screen model for reads and attach snapshots. |
| `src/status.rs` | Session status tracking (see [Session lifecycle](#session-lifecycle)). |
| `src/store.rs` | SQLite store for projects, tasks and sessions, with schema migrations tracked in `PRAGMA user_version`. |
| `src/pr_status.rs` | Pull request polling: every 60 s for tasks active in the last day, every 10 min otherwise or when rate limited. |
| `src/integrations/` | The `Integration` trait and registry (`mod.rs`), the declarations of agents, forges, task sources and machine providers (`decl.rs`), the built-ins `claude/`, `github/`, `linear/` and `observatory.rs`, and agent `presets.rs`. Test doubles in `fixtures/` build only with the cargo feature `test-fixtures`. |
| `src/integration_settings.rs` | Reads and writes integration settings: non-secret values in `config.toml` under `[integrations.<name>]` (`[plugins.<name>]` is still read), secrets in `secrets.toml`. |
| `src/agents.rs` | Custom agents from `[custom_agents.<id>]`: validation and expansion of the `start`, `prompt` and `resume` templates. |

### `asterism-node`

The desktop app's connection to its local daemon. `LocalNode` connects to the socket, starts the bundled `asterismd` if needed, sends `hello` and `subscribe`, reconnects with backoff, and reports its state (`connecting`, `connected`, `update_available`, `incompatible`, `disconnected`). When the app starts the daemon, it first reads `PATH` from the user's login shell, because apps launched from the Finder only get a minimal one.

If the running daemon is older than the bundled one (or the same version from a different build), the app restarts it silently once, but only when no session is running; otherwise it reports `update_available`.

### `apps/desktop`

A Tauri 2 app with a Vue 3 frontend. `scripts/prepare-sidecars.mjs` builds the `asterism` crate's binaries (`asterismd` and `asterism`) and copies them to `src-tauri/binaries/` with the target triple as suffix, which is where Tauri's `externalBin` expects them. In the bundle they sit next to the app executable, so the daemon finds the CLI in its own directory.

## Session lifecycle

1. **Task creation** (`task.create`) creates a branch and a git worktree under the worktrees directory, grouped as `<owner>/<repo>/<branch>` from the project's `origin` remote.
2. **Session start** (`session.start`) has three kinds: `agent`, `shell` (`$SHELL`, falling back to `/bin/sh`) and `command` (an explicit argv). For an agent, the argv comes from the Claude integration (`integrations/claude/launch.rs`) or, for a custom agent, from its `start`, `prompt` and `resume` templates (`agents.rs`). The process runs in a PTY in the task's worktree. Its environment is the daemon's, minus `CLAUDE*` and `ANTHROPIC_*` unless the agent's environment settings add them back, plus `PATH` (the daemon's directory first), `ASTERISM_HOME`, `ASTERISM_SOCKET`, `ASTERISM_CLI`, `ASTERISM_TASK` and `ASTERISM_SESSION`.
3. **Status tracking.** A session is `working` while it produces output. After 2 s of silence it becomes `waiting_input` if the screen contains one of the agent's `waiting_patterns`, otherwise `idle`. Once an agent has reported through `session.hook`, hook events drive the status instead: `prompt-submit` and `tool` mean `working`, `notification` means `waiting_input`, and silence only ends `working` once the agent has no background work left: no running subagent and no process whose command line contains the agent's `background_marker`. While background work runs, this is re-checked every 10 s. A hook may also store the agent's own session id (`agent_ref`).
4. **Exit.** When the process exits, the session becomes `exited`. Archiving a task kills its sessions.
5. **Daemon restart.** On startup the daemon walks all sessions that were not `exited`. Agent sessions of non-archived tasks are resumed when the agent supports resuming and an `agent_ref` was recorded; every other session is marked `exited`.

Clients that call `subscribe` receive change notifications (`session.status_changed`, `session.changed`, `task.changed`, `pr.changed`, ...). `session.attach` returns a screen snapshot and then streams the session's output as base64 `session.output` notifications.

## Remote access

When `[remote]` is enabled, the daemon also listens on a TCP address and serves the mobile app to phones and tablets. See [Remote access](../guide/remote-access.md) for the user side.

- `remote/server.rs` is an axum listener, bound only while remote access is enabled. Changing `[remote]` through `remote.config_set` rebinds it without restarting the daemon. If binding fails, `remote.status` reports the error and the daemon retries every 30 s. The unix socket is never affected.
- `GET /` and the static files serve the browser assets with a `Content-Security-Policy` that only allows the page's own origin. `/` is `web.html` (the full desktop UI, built by `vite.web.config.ts`, which sends windows up to 700 px wide on to `mobile.html`) when that file exists and `web_ui` is on, else `mobile.html`. Without assets, `/` returns a short error page and `/ws` still works. The daemon looks for the assets in `Contents/Resources/mobile` next to its executable inside `asterism.app`; `ASTERISM_MOBILE_DIR` overrides this (`make dev` sets it).
- `GET /ws` upgrades to a WebSocket. The `Origin` header must match the request's host and port, otherwise the upgrade fails with `403`. The first message must be `{"auth": "<token>"}` within 5 s; on failure the server waits 1 s and closes with code `4401`. Afterwards every text message is one JSON-RPC line, limited to 1 MB. Removing or rotating a device closes its connections with `4401`; changing the remote config closes all of them with `1001`.
- `run_conn` in `rpc.rs` takes a stream of lines and a sink of lines, so the socket and the WebSocket share requests, `subscribe` events, `session.attach` output and the bounded output queue. Each connection carries a `Peer`, `Local` or `Remote { device_id }`. Remote peers get a `forbidden` error for `shutdown`, `session.hook` and all `remote.*` methods, so a leaked token cannot stop the daemon or manage devices.
- `remote/mod.rs` (`Hub`) holds the config, lists interfaces (Tailscale addresses in `100.64.0.0/10` are flagged) and manages devices. A token is 32 random bytes, base64url encoded; only its SHA-256 hash is stored in `remote_devices`. The pairing URL is `http://<address>:<port>/#token=<token>`; for a wildcard bind it uses an address of the same family that is not link-local.
- `serve` in `[remote]` puts Tailscale serve in front of the listener for HTTPS: `off` (default), `managed` (the daemon runs `tailscale serve --bg --https=<serve_port> http://127.0.0.1:<port>` after binding and `tailscale serve --https=<serve_port> off` when the listener is torn down for a config change) or `manual` (the user runs that command; `remote.status` returns it as `serve_command`). With serve on, the listener binds `127.0.0.1` whatever `bind` says, and `serve_port` defaults to 8443 so the user's own serve setup on 443 is left alone. When the listener starts, `remote/tailscale.rs` reads `tailscale status --json` once: `Self.DNSName` gives `public_url` (`https://<dns>:<serve_port>`), which the pairing URL then uses, and empty `CertDomains` is an error. In managed mode any failure tears the listener down and retries like a bind failure; in manual mode the listener stays up, the error is shown and the lookup is retried every 30 s. While serve is on but `public_url` is unknown, `remote.device_add` and `remote.device_rotate` fail instead of handing out an unreachable HTTP URL. On daemon shutdown serve stays configured and is re-applied on the next start. The CLI is `DaemonOptions::tailscale_bin`: `ASTERISM_TAILSCALE`, else `tailscale` on `PATH`, else `/Applications/Tailscale.app/Contents/MacOS/Tailscale`.

The client is a second entry point of the desktop frontend: `mobile.html` and `src/mobile/`, with its own layout, `WsTransport`, pairing and hash routing. `apps/desktop/vite.mobile.config.ts` builds it into `dist-mobile/` and aliases the Tauri modules and `dock/main` to browser shims in `src/mobile/shims/`, so reused components keep their imports and the bundle contains no Tauri code. `bundle.resources` maps `dist-mobile/` to `Contents/Resources/mobile/`.

## Machines

SSH hosts that a server manages; see [Machines](../guide/machines.md) for the user side. A managed machine runs a full Asterism server (`Role::Node`) of its own, with its own database, projects, tasks and sessions. The managing server only installs, connects, updates, pairs, wakes and, for VMs it created, hibernates or deletes it. Clients reach the machine's tasks by pairing with the machine's server directly, like any other paired server.

- Machines are stored in the managing server's database, with the data dir per machine (`home`: `.asterism` for new machines, `.asterism-machine` for machines added by an earlier release). `machine.list`, `machine.add`, `machine.remove`, `machine.forget`, `machine.retry`, `machine.test`, `machine.update_preview`, `machine.update`, `machine.set_delete_with_tasks`, `machine.pair`, `machine.wake`, `machine.provision` and `machine.discard` manage them; `machine.changed` (a full `Machine`) and `machine.removed` (`{machine_id}`) are the events. `MachineStatus` carries the machine's `server_id` and `service` (`systemd`, `launchd` or none); `Machine.provider` carries the provider, the VM `ref`, `owned` and `delete_with_tasks`.
- **Permissions.** Remote peers may call `machine.list`, `machine.pair` and `machine.wake`, so a client paired with the managing server can pair with and wake its machines. Every other `machine.*` method and `machine_provider.*` are local-only. Provider credentials stay in the managing server's `secrets.toml`.
- `machines/install.rs` runs `ssh` with `BatchMode` on top of the user's `~/.ssh/config`, probes the platform and installs the binaries into `~/<home>/bin/<build-key>/` over ssh, then points `bin/current` at that key. An install counts as complete only after its checksum is verified. `MachineBins::resolve` picks the binaries for the machine's platform: `<platform>/` under `ASTERISM_MACHINE_BINS` (`DaemonOptions::machine_bins_dir`) if it exists, the running daemon's own directory for its own platform, the cache `<home>/cache/machine/v<version>/<platform>/` (complete with an `ok` file), and in release builds (`ASTERISM_RELEASE=1`) a download of the release's server tarball into that cache, checked against `SHA256SUMS` and renamed into place from a unique staging dir (`release.rs`, shared with `asterism self-update`). The tarball's `web/` is uploaded when the daemon has no web dir of its own. `install_service` writes a systemd user unit (`asterismd.service`, `ExecStart` from `bin/current`, `Restart=always`) and turns on lingering, or a launchd agent `dev.asterism.asterismd` on macOS; it starts the service only when it is not active and no daemon socket exists. A failed service install or lingering is a note in `status.error`; the daemon still runs on demand through `attach`.
- `machines/conn.rs` supervises one connection task per machine: ssh runs `ASTERISM_HOME="$HOME/<home>" "$HOME/<home>/bin/<key>/asterism" attach`, which bridges the daemon's socket. State is `connecting`, `ready`, `offline`, `blocked` or `hibernated`. Failures are `offline` and retried with a backoff of up to 30 s. A failure is `blocked` until `machine.retry` when ssh exits 255 with an auth or host-key message (`Permission denied`, `Host key verification failed`, `REMOTE HOST IDENTIFICATION HAS CHANGED`), the platform is unsupported or any other install error occurs (including missing machine binaries; a release download that fails on the network or with an HTTP status is `offline` instead), or the machine does not run an Asterism daemon.
- **Remote access.** After `hello`, when the machine is not outdated, the connection reads `remote.status` and, only if the machine's `[remote]` config still equals `RemoteConfig::default()`, writes `DaemonOptions::managed_remote` (`enabled = true`, `bind = "0.0.0.0"`, `port = 7420`). A config the user changed is never touched.
- **Versions.** The managing server sends `hello` with `PROTO_VERSION` and, if the machine rejects it, once more with `PROTO_VERSION_PREVIOUS`; such a machine is `ready` with `update_available` and `protocol` set. Anything older is `blocked` with "incompatible version". A machine is outdated when it reports the old `Role::Machine` or its daemon does not run from `bin/<current key>`. The connection upgrades silently only when no session runs on the machine; otherwise it reports `update_available`.
- **Update.** `machine.update_preview` asks the machine for `session.list` and `task.list` and splits its running sessions by `resumable` into `resume` and `end` (with task titles); without an answer it fails with `MachineOffline`. `machine.update` installs the current build, shuts the machine's daemon down, reconnects on the new key and returns once the machine is `ready`; the machine's own `recover()` resumes what it can. Only right after a restart onto the current key (silent upgrade or update) are the other `bin/<key>` directories removed.
- **Pairing.** `machine.pair {machine_id, name}` needs a `ready` machine. It calls `remote.device_add` on the machine's server, records the device in `machine_devices` and returns `{url, server_id}`, where `url` is `http://<host of the destination>:<bound port>/#token=<token>`. The desktop's `syncManaged` (`servers.ts`) pairs with every ready machine of the home server whose `server_id` is not in the catalog yet and sets the entry's `managedBy {server, machine}`; it drops entries whose machine is gone. Minted URLs are kept in memory only and retried, so a failed probe does not mint a second device. Runs are serialised, and `provisionAndCreate` (`taskForm.ts`) pairs through the same queue, so a new VM is paired once.
- **Remove and forget.** `machine.remove` asks the machine's server for its active tasks (`MachineOffline` when it cannot, `InvalidParams` when there are any; a hibernated VM skips the check). `machine.forget` never asks. Both revoke the recorded devices with `remote.device_remove` when the machine is connected, stop the connection and delete the row (`machine.removed`). Neither stops or uninstalls the service on the host.
- The desktop loads `machine.list` at app start (non-fatal) and keeps `state.machines` in sync from the events; `MachinesSettings.vue` renders them. Mobile does not load machines.

### Provider VMs

- **Provision.** `machine.provision {provider, vm}` (`daemon/provision.rs`) creates a VM (`vm: {kind: "new", name, options, delete_with_tasks}`) or starts an existing one (`{kind: "existing", ref}`), trusts its host key (`accept-new`), installs, adds the machine, waits until it is `ready` and checks that remote access is on. It runs in a spawned task the RPC awaits, so a dropped client cancels neither the provisioning nor its undo, and reports the activity steps `Create VM`/`Start VM`, `Accept host key`, `Install`, `Connect`. On failure it deletes a VM it created and removes the row; a VM whose create call failed is recorded as pending and deleted by name on the next start. `machine_provider.list` leaves out VMs that are already machines.
- **Discard.** `machine.discard` deletes an owned VM that has no task on its server and removes the machine. The desktop calls it when creating the first task on a new VM fails.
- **Lifecycle** (`machines/lifecycle.rs`), only for owned VMs. The connection subscribes to the machine's events: `task.changed` with `archived` and `task.removed` trigger `recount`, which lists the server's tasks (`include_archived`) under the per-machine lifecycle lock. Any active task: nothing. Removed, no task left and `delete_with_tasks`: the VM is deleted (`machine.removed`). Otherwise the VM is hibernated (state `hibernated`), once. After the first connect, a wake or a provision, the recount waits a grace period (10 min) so the client can create a task. If the server cannot be asked when the VM would be deleted, the VM is hibernated instead.
- **Wake.** `machine.wake` resumes a hibernated VM, waits until it is `ready` (up to 10 min) and returns the `Machine`. Clients send it to the managing server recorded in the catalog entry's `managedBy`.

## Where state lives

Everything lives under `ASTERISM_HOME`, which defaults to `~/.asterism`. The directory is created with mode `0700`, because the socket grants full control over the user's sessions.

| Path | Content |
|---|---|
| `asterismd.sock` | The daemon's unix socket. |
| `asterismd.lock` | Held by the running daemon so that two daemons never run against the same home. |
| `asterismd.log` | The daemon's stderr. |
| `state.db` | SQLite database with projects, tasks, sessions and the `remote_devices` table (paired devices: name and SHA-256 token hash). |
| `config.toml` | Settings: paths, agent settings, non-secret integration settings (`[integrations.<name>]`), custom agents (`[custom_agents.<id>]`), default forge, and the `[remote]` section (`enabled`, `bind`, `port`, `serve`, `serve_port`, `web_ui`). |
| `secrets.toml` | Secret integration settings, written with mode `0600`. |
| `worktrees/` | Default worktrees directory; configurable in the node settings. |
| `repos/` | Default directory for cloned and created repositories; configurable in the node settings. |
| `agents/<agent>/` | Per-agent `mcp.json` and `hooks.json`. |
| `integrations/<name>/` | An integration's private data, such as the Claude integration's launch files. |

Setting `ASTERISM_HOME` gives a fully separate instance with its own daemon; `make dev` uses this to run a development build next to the installed app.
