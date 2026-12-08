import { useState, type FormEvent } from "react";
import type { AccessMode, Agent } from "../../../shared/sessions";
import { PlusIcon } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { useI18n } from "@/data/i18n";
import { cn } from "@/lib/utils";
import { useSessions, useSessionsStore } from "../store";
import { accessModeLabel, agentLabel, threadStateLabel } from "./labels";

const selectClass =
  "h-8 w-full rounded-sm border border-input bg-control px-2.5 text-xs text-foreground outline-none focus-visible:border-ring focus-visible:ring-[3px] focus-visible:ring-ring/50 disabled:opacity-50";

export function ThreadList() {
  const { t } = useI18n();
  const store = useSessionsStore();
  const ready = useSessions((s) => s.ready);
  const loading = useSessions((s) => s.loading);
  const storeError = useSessions((s) => s.error);
  const projects = useSessions((s) => s.projects);
  const threads = useSessions((s) => s.threads);
  const openThreadId = useSessions((s) => s.openThreadId);
  const agents = useSessions((s) => s.agents);

  const [creating, setCreating] = useState(false);
  const [selectedProjectId, setSelectedProjectId] = useState("");
  const [selectedAgent, setSelectedAgent] = useState<Agent | "">("");
  const [selectedAccess, setSelectedAccess] = useState<AccessMode | "">("");
  const [actionError, setActionError] = useState<string>();
  const [busy, setBusy] = useState(false);

  const availableAgents = agents.filter((a) => a.available);
  const effectiveProjectId =
    projects.find((p) => p.id === selectedProjectId)?.id ??
    projects[0]?.id ??
    "";
  const chosenAgentInfo =
    availableAgents.find((a) => a.agent === selectedAgent) ??
    availableAgents[0];
  const accessOffers = chosenAgentInfo?.capabilities.access ?? [];
  const effectiveAccess =
    accessOffers.find((o) => o.mode === selectedAccess)?.mode ??
    accessOffers[0]?.mode ??
    "";

  const canPickFolder = Boolean(store.client.pickFolder);

  async function handleAddProject() {
    if (!store.client.pickFolder) return;
    setActionError(undefined);
    setBusy(true);
    try {
      const picked = await store.client.pickFolder();
      if (picked) {
        const project = await store.addProject(picked);
        setSelectedProjectId(project.id);
      }
    } catch (error) {
      setActionError(error instanceof Error ? error.message : String(error));
    } finally {
      setBusy(false);
    }
  }

  async function handleCreateSession(event: FormEvent) {
    event.preventDefault();
    if (!effectiveProjectId || !chosenAgentInfo || !effectiveAccess) return;
    setActionError(undefined);
    setBusy(true);
    try {
      const thread = await store.createThread({
        projectId: effectiveProjectId,
        agent: chosenAgentInfo.agent,
        access: effectiveAccess,
      });
      setCreating(false);
      await store.openThread(thread.id);
    } catch (error) {
      setActionError(error instanceof Error ? error.message : String(error));
    } finally {
      setBusy(false);
    }
  }

  const errorBanner = actionError ?? storeError;

  return (
    <section
      aria-label={t("sessions.title")}
      className="flex h-full min-h-0 w-70 shrink-0 flex-col border-r bg-background max-md:w-56"
    >
      <div
        data-tauri-drag-region="deep"
        className="flex h-13 shrink-0 items-center justify-between gap-2 border-b px-3"
      >
        <h1 className="truncate text-lg font-semibold text-foreground">
          {t("sessions.title")}
        </h1>
      </div>

      <div className="flex shrink-0 flex-wrap items-center gap-1.5 border-b px-3 py-2">
        <Button
          type="button"
          variant="outline"
          size="sm"
          disabled={
            busy || projects.length === 0 || availableAgents.length === 0
          }
          onClick={() => {
            setActionError(undefined);
            setCreating((prev) => !prev);
          }}
        >
          <PlusIcon className="size-3.5" />
          {t("sessions.newSession")}
        </Button>
        {canPickFolder && (
          <Button
            type="button"
            variant="outline"
            size="sm"
            disabled={busy}
            onClick={() => void handleAddProject()}
          >
            {t("sessions.addProject")}
          </Button>
        )}
      </div>

      {creating && (
        <form
          onSubmit={(e) => void handleCreateSession(e)}
          className="flex shrink-0 flex-col gap-2 border-b bg-card p-3"
        >
          <label className="grid gap-1 text-2xs font-medium text-muted-foreground">
            {t("sessions.project")}
            <select
              className={selectClass}
              value={effectiveProjectId}
              onChange={(e) => setSelectedProjectId(e.target.value)}
              disabled={busy || projects.length === 0}
            >
              {projects.map((project) => (
                <option key={project.id} value={project.id}>
                  {project.name}
                </option>
              ))}
            </select>
          </label>

          <label className="grid gap-1 text-2xs font-medium text-muted-foreground">
            {t("sessions.agent")}
            <select
              className={selectClass}
              value={chosenAgentInfo?.agent ?? ""}
              onChange={(e) => {
                setSelectedAgent(e.target.value as Agent);
                setSelectedAccess("");
              }}
              disabled={busy || availableAgents.length === 0}
            >
              {agents.map((info) => (
                <option
                  key={info.agent}
                  value={info.agent}
                  disabled={!info.available}
                >
                  {info.available
                    ? agentLabel(info.agent, t)
                    : t("sessions.agentUnavailable", {
                        agent: agentLabel(info.agent, t),
                      })}
                </option>
              ))}
            </select>
          </label>

          <label className="grid gap-1 text-2xs font-medium text-muted-foreground">
            {t("sessions.access")}
            <select
              className={selectClass}
              value={effectiveAccess}
              onChange={(e) => setSelectedAccess(e.target.value as AccessMode)}
              disabled={busy || accessOffers.length === 0}
            >
              {accessOffers.map((offer) => (
                <option key={offer.mode} value={offer.mode}>
                  {accessModeLabel(offer.mode, t)}
                </option>
              ))}
            </select>
          </label>

          <div className="flex items-center justify-end gap-1.5 pt-1">
            <Button
              type="button"
              variant="ghost"
              size="sm"
              disabled={busy}
              onClick={() => setCreating(false)}
            >
              {t("sessions.cancel")}
            </Button>
            <Button
              type="submit"
              variant="outline"
              size="sm"
              disabled={
                busy ||
                !effectiveProjectId ||
                !chosenAgentInfo ||
                !effectiveAccess
              }
            >
              {t("sessions.start")}
            </Button>
          </div>
        </form>
      )}

      <div className="min-h-0 flex-1 overflow-y-auto px-2 py-2">
        {errorBanner && (
          <div
            role="alert"
            className="mb-2 rounded-sm border border-destructive/30 bg-destructive/10 px-2.5 py-2 text-xs text-destructive"
          >
            {errorBanner}
          </div>
        )}

        {!ready && loading && (
          <p className="px-2 py-2 text-xs text-muted-foreground">
            {t("sessions.loading")}
          </p>
        )}

        {ready && projects.length === 0 && (
          <p className="px-2 py-2 text-xs text-muted-foreground">
            {t("sessions.noProjects")}
          </p>
        )}

        <div className="flex flex-col gap-3">
          {projects.map((project) => {
            const projectThreads = threads
              .filter((thread) => thread.projectId === project.id)
              .sort((a, b) => b.updatedAt - a.updatedAt);

            return (
              <div key={project.id} className="flex flex-col gap-1">
                <h2
                  title={project.path}
                  className="truncate px-2 text-xs font-semibold text-muted-foreground"
                >
                  {project.name}
                </h2>
                {projectThreads.length === 0 ? (
                  <p className="px-2 text-2xs text-muted-foreground">
                    {t("sessions.noThreads")}
                  </p>
                ) : (
                  <ul className="flex flex-col gap-0.5">
                    {projectThreads.map((thread) => {
                      const selected = thread.id === openThreadId;
                      return (
                        <li key={thread.id}>
                          <button
                            type="button"
                            aria-current={selected ? "true" : undefined}
                            onClick={() => void store.openThread(thread.id)}
                            className={cn(
                              "flex h-8 w-full items-center justify-between gap-2 rounded-sm px-2 text-left text-xs text-foreground outline-none hover:bg-accent focus-visible:ring-[3px] focus-visible:ring-ring/50",
                              selected && "bg-accent text-accent-foreground",
                            )}
                          >
                            <span
                              className={cn(
                                "min-w-0 truncate",
                                thread.unread && "font-medium",
                              )}
                            >
                              {thread.title || t("sessions.untitled")}
                            </span>
                            <span className="shrink-0 text-2xs text-muted-foreground">
                              {threadStateLabel(thread.state, t)}
                            </span>
                          </button>
                        </li>
                      );
                    })}
                  </ul>
                )}
              </div>
            );
          })}
        </div>
      </div>
    </section>
  );
}
