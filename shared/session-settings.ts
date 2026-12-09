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
  keepAwake: boolean;
  cliPaths: SessionCliPaths;
}

/**
 * What a registry from before the Sessions settings reads as: ask before acting, a notification
 * when a session needs the owner or fails (none when it just finishes), the Mac kept awake while
 * an agent works, and the CLIs Relay finds.
 */
export const DEFAULT_SESSION_SETTINGS: SessionChoices = {
  defaultAccess: "ask",
  notify: { approval: true, answer: true, failure: true, finished: false },
  keepAwake: true,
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
    keepAwake: saved.keepAwake ?? d.keepAwake,
    cliPaths,
  };
}
