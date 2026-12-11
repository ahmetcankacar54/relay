// What the store's parts share besides its state: whether it runs, and the open thread's
// generation with the envelopes that arrive while it loads.

import type { Envelope } from "../../../shared/sessions";
import type { SessionsState } from "./store";

/** The store's state as it is now: each read of `state` gives the latest. */
export interface StateView {
  readonly state: SessionsState;
}

/** Flags and counters several parts of the store read and move; one object per store. */
export interface StoreRun {
  /** Whether the store is started. */
  started: boolean;
  /** Moves when another thread opens, the open one closes or a resync starts. */
  openGen: number;
  /** A `thread.open` is on its way: envelopes wait in `openBuffer`. */
  openInFlight: boolean;
  openBuffer: Envelope[];
}

export function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}
