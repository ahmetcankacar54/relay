import type { FileDiff, Item, Thread } from "../../../shared/sessions";
import type { T } from "@/data/i18n";
import { partitionProjectFiles } from "./paths";
import { reversibleEdits, reversibleStatus } from "./reverse-patch";
import { isActiveThreadState } from "./threads";

export type WorkItem = Extract<
  Item,
  { type: "reasoning" | "tool-call" | "plan" }
>;

export type StandaloneItem = Exclude<
  Item,
  WorkItem | Extract<Item, { type: "turn-summary" }>
>;

export interface WorkGroupEntry {
  kind: "work-group";
  id: string;
  turn: number;
  items: WorkItem[];
  summary?: Extract<Item, { type: "turn-summary" }>;
  finished: boolean;
}

export interface StandaloneEntry {
  kind: "item";
  item: StandaloneItem;
}

export type TimelineEntry = WorkGroupEntry | StandaloneEntry;

/**
 * A message of images only: the page sends the engine a word in place of the text it has not got
 * (`sessions.images.imageOnly`, "(image)"); its images are the message, so that word is not drawn.
 */
export function isImageOnly(
  message: { text: string; attachments: readonly string[] },
  imageOnlyText: string,
): boolean {
  return message.attachments.length > 0 && message.text === imageOnlyText;
}

function isWorkItem(item: Item): item is WorkItem {
  return (
    item.type === "reasoning" ||
    item.type === "tool-call" ||
    item.type === "plan"
  );
}

/**
 * Groups work items (reasoning, tool calls, plans) into work groups per turn.
 * While a turn runs its work group stays open; once the turn ends (has a turn-summary,
 * is an older turn, or the thread is no longer active), the group folds to its summary line.
 */
export function groupTimelineItems(
  items: readonly Item[],
  thread: Pick<Thread, "state" | "turn">,
): TimelineEntry[] {
  const summaryByTurn = new Map<
    number,
    Extract<Item, { type: "turn-summary" }>
  >();
  for (const item of items) {
    if (item.type === "turn-summary") {
      summaryByTurn.set(item.turn, item);
    }
  }

  const threadActive = isActiveThreadState(thread.state);
  const isTurnFinished = (turn: number) =>
    summaryByTurn.has(turn) || !threadActive || turn < thread.turn;

  const entries: TimelineEntry[] = [];
  let currentGroup: WorkGroupEntry | undefined;

  const flushGroup = () => {
    if (currentGroup) {
      entries.push(currentGroup);
      currentGroup = undefined;
    }
  };

  for (const item of items) {
    if (item.type === "turn-summary") {
      continue;
    }
    if (isWorkItem(item)) {
      if (currentGroup && currentGroup.turn === item.turn) {
        currentGroup.items.push(item);
      } else {
        flushGroup();
        currentGroup = {
          kind: "work-group",
          id: `work-${item.turn}-${item.id}`,
          turn: item.turn,
          items: [item],
          finished: isTurnFinished(item.turn),
        };
      }
      continue;
    }
    flushGroup();
    entries.push({ kind: "item", item });
  }
  flushGroup();

  // Attach each turn's summary to the last work group of that turn.
  for (const [turn, summary] of summaryByTurn) {
    for (let i = entries.length - 1; i >= 0; i--) {
      const entry = entries[i];
      if (entry.kind === "work-group" && entry.turn === turn) {
        entry.summary = summary;
        entry.finished = true;
        break;
      }
    }
  }

  return entries;
}

export function formatDuration(durationMs: number, t: T): string {
  const totalSeconds = Math.max(0, Math.round(durationMs / 1000));
  if (totalSeconds < 60) {
    return t("sessions.durationSeconds", { seconds: totalSeconds });
  }
  const minutes = Math.floor(totalSeconds / 60);
  const seconds = totalSeconds % 60;
  if (seconds === 0) {
    return t("sessions.durationMinutes", { minutes });
  }
  return t("sessions.durationMinutesSeconds", { minutes, seconds });
}

export function formatWorkSummary(
  summary: Extract<Item, { type: "turn-summary" }> | undefined,
  items: readonly WorkItem[],
  t: T,
  projectPath?: string,
): string {
  if (summary) {
    const parts = [
      t("sessions.workedFor", { time: formatDuration(summary.durationMs, t) }),
    ];
    if (summary.steps > 0) {
      parts.push(t("sessions.stepCount", { count: summary.steps }));
    }
    if (summary.files.length > 0) {
      const { inside, outside } = partitionProjectFiles(
        summary.files,
        projectPath,
      );
      if (inside.length > 0) {
        parts.push(t("sessions.fileCount", { count: inside.length }));
      }
      if (outside.length > 0) {
        parts.push(
          t("sessions.outsideProjectCount", { count: outside.length }),
        );
      }
    }
    return parts.join(" · ");
  }

  const toolCount = items.filter((item) => item.type === "tool-call").length;
  if (toolCount > 0) {
    return t("sessions.stepCount", { count: toolCount });
  }
  if (items.some((item) => item.type === "plan")) {
    return t("sessions.rolePlan");
  }
  return t("sessions.roleThinking");
}

/**
 * Where each finished turn whose edits the agent reported ends (its tool calls carry diffs; a
 * failed or cancelled call changed nothing): the index of the turn's last entry, mapped to the
 * turn. "Copy reverse patch…" goes after that entry (R4g), when at least one of the turn's
 * edits can go into the patch. Only a turn whose items are all loaded counts (R58): its user
 * message is loaded, and it is not the last loaded turn while later items are not (`moreAfter`),
 * so its reverse patch never misses an edit the page did not load.
 */
export function reversibleTurnEnds(
  entries: readonly TimelineEntry[],
  items: readonly Item[],
  thread: Pick<Thread, "state" | "turn">,
  page: { moreAfter?: boolean; projectPath?: string } = {},
): Map<number, number> {
  const edits = new Map<number, FileDiff[]>();
  const started = new Set<number>();
  let lastTurn = -Infinity;
  for (const item of items) {
    lastTurn = Math.max(lastTurn, item.turn);
    if (item.type === "user-message") started.add(item.turn);
    if (
      item.type === "tool-call" &&
      reversibleStatus(item) &&
      item.diffs.length > 0
    ) {
      edits.set(item.turn, [...(edits.get(item.turn) ?? []), ...item.diffs]);
    }
  }
  const edited = new Set<number>();
  for (const [turn, diffs] of edits) {
    if (reversibleEdits(diffs, page.projectPath).kept.length > 0)
      edited.add(turn);
  }
  const running = isActiveThreadState(thread.state);
  const lastIndex = new Map<number, number>();
  entries.forEach((entry, index) => {
    const turn = entry.kind === "work-group" ? entry.turn : entry.item.turn;
    // A turn still running may report more edits; one cut by the page may have more.
    if (!edited.has(turn) || (running && turn >= thread.turn)) return;
    if (!started.has(turn) || (page.moreAfter && turn >= lastTurn)) return;
    lastIndex.set(turn, index);
  });
  return new Map([...lastIndex].map(([turn, index]) => [index, turn]));
}
