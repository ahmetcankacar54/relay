// The script words a turn plays, one per line of the message (`say`, `think`, `run`, `edit`,
// `ask`, `undelivered`, `question`, `title`, `limit`, `search stress`, `projects stress`, `long`,
// `images`, `pause`, `commands`, `fail`, `big`, `wait`), as the engine's FakeProvider reads them
// (`projects stress`, `long`, `images`, `undelivered`, `pause`, `commands` and `limit gone` are the
// demo's own: one for a list with many projects, one to measure a long
// session, one to change an agent's capabilities as a real agent's can change by itself, one for
// an allow the agent never gets, one to wait a while so something can be opened first, one for
// commands a turn leaves running, and one for an entry the engine says is gone). A message with the
// word "delegate" plays none of these itself: it gives them to another agent (demo-delegation.ts).

import type {
  Agent,
  ApprovalChoice,
  Failure,
  Limits,
  Thread,
} from "../../../shared/sessions";
import {
  demoEditApproval,
  demoEditsApproval,
  demoRealApproval,
} from "./demo-approvals";
import {
  clone,
  newId,
  parkTurn,
  type ActiveTurn,
  type DemoState,
  type TurnEnd,
} from "./demo-engine";
import { givesWork, type GivenWork } from "./demo-delegation";
import { limitWord, stressLimits } from "./demo-limits";
import { longSessionItems } from "./demo-long";
import { stressProjects } from "./demo-projects";
import type { DemoRecords } from "./demo-records";
import { stressSessions } from "./demo-search";

function buildFailure(className: string): Failure {
  switch (className) {
    case "usage-limit":
      return {
        class: "usage-limit",
        text: "Usage limit reached",
        resetsAt: Date.now() + 3_600_000,
      };
    case "signed-out":
      return { class: "signed-out", text: "Signed out" };
    case "provider":
      return { class: "provider", text: "Provider error" };
    case "transport":
      return { class: "transport", text: "Transport error" };
    case "permission":
      return { class: "permission", text: "Permission denied" };
    case "validation":
      return { class: "validation", text: "Validation error" };
    default:
      return { class: "unknown", text: `Failed: ${className}` };
  }
}

/** The parts of the turn machine a script plays through. */
export interface DemoScriptTurns {
  waitStep(active: ActiveTurn): Promise<boolean>;
  waitUntilStopped(active: ActiveTurn): Promise<void>;
  streamText(active: ActiveTurn, text: string, reasoning: boolean): boolean;
  finishTurn(
    threadId: string,
    token: number,
    end: TurnEnd,
    suppressAutoStart?: boolean,
  ): void;
  giveWork(parent: Thread, turn: number, text: string): GivenWork;
}

export function createDemoScript(
  s: DemoState,
  records: DemoRecords,
  turns: DemoScriptTurns,
) {
  const {
    projects,
    threads,
    itemsByThread,
    queuedByThread,
    autoTitled,
    limitsList,
  } = s;
  const { unreadUnlessInView, emit, appendItem, updateItem, appendChunk } =
    records;
  const { waitStep, waitUntilStopped, streamText, finishTurn, giveWork } =
    turns;

  /** A turn that gives its work to another agent, waits for it and says how it went. */
  async function runDelegatingTurn(
    active: ActiveTurn,
    thread: Thread,
    text: string,
  ): Promise<void> {
    const interrupted = () =>
      finishTurn(active.threadId, active.token, { kind: "interrupted" });
    if (await waitStep(active)) return interrupted();
    if (streamText(active, "I am giving this to another agent.", false))
      return interrupted();
    if (await waitStep(active)) return interrupted();
    const work = giveWork(thread, active.turn, text);
    const end = await Promise.race([work.ended, waitUntilStopped(active)]);
    if (end === undefined || active.stopped || s.shutDown) {
      work.stop();
      return interrupted();
    }
    const said =
      end === "completed"
        ? "It is done, and I checked it."
        : "It did not finish. I left the rest as it was.";
    if ((await waitStep(active)) || streamText(active, said, false))
      return interrupted();
    finishTurn(active.threadId, active.token, { kind: "completed" });
  }

  async function runScriptedTurn(
    active: ActiveTurn,
    text: string,
  ): Promise<void> {
    if (active.stopped || s.shutDown) {
      finishTurn(active.threadId, active.token, { kind: "interrupted" });
      return;
    }

    const thread = threads.get(active.threadId);
    if (!thread) return;
    if (!thread.nativeId) {
      s.nextNative += 1;
      const withNative: Thread = {
        ...thread,
        nativeId: `fake-${s.nextNative}`,
        updatedAt: Date.now(),
      };
      threads.set(active.threadId, withNative);
      emit({ op: "thread-upsert", thread: withNative });
    }

    if (givesWork(thread, text)) {
      await runDelegatingTurn(active, thread, text);
      return;
    }

    for (const rawLine of text.split(/\r?\n/)) {
      const line = rawLine.trim();
      if (!line) continue;
      if (await waitStep(active)) {
        finishTurn(active.threadId, active.token, { kind: "interrupted" });
        return;
      }

      if (line === "wait") {
        await waitUntilStopped(active);
        finishTurn(active.threadId, active.token, { kind: "interrupted" });
        return;
      } else if (line.startsWith("say ")) {
        if (streamText(active, line.slice(4), false)) {
          finishTurn(active.threadId, active.token, { kind: "interrupted" });
          return;
        }
      } else if (line.startsWith("think ")) {
        if (streamText(active, line.slice(6), true)) {
          finishTurn(active.threadId, active.token, { kind: "interrupted" });
          return;
        }
      } else if (line.startsWith("run ")) {
        const cmd = line.slice(4).trim();
        const item = appendItem(
          active.threadId,
          active.turn,
          {
            type: "tool-call",
            tool: "command",
            title: cmd,
            input: cmd,
            truncated: false,
            diffs: [],
          },
          "in-progress",
        );
        active.itemIds.push(item.id);
        const chunks = [`$ ${cmd}\n`, "running...\n", "done\n"];
        let fullOutput = "";
        for (const chunk of chunks) {
          if (active.stopped || s.shutDown) {
            finishTurn(active.threadId, active.token, { kind: "interrupted" });
            return;
          }
          fullOutput += chunk;
          appendChunk(active.threadId, item.id, "output", chunk);
        }
        updateItem(active.threadId, item.id, (prev) => ({
          ...prev,
          status: "completed",
          type: "tool-call",
          tool: "command",
          title: cmd,
          input: cmd,
          output: fullOutput,
          truncated: false,
          exitCode: 0,
          diffs: [],
        }));
      } else if (line.startsWith("edit ")) {
        const path = line.slice(5).trim();
        const item = appendItem(
          active.threadId,
          active.turn,
          {
            type: "tool-call",
            tool: "edit",
            title: `edit ${path}`,
            input: path,
            truncated: false,
            diffs: [],
          },
          "in-progress",
        );
        active.itemIds.push(item.id);
        updateItem(active.threadId, item.id, (prev) => ({
          ...prev,
          status: "completed",
          type: "tool-call",
          tool: "edit",
          title: `edit ${path}`,
          input: path,
          truncated: false,
          diffs: [
            {
              path,
              patch: `--- a/${path}\n+++ b/${path}\n@@ -1 +1 @@\n-old\n+new\n`,
              added: 1,
              removed: 1,
              exact: true,
            },
          ],
        }));
      } else if (line.startsWith("ask ") || line.startsWith("undelivered ")) {
        // `undelivered <tool>` asks as `ask` does, and an allow never reaches the agent: as the
        // engine does then, the answered card comes back cancelled with no decision and the turn
        // fails with the sentence of the thread's agent (providers/claude.rs, codex.rs).
        const lost = line.startsWith("undelivered ");
        const arg = line.slice(lost ? 12 : 4).trim();
        // `ask edit` and `ask edits` ask for a file change, with its diffs; `ask codex-edit`,
        // `codex-new`, `write`, `part`, `agy-edit` and `cut` for one shaped as real agents send;
        // `ask paths` for one whose paths must be shown exactly as sent.
        const root =
          projects.get(threads.get(active.threadId)?.projectId ?? "")?.path ??
          "/tmp/demo";
        const change =
          arg === "edit"
            ? demoEditApproval(root)
            : arg === "edits"
              ? demoEditsApproval(root)
              : demoRealApproval(arg, root);
        const tool = change?.tool ?? arg;
        const item = appendItem(
          active.threadId,
          active.turn,
          {
            type: "approval",
            tool,
            detail: change?.detail ?? `Allow ${tool}?`,
            diffs: change?.diffs ?? [],
            options: [
              { id: "allow-once", choice: "allow-once" },
              { id: "allow-session", choice: "allow-session" },
              { id: "deny", choice: "deny" },
            ],
          },
          "in-progress",
        );
        active.itemIds.push(item.id);
        const choice = await new Promise<ApprovalChoice | null>((resolve) => {
          if (active.stopped || s.shutDown) {
            resolve(null);
            return;
          }
          active.pendingApprovals.set(item.id, resolve);
          const current = threads.get(active.threadId);
          if (current) {
            const waiting: Thread = unreadUnlessInView({
              ...current,
              state: "waiting-approval",
              updatedAt: Date.now(),
            });
            threads.set(active.threadId, waiting);
            emit({ op: "thread-upsert", thread: waiting });
          }
        });
        if (choice === null) {
          finishTurn(active.threadId, active.token, { kind: "interrupted" });
          return;
        }
        if (choice === "deny") {
          finishTurn(active.threadId, active.token, {
            kind: "failed",
            failure: {
              class: "permission",
              text: `Permission denied for ${tool}`,
            },
          });
          return;
        }
        if (lost) {
          updateItem(active.threadId, item.id, (prev) => {
            if (prev.type !== "approval") return prev;
            const taken = { ...prev, status: "cancelled" as const };
            delete taken.decision;
            return taken;
          });
          finishTurn(active.threadId, active.token, {
            kind: "failed",
            failure: {
              class: "transport",
              text:
                threads.get(active.threadId)?.agent === "claude"
                  ? "Relay could not pass your permission to Claude Code, so nothing was allowed and the turn ended."
                  : "Relay could not pass your answer to Codex, so nothing was allowed and the turn ended.",
            },
          });
          return;
        }
      } else if (line.startsWith("question ")) {
        const prompt = line.slice(9).trim();
        const item = appendItem(
          active.threadId,
          active.turn,
          {
            type: "question",
            prompt,
            choices: ["yes", "no"],
          },
          "in-progress",
        );
        active.itemIds.push(item.id);
        const answer = await new Promise<string | null>((resolve) => {
          if (active.stopped || s.shutDown) {
            resolve(null);
            return;
          }
          active.pendingQuestions.set(item.id, resolve);
          const current = threads.get(active.threadId);
          if (current) {
            const waiting: Thread = unreadUnlessInView({
              ...current,
              state: "waiting-input",
              updatedAt: Date.now(),
            });
            threads.set(active.threadId, waiting);
            emit({ op: "thread-upsert", thread: waiting });
          }
        });
        if (answer === null) {
          finishTurn(active.threadId, active.token, { kind: "interrupted" });
          return;
        }
        if (streamText(active, answer, false)) {
          finishTurn(active.threadId, active.token, { kind: "interrupted" });
          return;
        }
      } else if (line.startsWith("title ")) {
        const nextTitle = line.slice(6).trim();
        const current = threads.get(active.threadId);
        if (
          nextTitle &&
          current &&
          (!current.title.trim() || autoTitled.has(active.threadId))
        ) {
          autoTitled.delete(active.threadId);
          const renamed: Thread = {
            ...current,
            title: nextTitle,
            updatedAt: Date.now(),
          };
          threads.set(active.threadId, renamed);
          emit({ op: "thread-upsert", thread: renamed });
        }
      } else if (/^commands \d+$/.test(line)) {
        // `commands <n>`: the turn leaves n commands running in the background, as Codex says
        // when its turn ends (0: none, so the thread leaves the field out).
        const count = Number.parseInt(line.slice(9), 10);
        const current = threads.get(active.threadId);
        if (current) {
          const next: Thread = { ...current, updatedAt: Date.now() };
          if (count > 0) next.backgroundCommands = count;
          else delete next.backgroundCommands;
          threads.set(active.threadId, next);
          emit({ op: "thread-upsert", thread: next });
        }
      } else if (/^pause \d+$/.test(line)) {
        // `pause <ms>`: waits that long (at most ten seconds), or until the turn is stopped.
        const ms = Math.min(Number.parseInt(line.slice(6), 10), 10_000);
        await new Promise((resolve) => setTimeout(resolve, ms));
        if (active.stopped || s.shutDown) {
          finishTurn(active.threadId, active.token, { kind: "interrupted" });
          return;
        }
      } else if (line === "limit gone") {
        // As the engine's removal form of `limits-changed` (G6b): the thread's entry is gone and
        // only named.
        const current = threads.get(active.threadId);
        const index = current
          ? limitsList.findIndex((entry) =>
              current.agent === "claude"
                ? entry.agent === "claude" &&
                  entry.accountId === current.accountId
                : entry.agent === current.agent,
            )
          : -1;
        if (index >= 0) {
          const [gone] = limitsList.splice(index, 1);
          // A Claude account's entry goes when the account is removed from Relay.
          if (gone.agent === "claude" && gone.accountId !== undefined) {
            s.removedAccounts.add(gone.accountId);
          }
          emit({
            op: "limits-changed",
            limits: {
              agent: gone.agent,
              source: gone.source,
              ...(gone.accountId !== undefined
                ? { accountId: gone.accountId }
                : {}),
              windows: [],
              stale: false,
            },
            removed: true,
          });
        }
      } else if (line === "limit" || line.startsWith("limit ")) {
        // As the engine's `limits-changed`: the thread's entry changes and is sent to every
        // subscriber. `limit stress` adds twelve accounts at the edges and puts Codex and
        // Antigravity at theirs; the sample accounts stay.
        const argument = line.slice(5).trim();
        const current = threads.get(active.threadId);
        const changed =
          argument === "stress"
            ? stressLimits(Date.now())
            : current
              ? [
                  limitWord(
                    limitsList,
                    current.agent,
                    current.accountId,
                    argument,
                    Date.now(),
                  ),
                ].filter((entry): entry is Limits => entry !== undefined)
              : [];
        for (const entry of changed) {
          const key = (e: Limits) =>
            `${e.agent}:${e.source}:${e.accountId ?? ""}`;
          const index = limitsList.findIndex((e) => key(e) === key(entry));
          if (index < 0) limitsList.push(entry);
          else limitsList[index] = entry;
          emit({ op: "limits-changed", limits: clone(entry) });
        }
      } else if (line === "search stress") {
        // Sixty sessions to search through, in this thread's project; the fifth one long enough
        // that its match is pages back from its end.
        const current = threads.get(active.threadId);
        if (current) {
          const made = stressSessions(current.projectId, Date.now(), newId);
          for (const [n, thread] of made.threads.entries()) {
            threads.set(thread.id, thread);
            itemsByThread.set(thread.id, []);
            queuedByThread.set(thread.id, []);
            const message = made.messages[n];
            const item = appendItem(
              thread.id,
              1,
              { type: "user-message", text: message.text, attachments: [] },
              "completed",
              false,
            );
            item.createdAt = message.at;
            item.updatedAt = message.at;
            if (n === 4) {
              for (let k = 1; k <= 450; k += 1) {
                appendItem(
                  thread.id,
                  1,
                  {
                    type: "assistant-message",
                    text: `Line ${k}.`,
                    truncated: false,
                  },
                  "completed",
                  false,
                );
              }
            }
            emit({ op: "thread-upsert", thread: clone(thread) });
          }
        }
      } else if (line === "projects stress") {
        const made = stressProjects(
          [...projects.keys()],
          threads.size,
          Date.now(),
          newId,
        );
        for (const project of made.projects) {
          projects.set(project.id, project);
          emit({ op: "project-upsert", project: clone(project) });
        }
        for (const thread of made.threads) {
          threads.set(thread.id, thread);
          itemsByThread.set(thread.id, []);
          queuedByThread.set(thread.id, []);
          if (thread.state === "running") parkTurn(s, thread, finishTurn);
          emit({ op: "thread-upsert", thread: clone(thread) });
        }
      } else if (/^long \d+$/.test(line)) {
        // A new session of that many items in this thread's project, to open and scroll.
        const current = threads.get(active.threadId);
        const count = Math.min(Number.parseInt(line.slice(5), 10), 20_000);
        if (current) {
          const now = Date.now();
          const items = longSessionItems(count);
          const thread: Thread = {
            id: newId(),
            projectId: current.projectId,
            agent: "codex",
            title: `Long session of ${count} items`,
            access: "edit",
            state: "idle",
            unread: false,
            pinned: false,
            archived: false,
            turn: items[items.length - 1]?.turn ?? 0,
            createdAt: now - 60_000,
            updatedAt: now - 60_000,
          };
          threads.set(thread.id, thread);
          itemsByThread.set(thread.id, []);
          queuedByThread.set(thread.id, []);
          for (const { turn, kind } of items) {
            appendItem(thread.id, turn, kind, "completed", false);
          }
          emit({ op: "thread-upsert", thread: clone(thread) });
        }
      } else if (/^images (claude|codex|antigravity) (on|off)$/.test(line)) {
        // `images <agent> on|off`: the agent takes images from now on, or none, and every
        // subscriber is told the agents changed, as the engine's `agents-changed`.
        const [, agent, state] = line.split(" ");
        s.images.set(agent as Agent, state === "on");
        emit({ op: "agents-changed" });
      } else if (line.startsWith("fail ")) {
        finishTurn(active.threadId, active.token, {
          kind: "failed",
          failure: buildFailure(line.slice(5).trim()),
        });
        return;
      } else if (
        line.startsWith("big ") &&
        /^\d+$/.test(line.slice(4).trim())
      ) {
        const kib = Number.parseInt(line.slice(4).trim(), 10);
        const item = appendItem(
          active.threadId,
          active.turn,
          {
            type: "tool-call",
            tool: "command",
            title: `big ${kib}`,
            input: `big ${kib}`,
            truncated: false,
            diffs: [],
          },
          "in-progress",
        );
        active.itemIds.push(item.id);
        const block = "x".repeat(1024);
        for (let i = 0; i < kib; i++) {
          if (active.stopped || s.shutDown) {
            finishTurn(active.threadId, active.token, { kind: "interrupted" });
            return;
          }
          appendChunk(active.threadId, item.id, "output", block);
        }
      } else if (streamText(active, line, false)) {
        finishTurn(active.threadId, active.token, { kind: "interrupted" });
        return;
      }
    }

    finishTurn(active.threadId, active.token, { kind: "completed" });
  }

  return { runScriptedTurn };
}
