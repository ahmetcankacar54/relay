# Relay CLI

[Türkçe](README.tr.md)

Relay switches the official Claude desktop app between saved accounts from the terminal. It does
the same switch as the Relay menu-bar app:
1. it quits Claude Desktop;
2. it swaps Claude's sign-in files;
3. it carries Code tab history between accounts;
4. it reopens Claude.

It can also show how much of each account's limits is used, put the account and its limits in
Claude Code's status line, and run Claude Code as a given account.

Relay is unofficial and is not affiliated with or endorsed by Anthropic. It changes Claude
Desktop's local files, so a Claude Desktop update can break it.

> **Warning:** some commands quit Claude Desktop:
> - `relay switch`
> - `relay add`
> - `relay recover`
> - `relay history sync`
>
> Quitting Claude stops every Code session running inside it, including this terminal when it runs
> inside Claude Desktop. Relay asks first. In scripts, add `--yes`.

## Requirements

- macOS, Linux or Windows. Saving and switching Claude Desktop accounts (`add`, `switch`,
  `recover`, `history sync`, `reset-vault`) works on macOS only: the CLI opens the vault through
  the macOS Keychain. Elsewhere those commands say so, and Relay.app switches accounts; every other
  command works.
- Nothing to run `relay` itself: it is a single native binary. The npm install below needs
  Node.js 18 or newer, only for its small launcher; the release archives need no Node at all.
- Claude Desktop (`/Applications/Claude.app` or `~/Applications/Claude.app`), for switching
- For limits and `relay run`: the Claude Code CLI, version 2.1.296 or newer

## Install

```bash
npm i -g @ahmetcankacar/relay
```

npm installs a small launcher and, as an optional dependency, the binary for your platform
(macOS arm64 or x64, Linux x64 or arm64, Windows x64). Without npm, download
`relay-<version>-<target>.tar.gz` (`.zip` on Windows) from the GitHub release `cli-v<version>`,
unpack it and put `relay` on your PATH.

Relay.app 1.0 and later carries the same binary at `Relay.app/Contents/Resources/bin/relay`, and
the Homebrew cask (`brew install --cask ahmetcankacar54/tap/relay`) puts it on your PATH as
`relay`, so with the app installed through Homebrew there is nothing else to install.

## First account

Open Claude Desktop, sign in, and open the Code tab once. Then save that account:

```bash
relay add Personal
```

Claude quits for a moment and reopens. If the account has several Code workspaces, Relay asks
which one to save, or takes `--org <id>`. For a work account, add `--work`. To share its Code
history with your other work accounts of the same company, add `--group <name>`.

## More accounts

```bash
relay add Work --new --work --group Acme
```

Relay reopens Claude on its sign-in screen and waits:
1. Sign in with the other account.
2. Open the Code tab once.
3. Relay saves the account.

Ctrl+C stops waiting but leaves the sign-in pending. Then:
- `relay add --resume` finishes it;
- `relay add --cancel` puts the previous account back.

## Switching

```bash
relay switch Work
```

Code history is carried as the history mode says:
- `same-group` (the default) shares within each group, and personal accounts with each other;
- `all` shares between every account;
- `selected` shares between the accounts you pick;
- `off` shares nothing.

Unsent drafts in Claude are not carried by the CLI. Claude may clear them when it reopens.

## Limits

Each account needs its own Claude Code login once:

```bash
relay connect Work      # opens the Claude Code sign-in in your browser
relay usage             # how much of the 5-hour and weekly limits is used
```

Percentages are the share used, as on Claude's own usage page: `94% used · resets in 2 h 10 min`.
A Team seat that reports no weekly limit shows "no limit reported".

## Running Claude Code as an account

```bash
relay run Work -- --resume
```

This starts `claude` with the account's own profile (`CLAUDE_CONFIG_DIR`) in the current folder.
Claude Desktop is not touched. Everything after `--` goes to `claude`.

## Token usage

```bash
relay tokens --days 30
```

This shows daily token usage per account. Relay.app records it while the app is open; the CLI only
reads it. Values marked `≈` were estimated from limit samples.

## Claude Code status line

```bash
relay statusline install
```

Claude Code then shows a line like this under its prompt:

```text
Work · 5 h 42% · week 18% · renews 14:30
```

- **The account** is the one this Claude Code session runs on: the account the gateway used for the
  session (shown with "via gateway"), the account of `relay run`, or the one the terminal's
  `claude` is signed in to.
- **The percentages** come from Claude Code itself when it reports them, else from Relay.app's last
  read. The time is when the 5-hour period renews.
- **Relay.app writes the data** (`statusline.json` in its data folder) on every limit read; the
  command reads that file and Claude Code's own files only, never the network or the Keychain, and
  answers in a few milliseconds. When the file is more than 15 minutes old, the line says
  how old. The labels are in Relay.app's language.
- `--color` colors the percentages by how full they are.

`relay statusline install` sets `statusLine` in `~/.claude/settings.json` and leaves every other
setting alone. It writes the absolute path of the `relay` binary itself (not npm's launcher, so
Node never starts), because Claude Code runs the command in a shell that may not have npm's folder
on its PATH. A status line you already had is saved, and `relay statusline uninstall` puts it
back. Relay.app has the same switch: Settings → Advanced → Relay in Claude Code's status line. It
writes the path of the `relay` it finds, and while none is installed it stays off and offers the
install command.

## Tools for coding agents (MCP)

`relay mcp` is a Model Context Protocol server on stdin and stdout. Add it to Claude Code with:

```bash
claude mcp add relay -- relay mcp
```

It gives the agent three tools:

| Tool | What it does |
| --- | --- |
| `limits` | The 5-hour and weekly use of every Claude and Codex account saved in Relay, and the remaining quota of the account signed in to the Antigravity CLI (`agy usage`). |
| `delegate` | Hands one task to Codex (`codex exec`) or Antigravity (`agy -p`) and returns the answer, the session id for a follow-up, and the files it produced. |
| `delegate_result` | The outcome of a `delegate` call started in the background. |

A delegate is the vendor's own CLI, unmodified, on the sign-in it already has. Relay passes the task
text on as it is, reads no credential for it and sends no model request itself, and the call does
not go through the gateway. The delegate runs in its CLI's sandbox (`codex -s workspace-write`,
`agy --sandbox`), or read-only when asked. A headless run cannot ask for a permission: when the
delegate is refused one, the result says `ok: false` and lists what was refused. When the agent
that called the server goes away, delegates still running are stopped.

## Sessions from your phone

`relay remote start` serves a small page from which your own paired devices start agent sessions on
this computer, send messages to them and read the answers and every account's limits.

```bash
relay remote start --host 100.x.y.z --accounts "Personal" --root ~/code
```

- **Where it listens:** `127.0.0.1` by default, or this computer's Tailscale address with `--host`.
  No other address is accepted. With Tailscale on the computer and the phone, the phone reaches the
  page over your tailnet.
- **Pairing:** the command prints a link that pairs one device within five minutes. Open it on the
  device. `relay remote pair` prints a new link while the server runs; `relay remote devices` lists
  paired devices and `relay remote revoke <id>` removes one at once.
- **What a session is:** each message is one turn of the vendor's own CLI (`claude -p`,
  `codex exec`, `agy -p`), continued by that CLI's session id. Relay reads no credential for it and
  nothing goes through the gateway. A session keeps working across account switches: Codex and
  Antigravity use the sign-in their CLI has, and Claude Code runs as the account you picked, on that
  account's own profile, as `relay run` does.
- **Which Claude accounts:** only the ones named in `--accounts`. Without it, no Claude Code session
  can be started remotely. Leave out an account whose organisation has not allowed remote use.
- **Which folders:** the folder given with `--root` (default: the current one) and the folders
  directly inside it.
- **While a turn runs** the page shows what the agent is doing: the commands and files it touches and
  its words as they come.
- **Access:** each session, and each later message, says how freely the agent may act. These are
  the CLIs' own modes:

  | Access | Claude Code | Codex | Antigravity |
  | --- | --- | --- | --- |
  | Read only | `plan` | `read-only` sandbox | `plan` mode |
  | Ask first | `manual` | `untrusted` approvals | default mode |
  | Can edit (default) | `acceptEdits` | `on-request` approvals | `accept-edits` mode |
  | Auto | `auto` | Codex's auto review answers its questions | `auto` mode |
  | Full access | `bypassPermissions` | `danger-full-access`, never asks | `--dangerously-skip-permissions` |
  | Don't ask | `dontAsk` | — | — |

  Except on full access, turns run in each CLI's sandbox. What an agent would ask at a terminal
  it asks on the device instead: the page shows the tool and the command, and you allow or deny
  that one step. An unanswered question is a no after ten minutes. For this a turn that may change
  files runs over the agent's own protocol: Claude Code with a permission tool, Codex through
  `codex app-server`, Antigravity through `agy acp`. A read-only session asks nothing and changes
  nothing. Full access asks nothing either: the agent may change any file and run any command as
  you. The page asks before a session is given it and never keeps it as the choice for the next.
- **Signing in again:** Claude Code's sign-in for an account ends after a while, and a turn then
  fails. The page offers to sign in again, under the failed turn, in the account list and on the
  limits screen. The computer runs `relay connect` for the account, which starts Claude Code's own
  sign-in; its page opens on the device instead of on the computer, and the code that page shows
  is pasted back. `relay connect` then checks that the sign-in is the account's own, as it does at
  a terminal. A sign-in left waiting ends after ten minutes.
- **This computer's own sessions:** the Claude Code sessions of the allowed accounts, and the Codex
  and Antigravity CLI conversations, that work in the open folders are listed too. You can read the
  last messages of one and continue it from the device. A session still open in a terminal is not
  locked: continue it from one place at a time. Codex's and Antigravity's lists are read by starting
  their CLI, so they are read again at most every five minutes.
- **The page:** the open folders are projects in a list, each with its sessions and their state
  (working, needs approval, failed). On a wide screen the list stays beside the open session; on a
  phone it is its own screen. A new session is the message box with its choices on it: agent and
  model, how hard the model thinks, whether files may change, and the folder. A later message may
  change the model, the effort and the access. An answer keeps the steps the agent took, folded
  away. With a keyboard, Enter sends and Shift+Enter starts a new line. Remove takes a session off
  Relay's list; the agent's own conversation stays on the computer.
- **Models:** the lists are the CLIs' own: Codex's from `codex app-server`, Antigravity's from
  `agy models`, and for Claude Code the newest model of each kind by its short name plus the
  models Claude Code was told of for the open accounts, read from their profiles. The effort goes to Claude Code as `--effort` and to
  Codex as its reasoning effort; Antigravity names it in the model.
- **Language:** the page is in the phone's language, one of the 15 Relay is translated into.
- **Changes:** a session's page shows what git says changed in its folder: the status and the diff
  against the last commit. Only a folder that is itself a repository is read, and a repository
  whose own settings name filters is not read at all, because git would run them.
- **What a question shows:** the whole action, with hidden and direction-changing characters written
  out. An action too long to show whole (8000 characters) is refused without asking.
- **Not Relay's own folder:** `--root` may not be, hold or lie inside Relay's data folder.
- **On the home screen:** the page can be added to a phone's home screen and opens like an app. An
  iPhone keeps a home-screen app's sign-in apart from Safari's, so pair once more from inside it:
  run `relay remote pair` and type the code after the `#` of the link.
- **Starting by itself:** on macOS, `relay remote install` with the same options as `start` makes the
  server start when you log in and start again if it stops; `relay remote uninstall` ends that. Its
  output goes to `remote/server.log` in Relay's data folder.
- **Images:** a message may carry up to four images, picked, pasted or dropped on the message
  box. They are kept in Relay's data folder under `remote/uploads` until the turn is
  over. Codex and Antigravity are handed an image as an image, beside your words, which stay as you
  wrote them. Claude Code has no such way in: your message ends with where the images are.
- **A notification when a turn ends:** `--notify https://ntfy.sh/<your-topic>` posts one line to an
  [ntfy](https://ntfy.sh) topic when a turn finishes by itself or stops with a problem. It says
  which agent, never anything from the conversation. The address must be `https://`.
- **Limits:** at most four turns run at once, and the limits screen reads the accounts again at most
  once a minute.
- **Tailnet names:** a device that pairs through the computer's `…ts.net` name is answered on that
  name and on the address itself, not on another name that points here.

Starting it asks for confirmation (`--yes` in a script): a paired device can make agents change
files and run commands in the folders you opened.

## Commands

| Command | What it does |
|---|---|
| `relay status [--json]` | Claude Desktop, the active account, pending work, Relay.app and the lock. |
| `relay list [--json]` (`ls`) | Saved accounts; `*` marks the active one. |
| `relay add <name> [--work [--group <g>]] [--org <id>] [--new] [--yes]` | Save the signed-in account, or sign a new one in. |
| `relay add --resume` / `--cancel` | Finish or cancel a pending sign-in. |
| `relay switch <name> [--yes]` | Quit Claude Desktop and reopen it signed in as `<name>`. |
| `relay remove <name> [--yes]` | Forget an account. Claude Desktop's own data is not touched. |
| `relay rename <name> <new-name>` | Rename an account. |
| `relay recover [--yes]` | Restore an interrupted switch from its backup. |
| `relay history [<name>] [--json]` | What Code history an account gets, and from whom. |
| `relay history mode <all\|same-group\|selected\|off> [--accounts a,b]` | Set how Code history is shared. |
| `relay history sync [<name>] [--yes]` | Bring Code history into the active account now. |
| `relay connect <name>` | Sign the account's Claude Code profile in, for limits and `run`. |
| `relay usage [<name>] [--json]` | How much of each limit is used. |
| `relay run <name> [-- <claude args>]` | Run Claude Code as `<name>`. |
| `relay tokens [--days 7\|30\|90] [--account <name>] [--json]` | Daily token usage recorded by Relay.app. |
| `relay doctor [--json]` | Check the setup. |
| `relay mcp` | Tools for coding agents over MCP: limits, delegate. |
| `relay remote start [--host <address>] [--port <n>] [--accounts <a,b>] [--root <folder>] [--notify <ntfy-url>]` | Serve agent sessions to your own paired devices. |
| `relay remote pair` / `devices` / `revoke <id>` | Print a new pairing link, list paired devices, remove one. |
| `relay remote install [options of start]` / `uninstall` | Start the server at login (macOS), or stop doing so. |
| `relay statusline [--color]` | The line Claude Code shows under its prompt (reads Claude Code's JSON on stdin). |
| `relay statusline install` / `uninstall` | Add Relay to Claude Code's status line, or take it out. |
| `relay reset-vault [--yes]` | Start the vault over when its Keychain key is lost. |

Accounts can be named by any case. `İ`, `I` and `ı` count as the same letter. A unique prefix of
the name or of the account id also works.

These options work with every command:
- `--yes` (`-y`)
- `--lang <code>`: `en`, `tr`, `de`, `fr`, `es`, `pt-BR`, `it`, `ja`, `ko`, `zh-Hans`, `zh-Hant`, `ru`, `uk`, `pl`, `nl`. Without it, Relay follows `RELAY_LANG`, then the system locale (`LC_ALL`, `LC_MESSAGES`, `LANG`), else English.
- `--no-color`
- `--version`
- `--help`

## Exit codes

| Code | Meaning |
|---|---|
| 0 | Done, or nothing to do |
| 1 | The operation failed |
| 2 | Wrong usage, or an unknown or ambiguous account name |
| 3 | Busy or blocked: another Relay is switching, a sign-in is pending, or a switch must be recovered |
| 4 | Confirmation needed: no terminal and no `--yes` |
| 5 | Environment: a switching command off macOS, an old Relay.app, the Keychain item unreadable, a sandbox, or no Automation permission |

## Living with Relay.app

The CLI and Relay.app share one data folder and one account list:
- macOS: `~/Library/Application Support/Relay`
- Linux: `$XDG_CONFIG_HOME/Relay`, else `~/.config/Relay`
- Windows: `%APPDATA%\Relay`

`RELAY_HOME` points the CLI at another folder.

- Relay.app must be 0.12 or newer. Open it once after updating, so it moves its vault to the format
  the CLI reads.
- Next to an older Relay.app, the CLI only reads.
- Both take the same lock, so they never quit Claude at the same time. When one is busy, the other
  says so and exits 3.

## Running from inside Claude Desktop

You can run `relay switch` in a terminal inside a Claude Desktop Code session, or ask Claude to run
it. Relay notices this and asks first, because the session will end too. It then hands the switch
to a separate process that survives Claude's quit. After Claude reopens, `relay status` shows how
it went.

In a sandboxed session Relay cannot do this, and asks you to use a normal terminal.

## The Claude browser extension

`relay switch` does not change the sign-in of the Claude browser extension, and never quits your
browser. Relay.app does: it saves the extension's sign-in in the vault and puts the new account's in
place, closing a running browser for a moment. When the extension is installed, `relay switch` says
so; in Relay.app use Switching → Claude browser extension → Sync now.

## The Automation permission

The first time a terminal app quits Claude, macOS asks whether that app may control Claude. If you
refused, allow it here: System Settings → Privacy & Security → Automation → your terminal app →
Claude.

Over SSH there is no desktop session, so Relay cannot quit or open Claude from there.

## Security

**Saved Claude Desktop sign-ins and switch backups** are kept in
`~/Library/Application Support/Relay/desktop-vault`.
- They are encrypted with AES-256-GCM.
- The key is in your login Keychain, as the item "Relay Vault Key".
- Relay reads the key through `/usr/bin/security`. That is how the Claude Code CLI protects its own
  login: other macOS users and a stolen, powered-off disk cannot read it, but any program running
  as you can.

**Folders and files** are private to you (0700 and 0600), and symbolic links are refused.

**What is never printed or logged:** tokens, cookies, auth-key values and Keychain output. That
holds in `--json` too.

**Network:** Relay contacts only `api.anthropic.com`, to read limits. It sends no telemetry and
does no update check.

## If the Keychain key is lost

If the "Relay Vault Key" item disappears from your Keychain, the saved sign-ins can no longer be
opened. That can happen after macOS makes a new login keychain, for example. Relay then refuses to
switch and says so.

`relay reset-vault` starts over. Quit Relay.app first (⌥⌘Q), since a running app keeps the old key
in memory. Then it:
1. sets the old files aside in `desktop-vault/lost-key-…`; nothing is deleted;
2. makes a new key;
3. clears each account's Claude Desktop link.

Then save each account again with `relay add <name>` while it is signed in to Claude Desktop.

## Uninstall

```bash
npm rm -g @ahmetcankacar/relay
```

If Relay.app is not installed either, you can also remove the data. This deletes every saved
sign-in:

```bash
security delete-generic-password -s "Relay Vault Key"
```

```bash
rm -rf ~/Library/Application\ Support/Relay
```

## License

MIT
