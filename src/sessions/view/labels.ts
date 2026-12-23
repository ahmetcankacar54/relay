import type {
  AccessMode,
  AccessOffer,
  Agent,
  ApprovalChoice,
  Enforcer,
  Failure,
  ItemStatus,
  PlanStatus,
  ThreadState,
} from "../../../shared/sessions";
import type { Locale, MessageId, T } from "@/data/i18n";
import { engineText, knownEngineText } from "../lib/engine-text";
import { renewText } from "../lib/limits";

export function accessModeLabel(mode: AccessMode, t: T): string {
  switch (mode) {
    case "read":
      return t("sessions.accessRead");
    case "ask":
      return t("sessions.accessAsk");
    case "edit":
      return t("sessions.accessEdit");
    case "auto":
      return t("sessions.accessAuto");
    case "full":
      return t("sessions.accessFull");
    case "refuse":
      return t("sessions.accessRefuse");
  }
}

const ACCESS_NOTE_KEYS: Record<
  Agent,
  Partial<Record<AccessMode, MessageId>>
> = {
  claude: {
    read: "sessions.accessNote.claude.read",
    ask: "sessions.accessNote.claude.ask",
    edit: "sessions.accessNote.claude.edit",
    auto: "sessions.accessNote.claude.auto",
    full: "sessions.accessNote.claude.full",
    refuse: "sessions.accessNote.claude.refuse",
  },
  codex: {
    read: "sessions.accessNote.codex.read",
    ask: "sessions.accessNote.codex.ask",
    edit: "sessions.accessNote.codex.edit",
    auto: "sessions.accessNote.codex.auto",
    full: "sessions.accessNote.codex.full",
  },
  antigravity: {
    read: "sessions.accessNote.antigravity.read",
    ask: "sessions.accessNote.antigravity.ask",
    edit: "sessions.accessNote.antigravity.edit",
    auto: "sessions.accessNote.antigravity.auto",
    full: "sessions.accessNote.antigravity.full",
  },
};

export function accessModeNote(
  agent: Agent,
  mode: AccessMode,
  t: T,
): string | undefined {
  const key = ACCESS_NOTE_KEYS[agent]?.[mode];
  return key ? t(key) : undefined;
}

export function enforcerNote(by: Enforcer, t: T): string {
  switch (by) {
    case "plan-mode":
      return t("sessions.enforcerPlanMode");
    case "sandbox":
      return t("sessions.enforcerSandbox");
    case "prompts":
      return t("sessions.enforcerPrompts");
    case "classifier":
      return t("sessions.enforcerClassifier");
    case "none":
      return t("sessions.enforcerNone");
  }
}

export function accessOfferNote(
  agent: Agent,
  offer: AccessOffer,
  t: T,
): string {
  // The note is a whole sentence: before the dot that joins the two, its full stop goes.
  const note = accessModeNote(agent, offer.mode, t)?.replace(/[.。]$/u, "");
  const enforcer = enforcerNote(offer.by, t);
  return note ? `${note} · ${enforcer}` : enforcer;
}

export function effortLabel(effort: string, t: T): string {
  switch (effort.toLowerCase()) {
    case "minimal":
      return t("sessions.effortMinimal");
    case "low":
      return t("sessions.effortLow");
    case "medium":
      return t("sessions.effortMedium");
    case "high":
      return t("sessions.effortHigh");
    case "xhigh":
      return t("sessions.effortXHigh");
    case "max":
      return t("sessions.effortMax");
    case "ultra":
      return t("sessions.effortUltra");
    default:
      return effort;
  }
}

export function threadStateLabel(state: ThreadState, t: T): string {
  switch (state) {
    case "idle":
      return t("sessions.stateIdle");
    case "queued":
      return t("sessions.stateQueued");
    case "running":
      return t("sessions.stateRunning");
    case "waiting-approval":
      return t("sessions.stateWaitingApproval");
    case "waiting-input":
      return t("sessions.stateWaitingInput");
    case "failed":
      return t("sessions.stateFailed");
    case "interrupted":
      return t("sessions.stateInterrupted");
  }
}

export function agentLabel(agent: Agent, t: T): string {
  switch (agent) {
    case "claude":
      return t("sessions.agentClaude");
    case "codex":
      return t("sessions.agentCodex");
    case "antigravity":
      return t("sessions.agentAntigravity");
  }
}

export function itemStatusLabel(status: ItemStatus, t: T): string {
  switch (status) {
    case "completed":
      return t("sessions.itemStatusCompleted");
    case "in-progress":
      return t("sessions.itemStatusInProgress");
    case "failed":
      return t("sessions.itemStatusFailed");
    case "cancelled":
      return t("sessions.itemStatusCancelled");
  }
}

export function planStatusLabel(status: PlanStatus, t: T): string {
  switch (status) {
    case "pending":
      return t("sessions.planPending");
    case "in-progress":
      return t("sessions.planInProgress");
    case "completed":
      return t("sessions.planCompleted");
  }
}

export function approvalChoiceLabel(choice: ApprovalChoice, t: T): string {
  switch (choice) {
    case "allow-once":
      return t("sessions.allowOnce");
    case "allow-session":
      return t("sessions.allowSession");
    case "deny":
      return t("sessions.deny");
  }
}

export function approvalDecisionLabel(choice: ApprovalChoice, t: T): string {
  switch (choice) {
    case "allow-once":
      return t("sessions.allowedOnce");
    case "allow-session":
      return t("sessions.allowedSession");
    case "deny":
      return t("sessions.denied");
  }
}

export function failureBannerText(
  failure: Failure,
  language: Locale,
  t: T,
  now = Date.now(),
): string {
  if (failure.class === "signed-out") {
    return t("sessions.signedOutBanner");
  }
  if (failure.class === "usage-limit") {
    // When it renews, as the limits say it: the time within a day, the day beyond; nothing once
    // the renewal has passed.
    const base = t("sessions.usageLimitBanner");
    const renews = renewText(failure.resetsAt, now, language, t);
    return renews ? `${base} · ${renews}` : base;
  }
  if (failure.class === "permission") {
    return t("sessions.permissionDeniedBanner");
  }
  if (failure.class === "transport") {
    // A sentence the page knows says more than "the agent stopped" (an answer that never reached
    // the agent ended the turn on purpose).
    return (
      knownEngineText(failure.text, t, language) ??
      t("sessions.transportErrorBanner")
    );
  }
  return failure.text.trim()
    ? engineText(failure.text, t, language)
    : t("sessions.stateFailed");
}
