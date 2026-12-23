import type { ReactNode, RefObject } from "react";
import { AlertCircle } from "lucide-react";
import type { Agent, AgentInfo, Project } from "../../../shared/sessions";
import { Banner } from "@/components/Banner";
import { PlusIcon } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { useI18n } from "@/data/i18n";
import { engineText } from "../lib/engine-text";
import { modelsCacheKey, type ModelsCacheEntry } from "../store";
import { AccessPicker } from "./AccessPicker";
import { AccountUsageChip } from "./AccountChip";
import { AccountPicker } from "./AccountPicker";
import { Composer, type ComposerAttach } from "./Composer";
import { EmptyState } from "./EmptyState";
import { ModelMenu } from "./ModelMenu";
import { NewSessionHeading } from "./NewSessionHeading";
import type { ComposerOptionsState } from "./useComposerOptions";
import type { NewSessionWorktree } from "./useNewSessionWorktree";
import type { ThreadDraftState } from "./useThreadDraft";
import { NewSessionWhere, WorktreeMaking } from "./WorktreeParts";

export interface NewSessionViewProps {
  sharedOverlays: ReactNode;
  listButton: ReactNode;
  ready: boolean;
  projects: readonly Project[];
  agents: readonly AgentInfo[];
  models: Readonly<Record<string, ModelsCacheEntry>>;
  isNarrow: boolean;
  creating: boolean;
  actionError?: { id: number; message: string };
  onDismissActionError?: () => void;
  effectiveProjectId: string;
  onSelectProject: (projectId: string) => void;
  canPickFolder: boolean;
  /** The page runs on a paired phone: a project is opened to phones on the Mac, not added here. */
  device?: boolean;
  onAddProject: () => void;
  draftState: ThreadDraftState;
  activeComposerRef: RefObject<HTMLTextAreaElement | null>;
  onSend: () => void;
  /** Images in the first message, held until the session exists. */
  attach?: ComposerAttach;
  composerOptions: ComposerOptionsState;
  onLoadAccounts: (agent: Agent) => void;
  onOpenAccounts?: () => void;
  /** "Separate working copy" (offered on the desktop only). */
  worktree?: NewSessionWorktree;
  /** `thread.create` is making the working copy. */
  makingWorktree?: boolean;
  /** The home folder, written as `~` in a folder shown. */
  homeDir?: string;
}

export function NewSessionView({
  sharedOverlays,
  listButton,
  ready,
  projects,
  agents,
  models,
  isNarrow,
  creating,
  actionError,
  onDismissActionError,
  effectiveProjectId,
  onSelectProject,
  canPickFolder,
  device = false,
  onAddProject,
  draftState,
  activeComposerRef,
  onSend,
  attach,
  composerOptions,
  onLoadAccounts,
  onOpenAccounts,
  worktree,
  makingWorktree = false,
  homeDir,
}: NewSessionViewProps) {
  const { t, language } = useI18n();
  const {
    newOptions,
    newAccountFor,
    chosenAgentInfo,
    newAccessOffers,
    fallbackNewNonFullAccess,
    effectiveNewAccess,
    newReturnAccess,
    newAccountsEntry,
    newSelectedAccount,
    newModelState,
    requestNewSessionModels,
    handleSelectNewAgent,
    handleSelectNewModel,
    handleSelectNewEffort,
    handleSelectNewAccess,
    handleSelectNewAccount,
  } = composerOptions;

  const requiresAccount = Boolean(chosenAgentInfo?.capabilities.accounts);
  const missingRequiredAccount = requiresAccount && !newSelectedAccount;
  const project = projects.find((p) => p.id === effectiveProjectId);
  const canSendNew = Boolean(
    !creating &&
    project &&
    !project.missing &&
    chosenAgentInfo?.available &&
    effectiveNewAccess &&
    !missingRequiredAccount &&
    // A separate working copy is made at the commit shown: none shown, nothing to send.
    !(worktree?.offered && worktree.blocked),
  );
  const showWorktree = Boolean(
    worktree?.offered && project && !project.missing,
  );

  return (
    <section
      data-slot="thread-column"
      className="flex h-full min-h-0 min-w-0 flex-1 flex-col bg-background"
    >
      {sharedOverlays}
      <header
        data-tauri-drag-region="deep"
        className="flex h-13 shrink-0 items-center gap-2 border-b border-border px-4 min-[720px]:px-6"
      >
        {listButton}
      </header>

      <div className="flex min-h-0 flex-1 flex-col items-center justify-center overflow-y-auto px-4 py-6 min-[720px]:px-6">
        <div className="flex w-full max-w-[760px] flex-col gap-4">
          {projects.length > 0 ? (
            <NewSessionHeading
              projects={projects}
              projectId={effectiveProjectId}
              disabled={creating}
              canPickFolder={canPickFolder}
              onSelectProject={onSelectProject}
              onAddProject={onAddProject}
            />
          ) : (
            <h2 className="text-center text-xl font-semibold text-foreground">
              {t("sessions.newSessionHeading")}
            </h2>
          )}

          {actionError && (
            <div key={actionError.id} data-slot="action-error-banner">
              <Banner
                tone="error"
                role="status"
                onDismiss={onDismissActionError}
                dismissLabel={t("sessions.dismiss")}
              >
                <AlertCircle
                  aria-hidden="true"
                  className="size-4 shrink-0 text-crit"
                />
                <span className="min-w-0 break-words text-xs text-crit">
                  {engineText(actionError.message, t, language)}
                </span>
              </Banner>
            </div>
          )}

          {ready && projects.length === 0 ? (
            <EmptyState
              slot="new-session-empty"
              action={
                canPickFolder && (
                  <Button
                    type="button"
                    variant="outline"
                    disabled={creating}
                    onClick={onAddProject}
                  >
                    <PlusIcon className="size-4" />
                    <span>{t("sessions.addProject")}</span>
                  </Button>
                )
              }
            >
              {device
                ? t("sessions.phone.noProjects", {
                    path: [
                      t("common.settings"),
                      t("settings.phone.title"),
                      t("settings.phone.projects"),
                    ].join(" → "),
                  })
                : t("sessions.noProjects")}
            </EmptyState>
          ) : (
            <>
              {project?.missing && (
                <p
                  role="status"
                  data-slot="project-folder-gone"
                  className="text-center text-xs break-words text-warn-foreground"
                >
                  {t("sessions.folderGoneHint", { path: project.path })}
                </p>
              )}

              <Composer
                id="sessions-new-composer"
                value={draftState.draft}
                onChange={draftState.handleComposerEdit}
                onSend={onSend}
                placeholder={t("sessions.askAnything")}
                disabled={!canSendNew}
                textareaRef={activeComposerRef}
                error={draftState.composerError}
                attach={attach}
                compact={!isNarrow}
                chips={
                  chosenAgentInfo ? (
                    <>
                      <ModelMenu
                        agents={agents}
                        selectedAgent={chosenAgentInfo.agent}
                        selectedModelId={newOptions.model}
                        modelState={newModelState}
                        allowAgentSwitch={true}
                        isNarrow={isNarrow}
                        disabled={creating}
                        modelsEntryFor={(agent) =>
                          models[
                            modelsCacheKey(agent, newAccountFor(agent)?.id)
                          ]
                        }
                        onRequestModels={requestNewSessionModels}
                        onSelectAgent={handleSelectNewAgent}
                        onSelectModel={handleSelectNewModel}
                        onSelectEffort={handleSelectNewEffort}
                      />

                      {effectiveNewAccess && (
                        <AccessPicker
                          agent={chosenAgentInfo.agent}
                          offers={newAccessOffers}
                          value={effectiveNewAccess}
                          returnMode={
                            newReturnAccess ??
                            fallbackNewNonFullAccess ??
                            effectiveNewAccess
                          }
                          isNarrow={isNarrow}
                          disabled={creating}
                          onSelect={handleSelectNewAccess}
                        />
                      )}

                      {!chosenAgentInfo.capabilities.accounts ? (
                        <AccountUsageChip
                          thread={{ agent: chosenAgentInfo.agent }}
                          isNarrow={isNarrow}
                        />
                      ) : (
                        <AccountPicker
                          entry={newAccountsEntry}
                          selectedAccountId={newSelectedAccount?.id}
                          model={
                            newOptions.model ?? newModelState.defaultModel?.id
                          }
                          isNarrow={isNarrow}
                          disabled={creating}
                          onOpen={() => onLoadAccounts(chosenAgentInfo.agent)}
                          onRetry={() => onLoadAccounts(chosenAgentInfo.agent)}
                          onSelect={(account) =>
                            handleSelectNewAccount(
                              chosenAgentInfo.agent,
                              account.id,
                            )
                          }
                          onOpenAccounts={onOpenAccounts}
                        />
                      )}
                    </>
                  ) : null
                }
              />
              {showWorktree && worktree && (
                <NewSessionWhere
                  worktree={worktree}
                  disabled={creating}
                  isNarrow={isNarrow}
                  homeDir={homeDir}
                />
              )}
              {showWorktree && <WorktreeMaking making={makingWorktree} />}
            </>
          )}
        </div>
      </div>
    </section>
  );
}
