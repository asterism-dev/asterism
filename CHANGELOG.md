## Unreleased

### BREAKING CHANGE

- machines are now Asterism servers of their own. Tasks on a
machine live on the machine's server, and the desktop app pairs with it
automatically; the mirrored machine tasks on your Mac are removed on upgrade
(the tasks themselves stay on the machine). Removed: the per-project default
machine, "Environment on machines" in the agent settings and `asterism task
new --machine`; pick the machine under "Run on" in New task instead. New:
`asterism machine forget`. On upgrade every existing machine gets remote
access on 0.0.0.0:7420, so anyone who can reach that port can try to connect
(every request needs a device token), and its server is installed as a
systemd user service with lingering (Linux) or a launchd agent (macOS). New
machines keep their data in ~/.asterism, existing ones keep
~/.asterism-machine. A machine that still runs sessions keeps its old server
until you click Update now in Settings → Machines; its tasks appear after
that.

### Feat

- create tasks on new or existing VMs through the managing server
- pair automatically with managed servers and wake hibernated ones
- pair with, wake and provision managed servers and apply lifecycle rules from their events
- install managed machines as servers with a service and remote access
- serve the full web UI from each server
- show all servers' tasks in one sidebar and create tasks on a chosen server
- add a Servers settings page and edit settings per server
- connect the desktop app to paired remote servers
- carry project origin urls and let paired apps connect and ensure projects
- give each server a stable id and accept the previous protocol
- hide unavailable machine providers, migrate the OpenCode plugin, guard custom agent overwrites
- **desktop**: edit custom agent definitions
- **desktop**: integrations settings, custom agents and native agents pane
- **agents**: generic agents from config with opencode preset
- **integrations**: built-in observatory machine provider
- **integrations**: run claude, github and linear in-process

### Fix

- leave other Asterism servers alone and harden pairing with managed servers
- reuse minted pairing urls for managed servers and keep their removal on the managing server
- bound idle provisioned VMs with a grace period and require remote access when provisioning
- hibernate unreachable owned VMs and add machine forget to the CLI
- let slow remote calls outlive the request timeout
- harden multi-server clients after final review
- use the task's server agents in the dock and review menus and block tasks on offline servers
- list the home server first in settings
- stop failed pairing probes and keep keychain calls off the main thread
- merge legacy [plugins] config with [integrations] instead of rejecting it
- **agents**: hibernate only resumable custom agents, surface config errors
- **integrations**: satisfy clippy in observatory provider

### Refactor

- drop mirrored machine tasks from the app
- give machine providers a typed trait
- stop mirroring machine tasks through the hub
- key frontend state by server and build the api per transport
- replace the plugin system with built-in integrations

## v0.37.0 (2026-11-23)

### Feat

- **machines**: open links from machine sessions in the local browser (#45)

## v0.36.0 (2026-11-23)

### BREAKING CHANGE

- an agent's local environment settings are no longer sent
to machines. Enter them under "Environment on machines" or turn on "Same
as local" to keep the previous behaviour.

### Feat

- **machines**: separate agent environment for machines (#44)

## v0.35.0 (2026-11-23)

### Feat

- **machines**: create and run tasks on VMs from provider plugins (#43)

## v0.34.0 (2026-11-20)

### Feat

- **cli**: start an agent by default in task new (#42)

## v0.33.0 (2026-11-20)

### Feat

- **machines**: add machines and create tasks on them from the cli (#41)

## v0.32.0 (2026-11-20)

### Feat

- **machines**: update and forget machines, ship machine binaries (#39)
- **machines**: agents on machines and the cli in remote sessions (#38)

## v0.31.0 (2026-11-20)

### Feat

- **machines**: run tasks and sessions on machines (#37)

## v0.30.0 (2026-11-20)

### Feat

- **machines**: connect ssh machines to the daemon (#34)

## v0.29.0 (2026-11-19)

### Feat

- auto-delete archived tasks after a configurable age (#35)

## v0.28.0 (2026-11-19)

### Feat

- **desktop**: delete tasks in the background with live activity progress (#36)

## v0.27.0 (2026-11-17)

### Feat

- **review**: expand unchanged lines and show viewed progress (#33)

## v0.26.0 (2026-11-17)

### Feat

- **desktop**: migrate ui to lumen component library (#32)

## v0.25.0 (2026-11-16)

### Feat

- initialize empty repositories when cloning (#31)

## v0.24.0 (2026-11-13)

### Feat

- count background work as working session status (#29)

## v0.23.0 (2026-11-13)

### Feat

- fast-forward the local base branch after fetching origin (#30)

## v0.22.1 (2026-11-13)

### Fix

- resume agent sessions killed by OS shutdown (#28)

## v0.22.0 (2026-11-12)

### Feat

- name Claude sessions after their task and issue (#27)

## v0.21.0 (2026-11-11)

### Feat

- coherent desktop shell with file tree and activity feedback (#26)

## v0.20.1 (2026-11-11)

### Fix

- keep sessions awake while the agent runs a shell (#25)

## v0.20.0 (2026-11-10)

### Feat

- workspaces with per-workspace folders and a decluttered sidebar (#24)

## v0.19.0 (2026-11-09)

### Feat

- notification view for waiting sessions (#23)

## v0.18.0 (2026-11-02)

### Feat

- **desktop**: bulk archive/restore/delete tasks on the project page (#22)

## v0.17.0 (2026-10-13)

### Feat

- remote access from phones and tablets over Tailscale (#21)

## v0.16.0 (2026-10-12)

### Feat

- **hibernate**: hibernate idle agents running inside shell sessions (#20)

## v0.15.0 (2026-10-12)

### Feat

- reuse, add or replace existing task worktrees (#19)

## v0.14.0 (2026-10-12)

### Feat

- add a review pane with tabs, checks and commits for tasks and pull requests (#18)

## v0.13.0 (2026-10-08)

### Feat

- **plugins**: add UI panels and a subagent tree for agent sessions (#17)

## v0.12.0 (2026-10-08)

### Feat

- hibernate idle agent sessions (#16)

## v0.11.0 (2026-10-08)

### Feat

- **desktop**: add configurable keyboard shortcuts (#15)

## v0.10.0 (2026-10-07)

### Feat

- add documentation site and in-app docs link (#14)

## v0.9.1 (2026-10-07)

### Fix

- **github**: query pull requests per branch in parallel (#13)

## v0.9.0 (2026-10-07)

### Feat

- open tasks from pull requests and redesign the create task modal (#12)

## v0.8.1 (2026-10-07)

### Fix

- **status**: keep claude working during stop hooks and flag questions (#11)

## v0.8.0 (2026-10-07)

### Feat

- **desktop**: open terminal URLs and files on cmd/ctrl-click (#10)

## v0.7.0 (2026-10-06)

### Feat

- **plugins**: show pull request and CI status per task (#9)

## v0.6.0 (2026-10-06)

### Feat

- fetch and choose the base branch for new tasks (#2)

## v0.5.0 (2026-10-06)

### Feat

- auto-trust task worktrees for Claude and per-plugin settings tabs (#8)

## v0.4.0 (2026-10-06)

### Feat

- **desktop**: copy branch name from task menu, drop archive hover button (#7)

## v0.3.1 (2026-10-06)

### Fix

- **desktop**: ad-hoc sign the whole app bundle (#6)

## v0.3.0 (2026-10-06)

### Feat

- release pipeline with in-app auto-update (#5)
- **plugins**: create tasks from Linear and GitHub issues (#4)

## v0.2.0 (2026-10-06)

### Feat

- **desktop**: search projects and tasks in the sidebar
- **desktop**: ask whether to stop the daemon when quitting with running sessions
- **plugins**: plugin stores with search, install and updates (#3)
- turn agents and forges into plugins (#1)
- **desktop**: project page with tasks and worktrees, restore and delete tasks
- list, size, remove and prune a project's git worktrees
- keep worktrees on archive, restore and delete tasks
- restore scrollback and alternate screen on attach
- **desktop**: square-plus icon for adding a project
- **desktop**: use Lucide icons throughout
- **desktop**: two-column layout with one dockview per task and a per-task free mode
- **desktop**: per-task workspace with splittable, draggable session groups
- **desktop**: dockable outer layout with Projects, Workspace, Diff and Activity Monitor panes
- **desktop**: add dockview and pure layout models
- **desktop**: three-column layout with top bar and resizable, collapsible side columns
- activity monitor with per-session CPU and memory
- sort projects and tasks and show task activity age
- **desktop**: add-project modal with tabs and animated star status indicator
- **desktop**: show status indicators after names and only when meaningful
- detect a daemon from another build and offer a restart
- **desktop**: add path settings and collapsible projects
- **desktop**: add, clone or create projects from the sidebar
- **desktop**: add project, GitHub and path settings data model
- **daemon**: clone and create projects, serve path settings, group worktrees by owner
- **daemon**: add non-interactive git clone/init and a gh CLI wrapper
- **daemon**: parse clone sources and store per-node path settings
- **proto**: add project clone/create, GitHub and path settings types
- **desktop**: add an Interface theme setting and pin Settings to the sidebar bottom
- **agent-settings**: resume Claude sessions leniently when hooks.json or mcp.json is broken
- **desktop**: close session tabs and remove their sessions
- **desktop**: add the Settings view with per-agent settings
- **desktop**: add agent settings data model and session removal handling
- **daemon**: serve agent settings and remove sessions on request
- **daemon**: load, validate and save per-agent settings with Claude launch flags
- **proto**: add agent settings and session removal to the protocol
- **desktop**: add the read-only diff view
- **desktop**: show session tabs with attachable xterm terminals
- **desktop**: add sidebar, context menus, new-task dialog and notifications
- **desktop**: add typed node API and the event-driven store
- **desktop**: scaffold the Tauri app that starts the local node
- **node**: manage the local node connection with reconnect and update policy
- **node**: resolve the login PATH and spawn the bundled daemon
- **daemon**: configure agent session environments per agent
- **cli**: add asterism CLI with daemon autostart and agent hooks
- **daemon**: resume agent sessions after a daemon restart
- **daemon**: serve JSON-RPC over a private unix socket
- **daemon**: manage projects, task worktrees and live sessions
- **daemon**: detect session status from hooks and PTY activity
- **daemon**: host processes in PTYs with vt100 terminal state
- **daemon**: add Claude agent profile and hook settings
- **daemon**: add git worktree and diff helpers
- **daemon**: add paths, error type and SQLite store
- **proto**: add JSON-RPC wire types and domain types

### Fix

- **dev**: build sidecars first and allow parallel dev instances
- refuse restoring onto an occupied path and keep archived tasks' layouts and sessions
- **desktop**: menus and dialogs above floating windows, centred +, sessions open in floating groups
- **desktop**: move floating windows by their tab bar and theme their frame
- **desktop**: load dockview styles again after removing the outer layout
- **desktop**: disable Tauri's native drag-drop so in-page drag and drop works
- **desktop**: let session tabs be dragged between workspace groups
- **desktop**: put the session + right after the tabs and hide the Workspace's outer tab strip
- **desktop**: keep pane sizes on close, show workspace tab strips, theme bridge and split guards
- **desktop**: make the banner button visible and align it right
- clone github web urls, canonicalize create owner and validate paths before creating dirs
- **desktop**: guard repo list against stale owner responses
- **desktop**: validate and parse source URLs like daemon
- **daemon**: resolve worktree root before inserting tasks and reserve repo directories atomically
- **daemon**: bound clone and gh metadata calls with timeouts and keep core.sshCommand
- **daemon**: reject option-like clone sources and read github web urls
- **desktop**: settings repair, prototype-safe env keys, guarded close and new task
- **daemon**: keep args/env in raw config, check mcp/hooks on launch, silent session removal
- **desktop**: remove duplicate keydown.backspace handler on tab-label
- **desktop**: make session tabs accessible with proper semantic HTML
- **daemon**: kill the process group on forced session removal
- **daemon**: serialise settings writes and reject reserved agent parameters
- **desktop**: order keystrokes, confirm destructive actions and polish app behaviour
- **node**: keep newer daemons, fall back to a usable PATH, harden the daemon test
- **desktop**: cap diff size so large diffs do not freeze the UI
- **desktop**: detach on every unmount and test attach ordering
- **desktop**: serialize attach and detach, guard stale attaches and zero-size panes
- **desktop**: aggregate node status dot and avoid terminal key collisions
- **node**: resolve the login-shell PATH lazily, off the setup path
- **node**: publish connected only when ready and make restarts robust
- **daemon**: harden sessions, reads and startup from final review
- **cli**: isolate the autostarted daemon env and treat the idle-prompt notification as idle
- **proto**: fail calls on undecodable responses and accept unknown error kinds
- **cli**: json ok output, bounded hook, non-autostarting daemon stop
- **daemon**: bound per-connection output queue and close forwarder leak
- **daemon**: avoid task id reuse, exit race and git-config test flakiness

### Refactor

- share node paths through the protocol crate
