// The Limits side of the store: what `limits.get` and `limits-changed` say about each agent and
// account. The page loads what is known when it mounts; it asks the engine to read again
// (`refresh`) only while the Limits popover is open, at most every five minutes.

import type { Envelope, Limits } from "../../../shared/sessions";
import type { SessionsClient } from "../client/types";
import type { StoreClock } from "./changes";

/** While the Limits popover stays open, it asks for fresh numbers at most this often. */
export const LIMITS_REFRESH_MS = 5 * 60_000;

/** The parts of the store's state this module reads and writes. */
export interface LimitsSlice {
  /** One entry per agent and account, in the engine's order. */
  limits: Limits[];
  /** Whether `limits.get` has answered once. */
  limitsRead: boolean;
}

export interface LimitsController {
  /** Asks for what the engine knows, without a refresh; a call while one runs joins it. */
  load(): Promise<Limits[]>;
  /**
   * Asks again now, without a refresh, even while a load is on its way (`agents-changed`): the
   * answer replaces the list, so the entries of a replaced CLI or a removed account go.
   */
  reload(): Promise<Limits[]>;
  /** The Limits popover opened or closed: refreshes run only while it is open. */
  setOpen(open: boolean): void;
  /** Notes an envelope about to be applied, so an answer that started before it keeps it. */
  observe(env: Envelope): void;
  /** The store stopped: timers end and answers still on their way are dropped. */
  dispose(): void;
}

/** One key per entry: the agent, where its account comes from, and the account. */
export function limitsKey(
  entry: Pick<Limits, "agent" | "source" | "accountId">,
): string {
  return `${entry.agent}:${entry.source}:${entry.accountId ?? ""}`;
}

/** The list with one entry put in its place (or added at the end). */
export function upsertLimits(list: readonly Limits[], next: Limits): Limits[] {
  const key = limitsKey(next);
  const index = list.findIndex((entry) => limitsKey(entry) === key);
  if (index < 0) return [...list, next];
  const copy = [...list];
  copy[index] = next;
  return copy;
}

/** The list without the entry `gone` names (a `limits-changed` with `removed`, G6b). */
export function removeLimits(
  list: readonly Limits[],
  gone: Pick<Limits, "agent" | "source" | "accountId">,
): Limits[] {
  const key = limitsKey(gone);
  return list.filter((entry) => limitsKey(entry) !== key);
}

/** A well-formed answer's entries; anything else reads as none. */
function entriesOf(result: unknown): Limits[] {
  const list = (result as { limits?: unknown } | undefined)?.limits;
  return Array.isArray(list) ? (list as Limits[]) : [];
}

export function createLimitsController<S extends LimitsSlice>({
  client,
  clock,
  getState,
  setState,
  live,
}: {
  client: SessionsClient;
  clock: StoreClock;
  getState: () => S;
  setState: (next: S) => void;
  /** Whether the store is started; nothing is fetched while it is not. */
  live: () => boolean;
}): LimitsController {
  let open = false;
  let timer: unknown;
  let lastRefresh: number | undefined;
  let loading: Promise<Limits[]> | undefined;
  let refreshing = false;
  /** Bumped by `dispose`, so an answer from before it is dropped. */
  let epoch = 0;
  /** Entries a `limits-changed` touched (changed or removed) while a request was on its way: the
   * operation is newer. */
  const touched = new Set<string>();
  let requests = 0;
  /** Numbers the requests in the order they were sent: one sent before an answer that landed is
   * older than what is shown, and is dropped. */
  let sent = 0;
  let landed = 0;

  function cancelTimer(): void {
    if (timer === undefined) return;
    clock.clearTimeout(timer);
    timer = undefined;
  }

  function request(refresh: boolean): Promise<Limits[]> {
    const startedIn = epoch;
    const order = ++sent;
    if (requests === 0) touched.clear();
    requests += 1;
    const done = () => {
      if (epoch === startedIn) requests -= 1;
    };
    return client.call("limits.get", refresh ? { refresh: true } : {}).then(
      (result) => {
        done();
        const answered = entriesOf(result);
        if (!live() || epoch !== startedIn) return answered;
        const current = getState().limits;
        if (order < landed) return current;
        landed = order;
        // An entry an operation touched keeps what the operation said; one it removed (no longer
        // shown) stays gone.
        const next = answered.flatMap((entry) => {
          const key = limitsKey(entry);
          if (!touched.has(key)) return [entry];
          const known = current.find((shown) => limitsKey(shown) === key);
          return known ? [known] : [];
        });
        // An entry only an operation has told about stays too.
        for (const known of current) {
          const key = limitsKey(known);
          if (
            touched.has(key) &&
            !next.some((entry) => limitsKey(entry) === key)
          ) {
            next.push(known);
          }
        }
        setState({ ...getState(), limits: next, limitsRead: true });
        return next;
      },
      (error: unknown) => {
        done();
        throw error;
      },
    );
  }

  function load(): Promise<Limits[]> {
    if (loading) return loading;
    const p = request(false).finally(() => {
      if (loading === p) loading = undefined;
    });
    loading = p;
    return p;
  }

  /** Refreshes now when the last one is old enough, then again every `LIMITS_REFRESH_MS`. */
  function schedule(): void {
    cancelTimer();
    if (!open || !live()) return;
    const wait =
      lastRefresh === undefined
        ? 0
        : lastRefresh + LIMITS_REFRESH_MS - clock.now();
    if (wait > 0) {
      timer = clock.setTimeout(() => {
        timer = undefined;
        schedule();
      }, wait);
      return;
    }
    if (refreshing) return;
    refreshing = true;
    lastRefresh = clock.now();
    const startedIn = epoch;
    request(true)
      .catch(() => {})
      .finally(() => {
        if (epoch !== startedIn) return;
        refreshing = false;
        schedule();
      });
  }

  function setOpen(next: boolean): void {
    if (open === next) return;
    open = next;
    if (open) schedule();
    else cancelTimer();
  }

  function observe(env: Envelope): void {
    if (env.op === "limits-changed" && requests > 0) {
      touched.add(limitsKey(env.limits));
    }
  }

  /** Asks again now even when a load is on its way (it began before what changed). */
  function reload(): Promise<Limits[]> {
    const p = request(false).finally(() => {
      if (loading === p) loading = undefined;
    });
    loading = p;
    return p;
  }

  function dispose(): void {
    epoch += 1;
    open = false;
    refreshing = false;
    loading = undefined;
    requests = 0;
    touched.clear();
    cancelTimer();
  }

  return { load, reload, setOpen, observe, dispose };
}
