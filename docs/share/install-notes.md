Relay 1.0.0 — account switcher for the Claude app (Claude Desktop)
Unofficial personal tool; not an Anthropic product.

INSTALL
1) Relay-1.0.0-arm64.dmg is for Apple silicon Macs (M1 and later).
   Apple menu → About This Mac should say "Chip: Apple M…". Intel Macs are
   not supported by this build. Requires macOS 14 or later.
2) Open the DMG and drag Relay into the Applications folder. Do not run it
   from inside the DMG.
3) Open Relay. When macOS says "Apple could not verify…", click Done.
4) System Settings → Privacy & Security → "Relay was blocked" near the bottom
   → Open Anyway → enter your Mac password. This is needed once per version.
   If macOS asks again at every launch, Relay is being opened from the DMG or
   from Downloads: eject the DMG (⏏ in Finder), delete the DMG file, and open
   Relay only from Applications. Relay offers to move itself to Applications
   when it notices it runs from a DMG. If that does not help, run this in
   Terminal:
   xattr -dr com.apple.quarantine /Applications/Relay.app
   On macOS 13, stay on Relay 0.28.0: 1.0.0 does not open there, although
   0.28.0 offers it as an update. Turn off Settings → General → "Check for
   updates automatically" in it.
5) Relay lives in the menu bar as a panda icon; the panel opens from there.
   "Open Relay" in the panel opens the main window.
6) Relay speaks your system's language (15 languages; English when yours is
   not among them). To change it: Settings → General → Interface language.

START WITH OVERVIEW
The "Set up Relay" list on the Overview page shows what is missing:
• Claude app: must be installed.
• Code tab opened: "Open Code" opens Claude in Code. While doing so the Claude
  app downloads the Claude Code that Relay reads limits with; you do not need
  to install the CLI yourself.

ADD AN ACCOUNT
Accounts → "Add account".
• Found on this Mac: the dialog first lists the sign-ins it found that are not
  accounts yet (the account open in the Claude app, the Codex CLI's ChatGPT
  sign-in), ticked. "Add N accounts" adds them all at once with suggested
  names; rename them later from an account's "…" menu.
• Another Claude account: "Sign in with another Claude account" reopens the
  Claude app at its sign-in. Sign in and open Code once; Relay saves the
  account by itself. Then the Claude Code sign-in starts in Relay's own window:
  the gateway, the terminal and limit reading use it. "Do it later" skips it,
  but the gateway cannot use the account until it is done.
• OpenAI / Codex and Google Antigravity have their own entries under
  "Add another account".

PROMPTS YOU MAY SEE
• Keychain: Relay encrypts its saved sign-ins with a key named
  "Relay Vault Key" and creates it on first launch; usually nothing is asked.
  When updating from an older Relay, macOS may ask for your Mac password once.
  Enter it and choose "Always Allow".
• Automation: on the first switch macOS may ask "Relay wants to control
  Claude". Choose Allow; Relay uses it to quit and reopen Claude.
• Accessibility: not needed with the default settings. Relay asks for it with
  a button only if you turn on "When the limit is reached" on the Switching
  page, or experimental draft typing in Settings → Advanced.

SETTINGS
Switching (when to switch, what switches along, near the limit) and Planning
are pages of their own in the sidebar. Settings has a list of sections:
General, Sessions, Phone access, Notifications, Keyboard shortcuts, Other tools
and Advanced. ⌘K finds any of them by name, from every page.
• E-mails and organizations are blurred until clicked, so a screen share does
  not give them away. Settings → General → "Blur account details" turns it
  off.

SESSIONS
The Sessions page runs Claude Code, Codex and Antigravity in your projects,
each through its own command-line tool with the sign-in it has; Claude Code
runs as the account you choose. "Add project" chooses a folder; then write what
to do.
• What waits for your approval or an answer stands at the top of the list.
• You choose how much an agent may do without asking, from "Read only" to
  "Full access". New sessions start at "Can edit": it changes files in the
  project without asking. With Full access it may change any file and run any
  command as you.
• Relay commits on this computer only, and never pushes.

SESSIONS ON YOUR PHONE
Settings → Phone access turns it on; it is off until you do. Relay listens on
this Mac only, and your phone reaches it through Tailscale, so install
Tailscale on both and sign in to the same tailnet. The page shows what is
missing, the one command to run, and "Pair a device", which makes a one-time
code. A phone sees only the projects and Claude accounts you open to phones.

GOOD TO KNOW
• Switching accounts quits and reopens the Claude app. Do not switch while a
  reply is still running.
• ⌘Q only closes the Relay window. To quit completely, use ⌥⌘Q or "Quit" in
  the panel.

UPDATES
From 0.16.0 on, Relay looks for a new version by itself (at start and every
six hours). When one is downloaded and checked, a notification and a banner
say "Relay … is ready": click Update and Relay reopens as the new version in a
few seconds. Settings → General → Updates has "Check now" and turns the automatic
check off. Versions before 0.16.0 must be updated by hand once.
From 1.0.0 Relay is a native app (Rust and the system's WebKit) instead of an
Electron one: it uses about half the memory while idle. Updating from an older
Relay keeps your accounts, groups and settings. When Relay opens its own
sign-in window for an account the first time after that, claude.ai asks you to
sign in there once more. The relay command-line tool is inside the app:
/Applications/Relay.app/Contents/Resources/bin/relay. If you installed it with
npm, update that one too: npm i -g @ahmetcankacar/relay

TWO ACCOUNTS AT ONCE (EXPERIMENTAL, macOS and Linux)
Settings → Advanced → "Separate Claude windows". Then "Open in a separate
window" in an account's "…" menu on the Accounts page opens it in a second
Claude app with its own sign-in and conversations, while the main Claude stays
on its account. Close it from the same menu.
• While it is open, the main Claude cannot switch to that account, and Relay
  does not switch by itself.
• Claude in Chrome works only in the main Claude.
• Claude does not officially support this; a Claude update may break it.

LOCAL API GATEWAY (PROXY)
"Proxy & Gateway" in the sidebar runs a local endpoint that spreads Claude
Code and Codex requests across your saved accounts. The page head has the
on/off switch, the address and the client key; below it are three tabs.
• Live: the pool in the order the gateway uses it, with each account's 5-hour
  and weekly limits, requests and cache use. Arrows reorder it (used by "In
  order"); the switch takes an account out of the pool without removing it.
  "N% expiring" marks weekly room that resets within two days unused.
  Recent requests show which account answered and when a full account (429)
  handed the request to the next one.
• Tools: "Connect" points Claude Code (~/.claude/settings.json) or the Codex
  CLI (~/.codex/config.toml) at the gateway; "Disconnect" puts the previous
  values back. A connected tool follows a new key or port by itself. A tool
  can only be connected when the pool has a signed-in account of its
  provider. Note: connecting Claude Code also routes the Claude app's Code
  tab sessions through the gateway. Other OpenAI-compatible tools are under
  "Other tools (manual setup)".
• Rules: which account a new session starts on ("Expiring first" is the
  default), how long a session stays on its account (prompt cache), and who
  may connect: this Mac only, or your Tailscale network when one is found
  (by its address or MagicDNS name; other machines need the client key).
• Using a Claude subscription outside Claude Code, from several machines at
  once, or signing in from a server or VPN can get an account restricted.
• Codex accounts: a ChatGPT sign-in from the Codex CLI on this Mac serves the
  Responses API; Chat Completions need an OpenAI API key, which Relay checks
  with OpenAI before saving it.
• Antigravity accounts: "Add account" → Google Antigravity → "Connect with
  Google". After Google, the browser returns to Relay. If it stops on a page
  starting with localhost:51121, paste that address into the dialog.
• Usage dashboards: the gateway also answers as a CLIProxyAPI hub, so T3 Code's
  Usage providers → CLI Proxy can read your Claude and Codex accounts' limits.
  Hub URL: the gateway's address; management key: the client key. It only
  sends an account's token to that provider's own usage requests.
• The terminal command `relay add` adds Claude accounts only.

GOING BACK TO AN OLDER VERSION
Relay 1.0.0 saves the account list in a newer form: 0.28.0 and older versions
show it but cannot change it. On Windows and Linux they cannot open the saved
Claude sign-ins either, so they cannot switch. On macOS 13, where 1.0.0 never
started, put 0.28.0 back in Applications and everything is as it was.

TROUBLESHOOTING
Relay → Settings → Advanced → Diagnostics files → "Show in Finder".
From the folder that opens, send only draft-events.json and usage-issues.json.
They contain no text, emails or passwords; only short account IDs. Do not send
the rest of the folder; it holds your saved sign-ins.
