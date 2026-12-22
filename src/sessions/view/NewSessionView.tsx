import type { ReactNode, RefObject } from "react";
import { AlertCircle, Folder } from "lucide-react";
import type { Agent, AgentInfo, Project } from "../../../shared/sessions";
import { Banner } from "@/components/Banner";
import { PlusIcon } from "@/components/icons";
import { Button } from "@/components/ui/button";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectSeparator,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { useI18n } from "@/data/i18n";
import { strictStyles } from "@/lib/utils";
import { engineText } from "../lib/engine-text";
import {
  modelsCacheKey,
  type AccountsCacheEntry,
  type ModelsCacheEntry,
} from "../store";
import { AccessPicker } from "./AccessPicker";
import { AccountPicker } from "./AccountPicker";
import { Composer, type ComposerAttach } from "./Composer";
import { EffortPicker } from "./EffortPicker";
import { EmptyState } from "./EmptyState";
import { ModelPicker } from "./ModelPicker";
import type { ComposerOptionsState } from "./useComposerOptions";
import type { NewSessionWorktree } from "./useNewSessionWorktree";
import type { ThreadDraftState } from "./useThreadDraft";
import { NewSessionWorktreeChoice, WorktreeMaking } from "./WorktreeParts";

const ADD_PROJECT_VALUE = "__add_project__";

export interface NewSessionViewProps {
  sharedOverlays: ReactNode;
  listButton: ReactNode;
  ready: boolean;
  projects: readonly Project[];
  agents: readonly AgentInfo[];
  models: Readonly<Record<string, ModelsCacheEntry>>;
  accounts: Readonly<Partial<Record<Agent, AccountsCacheEntry>>>;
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
  accounts,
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
    selectedAccountByAgent,
    chosenAgentInfo,
    newAccessOffers,
    fallbackNewNonFullAccess,
    effectiveNewAccess,
    newReturnAccess,
    newSelectedAccountId,
    newAccountsEntry,
    newSelectedAccount,
    newModelState,
    requestNewSessionModels,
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
          <h2 className="text-center text-xl font-semibold text-foreground">
            {t("sessions.newSessionHeading")}
          </h2>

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
              <div className="flex items-center justify-center gap-2">
                <label
                  htmlFor="sessions-new-project"
                  className="text-xs font-medium text-muted-foreground"
                >
                  {t("sessions.project")}
                </label>
                {strictStyles() ? (
                  // Radix's select adds a `<style>` element, which the phone page's policy
                  // refuses: there the phone's own picker chooses the project.
                  <select
                    id="sessions-new-project"
                    data-slot="project-select"
                    value={effectiveProjectId}
                    disabled={creating || projects.length === 0}
                    onChange={(event) => {
                      if (event.target.value === ADD_PROJECT_VALUE) {
                        onAddProject();
                        return;
                      }
                      onSelectProject(event.target.value);
                    }}
                    className="h-8 max-w-full min-w-44 truncate rounded-sm border border-input bg-control px-2.5 text-sm text-foreground shadow-xs outline-none focus-visible:border-ring focus-visible:ring-[3px] focus-visible:ring-ring/50 disabled:cursor-not-allowed disabled:opacity-50 dark:border-transparent"
                  >
                    {!effectiveProjectId && (
                      <option value="" disabled>
                        {t("sessions.chooseProject")}
                      </option>
                    )}
                    {projects.map((proj) => (
                      <option
                        key={proj.id}
                        value={proj.id}
                        disabled={proj.missing}
                      >
                        {proj.missing
                          ? `${proj.name} · ${t("sessions.folderGone")}`
                          : proj.name}
                      </option>
                    ))}
                    {canPickFolder && (
                      <option value={ADD_PROJECT_VALUE}>
                        {t("sessions.addProjectOption")}
                      </option>
                    )}
                  </select>
                ) : (
                  <Select
                    value={effectiveProjectId}
                    disabled={creating || projects.length === 0}
                    onValueChange={(nextValue) => {
                      if (nextValue === ADD_PROJECT_VALUE) {
                        onAddProject();
                        return;
                      }
                      onSelectProject(nextValue);
                    }}
                  >
                    <SelectTrigger
                      id="sessions-new-project"
                      size="sm"
                      aria-label={t("sessions.project")}
                      data-slot="project-select"
                      className="w-auto min-w-44 max-w-full"
                    >
                      <span className="flex min-w-0 items-center gap-1.5">
                        <Folder
                          aria-hidden="true"
                          className="size-3.5 shrink-0 text-muted-foreground"
                        />
                        <SelectValue
                          placeholder={t("sessions.chooseProject")}
                        />
                      </span>
                    </SelectTrigger>
                    <SelectContent position="popper">
                      {projects.map((proj) => (
                        <SelectItem
                          key={proj.id}
                          value={proj.id}
                          disabled={proj.missing}
                        >
                          {proj.name}
                          {proj.missing && (
                            <span className="text-xs text-muted-foreground">
                              {t("sessions.folderGone")}
                            </span>
                          )}
                        </SelectItem>
                      ))}
                      {canPickFolder && (
                        <>
                          <SelectSeparator />
                          <SelectItem value={ADD_PROJECT_VALUE}>
                            {t("sessions.addProjectOption")}
                          </SelectItem>
                        </>
                      )}
                    </SelectContent>
                  </Select>
                )}
              </div>

              {project?.missing && (
                <p
                  role="status"
                  data-slot="project-folder-gone"
                  className="text-center text-xs break-words text-warn-foreground"
                >
                  {t("sessions.folderGoneHint", { path: project.path })}
                </p>
              )}

              {showWorktree && worktree && (
                <NewSessionWorktreeChoice
                  worktree={worktree}
                  disabled={creating}
                  homeDir={homeDir}
                />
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
                chips={
                  chosenAgentInfo ? (
                    <>
                      <ModelPicker
                        agents={agents}
                        selectedAgent={chosenAgentInfo.agent}
                        selectedModelId={newOptions.model}
                        allowAgentSwitch={true}
                        isNarrow={isNarrow}
                        disabled={creating}
                        modelsEntryFor={(agent) => {
                          const info = agents.find((a) => a.agent === agent);
                          const acctId = info?.capabilities.accounts
                            ? selectedAccountByAgent[agent]
                            : undefined;
                          return models[modelsCacheKey(agent, acctId)];
                        }}
                        accountNameFor={(agent) => {
                          const acctId = selectedAccountByAgent[agent];
                          if (!acctId) return undefined;
                          return accounts[agent]?.accounts.find(
                            (a) => a.id === acctId,
                          )?.name;
                        }}
                        onRequestModels={requestNewSessionModels}
                        onSelect={handleSelectNewModel}
                      />

                      {newModelState.showEffortChip && (
                        <EffortPicker
                          efforts={newModelState.availableEfforts}
                          value={newModelState.effectiveEffort}
                          isNarrow={isNarrow}
                          disabled={creating}
                          onSelect={handleSelectNewEffort}
                        />
                      )}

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

                      {chosenAgentInfo.capabilities.accounts && (
                        <AccountPicker
                          entry={newAccountsEntry}
                          selectedAccountId={newSelectedAccountId}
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
              {showWorktree && <WorktreeMaking making={makingWorktree} />}
            </>
          )}
        </div>
      </div>
    </section>
  );
}
