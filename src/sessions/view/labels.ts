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
import { clockLocative } from "../../../shared/tr-dative";
import type { Locale, T } from "@/data/i18n";
import { formatClock } from "@/lib/time";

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

export function accessModeNote(mode: AccessMode, t: T): string {
  switch (mode) {
    case "read":
      return t("sessions.accessReadNote");
    case "ask":
      return t("sessions.accessAskNote");
    case "edit":
      return t("sessions.accessEditNote");
    case "auto":
      return t("sessions.accessAutoNote");
    case "full":
      return t("sessions.accessFullNote");
    case "refuse":
      return t("sessions.accessRefuseNote");
  }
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

export function accessOfferNote(offer: AccessOffer, t: T): string {
  return `${accessModeNote(offer.mode, t)} · ${enforcerNote(offer.by, t)}`;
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
): string {
  if (failure.class === "signed-out") {
    return t("sessions.signedOutBanner");
  }
  if (failure.class === "usage-limit") {
    const base = t("sessions.usageLimitBanner");
    if (failure.resetsAt !== undefined && Number.isFinite(failure.resetsAt)) {
      const clock = formatClock(failure.resetsAt, language);
      if (clock) {
        const renews = t("sessions.renewsAt", {
          time: clock,
          timeLocative: clockLocative(clock),
        });
        return `${base} · ${renews}`;
      }
    }
    return base;
  }
  if (failure.class === "permission") {
    return t("sessions.permissionDeniedBanner");
  }
  if (failure.class === "transport") {
    return t("sessions.transportErrorBanner");
  }
  return failure.text.trim() ? failure.text : t("sessions.stateFailed");
}
