import type { ReactNode, RefObject } from "react";
import type { Agent, AgentInfo, Thread } from "../../../shared/sessions";
import { useI18n } from "@/data/i18n";
import { worktreeDeleted } from "../lib/worktree";
import {
  modelsCacheKey,
  type AccountsCacheEntry,
  type ModelsCacheEntry,
} from "../store";
import { AccessPicker } from "./AccessPicker";
import { AccountReadOnlyChip } from "./AccountPicker";
import { Composer, type ComposerAttach } from "./Composer";
import { ThreadLimitLine } from "./ComposerLimitLine";
import { WorktreeDeletedLine } from "./WorktreeParts";
import { EffortPicker } from "./EffortPicker";
import { ModelPicker } from "./ModelPicker";
import type {
  ComposerOptionsState,
  ThreadDraftOptions,
} from "./useComposerOptions";
import type { ThreadDraftState } from "./useThreadDraft";

export interface ThreadComposerProps {
  thread: Thread;
  agents: readonly AgentInfo[];
  models: Readonly<Record<string, ModelsCacheEntry>>;
  accounts: Readonly<Partial<Record<Agent, AccountsCacheEntry>>>;
  isNarrow: boolean;
  running: boolean;
  hasWaitingApproval: boolean;
  history: readonly string[];
  draftState: ThreadDraftState;
  activeComposerRef: RefObject<HTMLTextAreaElement | null>;
  attach: ComposerAttach;
  composerOptions: ComposerOptionsState;
  onSend: () => void;
  onStop: () => void;
  /** The comments on lines that go with the next message (the tray above the composer). */
  commentTray?: ReactNode;
  /** How many comments wait: Send works without text then. */
  commentCount?: number;
}

/** The open thread's message box with its pickers (model, effort, access, account). */
export function ThreadComposer({
  thread,
  agents,
  models,
  accounts,
  isNarrow,
  running,
  hasWaitingApproval,
  history,
  draftState,
  activeComposerRef,
  attach,
  composerOptions,
  onSend,
  onStop,
  commentTray,
  commentCount = 0,
}: ThreadComposerProps) {
  const { t } = useI18n();
  const activeThreadId = thread.id;
  // Its working copy was deleted: the thread stays readable, and sends nothing more.
  const copyDeleted = worktreeDeleted(thread);
  const currentThreadDraft: ThreadDraftOptions =
    composerOptions.currentThreadDraft ?? {
      threadId: thread.id,
      model: thread.model,
      effort: thread.effort,
      effortExplicit: false,
      access:
        thread.access === "full"
          ? composerOptions.fallbackThreadNonFullAccess
          : thread.access,
    };

  return (
    <div className="shrink-0 bg-background px-4 pt-2 pb-4 min-[720px]:px-6">
      <div className="mx-auto w-full max-w-[760px]">
        {commentTray}
        <Composer
          comments={commentCount}
          id="sessions-composer"
          value={draftState.draft}
          onChange={draftState.handleComposerEdit}
          onHistoryChange={draftState.handleComposerHistoryChange}
          onSend={onSend}
          onStop={onStop}
          placeholder={t("sessions.messagePlaceholder")}
          running={running}
          disabled={copyDeleted}
          sendVariant={hasWaitingApproval ? "outline" : "default"}
          textareaRef={activeComposerRef}
          history={history}
          historyKey={activeThreadId}
          error={draftState.composerError}
          attach={attach}
          limitLine={
            copyDeleted ? (
              <WorktreeDeletedLine />
            ) : (
              <ThreadLimitLine thread={thread} />
            )
          }
          chips={
            <>
              <ModelPicker
                agents={agents}
                selectedAgent={thread.agent}
                selectedModelId={currentThreadDraft.model}
                allowAgentSwitch={false}
                isNarrow={isNarrow}
                modelsEntryFor={(agent) =>
                  models[modelsCacheKey(agent, thread.accountId)]
                }
                accountNameFor={() => thread.accountName ?? thread.accountId}
                onRequestModels={composerOptions.requestOpenThreadModels}
                onSelect={composerOptions.handleSelectThreadModel}
              />

              {composerOptions.threadModelState.showEffortChip && (
                <EffortPicker
                  efforts={composerOptions.threadModelState.availableEfforts}
                  value={composerOptions.threadModelState.effectiveEffort}
                  isNarrow={isNarrow}
                  onSelect={composerOptions.handleSelectThreadEffort}
                />
              )}

              {composerOptions.threadAccessOffers.length > 0 && (
                <AccessPicker
                  agent={thread.agent}
                  offers={composerOptions.threadAccessOffers}
                  value={currentThreadDraft.access}
                  returnMode={composerOptions.threadReturnMode}
                  isNarrow={isNarrow}
                  onSelect={composerOptions.handleSelectThreadAccess}
                />
              )}

              {(composerOptions.threadSupportsAccounts ||
                thread.agent === "claude") && (
                <AccountReadOnlyChip
                  accountId={thread.accountId}
                  accountName={thread.accountName}
                  accounts={accounts[thread.agent]?.accounts}
                />
              )}
            </>
          }
        />
      </div>
    </div>
  );
}
