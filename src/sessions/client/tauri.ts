import type {
  ApiCode,
  Envelope,
  SessionsMethods,
} from "../../../shared/sessions";
import type { RelayAPI, SessionAccess } from "../../../shared/types";
import { bytesToBase64 } from "../lib/images";
import {
  SessionsError,
  type Batch,
  type SessionsClient,
  type SessionsPageLink,
} from "./types";

const API_CODES: ReadonlySet<string> = new Set<ApiCode>([
  "not-found",
  "forbidden",
  "invalid",
  "busy",
  "internal",
]);

function isApiCode(value: unknown): value is ApiCode {
  return typeof value === "string" && API_CODES.has(value);
}

function tryParseApiError(text: string): SessionsError | undefined {
  try {
    const parsed: unknown = JSON.parse(text);
    if (
      typeof parsed === "object" &&
      parsed !== null &&
      isApiCode((parsed as { code?: unknown }).code) &&
      typeof (parsed as { message?: unknown }).message === "string"
    ) {
      const { code, message } = parsed as { code: ApiCode; message: string };
      return new SessionsError(code, message);
    }
  } catch {}
  return undefined;
}

/**
 * Turns a rejected bridge call into a `SessionsError`. The Tauri bridge puts a prefix before the
 * serialized `ApiError`, so we strip the prefix and parse the JSON object inside the message.
 */
export function parseSessionsError(error: unknown): SessionsError {
  if (error instanceof SessionsError) return error;
  const raw =
    typeof error === "string"
      ? error
      : error instanceof Error
        ? error.message
        : String(error);
  const stripped = raw.replace(
    /^Error invoking remote method '[^']+': (?:\w*Error: )?/,
    "",
  );
  const direct = tryParseApiError(stripped);
  if (direct) return direct;
  const start = stripped.indexOf("{");
  const end = stripped.lastIndexOf("}");
  if (start >= 0 && end > start) {
    const embedded = tryParseApiError(stripped.slice(start, end + 1));
    if (embedded) return embedded;
  }
  return new SessionsError("internal", stripped || "Unknown sessions error.");
}

function isBatch(value: unknown): value is Batch {
  if (Array.isArray(value)) return true;
  return (
    typeof value === "object" &&
    value !== null &&
    (value as { resync?: unknown }).resync === true
  );
}

const ABS_PATH_RE = /^(?:\/|[A-Za-z]:[\\/])/;

/**
 * Derives the user's home folder from Relay's already-exposed `diagnostics.dataDir` when it sits
 * at the platform's standard location (`~/Library/Application Support/Relay`, `~/.config/Relay`,
 * or `%USERPROFILE%\AppData\Roaming\Relay`). Returns `undefined` for custom overrides or previews.
 */
export function homeDirFromDiagnostics(diagnostics?: {
  dataDir?: string;
  platform?: string;
}): string | undefined {
  const raw = diagnostics?.dataDir?.trim();
  if (!raw) return undefined;
  const trimmed = raw.replace(/[\\/]+$/, "");
  const platform = diagnostics?.platform;

  const stripSuffix = (
    suffix: string,
    caseInsensitive = false,
  ): string | undefined => {
    if (trimmed.length <= suffix.length) return undefined;
    const matches = caseInsensitive
      ? trimmed.toLowerCase().endsWith(suffix.toLowerCase())
      : trimmed.endsWith(suffix);
    if (!matches) return undefined;
    const home = trimmed.slice(0, -suffix.length);
    return ABS_PATH_RE.test(home) ? home : undefined;
  };

  if (platform === "darwin") {
    return stripSuffix("/Library/Application Support/Relay");
  }
  if (platform === "linux") {
    return stripSuffix("/.config/Relay");
  }
  if (platform === "win32") {
    return (
      stripSuffix("\\AppData\\Roaming\\Relay", true) ??
      stripSuffix("/AppData/Roaming/Relay", true)
    );
  }
  return (
    stripSuffix("/Library/Application Support/Relay") ??
    stripSuffix("/.config/Relay") ??
    stripSuffix("\\AppData\\Roaming\\Relay", true) ??
    stripSuffix("/AppData/Roaming/Relay", true)
  );
}

export interface TauriClientOptions {
  homeDir?: string | (() => string | undefined);
  /** The owner's default access for new sessions, read on each use so a change is seen at once. */
  defaultAccess?: () => SessionAccess | undefined;
  /** The app's platform (`diagnostics.platform`), read on each use. */
  platform?: () => string | undefined;
  /** The Codex CLI the owner chose in Settings, read on each use. */
  codexPath?: () => string | undefined;
}

/** A getter on `client` for `key`, read on each use. */
function live<K extends keyof SessionsClient>(
  client: SessionsClient,
  key: K,
  get: () => SessionsClient[K],
) {
  Object.defineProperty(client, key, {
    enumerable: true,
    configurable: true,
    get,
  });
}

export function createTauriClient(
  api: Pick<
    RelayAPI,
    "sessionsCall" | "onSessions" | "pickFolder" | "sessionsOpenLink"
  > &
    Partial<Pick<RelayAPI, "sessionsOpenFolder">>,
  go?: (page: SessionsPageLink) => void,
  options?: TauriClientOptions,
): SessionsClient {
  const client: SessionsClient = {
    async call<M extends keyof SessionsMethods>(
      method: M,
      params: SessionsMethods[M]["params"],
    ): Promise<SessionsMethods[M]["result"]> {
      try {
        const result = await api.sessionsCall(
          method,
          params as Record<string, unknown>,
        );
        return result as SessionsMethods[M]["result"];
      } catch (error) {
        throw parseSessionsError(error);
      }
    },
    async addAttachment(threadId, file) {
      const { attachment } = await client.call("attachment.add", {
        threadId,
        name: file.name,
        data: bytesToBase64(file.bytes),
      });
      return attachment;
    },
    subscribe(listener: (batch: Batch) => void): () => void {
      return api.onSessions((raw) => {
        if (!isBatch(raw)) return;
        listener(raw as Envelope[] | { resync: true });
      });
    },
    async pickFolder(): Promise<string | undefined> {
      const picked = await api.pickFolder();
      return picked ?? undefined;
    },
    openExternal(url: string): void {
      void api.sessionsOpenLink(url).catch(() => {});
    },
    desktop: true,
  };
  if (go) {
    client.openPage = (page) => go(page);
  }
  const homeDirOpt = options?.homeDir;
  if (typeof homeDirOpt === "function") {
    Object.defineProperty(client, "homeDir", {
      enumerable: true,
      configurable: true,
      get: homeDirOpt,
    });
  } else if (typeof homeDirOpt === "string" && homeDirOpt.trim().length > 0) {
    client.homeDir = homeDirOpt.trim();
  }
  const defaultAccess = options?.defaultAccess;
  if (defaultAccess) live(client, "defaultAccess", defaultAccess);
  if (options?.platform) live(client, "platform", options.platform);
  if (options?.codexPath) live(client, "codexPath", options.codexPath);
  const openFolder = api.sessionsOpenFolder;
  if (openFolder) {
    client.openFolder = async (projectId, how, threadId) => {
      try {
        // The thread's id goes only when there is one: the channel takes `[projectId, how]` as
        // it did before working copies.
        if (threadId === undefined) await openFolder(projectId, how);
        else await openFolder(projectId, how, threadId);
      } catch (error) {
        // The app's one plain sentence, without the bridge's prefix.
        throw parseSessionsError(error);
      }
    };
  }
  return client;
}
