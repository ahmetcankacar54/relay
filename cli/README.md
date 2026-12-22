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
| `limits` | The 5-hour and weekly use of every Claude and Codex account saved in Relay, and the remaining quota of the account signed in to the Antigravity CLI (`agy usage`). Each account is read at most once a minute; a call sooner gets the last reading. |
| `delegate` | Hands one task to Codex (`codex exec`) or Antigravity (`agy -p`) and returns the answer, the session id for a follow-up, and the files it produced. A delegate that was stopped or failed still returns its session id when it is known. |
| `delegate_result` | The outcome of a `delegate` call started in the background. |

A delegate is the vendor's own CLI, unmodified, on the sign-in it already has. Relay passes the task
text on as it is, reads no credential for it and sends no model request itself, and the call does
not go through the gateway: the variables `relay proxy env` exports (`ANTHROPIC_BASE_URL`,
`OPENAI_BASE_URL` and the rest) are not passed on to it. The delegate runs in its CLI's sandbox
(`codex -s workspace-write`, `agy --sandbox`), or read-only when asked. A delegate cannot ask you
for a permission: when it is refused one, the result says `ok: false` and lists what was refused.
Images, audio, video and PDFs the delegate leaves in its own folder are copied into `out_dir` as new
files: a name that is taken gets a number (`kite (2).png`), and nothing already there is replaced.
When the agent that called the server cancels a `delegate` call, that delegate is stopped. When the
agent goes away, or stops the server with a signal, every delegate still running is stopped.

## Sessions from your phone

Phone access is part of the Relay app: turn it on in **Settings → Phone access**. Your own paired
phones then open the same Sessions page the app shows, inside your tailnet only. It is off until
you turn it on, and stays as you left it across updates.

- **Where it listens:** on `127.0.0.1` only, on port 8318 unless you choose another in Settings.
  A phone reaches it through [Tailscale](https://tailscale.com)'s own `tailscale serve`, which ends
  HTTPS on this Mac's tailnet name (`<machine>.<tailnet>.ts.net`) and forwards it to that loopback
  port. Settings shows the one command to run, ready to copy. Relay answers that one name and this
  Mac's loopback names, nothing else; it is never on another address. Funnel would put the name on
  the internet: while Funnel is on for it, Relay does not answer it.
- **Pairing:** **Pair a device** in Settings makes a one-time code that pairs one device within five
  minutes, shown as an address with the code in it and as a QR code. `relay remote pair` makes one
  from the terminal and prints the same address Settings gives, `https://<machine>.<tailnet>.ts.net`,
  while the app answers phones on that name. Otherwise it prints the address on this Mac
  (`http://127.0.0.1:<port>`) and says that it opens on this Mac only; `--host` and `--port` name
  another address.
- **What a phone sees:** only the projects you open to phones, and in them only the sessions that
  are open to phones: a Claude session also needs its account open to phones (Settings → Phone
  access → Claude accounts). Projects and accounts start closed. Sessions brought in from elsewhere
  start closed to phones even in an open project.
- **What a phone can do there:** read the sessions, start one, send messages, answer the agent's
  approvals and questions, stop a turn, attach images. Opening a project to phones lets a phone
  start agents in it; what an agent can then reach on this Mac is set by its access mode, not by
  the folder. A phone cannot add or remove projects, bring in sessions, change settings or renew a
  sign-in ("Renew on your Mac").
- **Full access:** off for every device until you turn on **May use Full access** for that device in
  Settings. Full access runs the agent without asking: it may change any file and run any command
  as you.
- **Removing a device:** **Remove** in Settings, or `relay remote revoke <id>` (`relay remote
  devices` lists the ids). The device's open pages stop at once and its next request is refused.
- **On the home screen:** the page can be added to a phone's home screen and opens like an app.
- **Notifications:** Relay's notification settings (**Phone and webhook**) can also send a session's
  events (an approval, a question, a failed or finished turn) to an [ntfy](https://ntfy.sh) topic
  or a webhook, each off until you turn it on. They say only what kind of event it is, unless you
  include the session's title for a project, and never for a session kept from phones. A topic or
  a webhook is not a paired device: removing a device does not stop them.

`relay remote start`, `install` and `uninstall` (the CLI's own phone server before phone access
moved into the app) are gone: they print where phone access is now; `uninstall` still removes
that server's login item first when it is there. At its first start after the
update the app stops that server's login item and removes it, and brings the sessions of its old
page into the Sessions page once, closed to phones; the old `remote/sessions.json` is kept in
Relay's data folder as `remote/sessions.json.imported`.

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
| `relay remote pair [--host <address>] [--port <n>]` / `devices` / `revoke <id>` | Pair a phone for phone access (Relay's Settings), list paired devices, remove one. |
| `relay statusline [--color]` | The line Claude Code shows under its prompt (reads Claude Code's JSON on stdin). |
| `relay statusline install` / `uninstall` | Add Relay to Claude Code's status line, or take it out. |
| `relay reset-vault [--yes]` | Start the vault over when its Keychain key is lost. |

Accounts can be named by any case. `İ`, `I` and `ı` count as the same letter. A unique prefix of
the name or of the account id also works. A whole account id always names that account.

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
