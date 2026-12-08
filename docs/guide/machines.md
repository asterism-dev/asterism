# Machines

A machine is a remote computer Asterism reaches over SSH. Asterism installs a small daemon on it and keeps a connection to it open. A task can run on a machine instead of your Mac: its worktree, shells and commands then live on that machine.

## Requirements

- Key-based SSH login that works without a prompt. Asterism runs `ssh` non-interactively (`BatchMode`), so password and passphrase prompts fail. Load your key into `ssh-agent`.
- Your `~/.ssh/config` is honoured, so aliases, `ProxyJump`, ports and identity files work. The destination can be `user@host` or a `Host` alias.
- The machine runs Linux (x86_64 or aarch64) or macOS.

## Add a machine

1. Open **Settings → Machines**.
2. Enter a **Name** and the **SSH destination**.
3. Click **Test connection** to check the login. It shows the platform of the machine or the SSH error.
4. Click **Add**.

Asterism installs its daemon on the first connection. The binaries for every supported platform ship inside the app, so nothing is downloaded. When the machine's copy is out of date and nothing runs there, Asterism updates it on the next connection; otherwise it shows "update available" and leaves the running daemon alone until you click **Update now** (see [Update a machine](#update-a-machine)).

## Run a task on a machine

In **New task**, pick the machine under **Machine** (default: Local). The dialog remembers the last machine you used. You can start the task with a shell or with an agent the machine has installed.

- The project needs an `origin` remote, and the machine needs access to it with its own git credentials. Asterism never sends your git credentials, `secrets.toml` or secret integration settings to a machine; see [Agents on a machine](#agents-on-a-machine) for what it does send.
- The machine clones `origin` into `~/.asterism-machine/repos/<owner>/<repo>` on first use, creates the branch and worktree there and always pushes the branch to `origin`, so pull request status and review work on the Mac. **Checkout branch** works for a branch that is already on `origin`.
- If the machine cannot clone or create the branch, the dialog shows the machine's error and no task is left behind. If only the push fails, Asterism shows the error as a warning and keeps the task.

Tasks on a machine show a machine badge in the sidebar and the task header.

### What works

- Shells and commands run on the machine, with the machine's environment and `PATH`. You attach, type and resize as for a local task, and they keep running when the connection drops, your Mac sleeps or Asterism restarts. Asterism reattaches when the machine is reachable again.
- The review pane, diffs and file views read the machine's worktree.
- Archive, restore and delete run on the machine: archive ends the task's sessions there, restore recreates its worktree, delete removes the worktree and, if you choose, the branch.
- Agents run on the machine; see [Agents on a machine](#agents-on-a-machine).
- Links open on your Mac. A machine has no browser, so sessions there get a `BROWSER` that hands the URL to the Asterism app: clicking a link in Claude Code or running `gh pr view --web` opens your local browser while the app is running. Only `http` and `https` URLs are opened, and a `BROWSER` set in the agent's **Environment on machines** takes precedence.
- The `asterism` CLI and the mobile app work with these tasks through your Mac. The CLI also works inside a session on the machine; see [The CLI on a machine](#the-cli-on-a-machine).

### What does not work yet

- Custom agents and integrations other than Claude Code on a machine. Only the agents built into Asterism are offered for machine tasks.
- "Open in" (editor, Finder, terminal) for machine tasks; the actions are hidden.
- Hibernation does not apply to sessions on a machine.
- Moving a task between machines, or between a machine and your Mac.

### When a machine is offline

Tasks on an offline machine stay in the sidebar with their last known state and show the machine as offline. You cannot type into their terminals; keystrokes are never queued for later. Archive, restore and delete fail with an error naming the machine, so your Mac and the machine never disagree. Local tasks are never slowed down by an unreachable machine: every call to a machine gives up after 30 s at the latest.

If the machine's daemon restarts (for example after a reboot), the shells and commands running there end. They show as exited once Asterism reconnects. Agent sessions are resumed by the machine daemon itself, even while your Mac is asleep.

## Agents on a machine

The agent runs on the machine, with the machine's files, login and network. Its hooks, workspace trust and session files are written on the machine.

- **Install the agent on the machine** and log in there (for Claude Code: run `claude` once on the machine). Asterism does not copy logins or API keys from your Mac.
- **The agent CLI is found on your login-shell `PATH`.** The machine daemon takes the `PATH` of its user's login shell at startup, so CLIs in `~/.local/bin`, nvm, Homebrew and similar work. The dialog offers only agents the machine reported as available when it connected. An agent installed later shows up after the next reconnect; if it went into a directory that was not on `PATH` when the machine daemon started, stop the machine daemon so it restarts with the new `PATH`.
- **What is sent to the machine.** Whenever an agent session starts on the machine, Asterism first sends that agent's settings: arguments, **Environment on machines**, MCP config, hooks and non-secret integration settings such as **Trust task worktrees**. The agent's **Environment** for this computer is sent only when **Same as local** is on; see [Agent settings](settings.md#agent-settings). **Environment on machines** and the MCP config go to the machine as they are, so keep tokens out of them if you do not want them there. Secret integration settings and `secrets.toml` stay on your Mac.
- The machine keeps the settings it last received, so it can resume the agent after a restart without your Mac. Changes reach the machine with the next agent session started there.

## The CLI on a machine

Inside a shell or agent session on the machine, `asterism` talks to your Mac through the machine's connection: `asterism task list` shows your tasks and `asterism task new` creates a task, as on the Mac. This needs the Mac to be connected; otherwise the CLI fails with "the hub is not connected".

The CLI there is limited to the machine it runs on:

- It sees only the tasks on that machine. Other tasks, and tasks on other machines, are not found.
- A new task always runs on that machine, and only in a project that already has a task on that machine.
- Settings, integrations, machines, projects and pairing cannot be changed from a machine.

Any process on the machine running as the machine's user can take over this connection to your Mac. That user already controls the machine daemon and its tasks, so only add machines whose user you trust with this access.

A machine can be removed only when all its tasks are archived. To remove a machine that is gone for good, use **Forget** (see [Forget a machine](#forget-a-machine)).

## VMs from a provider

A machine provider is a built-in [integration](integrations.md) that manages virtual machines; today that is Observatory. Once it is set up, you can run a task on a VM without adding it as a machine first. Asterism connects to the VM over SSH like any other machine; see [Requirements](#requirements) for what the VM needs.

### Pick or create a VM

In **New task**, **Machine** also lists, prefixed with each provider's name (for example "Observatory · api-test" and "Observatory · + New VM…"):

- the provider's existing VMs that are not machines yet (hibernated ones are labelled), and
- **+ New VM…**.

Picking a VM adds it as a machine and creates the task in one step. The dialog shows the progress. Closing the dialog does not cancel it.

**+ New VM…** asks for:

| Field | Meaning |
| --- | --- |
| **VM name** | Suggested from the task title. It must not clash with any machine or any VM of the provider. |
| Provider fields | Defined by the provider, for example image, CPUs, RAM and disk. They are prefilled with the integration's default settings. |
| **Delete VM with its last task** | Delete the VM when its last task is deleted. Remembered between dialogs; on at first. |

Only the agents built into Asterism are offered for a provider VM that is not a machine yet or is hibernated, and the agent must be installed in the VM's image.

If creating the task fails, Asterism undoes what it did: a new VM is deleted again, and an existing VM is simply not added. Three exceptions: if the agent fails to start after the task was created, the task and machine stay, as for any machine task; if deleting the new VM fails, Asterism retries on the next start; and an existing VM that was woken for the attempt stays running. If Asterism quits while a VM is being created, it cleans the VM up on the next start.

### Host keys

A new VM's host key is accepted on the first connection; later connections are strict. After a VM wakes, a changed address gets its new key accepted, but a changed key on the same address is still refused. Deleting a VM removes its `known_hosts` entry.

### Hibernate, wake and delete

Asterism applies these rules only to VMs it created itself (**owned** VMs).

- **Archive**: when a machine has no active task left, Asterism hibernates its VM.
- **Wake**: anything that changes the machine wakes it automatically: restoring or creating a task, deleting a task (including its unsaved-work check), **Update now**, **Retry**, and the same actions from the CLI or the mobile app. Views of an archived task, such as its diff or files, do not wake the VM and show that the machine is hibernated; restore the task to look inside. The hourly cleanup of old archived tasks wakes hibernated VMs for its check and puts them back to sleep.
- **Delete**: when you delete the last task of the machine, archived or not, Asterism deletes the VM if **Delete VM with its last task** is on, and hibernates it otherwise. You can change the setting per machine under **Settings → Machines**. A confirmed delete loses commits on the VM that were not pushed.

VMs you picked from the provider's existing VMs are never hibernated or deleted by Asterism.

A failure to hibernate or delete the VM after a task action does not block that action. After a delete, a failed VM delete or re-hibernate shows a warning, and a VM that could not be deleted is hibernated instead; a failed hibernate after archiving is only logged. If a VM cannot be woken, the machine is unavailable and the action fails with an error naming it.

In **Settings → Machines**, a hibernated VM shows the status **Hibernated**, and the machine shows its provider. Removing or forgetting a provider machine never deletes its VM.

### Several installs on one account

Several Asterism installs may use the same provider account. Asterism does not guard against this: another install may hibernate or delete VMs it created, even if you added them here as machines.

## Update a machine

Asterism never restarts a machine daemon on its own while sessions run on it. After an Asterism update, a machine with running sessions shows "update available" and keeps working on its old daemon. Asterism also speaks the protocol of the previous release, so a machine one release behind keeps working until you update it.

Click **Update now** in **Settings → Machines** to install the current build and restart the machine daemon on it. The confirmation lists what happens to the running sessions:

- **Will resume**: agent sessions that can be resumed, as after a restart of Asterism on your Mac.
- **Will end**: shells, commands and agents that cannot be resumed.

When the machine's daemon cannot tell (for example when it is too old to know), the list says "These sessions may end" instead. Update now needs a connected machine, or one that needs attention with "incompatible version". After the restart, Asterism removes the machine's binaries of older builds.

## Forget a machine

**Forget** removes a machine that is gone for good, for example a deleted VM. It works while the machine is offline and never contacts it. The confirmation names the machine's active tasks; Asterism archives them on your Mac and removes the machine. Whatever is left on the machine (worktrees, branches that were not pushed, running sessions) is abandoned. You can delete the archived tasks afterwards; restoring them fails, because the machine is gone.

## What gets installed

Everything lives in `~/.asterism-machine` on the machine, including the clones under `repos/` and the worktrees of its tasks. The binaries, including the backends of the built-in agents, are under `~/.asterism-machine/bin/<build-key>/`, one directory per Asterism build; directories of older builds are removed right after the machine daemon restarts on the current build. To clean up, remove the machine in Settings, stop the machine daemon with `ASTERISM_HOME=~/.asterism-machine ~/.asterism-machine/bin/<build-key>/asterism daemon stop` on the machine, then delete `~/.asterism-machine`.

## Status

| Status | Meaning |
| --- | --- |
| Connecting | Asterism is connecting or installing. |
| Connected | The daemon is running. The platform is shown, plus "update available" when a newer build exists; click **Update now** to install it. |
| Hibernated | The VM of a provider machine is asleep. Asterism wakes it when something needs it. |
| Offline, retrying | The connection dropped or the host is unreachable. Asterism retries automatically with a backoff of up to 30 s. |
| Needs attention | Retrying cannot help: authentication or host key failure, an unsupported platform, a machine that does not run the Asterism daemon, or an install error. Fix the cause, then click **Retry**. A machine daemon more than one release behind shows "incompatible version"; click **Update now**. |

For a host key failure, connect once with `ssh <destination>` in a terminal to accept or fix the key in `known_hosts`.
