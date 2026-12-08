import type {
  ApiCode,
  Envelope,
  SessionsMethods,
} from "../../../shared/sessions";

export type Batch = Envelope[] | { resync: true };

export interface SessionsClient {
  call<M extends keyof SessionsMethods>(
    method: M,
    params: SessionsMethods[M]["params"],
  ): Promise<SessionsMethods[M]["result"]>;
  subscribe(listener: (batch: Batch) => void): () => void;
  pickFolder?(): Promise<string | undefined>; // absent where folders cannot be picked
  openExternal?(url: string): void; // absent where links cannot be opened
  openPage?(page: "hesaplar"): void; // absent outside the app
  homeDir?: string; // absent outside desktop or when unknown
}

export class SessionsError extends Error {
  code: ApiCode;

  constructor(code: ApiCode, message: string) {
    super(message);
    this.name = "SessionsError";
    this.code = code;
  }
}
