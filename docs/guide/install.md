# Install

## Requirements

- A Mac. Releases are built for Apple silicon (`aarch64`) and Intel (`x86_64`).
- `git`, which Asterism uses for every worktree and branch operation.
- The tools behind the agents and integrations you want to use, for example:
    - the [Claude Code](https://docs.anthropic.com/en/docs/claude-code) CLI (`claude`) for Claude Code sessions,
    - the [GitHub CLI](https://cli.github.com) (`gh`), logged in with `gh auth login`, for cloning, creating
      repositories, pull request status and GitHub Issues.

Asterism reads `PATH` from your login shell when it starts its daemon, so tools installed through Homebrew or
similar are found even though the app is launched from Finder.

## Download

1. Open the [releases page](https://github.com/asterism-dev/asterism/releases).
2. Download the `.dmg` of the latest release for your Mac's architecture.
3. Open the disk image and drag **asterism** into your Applications folder.

!!! note "First launch"
    Release builds are ad-hoc signed, not notarized. If macOS refuses to open the app the first time, allow
    it under **System Settings → Privacy & Security**.

## First launch

When the app starts it connects to the Asterism daemon (`asterismd`) and starts it if it is not running yet.
The computer's name appears at the top of the sidebar; while the daemon starts it shows *starting…*.

From there, add a project with the **+** button next to the computer name — see
[Projects and tasks](projects-and-tasks.md).

### The daemon

The daemon owns your projects, tasks and sessions, so agents can keep working in the background after the app
is gone. Closing the window counts as quitting. When you quit (++cmd+q++ or closing the window) while sessions are
still running, Asterism asks:

- **Keep running** — quit the app but leave the daemon and its sessions running. Reopen the app to pick them up
  again.
- **Stop daemon** — end all sessions and stop the daemon.
- **Cancel** — stay in the app.

With no running sessions, quitting stops the daemon without asking.

To restart the daemon manually, right-click the computer name at the top of the sidebar and choose
**Restart daemon**. On restart, agent sessions that support resuming (such as Claude Code) are resumed;
other sessions end.

## Updates

Asterism checks for app updates on launch and every six hours. When an update is available:

- an **Update to *version*** button appears next to the version number at the bottom of the sidebar, and
- **Settings → About** shows the release notes.

Click the button to download and install the update; Asterism restarts when it is done. You can also check
manually with **Check for updates** in **Settings → About**.

After an app update, the daemon from the previous version may still be running. A banner then says
*Daemon update ready* — click **Restart daemon** to switch to the new one.

## The `asterism` command

The app bundles an `asterism` command-line tool that talks to the same daemon. Inside every Asterism session
it is already on `PATH`, so agents and shells in a task can use it directly:

```sh
asterism task list
asterism session list
asterism --help
```

Inside a session, commands that take a task ID default to the session's task, and `--project` defaults to
that task's project. Elsewhere, `--project` (a project name or ID) defaults to the git repository in the current
directory, which is registered as a project if it is not one yet. Add `--json` to any command for
machine-readable output.

## Server on Linux or macOS

To run Asterism on a computer without the desktop app, such as a Linux server or a spare Mac, install the
server on its own and use it from the desktop app or a browser. Don't install it on a Mac that runs the desktop
app: both use `~/.asterism`, and setup refuses while another Asterism server uses it. Releases are built for Linux (`x86_64`,
`aarch64`) and macOS (Apple silicon, Intel). Run, as the user that should own the server:

```sh
curl -fsSL https://github.com/asterism-dev/asterism/releases/latest/download/install.sh | sh
```

The script:

1. downloads `asterism-server-<platform>.tar.gz` of the latest release and checks it against the release's
   `SHA256SUMS`;
2. unpacks `asterismd`, `asterism` and the web app to `~/.asterism/bin/<build-key>/`, with `bin/current`
   pointing at it;
3. installs a systemd user service (`asterismd.service`, with lingering so it runs after you log out) or a
   launchd agent (`dev.asterism.asterismd`) and starts it;
4. turns on [remote access](remote-access.md) on `0.0.0.0:7420`, unless you have changed `[remote]` in
   `config.toml`;
5. adds a device and prints one pairing URL per network interface.

Arguments after `sh -s --` are passed on to `asterism server setup`:

```sh
curl -fsSL https://github.com/asterism-dev/asterism/releases/latest/download/install.sh | sh -s -- --name mybox
```

| Option | Effect |
|---|---|
| `--name <name>` | Names the paired device (default: `setup <hostname>`). |
| `--no-service` | Starts the daemon directly instead of installing a service. |

Set `ASTERISM_VERSION` (`… | ASTERISM_VERSION=0.9.0 sh`) to install that version instead of the latest. Running the script again is safe: it
keeps the database, `config.toml`, `secrets.toml` and paired devices, and prints a new pairing URL. When it
installs a newer release while the server runs, it says "restart pending"; run `asterism self-update` to switch
the running server to it.

If you have turned remote access off in `config.toml`, setup stops after installing the service and asks you to
enable `[remote]`; it adds no device until you do and run it again.

To install from a mirror, set `ASTERISM_RELEASE_URL` to a base URL laid out like GitHub's releases: it must serve
`<base>/latest/download/<file>` and `<base>/download/v<x.y.z>/<file>` for the script, and `<base>/latest`
redirecting to `<base>/tag/v<x.y.z>` for `self-update`.

Open a URL in a browser, or paste it into **Settings → Servers** of the desktop app; see
[Pair a standalone server](remote-access.md#pair-a-standalone-server). The server listens on every network
interface; firewall port 7420 to your devices or use it only on a private network such as a tailnet.

### Update the server

```sh
~/.asterism/bin/current/asterism self-update
```

It downloads and verifies the latest release, then restarts the server on it. If sessions are running it
lists the ones that resume and the ones that end and asks first; without a terminal it refuses unless you
pass `--yes`. `--version <x.y.z>` installs a specific version; without it, `self-update` refuses to go back to an
older latest release. It also switches a server still running an older install to `bin/current`. A server added
as a [machine](machines.md) is updated by its managing server instead, and `self-update` refuses a daemon that
does not run from `~/.asterism/bin`, such as the desktop app's.

## Uninstall and data

Everything Asterism stores lives in `~/.asterism` (or in `$ASTERISM_HOME` if you set it):

| Path | Contents |
|---|---|
| `state.db` | Projects, tasks and sessions |
| `config.toml` | Paths, agent and integration settings, custom agents |
| `secrets.toml` | Secret integration settings such as API keys |
| `worktrees/` | Task worktrees (default location) |
| `repos/` | Cloned and newly created repositories (default location) |
| `integrations/` | Data kept by integrations |
| `asterismd.log` | Daemon log |

To uninstall:

1. Quit Asterism and choose **Stop daemon**, so no sessions keep running.
2. Move the app from Applications to the Trash.
3. Delete `~/.asterism` if you no longer need its data.

!!! warning
    `~/.asterism/worktrees` and `~/.asterism/repos` can contain uncommitted or unpushed work. Check them
    before deleting the folder.
