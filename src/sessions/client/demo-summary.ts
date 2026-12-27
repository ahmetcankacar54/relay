import type { Project, Thread } from "../../../shared/sessions";
import type {
  SessionsSummary,
  SessionsSummaryRow,
} from "../../../shared/types";
import { threadSortPriority, waitsForOwner } from "../lib/threads";
import type { Batch } from "./types";

/** The panel lists at most this many sessions; the rest are counted in `more`. */
export const SUMMARY_ROWS = 5;

type Listed = Thread & { state: SessionsSummaryRow["state"] };

const listed = (thread: Thread): thread is Listed =>
  thread.state === "waiting-approval" ||
  thread.state === "waiting-input" ||
  thread.state === "failed";

/**
 * The browser preview's sessions summary, read from the demo engine as the app reads its own
 * (crates/relay-app services/session_summary.rs): archived threads left out, and sub-sessions that
 * do not wait for the owner (their session has their answer); waiting and failed ones listed in the
 * Sessions list's order.
 */
export function demoSessionsSummary(
  projects: readonly Project[],
  threads: readonly Thread[],
): SessionsSummary {
  const names = new Map(projects.map((project) => [project.id, project.name]));
  const shown = threads.filter(
    (thread) => !thread.archived && (!thread.parentId || waitsForOwner(thread)),
  );
  const count = (pick: (thread: Thread) => boolean) =>
    shown.filter(pick).length;
  const rows = shown.filter(listed).sort((a, b) => {
    const rank = threadSortPriority(a.state) - threadSortPriority(b.state);
    if (rank !== 0) return rank;
    if (b.updatedAt !== a.updatedAt) return b.updatedAt - a.updatedAt;
    return a.id < b.id ? -1 : a.id > b.id ? 1 : 0;
  });
  return {
    available: true,
    waiting: count(
      (t) => t.state === "waiting-approval" || t.state === "waiting-input",
    ),
    stuck: count((t) => t.state === "failed"),
    unread: count(
      (t) => t.unread && (t.state === "idle" || t.state === "interrupted"),
    ),
    running: count((t) => t.state === "running" || t.state === "queued"),
    rows: rows.slice(0, SUMMARY_ROWS).map((thread) => ({
      threadId: thread.id,
      agent: thread.agent,
      project: names.get(thread.projectId) ?? "",
      title: thread.title,
      state: thread.state,
      since: thread.updatedAt,
    })),
    more: Math.max(0, rows.length - SUMMARY_ROWS),
  };
}

/**
 * Whether a batch of the demo engine's stream can change the summary: a resync, or a thread or
 * project that changed. Item and text changes never do.
 */
export function demoSummaryMayChange(batch: Batch): boolean {
  if (!Array.isArray(batch)) return true;
  return batch.some(
    ({ op }) => op.startsWith("thread-") || op.startsWith("project-"),
  );
}
