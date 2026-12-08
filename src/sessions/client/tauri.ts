import type {
  ApiCode,
  Envelope,
  SessionsMethods,
} from "../../../shared/sessions";
import type { RelayAPI } from "../../../shared/types";
import { SessionsError, type Batch, type SessionsClient } from "./types";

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

export function createTauriClient(
  api: Pick<
    RelayAPI,
    "sessionsCall" | "onSessions" | "pickFolder" | "sessionsOpenLink"
  >,
  go?: (page: "hesaplar") => void,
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
  };
  if (go) {
    client.openPage = (page) => go(page);
  }
  return client;
}
