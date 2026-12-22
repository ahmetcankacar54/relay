import type {
  ApiCode,
  Cursor,
  Envelope,
  SessionsMethods,
} from "../../../shared/sessions";
import {
  SessionsError,
  type Batch,
  type Connection,
  type ConnectionSource,
  type SessionsClient,
} from "./types";

const MARKER_HEADER = "x-relay-sessions";
const MARKER_VALUE = "1";
const THREAD_HEADER = "x-relay-thread";
const NAME_HEADER = "x-relay-name";
const MAX_LINK_LEN = 2048;
const MAX_FALLBACK_MESSAGE_CHARS = 200;

export const INITIAL_RECONNECT_MS = 250;
export const MAX_RECONNECT_MS = 5_000;
export const STREAM_IDLE_TIMEOUT_MS = 40_000;
export const VISIBLE_STALE_MS = 20_000;

export function nextReconnectDelay(currentMs: number): number {
  return Math.min(currentMs * 2, MAX_RECONNECT_MS);
}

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

function statusToApiCode(status: number): ApiCode {
  if (status === 400 || status === 413 || status === 422) return "invalid";
  if (status === 401 || status === 403) return "forbidden";
  if (status === 404) return "not-found";
  if (
    status === 408 ||
    status === 429 ||
    status === 502 ||
    status === 503 ||
    status === 504
  ) {
    return "busy";
  }
  return "internal";
}

function extractError(parsed: unknown): SessionsError | undefined {
  if (typeof parsed !== "object" || parsed === null) return undefined;
  const err = (parsed as { error?: unknown }).error;
  if (
    typeof err === "object" &&
    err !== null &&
    isApiCode((err as { code?: unknown }).code) &&
    typeof (err as { message?: unknown }).message === "string"
  ) {
    const { code, message } = err as { code: ApiCode; message: string };
    return new SessionsError(code, message);
  }
  return undefined;
}

function shortPlainText(value: string): string | undefined {
  const trimmed = value.trim();
  if (!trimmed) return undefined;
  if (trimmed.startsWith("<")) return undefined;
  if (/[\r\n]/.test(trimmed)) return undefined;
  if ([...trimmed].length > MAX_FALLBACK_MESSAGE_CHARS) return undefined;
  return trimmed;
}

function statusMessage(status: number, statusText: string): string {
  const reason = statusText.trim();
  return reason ? `HTTP ${status} ${reason}` : `HTTP ${status}`;
}

function fallbackMessage(
  parsed: unknown,
  rawText: string,
  status: number,
  statusText: string,
): string {
  if (typeof parsed === "object" && parsed !== null) {
    const record = parsed as { error?: unknown; message?: unknown };
    if (typeof record.error === "string") {
      const plain = shortPlainText(record.error);
      if (plain) return plain;
    }
    if (typeof record.message === "string") {
      const plain = shortPlainText(record.message);
      if (plain) return plain;
    }
  }
  const plain = shortPlainText(rawText);
  if (plain) return plain;
  return statusMessage(status, statusText);
}

/**
 * The event stream's parser. Each chunk is scanned once for line ends: the line it has not ended
 * yet is kept as its parts, joined once when it ends, so a long `data:` line (a batch of up to 256
 * envelopes) costs time in proportion to its length, however many chunks it comes in.
 */
export function createSseParser(handlers: {
  onEvent: (eventType: string, data: string) => void;
  onComment: () => void;
}) {
  /** The line not ended yet, in the pieces it came in. */
  let parts: string[] = [];
  /** The last chunk ended with "\r": a "\n" first in the next one ends no other line. */
  let afterCr = false;
  let eventType = "";
  let dataLines: string[] = [];

  function dispatch(): void {
    if (eventType === "" && dataLines.length === 0) return;
    const type = eventType;
    const data = dataLines.join("\n");
    eventType = "";
    dataLines = [];
    handlers.onEvent(type, data);
  }

  function processLine(line: string): void {
    if (line === "") {
      dispatch();
      return;
    }
    if (line.startsWith(":")) {
      handlers.onComment();
      return;
    }
    const colon = line.indexOf(":");
    const field = colon === -1 ? line : line.slice(0, colon);
    let value = colon === -1 ? "" : line.slice(colon + 1);
    if (value.startsWith(" ")) {
      value = value.slice(1);
    }
    if (field === "event") {
      eventType = value;
    } else if (field === "data") {
      dataLines.push(value);
    }
  }

  return {
    push(chunk: string, flush: boolean): void {
      let start = 0;
      if (afterCr && chunk.length > 0) {
        afterCr = false;
        if (chunk.charCodeAt(0) === 10 /* \n */) start = 1;
      }
      let i = start;
      while (i < chunk.length) {
        const ch = chunk.charCodeAt(i);
        if (ch !== 10 /* \n */ && ch !== 13 /* \r */) {
          i += 1;
          continue;
        }
        parts.push(chunk.slice(start, i));
        const line = parts.length === 1 ? parts[0] : parts.join("");
        parts = [];
        processLine(line);
        i += 1;
        if (ch === 13) {
          if (i < chunk.length) {
            if (chunk.charCodeAt(i) === 10) i += 1;
          } else {
            afterCr = true;
          }
        }
        start = i;
      }
      if (start < chunk.length) parts.push(chunk.slice(start));
      if (flush) {
        // Per the EventSource spec, an incomplete trailing event without a blank line is discarded.
        parts = [];
        afterCr = false;
      }
    },
  };
}

function safeExternalUrl(raw: string): string | undefined {
  const trimmed = raw.trim();
  if (!trimmed || [...trimmed].length > MAX_LINK_LEN) return undefined;
  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    return undefined;
  }
  if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
    return undefined;
  }
  if (!parsed.hostname || parsed.username !== "" || parsed.password !== "") {
    return undefined;
  }
  return parsed.href;
}

export interface HttpClientTimings {
  /** Treat an open stream as dead after this much silence (default 40 s). */
  idleTimeoutMs?: number;
  /** On returning to visible, reconnect at once if silence exceeds this (default 20 s). */
  visibleStaleMs?: number;
  /** How long a call made while the stream reconnects waits for it before it is sent anyway
   * (default 10 s). */
  callWaitMs?: number;
}

export interface HttpClientOptions {
  base: string;
  timings?: HttpClientTimings;
  /** The engine sees this page as the computer's own app (the development proxy), not a device. */
  desktop?: boolean;
}

/** How long a call made while the stream is down waits for it to be open again. */
export const CALL_WAIT_MS = 10_000;
/** The status of an answer that says the caller is not (or no longer) a paired device. */
const NOT_PAIRED_STATUS = 401;

/**
 * Posts to the engine and reads its `{ result }` or `{ error }` answer. `onStatus` hears the
 * status of every answer that came.
 */
async function postToEngine<R>(
  url: string,
  contentType: string,
  body: BodyInit,
  extraHeaders: Record<string, string> = {},
  onStatus?: (status: number) => void,
): Promise<R> {
  let response: Response;
  try {
    response = await fetch(url, {
      method: "POST",
      headers: {
        ...extraHeaders,
        "content-type": contentType,
        [MARKER_HEADER]: MARKER_VALUE,
      },
      credentials: "same-origin",
      body,
    });
  } catch (error) {
    const message =
      error instanceof Error && error.message
        ? error.message
        : "Sessions server is unreachable.";
    throw new SessionsError("busy", message);
  }
  onStatus?.(response.status);
  return readAnswer<R>(response);
}

/** Reads the engine's `{ result }` or `{ error }` answer. */
async function readAnswer<R>(response: Response): Promise<R> {
  let rawText: string;
  try {
    rawText = await response.text();
  } catch (error) {
    const message =
      error instanceof Error && error.message
        ? error.message
        : "Connection interrupted while reading sessions response.";
    throw new SessionsError("busy", message);
  }

  let parsed: unknown;
  if (rawText) {
    try {
      parsed = JSON.parse(rawText);
    } catch {
      parsed = undefined;
    }
  }

  const apiError = extractError(parsed);
  if (apiError) {
    throw apiError;
  }

  if (!response.ok) {
    throw new SessionsError(
      statusToApiCode(response.status),
      fallbackMessage(parsed, rawText, response.status, response.statusText),
    );
  }

  if (typeof parsed === "object" && parsed !== null && "result" in parsed) {
    return (parsed as { result: R }).result;
  }

  throw new SessionsError(
    "internal",
    "Invalid JSON response from sessions server.",
  );
}

/** A paired device as the engine names it once paired. */
export interface PairedDevice {
  id: string;
  name: string;
}

/**
 * Pairs this browser with the one-time `code` under `name` (`POST <base>/pair`): the answer sets
 * the device's cookie, which this page never sees. A refused code throws a `SessionsError` with
 * the engine's message.
 */
export async function pairDevice(
  base: string,
  code: string,
  name: string,
): Promise<PairedDevice> {
  const root = base.replace(/\/+$/, "");
  const { device } = await postToEngine<{ device: PairedDevice }>(
    `${root}/pair`,
    "application/json",
    JSON.stringify({ code, name }),
  );
  return device;
}

/**
 * Browser HTTP client for the sessions engine (`POST <base>/call`, `GET <base>/events`).
 * Carries no token: in development the Vite proxy injects it; on a phone a cookie identifies
 * the paired device. It says how its stream stands (`connection`): a call made while the
 * stream reconnects waits for it (up to `callWaitMs`), and an answer that the caller is not a
 * paired device (401) ends the stream for good (`unpaired`).
 */
export function createHttpClient({
  base,
  timings,
  desktop,
}: HttpClientOptions): SessionsClient {
  const root = base.replace(/\/+$/, "");
  const idleTimeoutMs = timings?.idleTimeoutMs ?? STREAM_IDLE_TIMEOUT_MS;
  const visibleStaleMs = timings?.visibleStaleMs ?? VISIBLE_STALE_MS;
  const callWaitMs = timings?.callWaitMs ?? CALL_WAIT_MS;

  let connection: Connection = "connecting";
  const connectionListeners = new Set<(next: Connection) => void>();
  /** Calls waiting for the stream to be open again. */
  const waiting = new Set<() => void>();
  let liveSubscriptions = 0;
  /** Each open subscription's way to forget its cursor (`forgetCursor`). */
  const cursorForgetters = new Set<() => void>();

  function releaseWaiting(): void {
    for (const release of [...waiting]) release();
  }

  function setConnection(next: Connection): void {
    // Once refused as not paired, this client stays so: the page pairs and makes a new one.
    if (connection === next || connection === "unpaired") return;
    connection = next;
    if (next === "open" || next === "unpaired") releaseWaiting();
    for (const listener of [...connectionListeners]) listener(next);
  }

  /** Resolves when a call may go: at once unless a wanted stream is reconnecting (the first
   * calls go while it first opens), else when it opens, the caller is refused, or `callWaitMs`
   * passed. */
  function streamReady(): Promise<void> {
    if (liveSubscriptions === 0 || connection !== "reconnecting")
      return Promise.resolve();
    return new Promise((resolve) => {
      const release = () => {
        clearTimeout(timer);
        waiting.delete(release);
        resolve();
      };
      const timer = setTimeout(release, callWaitMs);
      waiting.add(release);
    });
  }

  /** Posts once the stream allows it; an answer of 401 marks the client unpaired. */
  async function post<R>(
    url: string,
    contentType: string,
    body: BodyInit,
    extraHeaders: Record<string, string> = {},
  ): Promise<R> {
    await streamReady();
    return postToEngine<R>(url, contentType, body, extraHeaders, (status) => {
      if (status === NOT_PAIRED_STATUS) setConnection("unpaired");
    });
  }

  const connectionSource: ConnectionSource = {
    get: () => connection,
    subscribe(listener) {
      connectionListeners.add(listener);
      return () => {
        connectionListeners.delete(listener);
      };
    },
  };

  return {
    ...(desktop ? { desktop: true } : {}),
    connection: connectionSource,
    call<M extends keyof SessionsMethods>(
      method: M,
      params: SessionsMethods[M]["params"],
    ): Promise<SessionsMethods[M]["result"]> {
      return post<SessionsMethods[M]["result"]>(
        `${root}/call`,
        "application/json",
        JSON.stringify({ method, params }),
      );
    },

    /** The image itself is the body: `/call` keeps its small limit for every method. */
    // The thread and the name go in headers, not the address: an address reaches logs more easily,
    // and a file name can say more than its owner wants there.
    async addAttachment(threadId, file) {
      const { attachment } = await post<
        SessionsMethods["attachment.add"]["result"]
      >(
        `${root}/attachments`,
        "application/octet-stream",
        file.bytes as Uint8Array<ArrayBuffer>,
        {
          [THREAD_HEADER]: threadId,
          // Percent-encoded UTF-8, so any name fits in a header.
          [NAME_HEADER]: encodeURIComponent(file.name),
        },
      );
      return attachment;
    },

    subscribe(listener: (batch: Batch) => void): () => void {
      return subscribeStream(listener);
    },

    forgetCursor(): void {
      for (const forget of [...cursorForgetters]) forget();
    },

    openExternal(url: string): void {
      if (typeof window === "undefined" || typeof window.open !== "function") {
        return;
      }
      const safe = safeExternalUrl(url);
      if (!safe) return;
      window.open(safe, "_blank", "noopener");
    },
  };

  function subscribeStream(listener: (batch: Batch) => void): () => void {
    liveSubscriptions += 1;
    return openSubscription(listener, () => {
      liveSubscriptions -= 1;
      // Nobody waits for a stream nobody wants.
      if (liveSubscriptions === 0) releaseWaiting();
    });
  }

  function openSubscription(
    listener: (batch: Batch) => void,
    onClose: () => void,
  ): () => void {
    let closed = false;
    let lastCursor: Cursor | undefined;
    const forgetCursor = () => {
      lastCursor = undefined;
    };
    cursorForgetters.add(forgetCursor);
    let delayMs = INITIAL_RECONNECT_MS;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let watchdogTimer: ReturnType<typeof setTimeout> | undefined;
    let lastActivityAt: number | undefined;
    let controller: AbortController | undefined;
    let activeReader: ReadableStreamDefaultReader<Uint8Array> | undefined;
    let gen = 0;

    const win = typeof window !== "undefined" ? window : undefined;
    const doc = typeof document !== "undefined" ? document : undefined;

    function clearTimer(): void {
      if (timer !== undefined) {
        clearTimeout(timer);
        timer = undefined;
      }
    }

    function clearWatchdog(): void {
      if (watchdogTimer !== undefined) {
        clearTimeout(watchdogTimer);
        watchdogTimer = undefined;
      }
    }

    function touchActivity(myGen: number): void {
      if (closed || myGen !== gen) return;
      lastActivityAt = Date.now();
      clearWatchdog();
      watchdogTimer = setTimeout(() => {
        watchdogTimer = undefined;
        if (closed || myGen !== gen) return;
        reconnectNow(true);
      }, idleTimeoutMs);
    }

    function deliver(batch: Batch): void {
      if (closed) return;
      listener(batch);
    }

    function scheduleReconnect(): void {
      if (closed) return;
      clearTimer();
      setConnection("reconnecting");
      const wait = delayMs;
      delayMs = nextReconnectDelay(delayMs);
      timer = setTimeout(() => {
        timer = undefined;
        if (!closed) {
          void openStream();
        }
      }, wait);
    }

    function reconnectNow(abortActive: boolean): void {
      if (closed) return;
      if (timer !== undefined) {
        clearTimer();
        delayMs = INITIAL_RECONNECT_MS;
        void openStream();
        return;
      }
      if (abortActive && controller !== undefined) {
        clearWatchdog();
        lastActivityAt = undefined;
        delayMs = INITIAL_RECONNECT_MS;
        setConnection("reconnecting");
        const readerToCancel = activeReader;
        activeReader = undefined;
        const prevController = controller;
        controller = undefined;
        prevController.abort();
        void readerToCancel?.cancel().catch(() => {});
        void openStream();
      }
    }

    const onOnline = (): void => {
      reconnectNow(true);
    };

    const onVisibilityChange = (): void => {
      if (doc?.visibilityState !== "visible") return;
      if (timer !== undefined) {
        reconnectNow(false);
        return;
      }
      if (
        controller !== undefined &&
        lastActivityAt !== undefined &&
        Date.now() - lastActivityAt >= visibleStaleMs
      ) {
        reconnectNow(true);
      }
    };

    const onPageShow = (event: Event): void => {
      const persisted =
        "persisted" in event &&
        (event as { persisted?: unknown }).persisted === true;
      reconnectNow(persisted);
    };

    if (typeof win?.addEventListener === "function") {
      win.addEventListener("online", onOnline);
      win.addEventListener("pageshow", onPageShow);
    }
    if (typeof doc?.addEventListener === "function") {
      doc.addEventListener("visibilitychange", onVisibilityChange);
    }

    async function openStream(): Promise<void> {
      if (closed) return;
      clearTimer();
      clearWatchdog();
      const myGen = ++gen;
      const hadCursor = lastCursor !== undefined;

      const myController = new AbortController();
      controller = myController;
      touchActivity(myGen);

      const url = lastCursor
        ? `${root}/events?epoch=${encodeURIComponent(lastCursor.epoch)}&seq=${encodeURIComponent(String(lastCursor.seq))}`
        : `${root}/events`;

      let reader: ReadableStreamDefaultReader<Uint8Array> | undefined;
      try {
        const response = await fetch(url, {
          method: "GET",
          headers: {
            accept: "text/event-stream",
            [MARKER_HEADER]: MARKER_VALUE,
          },
          cache: "no-store",
          credentials: "same-origin",
          signal: myController.signal,
        });

        if (closed || myGen !== gen) {
          void response.body?.cancel().catch(() => {});
          return;
        }

        if (response.status === NOT_PAIRED_STATUS) {
          // Not a paired device (never, or removed): asking again changes nothing.
          void response.body?.cancel().catch(() => {});
          clearWatchdog();
          setConnection("unpaired");
          return;
        }

        if (!response.ok || !response.body) {
          void response.body?.cancel().catch(() => {});
          scheduleReconnect();
          return;
        }

        touchActivity(myGen);
        setConnection("open");

        if (!hadCursor) {
          deliver({ resync: true });
          if (closed || myGen !== gen) {
            void response.body.cancel().catch(() => {});
            return;
          }
        }

        reader = response.body.getReader();
        activeReader = reader;
        const decoder = new TextDecoder();
        const parser = createSseParser({
          onEvent(eventType, data) {
            if (closed || myGen !== gen) return;
            delayMs = INITIAL_RECONNECT_MS;
            if (eventType === "resync") {
              lastCursor = undefined;
              deliver({ resync: true });
              return;
            }
            if (eventType !== "" && eventType !== "message") return;
            if (!data) return;
            let parsed: unknown;
            try {
              parsed = JSON.parse(data);
            } catch {
              return;
            }
            if (Array.isArray(parsed)) {
              const envelopes = parsed as Envelope[];
              for (const env of envelopes) {
                if (
                  env &&
                  typeof env.epoch === "string" &&
                  typeof env.seq === "number"
                ) {
                  lastCursor = { epoch: env.epoch, seq: env.seq };
                }
              }
              if (envelopes.length > 0) {
                deliver(envelopes);
              }
            } else if (
              typeof parsed === "object" &&
              parsed !== null &&
              (parsed as { resync?: unknown }).resync === true
            ) {
              lastCursor = undefined;
              deliver({ resync: true });
            }
          },
          onComment() {
            if (closed || myGen !== gen) return;
            delayMs = INITIAL_RECONNECT_MS;
          },
        });

        while (true) {
          const { done, value } = await reader.read();
          if (closed || myGen !== gen) {
            void reader.cancel().catch(() => {});
            return;
          }
          if (done) {
            parser.push(decoder.decode(), true);
            break;
          }
          if (value && value.byteLength > 0) {
            touchActivity(myGen);
            parser.push(decoder.decode(value, { stream: true }), false);
            if (closed || myGen !== gen) {
              void reader.cancel().catch(() => {});
              return;
            }
          }
        }
      } catch {
        // Network failure, abort, or stream error; handled by reconnect below when still active.
      } finally {
        if (myGen === gen) {
          clearWatchdog();
          lastActivityAt = undefined;
        }
        if (controller === myController) {
          controller = undefined;
        }
        if (reader) {
          if (activeReader === reader) {
            activeReader = undefined;
          }
          try {
            reader.releaseLock();
          } catch {}
        }
      }

      if (!closed && myGen === gen) {
        scheduleReconnect();
      }
    }

    void openStream();

    return () => {
      if (closed) return;
      closed = true;
      cursorForgetters.delete(forgetCursor);
      gen += 1;
      clearTimer();
      clearWatchdog();
      lastActivityAt = undefined;
      if (typeof win?.removeEventListener === "function") {
        win.removeEventListener("online", onOnline);
        win.removeEventListener("pageshow", onPageShow);
      }
      if (typeof doc?.removeEventListener === "function") {
        doc.removeEventListener("visibilitychange", onVisibilityChange);
      }
      const readerToCancel = activeReader;
      activeReader = undefined;
      controller?.abort();
      controller = undefined;
      void readerToCancel?.cancel().catch(() => {});
      onClose();
    };
  }
}
