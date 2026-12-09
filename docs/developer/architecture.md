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

Registered SSH machines; see [Machines](../guide/machines.md) for the user side. They are managed from a node only: every `machine.*` method is denied to remote peers, but remote subscribers still receive the `machine.*` events.

- Machines are stored in the daemon's database. `machine.list`, `machine.add`, `machine.remove`, `machine.retry`, `machine.test`, `machine.tasks`, `machine.update_preview`, `machine.update` and `machine.forget` manage them; `machine.changed` (a full `Machine`) and `machine.removed` (`{machine_id}`) are the events.
- `machines/install.rs` runs `ssh` with `BatchMode` on top of the user's `~/.ssh/config`, probes the platform and installs the machine daemon binaries into `~/.asterism-machine/bin/<build-key>/` over ssh. An install counts as complete only after its checksum is verified. The binaries come from `ASTERISM_MACHINE_BINS` or, in a release bundle, `Contents/Resources/machine/<platform>/`.
- `machines/conn.rs` supervises one connection task per machine. State is `connecting`, `ready`, `offline` or `blocked`. Failures are `offline` and retried with a backoff of up to 30 s. A failure is `blocked` until `machine.retry` when ssh exits 255 with an auth or host-key message (`Permission denied`, `Host key verification failed`, `REMOTE HOST IDENTIFICATION HAS CHANGED`), the platform is unsupported or any other install error occurs, the machine does not run an Asterism machine daemon, or the build bundles no machine binaries.
- **Versions.** The hub sends `hello` with `PROTO_VERSION` and, if the machine daemon rejects it, once more with `PROTO_VERSION_PREVIOUS`; such a machine is `ready` with `update_available` and `protocol` set. Anything older is `blocked` with "incompatible version". The connection upgrades silently only when no session runs on the machine; otherwise it reports `update_available`.
- **Update.** `machine.update_preview` asks the machine for `session.list` and splits its running sessions by `resumable` into `resume` and `end` (hub ids, task titles). Without a ready connection it tries a hello-less `session.list`, else the hub's own mirrors; then, and for sessions of unknown resumability, `exact` is `false` and they are listed under `end`. `machine.update` installs the current build, shuts the machine daemon down, reconnects on the new key and returns once the machine is `ready`; the machine daemon's `recover()` resumes what it can. Only right after a restart onto the current key (silent upgrade or update) are the other `bin/<key>` directories removed.
- **Forget.** `machine.forget` archives the machine's active tasks on the hub without any ssh call (mirrors become `exited`, `task.changed` events), stops its connection and removes the row (`machine.removed`); it returns `archived_task_ids`. Archive and delete of a forgotten machine's task then run on the hub only; restore fails with `NotFound` ("machine is gone"). `machine.tasks` lists a machine's active tasks for the confirmation.
- The desktop loads `machine.list` at app start (non-fatal) and keeps `state.machines` in sync from the events; `MachinesSettings.vue` renders them. Mobile does not load machines.

### Tasks on a machine

The local daemon is the hub: it owns projects, tasks, review state, PR status and integrations. The machine daemon owns the clone, the worktree and the sessions of each remote task. Clients only ever talk to the hub with the usual methods.

- **Id mapping.** A remote task is a hub row with `machine_id` and `remote_id` (the task's id on the machine); a remote session is a hub mirror row with `remote_id`, linked to its machine through its task. `Daemon::remote_task` and `Daemon::remote_session` (`daemon/remote_task.rs`) return `(machine_id, remote_id)` or `None` for local rows. Every forwarded param, result and event is translated, because hub and machine ids overlap. Machine ids are never reused.
- **Forwarding.** `Machines::call` (`machines/link.rs`) sends one request over the machine's connection with a deadline of `DaemonOptions::machine_call_timeout` (30 s). It fails fast with `MachineOffline` when the machine has no live connection or it drops mid-call, and with `Timeout` when the machine does not answer. Daemon methods check `remote_task`/`remote_session` first and forward `session.*` (start for shells and commands, send, resize, read, wait, kill, remove, subagents), `task.diff`, `task.diff_stat`, `task.file`, `task.list_dir` and the worktree-reading parts of `review.*`; local rows run the unchanged local code. `session.wait` is capped at the call deadline. Commits of a PR-backed review are read from the hub's own clone. No hub code runs git or file operations on a remote task's `worktree_path`.
- **Output.** `session.attach` on a remote session calls `Machines::attach_output`: each attach gets its own subscriber in the per-machine `outputs` map and a fresh remote snapshot. When the last subscriber of a session drops, the hub sends `session.detach` to the machine.
- **Event pump.** Each connection subscribes to the machine's events and runs `pump`. It first reconciles: for every non-archived task on the machine it calls `session.list` and gives each mirror the remote status, or `exited` when its session is gone (a restarted machine daemon), then reattaches every session that still has subscribers. Afterwards it applies `session.status_changed`, `session.changed`, `session.removed`, `session.output` and subagent events with local ids; events that arrive during reconcile are queued, so the newest status wins. Task events from the machine are ignored, the hub owns task metadata.
- **Create.** `task.create` with `machine_id` inserts the hub row, then calls `project.ensure {url}` on the machine (clones `origin` into the machine's repos folder, reused by origin URL) and `task.create` there with `push: true`, both bounded by `machine_clone_timeout` (600 s). Credentials in an http(s) origin are stripped; the machine uses its own. On any remote error the hub row is deleted and the machine's error is returned unchanged. With an agent, the session is started as below once the task exists; a failed agent start keeps the task, as locally.
- **Lifecycle.** `task.archive`, `task.restore`, `task.delete_check` and `task.delete` run on the machine first and change hub rows only after the machine succeeded, so an offline machine fails them with `MachineOffline` instead of diverging state. Archived tasks' mirrors become `exited` through the pump.
- **Restart.** `recover()` skips mirror sessions: it neither resumes nor marks them exited. Their state comes from the machine when the connection is back. Hibernation only sees `live` sessions, which remote sessions never are.

### Agents on a machine

- **Backends.** `asterismd` and `asterism` ship in `target/machine` and are installed on the machine. A machine daemon (`Role::Machine`) keeps only the integrations that provide an agent (`Integrations::agents_only`); forges, task sources and machine providers never run there. `MachineStatus.agents` is the machine's `agent.list` from its `hello`, and the hub rejects an agent the machine does not report as available with `AgentUnavailable`.
- **Login PATH.** At startup the machine daemon runs its user's login shell (`$SHELL -l -i`) to print `PATH` between markers and puts its entries in front of the inherited `PATH` (5 s timeout; on failure the inherited one stays), so agent lookup and sessions see `~/.local/bin`, nvm, Homebrew and so on.
- **Settings push.** Before every agent `session.start` on a machine, `Daemon::push_agent_settings` (`daemon/remote_task.rs`) sends `agent_config.set` (args, MCP config and hooks as stored on the hub, and as `env` the agent's `machine_env`, or the hub's own `env` when `machine_env_from_local` is set) and `integration.set_settings` with the integration's non-secret values only. Secret settings and `secrets.toml` never leave the hub; the machine saves what it gets in its own `config.toml`. Agent launch and `session.hook` run on the machine, so workspace trust, hook files and the agent's session reference live there.
- **Resume.** The machine daemon's own `recover()` resumes agent sessions after it restarts, from the settings it saved, without the hub. The hub's pump then sees the resumed session's status on reconnect.

### The CLI on a machine

The ssh pipe is two-way: the hub sends requests down it, and the machine sends requests up it.

- **Uplink.** After the handshake (and any silent upgrade) the hub's connection calls `uplink.register` on the machine. The machine daemon keeps one uplink, the last connection that registered, and answers requests from the hub on it locally. An old daemon answering `MethodNotFound` is tolerated: the machine is `ready` with `update_available` and forwards nothing. Any process running as the machine's user can call `uplink.register`; that user already controls the machine daemon.
- **Forwarding up.** On a machine, a call from any other local connection (the `asterism` CLI in a session) to a method in the Machine allow-list is sent up the uplink, except `hello`; everything else, including all `session.*`, is served by the machine daemon. Without an uplink, or when it drops mid-call, the call fails fast with `MachineOffline` ("the hub is not connected"). Calls arriving on the uplink are never forwarded, so a forwarded `task.create` that makes the hub call back down the pipe (`project.ensure`, `task.create`) cannot loop or deadlock.
- **Machine peer.** On the hub, requests from a machine's connection run as `Peer::Machine { machine_id }` (`machines/peer.rs`). Only the methods in `MACHINE_ALLOWED` (`hello`, `task.list/create/archive/restore/delete/diff`, `session.start`, `project.list/branches`, task sources, `review.get/prompt/check_log`, `pr.list/refresh`) are allowed; everything else, including `shutdown`, `remote.*`, `machine.*`, integration, node and agent configuration, `subscribe`, `session.attach`, `session.hook` and project mutations, is `Forbidden`. Params must be objects. Task and session ids on the wire are the machine's own and are translated both ways; ids of local tasks or other machines' tasks are `NotFound`. Project ids are the hub's, and a machine may only use projects that have at least one task on it; `project.list` and PR results are filtered the same way. `task.create` always gets `machine_id` = the caller, whatever the client sent.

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
