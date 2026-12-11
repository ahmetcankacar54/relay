import type {
  ApiCode,
  Attachment,
  Envelope,
  SessionsMethods,
} from "../../../shared/sessions";
import type { SessionAccess, SessionFolderApp } from "../../../shared/types";

export type Batch = Envelope[] | { resync: true };

/** The app's pages the Sessions page can open: Accounts, and Settings → General (its Sessions group). */
export type SessionsPageLink = "hesaplar" | "ayarlar/genel";

/** An image chosen on the page: its name is only a label, its bytes are what is checked. */
export interface AttachmentFile {
  name: string;
  bytes: Uint8Array;
}

/**
 * How a client's live stream stands: `connecting` before it first opened, `open`, `reconnecting`
 * after it broke (the client tries again on its own), `unpaired` once the engine said the caller
 * is not a paired device (it stops trying).
 */
export type Connection = "connecting" | "open" | "reconnecting" | "unpaired";

/** A client's connection state, for the clients that have one (HTTP). */
export interface ConnectionSource {
  get(): Connection;
  /** Hears every change; the returned call stops listening. */
  subscribe(listener: (next: Connection) => void): () => void;
}

export interface SessionsClient {
  call<M extends keyof SessionsMethods>(
    method: M,
    params: SessionsMethods[M]["params"],
  ): Promise<SessionsMethods[M]["result"]>;
  /** Adds an image to a thread, unsent until a message names it; each client sends it its own way. */
  addAttachment(threadId: string, file: AttachmentFile): Promise<Attachment>;
  subscribe(listener: (batch: Batch) => void): () => void;
  pickFolder?(): Promise<string | undefined>; // absent where folders cannot be picked
  openExternal?(url: string): void; // absent where links cannot be opened
  openPage?(page: SessionsPageLink): void; // absent outside the app
  homeDir?: string; // absent outside desktop or when unknown
  /** The access a new session starts with in a project that has no remembered choice (the
   * owner's setting); absent where the client has none, and the page keeps its own default. */
  defaultAccess?: SessionAccess;
  /** True where the engine sees the caller as this computer's own app; a paired device may not
   * list or take over sessions started elsewhere, so the page does not offer it there. */
  desktop?: boolean;
  /** Opens a project's folder in Finder (the file manager elsewhere) or, on macOS, Terminal; the
   * app finds the folder by the project's id. With `threadId`, a thread whose working copy was not
   * deleted opens the copy's folder instead. Absent where the page cannot (a phone). A refusal
   * rejects with one plain sentence. */
  openFolder?(
    projectId: string,
    how: SessionFolderApp,
    threadId?: string,
  ): Promise<void>;
  /** The app's platform (`diagnostics.platform`): the words and the commands that differ by
   * platform follow it. Absent outside the app, or before it is known. */
  platform?: string;
  /** The Codex CLI the owner chose in Settings → Sessions; absent when Relay finds it itself. */
  codexPath?: string;
  /** How the stream to the engine stands; absent where there is no stream to lose (the app's own
   * window). */
  connection?: ConnectionSource;
  /**
   * The page could not apply what the stream delivered (a resync failed): the stream forgets
   * where it was, so its next connection starts from a fresh snapshot, never from a cursor past
   * operations the page did not apply. Absent where the stream keeps no cursor of its own.
   */
  forgetCursor?(): void;
}

export class SessionsError extends Error {
  code: ApiCode;

  constructor(code: ApiCode, message: string) {
    super(message);
    this.name = "SessionsError";
    this.code = code;
  }
}
