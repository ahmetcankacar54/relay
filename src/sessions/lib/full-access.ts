// Full access is confirmed for one message. A message that waits in a thread's queue with full
// access must be confirmed again before it runs, so the page asks the owner first instead of
// letting the engine refuse.

import type { Message, ThreadState } from "../../../shared/sessions";
import { isActiveThreadState } from "./threads";

/**
 * The engine's sentence when the message that would run next waits with full access
 * (`thread.resume` without `full`, or `thread.send` behind such a message).
 */
export const WAITING_FULL_ACCESS_REFUSAL =
  "The next message asks for full access. Confirm full access again to run it.";

/**
 * The engine's sentence when `thread.resume { full: true, messageId }` names a message that is no
 * longer the first waiting one asking for full access: the confirm was for another message.
 */
export const WAITING_MESSAGE_CHANGED =
  "The waiting message changed; look at it again.";

/** How many characters of the waiting message the confirm quotes. */
export const WAITING_QUOTE_CHARS = 120;

/**
 * The message that would run next when it is a waiting one that asks for full access: the first
 * entry of the thread's queue, while the thread is not running. Otherwise nothing.
 */
export function waitingFullAccessMessage(
  state: ThreadState | undefined,
  queued: readonly Message[],
): Message | undefined {
  if (state === undefined || isActiveThreadState(state)) return undefined;
  const next = queued[0];
  return next !== undefined && next.options.access === "full"
    ? next
    : undefined;
}

/** Whether an error's text is the engine's refusal for a waiting full-access message. */
export function isWaitingFullAccessRefusal(message: string): boolean {
  return message.includes(WAITING_FULL_ACCESS_REFUSAL);
}

/** Whether an error's text is the engine's refusal for a confirm whose message changed. */
export function isWaitingMessageChangedRefusal(message: string): boolean {
  return message.includes(WAITING_MESSAGE_CHANGED);
}

/** The first `max` characters of a message (whole code points), with "…" when there is more. */
export function quoteStart(text: string, max = WAITING_QUOTE_CHARS): string {
  const chars = [...text.trim()];
  if (chars.length <= max) return chars.join("");
  return `${chars.slice(0, max).join("")}…`;
}
