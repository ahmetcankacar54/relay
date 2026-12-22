import type {
  RemoteNotifyEvents,
  RemoteNotifySettings,
  RelaySettings,
} from "./types";

/**
 * Every account event on and ntfy picked: what the group shows before a URL is saved. The
 * sessions' events stay off, no project's posts carry a session's title, and no post links to the
 * phone page, until the owner turns them on.
 */
export const DEFAULT_REMOTE_NOTIFY: Required<
  Omit<RemoteNotifySettings, "url">
> & { events: Required<RemoteNotifyEvents> } = {
  kind: "ntfy",
  events: {
    limit: true,
    reset: true,
    autoSwitch: true,
    signIn: true,
    sessionApproval: false,
    sessionAnswer: false,
    sessionFailure: false,
    sessionFinished: false,
  },
  sessionTitleProjects: [],
  phoneLink: false,
};

/** The sessions' four events, in the order of Settings → Sessions. */
export const REMOTE_SESSION_EVENTS = [
  "sessionApproval",
  "sessionAnswer",
  "sessionFailure",
  "sessionFinished",
] as const satisfies readonly (keyof RemoteNotifyEvents)[];

/** The saved choices over the defaults; a missing group or key reads as the default. */
export function remoteNotifySettings(
  settings: Pick<RelaySettings, "remoteNotify">,
): RemoteNotifySettings & {
  events: Required<RemoteNotifyEvents>;
  sessionTitleProjects: string[];
  phoneLink: boolean;
} {
  const saved = settings.remoteNotify;
  return {
    ...DEFAULT_REMOTE_NOTIFY,
    ...saved,
    events: { ...DEFAULT_REMOTE_NOTIFY.events, ...saved?.events },
    sessionTitleProjects:
      saved?.sessionTitleProjects ?? DEFAULT_REMOTE_NOTIFY.sessionTitleProjects,
    phoneLink: saved?.phoneLink ?? DEFAULT_REMOTE_NOTIFY.phoneLink,
  };
}

/**
 * The list of projects whose sessions' posts carry the session's title, with `projectId` added
 * or taken out. Ids of projects the engine no longer has (`known`) are dropped as it is written.
 */
export function sessionTitleProjects(
  saved: readonly string[],
  known: readonly string[],
  projectId: string,
  on: boolean,
): string[] {
  const kept = saved.filter((id) => id !== projectId && known.includes(id));
  return on ? [...kept, projectId] : kept;
}

/** Hosts plain http may reach: a self-hosted ntfy on this computer, never one across a network. */
const LOCAL_HOSTS: ReadonlySet<string> = new Set([
  "localhost",
  "127.0.0.1",
  "[::1]",
]);
export const REMOTE_NOTIFY_URL_MAX = 2_000;

/**
 * The URL Relay may post events to, or undefined: https anywhere, http only to this computer, so
 * an account name never crosses a network in the clear. A URL with a user name or password is
 * refused: fetch will not send one, and a secret there would sit in the settings in the open.
 */
export function remoteNotifyUrl(raw: string | undefined): URL | undefined {
  const text = raw?.trim();
  if (!text || text.length > REMOTE_NOTIFY_URL_MAX) return undefined;
  let url: URL;
  try {
    url = new URL(text);
  } catch {
    return undefined;
  }
  if (url.username || url.password || !url.hostname) return undefined;
  if (url.protocol === "https:") return url;
  return url.protocol === "http:" && LOCAL_HOSTS.has(url.hostname)
    ? url
    : undefined;
}
