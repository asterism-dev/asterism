# Machines

A machine is a remote computer that an Asterism server manages over SSH. That server is the machine's **managing server**, usually the daemon of the desktop app on your Mac. It installs Asterism on the machine as a server of its own, with remote access, and pairs your desktop app with it. Tasks on a machine live on the machine's server: its projects, worktrees, sessions and review state are there, and the desktop app shows them like those of any other [paired server](remote-access.md#pair-the-desktop-app-with-another-server).

## Requirements

- Key-based SSH login that works without a prompt. Asterism runs `ssh` non-interactively (`BatchMode`), so password and passphrase prompts fail. Load your key into `ssh-agent`.
- Your `~/.ssh/config` is honoured, so aliases, `ProxyJump`, ports and identity files work. The destination can be `user@host` or a `Host` alias.
- The machine runs Linux (x86_64 or aarch64) or macOS.
- Your desktop app reaches the machine on port 7420; see [Network](#network).

## Add a machine

1. Open **Settings → Machines**.
2. Click **Add machine**, then enter a **Name** and the **SSH destination**.
3. Click **Test connection** to check the login. It shows the platform of the machine or the SSH error.
4. Click **Add**.

You can also run `asterism machine add <name> <destination>`.

Asterism installs itself on the first connection. A machine with the same platform as the managing server gets the server's own binaries. For any other platform, the managing server downloads that platform's server from the GitHub release of its own version once and keeps it in `~/.asterism/cache/machine/`, so it needs to reach `github.com` the first time. Without internet access, set `ASTERISM_MACHINE_BINS` for the managing server to a directory with a `<platform>/` folder (such as `linux-x86_64/`) holding `asterismd` and `asterism`. When the machine's copy is out of date and nothing runs there, Asterism updates it on the next connection; otherwise it shows "update available" and leaves the running server alone until you click **Update now** (see [Update a machine](#update-a-machine)).

Asterism never installs over a server it did not set up. If the machine already runs a [standalone server](install.md#server-on-linux-or-macos) in `~/.asterism`, the machine is blocked with "a standalone Asterism server runs in ~/.asterism"; pair with that server directly instead. The managing server marks its install with `~/.asterism/managed`; removing or forgetting a reachable machine deletes the marker, so the server left behind counts as standalone from then on.

### What the managing server sets up

- **A service.** On Linux the server runs as a systemd user service (`asterismd.service`) with lingering turned on, so it starts at boot and keeps running after you log out. On macOS it is a launchd agent. If lingering cannot be turned on, the machine shows a note: the server stops when your last login session on the machine ends.
- **Remote access** on `0.0.0.0:7420`, as long as the machine's `[remote]` settings are still the defaults. Once you change remote access on that server yourself, the managing server leaves it alone.
- **Pairing.** The managing server mints a pairing token on the machine's server and your desktop app pairs with it automatically. The pairing URL uses the host that `ssh` connects to: the `HostName` of a `Host` alias in `~/.ssh/config`, otherwise the host part of the destination (`user@host` → `host`). The machine then appears in **Settings → Servers**, marked as managed. You remove it in **Settings → Machines**, not there.

### Network

The machine's server listens on all interfaces on port 7420. Every request needs a paired device's token, but anyone who can reach the port can try. Only add machines on a private network, such as your LAN or a [Tailscale](https://tailscale.com) tailnet, or firewall port 7420 to the addresses of your devices. See [Remote access → Security](remote-access.md#security).

## Run a task on a machine

In **New task**, pick the machine under **Run on**. The list shows, in this order:

- this computer (or the project's server),
- your other servers, including managed machines (a hibernated one is labelled),
- per provider, the provider's VMs that no server manages yet, for example "Observatory · api-test",
- per provider, **+ New VM…**; see [VMs from a provider](#vms-from-a-provider).

The task is created on the machine's server in the project with the same `origin`; the machine clones it on first use. So the project needs an `origin` remote, and the machine needs access to it with its own git credentials. Asterism never sends your git credentials, `secrets.toml` or secret integration settings to a machine.

Picking a hibernated machine wakes it first. Everything else about the task (sessions, review, archive, delete) works as on any server, through that server.

### Agents on a machine

The agent runs on the machine, with the machine's files, login and network.

- **Install the agent on the machine** and log in there (for Claude Code: run `claude` once on the machine). Asterism does not copy logins or API keys from your Mac.
- **Agent settings are the machine's own.** Pick the machine in the server picker of **Settings** to change its agent settings, environment and integrations.
- **The agent CLI is found on your login-shell `PATH`.** The server takes the `PATH` of its user's login shell at startup, so CLIs in `~/.local/bin`, nvm, Homebrew and similar work.

## VMs from a provider

A machine provider is a built-in [integration](integrations.md) that manages virtual machines; today that is Observatory. Once it is set up on the managing server, you can run a task on a VM without adding it as a machine first. Asterism connects to the VM over SSH like any other machine; see [Requirements](#requirements) for what the VM needs. Providers are only offered in the desktop app, because they belong to the server on your Mac.

### Pick or create a VM

Picking a provider VM in **New task** makes it a machine, pairs with its server and creates the task there, in one step. The managing server's activity list shows the progress (**Create VM** or **Start VM**, **Accept host key**, **Install**, **Connect**). Closing the dialog does not cancel it.

**+ New VM…** asks for:

| Field | Meaning |
| --- | --- |
| **VM name** | Suggested from the task title. It must not clash with any machine or any VM of the provider. |
| Provider fields | Defined by the provider, for example image, CPUs, RAM and disk. They are prefilled with the integration's default settings. |
| **Delete VM with its last task** | Delete the VM when its last task is deleted. Remembered between dialogs; on at first. |

Only the agents built into Asterism are offered for a VM that is not a machine yet or is hibernated, and the agent must be installed in the VM's image.

If something fails after the VM was created (installing, pairing or creating the task), Asterism deletes the new VM again. An existing VM that fails is not removed: it stays a machine. If Asterism quits while a VM is being created, it cleans the VM up on the next start.

### Host keys

A new VM's host key is accepted on the first connection; later connections are strict. After a VM wakes, a changed address gets its new key accepted, but a changed key on the same address is still refused. Deleting a VM removes its `known_hosts` entry.

### Hibernate, wake and delete

The managing server applies these rules only to VMs it created itself (**owned** VMs). It follows the tasks on the VM's server through that server's events.

- **Hibernate**: when the VM's server has no active task left, for example after you archive its last task, the managing server hibernates the VM. A VM that was just created or woken gets 10 minutes first, so you have time to create a task on it.
- **Wake**: a hibernated machine shows **Hibernated** in its server badge. Wake it with **Wake** in **Settings → Servers** or **Wake VM** in the terminal of one of its tasks; picking it in **New task** wakes it as well. Waking goes through the managing server, so it is not possible while the managing server is unreachable. Archiving, restoring or deleting a task of a hibernated VM wakes the VM first.
- **Delete**: when you delete the last task on the VM's server, archived or not, the managing server deletes the VM if **Delete VM with its last task** is on, and hibernates it otherwise. The machine and its server entry then disappear. You can change the setting per machine under **Settings → Machines**. A confirmed delete loses commits on the VM that were not pushed.

VMs you picked from the provider's existing VMs are never hibernated or deleted by Asterism. Removing or forgetting a provider machine never deletes its VM.

If the managing server cannot ask the VM's server about its tasks when it needs to delete the VM, it hibernates the VM instead.

### Several installs on one account

Several Asterism installs may use the same provider account. Asterism does not guard against this: another install may hibernate or delete VMs it created, even if you added them here as machines.

## Update a machine

The managing server never restarts a machine's server on its own while sessions run on it. After an Asterism update, a machine with running sessions shows "update available" and keeps working on its old build. Asterism also speaks the protocol of the previous release, so a machine one release behind keeps working until you update it.

A machine added with an earlier release that still has running sessions after the upgrade is such a machine: until you click **Update now**, its server has no remote access, the desktop app cannot pair with it and its tasks do not appear.

Click **Update now** in **Settings → Machines** to install the current build and restart the machine's server. The confirmation lists what happens to the running sessions:

- **Will resume**: agent sessions that can be resumed, as after a restart of Asterism on your Mac.
- **Will end**: shells, commands and agents that cannot be resumed.

When the machine's server cannot tell (for example when it is too old to know), the list says "These sessions may end" instead. Update now needs a connected machine, or one that needs attention with "incompatible version". After the restart, Asterism removes the machine's binaries of older builds.

## Remove or forget a machine

**Remove** (in the machine's **⋯** menu, or `asterism machine remove <machine>`) needs every task on the machine's server to be archived, and the machine to be reachable, because the managing server asks its server first; a hibernated VM can be removed without waking it. If the machine is offline, Asterism offers **Forget** instead.

**Forget** (or `asterism machine forget <machine>`) removes a machine that is gone for good, for example a deleted VM. It works while the machine is offline. Whatever is left on the machine (worktrees, branches that were not pushed, running sessions) is abandoned.

Both revoke the pairing tokens the managing server minted, if the machine is connected at that moment, so every client paired through it loses access. Neither uninstalls Asterism: on an SSH host, its service keeps running with remote access on port 7420. To clean up, see [What gets installed](#what-gets-installed).

## What gets installed

A machine added with this release keeps everything in `~/.asterism` on the machine, as on your Mac: clones under `repos/`, worktrees, its database and its `config.toml`. Machines added with an earlier release keep using `~/.asterism-machine`. The binaries are under `bin/<build-key>/`, one directory per Asterism build, with `bin/current` pointing at the running one; directories of older builds are removed right after the server restarts on the current build.

To clean up after removing a machine:

1. Stop and remove the service: on Linux `systemctl --user disable --now asterismd` and delete `~/.config/systemd/user/asterismd.service`; on macOS `launchctl bootout gui/$(id -u)/dev.asterism.asterismd` and delete `~/Library/LaunchAgents/dev.asterism.asterismd.plist`.
2. Delete `~/.asterism` (or `~/.asterism-machine`).

## Status

| Status | Meaning |
| --- | --- |
| Connecting | Asterism is connecting or installing. |
| Connected | The server is running. The platform is shown, plus "update available" when a newer build exists; click **Update now** to install it. |
| Hibernated | The VM of a provider machine is asleep. Wake it from **Settings → Servers** or a task's terminal. |
| Offline, retrying | The connection dropped or the host is unreachable. Asterism retries automatically with a backoff of up to 30 s. |
| Needs attention | Retrying cannot help: authentication or host key failure, an unsupported platform, a machine that does not run Asterism, another Asterism server that already runs in the machine's `~/.asterism` (for example the desktop app on a second Mac), or an install error. Fix the cause, then click **Retry**. A server more than one release behind shows "incompatible version"; click **Update now**. |

A machine's page in **Settings → Machines** also shows its provider, its service (systemd or launchd) and its server id.

For a host key failure, connect once with `ssh <destination>` in a terminal to accept or fix the key in `known_hosts`.
