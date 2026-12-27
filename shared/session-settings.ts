import type {
  RelaySettings,
  SessionAccess,
  SessionCliPaths,
  SessionNotifySettings,
} from "./types";

/** Every session setting with its choice (crates/relay-core shared/session_settings.rs). */
export interface SessionChoices {
  defaultAccess: SessionAccess;
  notify: Required<SessionNotifySettings>;
  notificationTitles: boolean;
  keepAwake: boolean;
  delegation: boolean;
  cliPaths: SessionCliPaths;
}

/**
 * What a registry from before the Sessions settings reads as: a new session that can edit (as one
 * started before the setting existed), a notification when a session needs the owner or fails
 * (none when it just finishes) with the thread's title in it, the Mac kept awake while an agent
 * works, agents that can give each other work, and the CLIs Relay finds.
 * A stored access word Relay does not offer is another matter: Relay reads it as "ask".
 */
export const DEFAULT_SESSION_SETTINGS: SessionChoices = {
  defaultAccess: "edit",
  notify: { approval: true, answer: true, failure: true, finished: false },
  notificationTitles: true,
  keepAwake: true,
  delegation: true,
  cliPaths: {},
};

/** The saved choices over the defaults: a missing key reads as the default, an empty CLI path as none. */
export function sessionSettings(
  settings: Pick<RelaySettings, "sessions">,
): SessionChoices {
  const saved = settings.sessions ?? {};
  const d = DEFAULT_SESSION_SETTINGS;
  const cliPaths: SessionCliPaths = {};
  if (saved.cliPaths?.codex) cliPaths.codex = saved.cliPaths.codex;
  if (saved.cliPaths?.antigravity) {
    cliPaths.antigravity = saved.cliPaths.antigravity;
  }
  return {
    defaultAccess: saved.defaultAccess ?? d.defaultAccess,
    notify: { ...d.notify, ...saved.notify },
    notificationTitles: saved.notificationTitles ?? d.notificationTitles,
    keepAwake: saved.keepAwake ?? d.keepAwake,
    delegation: saved.delegation ?? d.delegation,
    cliPaths,
  };
}
