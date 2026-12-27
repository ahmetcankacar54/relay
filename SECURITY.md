# Security policy

## Reporting a vulnerability

Report vulnerabilities privately through GitHub: open the repository's
**Security** tab and choose **Report a vulnerability**. Do not open a public
issue, pull request or discussion for a security problem.

Include the Relay version, the operating system, what an attacker can do, and the
steps to reproduce it. You will get an answer in the private advisory; a fix is
released before the advisory is published.

## Supported versions

Only the latest release gets security fixes. Relay updates itself; update before
reporting, and check that the problem is still there.

## What Relay stores and where

- **App data:** `~/Library/Application Support/Relay` on macOS, `~/.config/Relay`
  on Linux (`$XDG_CONFIG_HOME/Relay` when set), `%APPDATA%\Relay` on Windows. It
  holds the account list, settings, encrypted backups taken before Claude's files
  are changed, and the switch journal.
- **Saved Claude Desktop sign-ins:** sealed files in the app data's
  `desktop-vault` folder. On macOS they are encrypted with a random key kept in
  the login Keychain as the item "Relay Vault Key", which the `relay` CLI reads
  too. On Linux they are sealed through the Secret Service or KWallet, on Windows
  through DPAPI.
- **Usage credentials:** each account has an isolated Claude Code CLI profile.
  Relay reads its credential with `/usr/bin/security` on macOS and from the
  profile's `.credentials.json` on Linux. Credentials never reach the UI.
- **Provider gateway key:** kept in Relay's settings and, while a tool is bound to
  the gateway, written into that tool's own configuration
  (`~/.claude/settings.json`, `~/.codex/config.toml`, `~/.omp/agent/models.yml`)
  with file mode `0600`. The gateway listens on `127.0.0.1` unless you choose a
  Tailscale address.
- Code history transcripts in `~/.claude` are shared by all accounts and are
  never copied or rewritten.
- **Token counts:** to count tokens Relay reads what the agents write on this
  computer: Claude Code's transcripts, Codex's session logs (`~/.codex/sessions`
  and `archived_sessions`) and Antigravity's conversations
  (`~/.gemini/antigravity*/conversations`). It keeps numbers, dates, model names,
  account ids and hashes of file names and answer ids, never a word of a
  conversation, changes nothing in those folders and sends nothing anywhere.
- **Phone access (Settings → Phone access):** off until you turn it on. Relay's
  data folder holds, under `remote/` with mode `0600`, the paired devices (a hash
  of each device's secret, never the secret, and whether it may use Full
  access) and the current pairing code's hash; `relay remote pair`, `devices`
  and `revoke` change the same files. The sessions a phone reaches are the
  Sessions page's own, in the app's sessions store. While it is on, the app
  listens on `127.0.0.1` only. A phone reaches it through Tailscale's own
  `tailscale serve`, which ends HTTPS on this Mac's tailnet name and forwards to
  that port; Relay answers that one name and the loopback names, nothing else.
  It uses its own device secrets, not the gateway key.
- **The old phone server:** `relay remote start` and `install` are gone. At its
  first start after the update the app stops the login item `relay remote
  install` made (`launchctl bootout`), checks that it is gone, removes its file,
  and brings the old server's sessions into the Sessions page once, closed to
  phones. Their file is kept as `remote/sessions.json.imported`.

## Threat model

Relay protects your accounts from other users of the machine and from the
network. It does not protect them from programs running as your own user:

- The vault key's Keychain item trusts `/usr/bin/security`, so neither Relay nor
  the CLI is prompted after an update. Any process running as you can read it
  the same way and open the saved sign-ins.
- The gateway key is readable by anything that can read your home folder's
  tool configurations; the `0600` mode keeps out other users only.
- The usage credentials in each CLI profile are as exposed as Claude Code's own.
- A paired phone sees only the projects you opened to phones, and in them only
  the sessions open to phones (a Claude session also needs its account open to
  phones); the engine checks this on every call, stream and file, not the page.
  In an open project a phone can start coding agents that change files and run
  commands. An open project is not a fence: what an agent can reach on this
  Mac is set by its access mode, not by the folder. A folder that is, holds or
  lies inside Relay's data folder cannot be opened to phones, and a turn is
  refused when a project's folder no longer leads where it led when it was
  added.
- Every device, also one paired with the old `relay remote` server, starts
  without Full access; you turn it on per device in Settings. Full access runs
  the agent without asking: it can then change any file and run any command as
  you. Treat a pairing code as a password. Removing a device ends its open
  pages at once and refuses its next request.
- The phone page is served by the app's sessions engine under a strict content
  security policy: scripts, styles, fonts and images from itself only, no
  framing, no forms. It is served over HTTPS on the tailnet name; plain HTTP is
  answered on this Mac's loopback only, for development. Relay does not answer
  the tailnet name while Tailscale Funnel is on for it, since Funnel would put
  it on the internet.
- The device cookie is `HttpOnly`, `SameSite=Strict`, `Secure` over HTTPS, and
  has no `Domain`. Accepted risk: cookies are not port-specific, so another
  service you publish with `tailscale serve` on another port of the same
  machine name receives the device cookie (and for a device paired on
  loopback, so does any other server on `127.0.0.1`). Do not publish services
  you do not trust on the same machine name.
- The text of a session open to phones leaves this computer for the paired
  device. An ntfy topic or a webhook is not a paired device: removing a device
  does not stop its posts. A session event sent there says only what kind it
  is, unless you included the session's title for that project, and never for
  a session kept from phones.
- A turn's permission question and its answer are files in Relay's data
  folder. An agent kept to its folder by its CLI's sandbox cannot write there;
  a program running as you outside such a sandbox could answer a question
  itself.

Reports that need code already running as the same user, physical access to an
unlocked session, or a compromised operating system are outside this model.
Builds are signed with a local self-signed certificate and are not notarized.
