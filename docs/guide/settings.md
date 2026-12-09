# Settings

Open Settings with the **Settings** button at the bottom of the sidebar, or by
right-clicking the computer name and choosing **Settings…**. **← Back** returns to your tasks. If you leave a
section with unsaved changes, Asterism asks whether to discard them.

## Interface

**Theme** — **System** (follows macOS appearance), **Light** or **Dark**. Terminals always stay dark.

## Shortcuts

Every main action has a keyboard shortcut, shown next to the action (on buttons and in tooltips).

| Action | macOS | Linux / Windows |
|---|---|---|
| New task | ⌘N | Ctrl+Shift+N |
| New project | ⇧⌘N | Ctrl+Shift+P |
| Settings | ⌘, | Ctrl+, |
| Search sidebar | ⌘F | Ctrl+Shift+F |
| Next waiting session | ⌘J | Ctrl+Shift+J |
| Toggle sidebar | ⌘B | Ctrl+Shift+B |
| Toggle review | ⌥⌘B | Ctrl+Alt+Shift+B |
| Confirm dialog | ⌘↩ | Ctrl+↩ |

To change one, click its shortcut and press the new keys (Esc cancels). A shortcut must include ⌘, ⌃ or ⌥
(Ctrl or Alt on Linux / Windows). If the keys are already in use, Asterism asks whether to move them. **Clear**
removes a shortcut, **Reset** restores the default, **Reset all** restores every default. Changes apply
immediately.

While a terminal has focus, only shortcuts with ⌘ (Ctrl+Shift on Linux / Windows) work; all other keys go to the
terminal.

## Servers

Lists this computer and every other Asterism server the app is paired with, with its status, hostname and
daemon version. **Add server** takes a pairing URL; see [Pair the desktop app with another
server](remote-access.md#pair-the-desktop-app-with-another-server). **Remove** (after a confirmation)
forgets a paired server. **Pair again** appears when a pairing was revoked or the server is offline; paste a
new pairing URL in **Add server**. This computer cannot be removed. A [machine](machines.md) this computer
manages is paired automatically and has no **Remove**; remove it under **Machines**. A hibernated one shows
**Wake** instead of **Pair again**.

**Paths**, **Sessions**, **Integrations** and the agent tabs show a server picker above them. Pick a paired server to edit its settings; unsaved changes are
confirmed before the picker switches. **Remote access** and **Machines** always belong to this computer.

## Paths

- **Repositories** — where cloned and newly created repositories go, as `<owner>/<repo>`. Default:
  `~/.asterism/repos`.
- **Worktrees** — where task worktrees go, as `<owner>/<repo>/<task>`. Default: `~/.asterism/worktrees`.

Use **Choose…** to pick a folder or **Default** to reset a field, then **Save**. Changes apply to new
repositories and tasks; existing worktrees stay where they are.

## Sessions

Configures sessions that are not agents: **Shell** (terminals) and **Command** (sessions started with
`asterism session start -- <command>`).

- **Environment** — variables to set (**+ Variable**) and inherited variables to remove (**+ Pattern**). A
  pattern is an exact name or a prefix ending in `*`, such as `AWS_*`.

`CLAUDE*` and `ANTHROPIC_*` variables are never inherited from the environment Asterism runs in; set them here
if a session needs them. Click **Save**; changes apply to newly started sessions.

## Agent settings

![Claude Code agent settings](../assets/screenshots/settings-agents-light.png#only-light)
![Claude Code agent settings](../assets/screenshots/settings-agents-dark.png#only-dark)

Every agent, built in or [custom](integrations.md#custom-agents), has its own tab next to **Shell** and **Command**.
**Add agent** creates a custom agent from a preset or a blank definition; a custom agent also has **Edit
definition** and **Delete**. The tab shows the agent's settings:

- **Parameters** — extra command-line arguments for every session of this agent (**+ Parameter**). The line
  below shows the resulting command.
- **Environment** — as for [Sessions](#sessions) above.
- **MCP servers** — JSON in the agent's own MCP format, added to your existing agent configuration.
- **Hooks** — JSON in the agent's own hooks format. Asterism's status hooks stay active as well.

Which of these an agent supports differs: a custom agent has **Parameters** and **Environment**, but no **MCP servers** or **Hooks**, and **Hibernation** only if its definition has a `resume` template. Hibernation and resume also need the agent to report its session id with `asterism hook <event> --agent-ref <id>`; see [Custom agents](integrations.md#definition). Agent settings apply to newly started sessions.

A [machine](machines.md) has agent settings of its own: pick it in the server picker to change them.

## Machines

Lists the [machines](machines.md) this computer manages, with their status, provider, service and server id.
**Add machine** adds an SSH host. A machine's page has **Retry** when it is not connected, **Update now** when
an update is available and, for a VM this computer created, **Delete VM with its last task**. Its **⋯** menu
has **Remove**, which needs every task on the machine archived and offers **Forget** when the machine is
offline, and **Forget**. Tasks and agents of a machine are on its own server's pages.

## Integrations

One card per [integration](integrations.md) with its settings, and a **needs setup** badge while a required
setting is missing.

## About

Shows the installed version. **Check for updates** looks for a new release; if one is available, its release
notes appear and the update button installs it. **All releases** opens the releases page.
See [Install → Updates](install.md#updates).

## Keyboard shortcuts

| Shortcut | Action |
|---|---|
| ++cmd+n++ | New task |
| ++cmd+j++ | Jump to the next session waiting for input |
| ++cmd+f++ | Search projects and tasks |
| ++cmd+b++ | Show or hide the sidebar |
| ++cmd+alt+b++ | Show or hide the Review pane |
| ++cmd+q++ | Quit (asks what to do with running sessions) |
| ++cmd+enter++ | Create the task (in the **Create Task** dialog) |
| ++esc++ | Close a dialog or picker; clear the sidebar search |
| ++cmd++ + click | Open a URL or file path in a terminal |
