# Integrations and custom agents

Integrations connect Asterism to tools you already use. They are built in; there is nothing to install. Manage them in **Settings → Integrations**, which shows one card per integration with its settings and a **needs setup** badge while a required setting is missing. A missing tool, such as the `observatory` CLI, does not show this badge; see **Needs** below.

For agents that Asterism does not ship, see [Custom agents](#custom-agents).

## Bundled integrations

| Integration | Provides | Needs | Settings |
|---|---|---|---|
| **claude** | Agent **Claude Code**, with status hooks so Asterism knows when it is working or waiting | The `claude` CLI | **Trust task worktrees**, **Name sessions after the task** |
| **github** | Forge **GitHub** (github.com, with pull requests) and task source **GitHub Issues** | The `gh` CLI, logged in with `gh auth login` | none |
| **linear** | Task source **Linear** | A Linear API key | **API key** (required) |
| **observatory** | Machine provider **Observatory**, see [VMs from a provider](machines.md#vms-from-a-provider) | The `observatory` CLI on the daemon's `PATH`, logged in, with your SSH key registered and WireGuard up so that `ssh dev@<vm>.internal` works | **Default image**, **Default CPUs**, **Default RAM (GB)**, **Default disk (GB)** |

- **Trust task worktrees** skips Claude's folder trust prompt in new task worktrees. The repository's Claude
  settings, hooks and MCP servers then load without asking. Off by default.
- **Name sessions after the task** starts Claude with the task title as session name (prefixed with the issue
  key if the title lacks it), shown in `/resume` and the terminal title. On by default.
- **API key** is a personal API key from Linear → Settings → Security & access. Until it is set, the Linear
  integration shows **needs setup**.
- **Default image**, **Default CPUs**, **Default RAM (GB)** and **Default disk (GB)** prefill the **+ New VM…**
  dialog. An empty image uses your Observatory default image.

The Claude Code agent also has the agent settings described in [Settings](settings.md#agent-settings).

Settings are saved in `config.toml` under `[integrations.<name>]`; secrets such as the Linear API key go to
`secrets.toml`. A `[plugins.<name>]` section left over from an older version is still read and is rewritten as
`[integrations.<name>]` the next time settings are saved.

## Custom agents

A custom agent runs any command-line coding agent in a session. Define one in **Settings → Sessions** with **Add agent**:

- **From preset** fills in a ready-made definition. **OpenCode** is the one preset today.
- **Blank** starts empty.

An existing agent has **Edit definition** and **Delete**. Custom agents appear next to the built-in ones wherever you pick an agent, and have **Parameters**, **Environment** and, with a `resume` template, **Hibernation** settings. They have no MCP or hooks settings.

A [machine](machines.md) runs its own server, so it has its own custom agents. For a provider VM that is not a machine yet or is hibernated, only the built-in agents are offered.

### Definition

Custom agents are stored in `config.toml` as `[custom_agents.<id>]`, so you can also edit them by hand. The OpenCode preset is:

```toml
[custom_agents.opencode]
display_name = "OpenCode"
binary = "opencode"
start = ["{binary}", "{args...}"]
prompt = ["--prompt", "{prompt}"]
reserved_args = ["--prompt", "--prompt="]
```

| Field | Meaning |
|---|---|
| id (table name) | Lowercase `a-z`, digits and `-`, not starting with `-`. It must not clash with a built-in agent or session kind. |
| `display_name` | Name shown in the app. Defaults to the id. |
| `binary` | The executable to launch. Required. |
| `start` | Command template, one token per entry. Required. |
| `prompt` | Tokens added after `start` when the session starts with a prompt. |
| `resume` | Command template that resumes a session. Leave empty if the agent cannot resume. |
| `waiting_patterns` | Output matching one of these marks the session as waiting for input. |
| `background_marker` | A string in the command line of background processes that should keep the session `working`. |
| `reserved_args` | Arguments users cannot set in **Parameters**, because the templates already pass them. |

Templates can use these placeholders as whole tokens:

| Placeholder | Replaced by |
|---|---|
| `{binary}` | The `binary` value |
| `{args...}` | The agent's **Parameters**, one token each |
| `{prompt}` | The prompt text |
| `{agent_ref}` | The agent's own session id, for `resume` |

Asterism rejects a definition with an empty `binary` or `start`, an unknown placeholder, or a `resume` template without `{agent_ref}`.

`{agent_ref}` is the id the agent reports by running `asterism hook <event> --agent-ref <id>` inside the session, for example from its own hooks: `asterism hook prompt-submit --agent-ref "$SESSION_ID"`. Without that report, its sessions are neither hibernated nor resumed.

Hibernation (see [Settings](settings.md#agent-settings)) is only offered for an agent that has a `resume` template. A custom agent has no status hooks, so its status comes from output and `waiting_patterns`; see [Sessions](sessions.md).

## CLI

```
asterism integration list [--json]
asterism integration config <NAME> [KEY] [VALUE] [--clear]
```

`list` shows every integration and whether it needs setup. `config` with only a name shows its settings; with a key it shows that setting; with a key and a value it sets it. Secret values are read from the terminal instead of the command line. `--clear` removes a value.

`asterism claude-hook <event>` is called by Claude Code's hooks to report status. It is not meant to be run by hand.
