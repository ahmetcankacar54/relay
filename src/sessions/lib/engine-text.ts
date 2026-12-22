// Sentences that reach the page from the engine in English: the text of a notice, the text of a
// failed turn, and the message of a refused call. The page words those it knows in its own
// language, as `full-access.ts` does for the full-access refusal: a notice by its code, anything
// else by the engine's stable sentence. A sentence the page does not know is shown as the engine
// wrote it (it may carry the words of an agent's own CLI).
//
// The sentences are the engine's (crates/relay-agents/src): when one changes there, it changes
// here, or the page shows the new one as it is until it does.

import type { Agent, Item } from "../../../shared/sessions";
import type { MessageId, T } from "@/data/i18n";
import { COMMIT_SENTENCES, type CommitSentenceId } from "./commit";
import { megabytes, wholeNumber, type ImageRefusal } from "./images";
import { RESTORE_SENTENCES, type RestoreSentenceId } from "./restore";
import { WORKTREE_SENTENCES, type WorktreeSentenceId } from "./worktree";

/** An image refusal in the page's words. */
export function imageRefusalText(
  refusal: ImageRefusal,
  t: T,
  language: string,
): string {
  switch (refusal.kind) {
    case "type":
      return t("sessions.images.refusedType");
    case "header":
      return t("sessions.images.refusedHeader");
    case "size":
      return t("sessions.images.refusedSize", {
        size: megabytes(refusal.limit, language),
      });
    case "agent-size":
      return t("sessions.images.refusedAgentSize", {
        size: megabytes(refusal.limit, language),
      });
    case "side":
      return t("sessions.images.refusedSide", {
        max: wholeNumber(refusal.limit, language),
      });
    case "pixels":
      return t("sessions.images.refusedPixels", {
        max: wholeNumber(refusal.limit, language),
      });
    case "animated":
      return t("sessions.images.refusedAnimated");
    case "count":
      return t("sessions.images.refusedCount", {
        max: wholeNumber(refusal.limit, language),
      });
    case "no-images":
      return t("sessions.images.noImages");
  }
}

/** The engine's name for each agent, as its sentences write it. */
const ENGINE_AGENT_NAMES = "Claude Code|Codex|Antigravity";

function agentName(agent: Agent, t: T): string {
  return agent === "claude"
    ? t("sessions.agentClaude")
    : agent === "codex"
      ? t("sessions.agentCodex")
      : t("sessions.agentAntigravity");
}

function agentNamed(name: string): Agent | undefined {
  return name === "Claude Code"
    ? "claude"
    : name === "Codex"
      ? "codex"
      : name === "Antigravity"
        ? "antigravity"
        : undefined;
}

/** "10" or "2.5" as the engine writes megabytes, in bytes. */
const MB = (text: string) => Math.round(Number(text) * 1024 * 1024);
/** "8,192" as the engine writes a whole number. */
const whole = (text: string) => Number(text.replace(/,/g, ""));

// The engine's notice sentences that share a code (`approval-not-shown`).
const APPROVAL_TOO_LARGE =
  "The agent asked to do something too large to show in full, so Relay refused it without asking. Choose “Can edit” for a message to let it make large changes without asking.";
const APPROVAL_EMPTY =
  "The agent asked for permission without saying what for, so Relay refused it without asking.";
const APPROVAL_NO_ALLOW =
  "Codex asked for an approval that offered no way to allow it, so Relay declined it.";
const APPROVAL_FILE_CHANGE =
  "Codex asked to change files in a way Relay cannot show in full, so Relay refused it without asking.";

/** The start of a `continue-failed` notice's text; the engine's reason follows it
 * (engine/continuation.rs `CONTINUE_FAILED_TEXT`). */
const CONTINUE_FAILED = "This session did not continue when its limit renewed.";

/**
 * A notice in the page's words, by its code. `agent` is the thread's: the engine names it in an
 * import's notice. An unknown code shows the engine's text.
 */
export function noticeText(
  item: Extract<Item, { type: "notice" }>,
  t: T,
  agent?: Agent,
  language = "en",
): string {
  const named = agent ?? noticeAgent(item.text);
  switch (item.code) {
    // A message whose full access a phone confirmed, while that phone may not use it now.
    case "held-full-confirmed":
      return t("sessions.noticeHeldFullConfirmed");
    // A waiting message a phone asked to run, which that phone may not run when it would start.
    case "held-resumer":
      return t("sessions.noticeHeldResumer");
    // A continuation that could not run when the limit renewed: the page's start, then the
    // engine's reason as the page words its other refusals.
    case "continue-failed": {
      const text = item.text.trim();
      if (!text.startsWith(CONTINUE_FAILED)) return item.text;
      const reason = text.slice(CONTINUE_FAILED.length).trim();
      const start = t("sessions.noticeContinueFailed");
      return reason ? `${start} ${engineText(reason, t, language)}` : start;
    }
    case "stopped":
      return t("sessions.noticeStopped");
    case "not-allowed":
      return t("sessions.noticeNotAllowed");
    // A message a phone queued that may not run now, or whose phone is gone (C1a-2).
    case "held-hidden":
      return t("sessions.noticeHeldHidden");
    case "held-full":
      return t("sessions.noticeHeldFull");
    case "held-unchecked":
      return t("sessions.noticeHeldUnchecked");
    case "sender-gone":
      return t("sessions.noticeSenderGone");
    case "compacted":
      return t("sessions.noticeCompacted");
    case "stop-left-running":
      return t("sessions.noticeStopLeftRunning");
    case "approval-not-delivered":
      return t("sessions.noticeApprovalNotDelivered");
    case "approval-not-shown":
      switch (item.text) {
        case APPROVAL_TOO_LARGE:
          return t("sessions.noticeApprovalTooLarge", {
            mode: t("sessions.accessEdit"),
          });
        case APPROVAL_EMPTY:
          return t("sessions.noticeApprovalEmpty");
        case APPROVAL_NO_ALLOW:
          return t("sessions.noticeApprovalNoAllow");
        case APPROVAL_FILE_CHANGE:
          return t("sessions.noticeApprovalFileChange");
        default:
          return t("sessions.noticeApprovalNotShown");
      }
    case "imported":
      return named
        ? t("sessions.noticeImported", { agent: agentName(named, t) })
        : item.text;
    case "imported-unread":
      return named
        ? t("sessions.noticeImportedUnread", { agent: agentName(named, t) })
        : item.text;
    default:
      return item.text;
  }
}

/** The agent an import's notice names, when the thread's is not at hand. */
function noticeAgent(text: string): Agent | undefined {
  const match = new RegExp(`\\b(${ENGINE_AGENT_NAMES})\\b`).exec(text);
  return match ? agentNamed(match[1]) : undefined;
}

type Wording = (match: RegExpExecArray, t: T, language: string) => string;

/** The engine's sentences of refused calls and failed turns the page has its own words for. */
const SENTENCES: ReadonlyArray<[RegExp, Wording]> = [
  // Refused calls (crates/relay-agents/src/api.rs and engine/*.rs).
  [/^Not found\.$/, (_, t) => t("sessions.engine.notFound")],
  [
    /^This question is no longer open\.$/,
    (_, t) => t("sessions.engine.questionClosed"),
  ],
  [
    /^That item is not waiting for an answer\.$/,
    (_, t) => t("sessions.engine.notWaiting"),
  ],
  [
    /^Approval choice is not one of the offered options\.$/,
    (_, t) => t("sessions.engine.choiceNotOffered"),
  ],
  [
    /^The sessions engine is shut down\.$/,
    (_, t) => t("sessions.engine.shutDown"),
  ],
  [/^The sessions store is busy\.$/, (_, t) => t("sessions.engine.storeBusy")],
  [
    /^Access mode is not offered by this agent\.$/,
    (_, t) => t("sessions.engine.accessNotOffered"),
  ],
  [
    /^This agent requires an account\.$/,
    (_, t) => t("sessions.engine.accountRequired"),
  ],
  [/^Unknown account\.$/, (_, t) => t("sessions.engine.unknownAccount")],
  [
    /^This agent does not take an account\.$/,
    (_, t) => t("sessions.engine.noAccount"),
  ],
  [
    /^This account is not allowed on a phone\.$/,
    (_, t) => t("sessions.engine.accountNotOnPhone"),
  ],
  [
    /^Full access is not allowed from this device\.$/,
    (_, t) => t("sessions.engine.fullNotOnDevice"),
  ],
  // A removed device that still acts (engine/mod.rs `DEVICE_GONE_TEXT`), and the device gate's
  // refusals a phone can see (devices.rs).
  [
    /^This device is not paired any more\.$/,
    (_, t) => t("sessions.engine.deviceGone"),
  ],
  [/^This name is not served\.$/, (_, t) => t("sessions.engine.notServed")],
  [
    /^This request did not come from Relay's page\.$/,
    (_, t) => t("sessions.engine.otherSite"),
  ],
  [/^This device is not paired\.$/, (_, t) => t("sessions.engine.notPaired")],
  [
    /^That pairing code is not valid any more\.$/,
    (_, t) => t("sessions.engine.codeRefused"),
  ],
  [
    /^The request must carry a pairing code and a name\.$/,
    (_, t) => t("sessions.engine.pairNeedsName"),
  ],
  [
    /^Relay could not pair this device now\. Try again\.$/,
    (_, t) => t("sessions.engine.pairBusy"),
  ],
  // A project's folder Relay does not use (engine/phone.rs), and why Continue starts nothing
  // (engine/messages.rs).
  [
    /^This folder is Relay's own data folder, holds it or lies inside it, so Relay does not run sessions in it\.$/,
    (_, t) => t("sessions.engine.dataFolder"),
  ],
  [
    /^This project's folder no longer leads where it led when the project was added, so Relay does not use it\. Remove the project and add it again\.$/,
    (_, t) => t("sessions.engine.folderMoved"),
  ],
  [
    /^This folder is Relay's own data folder or lies inside it, so it cannot be a project\.$/,
    (_, t) => t("sessions.engine.insideDataFolder"),
  ],
  [
    /^This project's folder is Relay's own data folder, holds it or lies inside it, so it cannot be opened to phones\.$/,
    (_, t) => t("sessions.engine.phoneDataFolder"),
  ],
  [
    /^A message sent from a phone waits here and does not run, because this session is not open to phones now\. Remove it, or open the session to phones again\.$/,
    (_, t) => t("sessions.noticeHeldHidden"),
  ],
  [
    /^A message sent from a phone asks for full access, which that phone may not use now, so it waits here and does not run\. Remove it, or let that phone use full access\.$/,
    (_, t) => t("sessions.noticeHeldFull"),
  ],
  [
    /^A message sent from a phone waits here and does not run, because Relay cannot check yet that the phone is still paired\. Continue the session once phone access is on, or remove it\.$/,
    (_, t) => t("sessions.noticeHeldUnchecked"),
  ],
  [
    /^A message whose full access was confirmed from a phone waits here and does not run, because that phone may not use full access now\. Confirm full access on this computer, or remove the message\.$/,
    (_, t) => t("sessions.noticeHeldFullConfirmed"),
  ],
  [
    /^A phone asked this session to go on, but that phone may not run its waiting message now, so the message waits here\. Continue the session on this computer, or remove the message\.$/,
    (_, t) => t("sessions.noticeHeldResumer"),
  ],
  // Commands a turn left running, and continuing when a limit renews (engine/commands.rs,
  // providers/codex.rs, engine/continuation.rs).
  [
    /^A turn is running in this session\. Stop it to end its commands\.$/,
    (_, t) => t("sessions.engine.commandsTurnRunning"),
  ],
  [
    /^Relay could not end the commands this session left running in Codex\.$/,
    (_, t) => t("sessions.engine.commandsNotEndedCodex"),
  ],
  [
    /^Relay could not end the commands this session left running\.$/,
    (_, t) => t("sessions.engine.commandsNotEnded"),
  ],
  [
    /^This session did not stop at a usage limit that says when it renews\.$/,
    (_, t) => t("sessions.engine.notAtLimit"),
  ],
  [
    /^Nothing in this session waits to continue\.$/,
    (_, t) => t("sessions.engine.nothingToContinue"),
  ],
  // Why a continuation ran nothing, after the `continue-failed` notice's start.
  [
    /^The message it was to run no longer waits\.$/,
    (_, t) => t("sessions.engine.continueGone"),
  ],
  [
    /^Another message now waits before the one it was to run\.$/,
    (_, t) => t("sessions.engine.continueNotNext"),
  ],
  [
    /^The message whose turn hit the limit is no longer the last one that ran\.$/,
    (_, t) => t("sessions.engine.continueRetryGone"),
  ],
  [
    /^The session was already running\.$/,
    (_, t) => t("sessions.engine.continueBusy"),
  ],
  [
    /^The next message asks for full access\. Confirm full access again to run it\.$/,
    (_, t) => t("sessions.engine.confirmFullAgain"),
  ],
  [
    /^The waiting message changed; look at it again\.$/,
    (_, t) => t("sessions.engine.waitingMessageChanged"),
  ],
  [
    /^A session can hold at most (\d+) waiting messages\. Wait for some of them to run, or remove some\.$/,
    (m, t, language) =>
      t("sessions.engine.queueFull", {
        max: wholeNumber(Number(m[1]), language),
      }),
  ],
  [
    /^No provider is registered for this agent\.$/,
    (_, t) => t("sessions.engine.noProvider"),
  ],
  [
    /^Project path must be absolute and point to an existing folder\.$/,
    (_, t) => t("sessions.engine.projectPath"),
  ],
  [
    /^Message text must be between 1 and (\d+) characters\.$/,
    (m, t, language) =>
      t("sessions.engine.messageLength", {
        max: wholeNumber(Number(m[1]), language),
      }),
  ],
  [
    /^Sessions started elsewhere can be continued only on this computer\.$/,
    (_, t) => t("sessions.engine.desktopOnly"),
  ],
  [
    /^This agent cannot continue a session started elsewhere\.$/,
    (_, t) => t("sessions.engine.noImport"),
  ],
  [/^That is not a session id\.$/, (_, t) => t("sessions.engine.notASession")],
  // A model or effort that is not one (engine/mod.rs).
  [/^That is not a model name\.$/, (_, t) => t("sessions.engine.notAModel")],
  [
    /^That is not an effort level\.$/,
    (_, t) => t("sessions.engine.notAnEffort"),
  ],
  [
    /^This session is already a thread here \([^)]*\)\.$/,
    (_, t) => t("sessions.engine.alreadyHere"),
  ],
  // Images (crates/relay-agents/src/images.rs, engine/attachments.rs, http.rs).
  [
    /^An image can be at most ([\d.]+) MB\.$/,
    (m, t, language) =>
      imageRefusalText({ kind: "size", limit: MB(m[1]) }, t, language),
  ],
  [
    /^Only PNG, JPEG, GIF and WebP images can be added\.$/,
    (_, t, language) => imageRefusalText({ kind: "type" }, t, language),
  ],
  [
    /^The image could not be read\.$/,
    (_, t, language) => imageRefusalText({ kind: "header" }, t, language),
  ],
  [
    /^Animated images cannot be added\.$/,
    (_, t, language) => imageRefusalText({ kind: "animated" }, t, language),
  ],
  [
    /^An image can be at most ([\d,]+) pixels on a side\.$/,
    (m, t, language) =>
      imageRefusalText({ kind: "side", limit: whole(m[1]) }, t, language),
  ],
  [
    /^An image can have at most ([\d,]+) pixels in all\.$/,
    (m, t, language) =>
      imageRefusalText({ kind: "pixels", limit: whole(m[1]) }, t, language),
  ],
  [
    new RegExp(
      `^(?:${ENGINE_AGENT_NAMES}) takes images of at most ([\\d.]+) MB\\.$`,
    ),
    (m, t, language) =>
      imageRefusalText({ kind: "agent-size", limit: MB(m[1]) }, t, language),
  ],
  [
    new RegExp(`^(?:${ENGINE_AGENT_NAMES}) does not take images\\.$`),
    (_, t, language) => imageRefusalText({ kind: "no-images" }, t, language),
  ],
  [
    /^A message can carry at most (\d+) images\.$/,
    (m, t, language) =>
      imageRefusalText({ kind: "count", limit: Number(m[1]) }, t, language),
  ],
  [
    /^A message cannot carry the same image twice\.$/,
    (_, t) => t("sessions.engine.sameImageTwice"),
  ],
  [
    /^This image belongs to a sent message, so it cannot be removed\.$/,
    (_, t) => t("sessions.engine.imageOwned"),
  ],
  [
    /^This thread already holds (\d+) images that are not sent\. Send or remove some first\.$/,
    (m, t, language) =>
      t("sessions.engine.unsentInThread", {
        count: wholeNumber(Number(m[1]), language),
      }),
  ],
  [
    /^Relay already holds (\d+) MB of images that are not sent\. Send or remove some first\.$/,
    (m, t, language) =>
      t("sessions.engine.unsentInRelay", {
        size: megabytes(MB(m[1]), language),
      }),
  ],
  [
    /^This device already added (\d+) MB of images that are not sent\. Send or remove some first\.$/,
    (m, t, language) =>
      t("sessions.engine.unsentOnDevice", {
        size: megabytes(MB(m[1]), language),
      }),
  ],
  [
    /^Two images are being added already\. Try again when one is added\.$/,
    (_, t) => t("sessions.engine.uploadsBusy"),
  ],
  [
    /^The image did not arrive whole\.$/,
    (_, t) => t("sessions.engine.imageNotWhole"),
  ],
  [
    /^This image's file was changed after it was added, so it is not read\.$/,
    (_, t) => t("sessions.engine.imageChangedOnDisk"),
  ],
  // Failed turns of the classes the page has no words of its own for (`provider`, `validation`,
  // `unknown`): engine/turns.rs and providers/*.rs.
  [
    /^Relay could not save this session\.$/,
    (_, t) => t("sessions.engine.storageError"),
  ],
  [
    /^The Relay permission approver is missing, so Claude Code cannot run\.$/,
    (_, t) => t("sessions.engine.approverMissing"),
  ],
  [
    /^Claude Code requires a Relay account\.$/,
    (_, t) => t("sessions.engine.claudeNeedsAccount"),
  ],
  [
    /^Antigravity did not switch to the access mode you chose\.$/,
    (_, t) => t("sessions.engine.modeMismatch"),
  ],
  [
    /^Relay could not tell which Antigravity mode asks before acting, so the turn did not start\.$/,
    (_, t) => t("sessions.engine.unknownAskMode"),
  ],
  [
    /^Antigravity did not say that it switched to the access mode you chose, so the turn did not start\.$/,
    (_, t) => t("sessions.engine.modeUnconfirmed"),
  ],
  [
    /^The agent kept more unfinished output going at once than Relay holds, so the turn was stopped\.$/,
    (_, t) => t("sessions.engine.liveItemsBudget"),
  ],
  [
    /^Antigravity refused to complete the turn \(refusal\)\.$/,
    (_, t) => t("sessions.engine.stopRefusal"),
  ],
  [
    /^Antigravity stopped because it reached the token limit \(max_tokens\)\.$/,
    (_, t) => t("sessions.engine.stopMaxTokens"),
  ],
  [
    /^Antigravity stopped because it reached the turn request limit \(max_turn_requests\)\.$/,
    (_, t) => t("sessions.engine.stopMaxTurnRequests"),
  ],
  [
    /^Antigravity stopped without a stop reason\.$/,
    (_, t) => t("sessions.engine.stopNoReason"),
  ],
  // A Codex turn that may not start while its thread's previous one still ends (providers/codex.rs).
  [
    /^Codex is still ending this session's previous turn\. Try again in a moment\.$/,
    (_, t) => t("sessions.engine.codexPreviousTurn"),
  ],
  // Failed turns of class `transport` whose answer never reached the agent (providers/codex.rs,
  // providers/claude.rs): the page's general words for that class would say the agent stopped.
  [
    /^Relay could not pass your answer to Codex, so nothing was allowed and the turn ended\.$/,
    (_, t) => t("sessions.engine.answerNotPassedCodex"),
  ],
  [
    /^Relay could not pass your permission to Claude Code, so nothing was allowed and the turn ended\.$/,
    (_, t) => t("sessions.engine.permissionNotPassedClaude"),
  ],
  // The command palette's project folder, refused by the app (crates/relay-app ipc/sessions.rs,
  // services/sessions.rs `project_folder`).
  [
    /^This project is no longer in Relay\.$/,
    (_, t) => t("sessions.palette.projectGone"),
  ],
  [
    /^Relay could not check the project folder\.$/,
    (_, t) => t("sessions.palette.folderNotChecked"),
  ],
  [
    /^Relay could not open the project folder\.$/,
    (_, t) => t("sessions.palette.folderNotOpened"),
  ],
  [
    /^Sessions are not available in this Relay process\.$/,
    (_, t) => t("sessions.engine.notAvailable"),
  ],
  [
    /^Relay could not open Terminal\.$/,
    (_, t) => t("sessions.palette.terminalNotOpened"),
  ],
  [
    /^Terminal can open the folder only on macOS\.$/,
    (_, t) => t("sessions.palette.terminalMacOnly"),
  ],
  // A session's working copy (R4f contract §5: S1–S16; RGB contract §3: S17; R58 contract §2: S18).
  ...(
    [
      ["S1", "sessions.engine.worktreeNotRepository"],
      ["S2", "sessions.engine.worktreeNoCommit"],
      ["S3", "sessions.engine.worktreeSubmodules"],
      ["S4", "sessions.engine.worktreeFilters"],
      ["S5", "sessions.engine.worktreeFolderInside"],
      ["S6", "sessions.engine.worktreeNoGit"],
      ["S7", "sessions.engine.worktreeNotMade"],
      ["S8", "sessions.engine.worktreeTooLong"],
      ["S9", "sessions.engine.worktreeUnknownCommit"],
      ["S10", "sessions.engine.worktreeDeleted"],
      ["S11", "sessions.engine.worktreeMoved"],
      ["S12", "sessions.engine.worktreeChanged"],
      ["S13", "sessions.engine.worktreeBusy"],
      ["S14", "sessions.engine.worktreeNotDeleted"],
      ["S15", "sessions.engine.worktreeDesktopOnly"],
      ["S16", "sessions.engine.worktreeNone"],
      ["S17", "sessions.engine.worktreePartialClone"],
      ["S18", "sessions.engine.worktreeNested"],
    ] as const satisfies ReadonlyArray<[WorktreeSentenceId, MessageId]>
  ).map(([id, key]): [RegExp, Wording] => [
    exactly(WORKTREE_SENTENCES[id]),
    (_, t) => t(key),
  ]),
  // Undoing turns in a working copy (R4g contract §4: T1–T9; R58 contract §2: T10). T6 is S12's
  // text, so it reads as S12.
  ...(
    [
      ["T1", "sessions.engine.restoreNoPoint"],
      ["T1a", "sessions.engine.restoreTooLarge"],
      ["T1b", "sessions.engine.restoreNotKept"],
      ["T2", "sessions.engine.restoreBusy"],
      ["T3", "sessions.engine.restoreCommits"],
      ["T4", "sessions.engine.restoreConflicts"],
      ["T5", "sessions.engine.restoreTypeChanged"],
      ["T6", "sessions.engine.worktreeChanged"],
      ["T7", "sessions.engine.restorePartWay"],
      ["T7a", "sessions.engine.restoreNoWayBack"],
      ["T8", "sessions.engine.restoreNothing"],
      ["T9", "sessions.engine.restoreDesktopOnly"],
      ["T10", "sessions.engine.restoreWaiting"],
    ] as const satisfies ReadonlyArray<[RestoreSentenceId, MessageId]>
  ).map(([id, key]): [RegExp, Wording] => [
    exactly(RESTORE_SENTENCES[id]),
    (_, t) => t(key),
  ]),
  // A local commit from Changes (R4h contract §8 and its amendments: C1–C18).
  ...(
    [
      ["C1", "sessions.engine.commitDesktopOnly"],
      ["C2", "sessions.engine.commitBusy"],
      ["C3", "sessions.engine.commitConflicts"],
      ["C4", "sessions.engine.commitNoIdentity"],
      ["C5", "sessions.engine.commitSigns"],
      ["C6", "sessions.engine.commitChanged"],
      ["C7", "sessions.engine.commitNothingStaged"],
      ["C8", "sessions.engine.commitNoMessage"],
      ["C9", "sessions.engine.commitMessageTooLong"],
      ["C10", "sessions.engine.commitSecretStaged"],
      ["C11", "sessions.engine.commitNoSecrets"],
      ["C12", "sessions.engine.commitFiltered"],
      ["C13", "sessions.engine.commitTooMany"],
      ["C14", "sessions.engine.commitNotMade"],
      ["C15", "sessions.engine.commitNotStaged"],
      ["C16", "sessions.engine.commitTooLong"],
      ["C17", "sessions.engine.commitLocked"],
      ["C18", "sessions.engine.commitNested"],
    ] as const satisfies ReadonlyArray<[CommitSentenceId, MessageId]>
  ).map(([id, key]): [RegExp, Wording] => [
    exactly(COMMIT_SENTENCES[id]),
    (_, t) => t(key),
  ]),
];

/** A pattern that matches exactly `sentence`. */
function exactly(sentence: string): RegExp {
  return new RegExp(`^${sentence.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}$`);
}

/**
 * An engine sentence (a refused call's message or a failed turn's text) in the page's words when
 * the page knows it; otherwise the sentence as it came.
 */
export function engineText(message: string, t: T, language: string): string {
  return knownEngineText(message, t, language) ?? message;
}

/** An engine sentence in the page's words, or undefined when the page does not know it. */
export function knownEngineText(
  message: string,
  t: T,
  language: string,
): string | undefined {
  const text = message.trim();
  for (const [pattern, wording] of SENTENCES) {
    const match = pattern.exec(text);
    if (match) return wording(match, t, language);
  }
  return undefined;
}
