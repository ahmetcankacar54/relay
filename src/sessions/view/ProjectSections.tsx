import type { ReactNode } from "react";
import { Folder, MoreHorizontal, Pin, Smartphone } from "lucide-react";
import type { Project, Thread } from "../../../shared/sessions";
import { PlusIcon } from "@/components/icons";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import type { T } from "@/data/i18n";
import type { GroupedThreads } from "../lib/threads";
import { EmptyState } from "./EmptyState";

/**
 * The pinned threads, then each project with its threads, a New session button and its menu.
 * On the desktop a project open to phones carries a phone mark; a phone may not remove a project,
 * so its menu offers only what the client allows.
 */
export function ProjectSections({
  grouped,
  canContinue,
  canRemove,
  showPhoneMark,
  t,
  renderThreadRow,
  startNewSession,
  onContinue,
  onRemoveProject,
}: {
  grouped: GroupedThreads;
  canContinue: boolean;
  /** Projects may be removed here (the desktop; a phone may not). */
  canRemove: boolean;
  /** Mark the projects open to phones (the desktop; a phone sees only those). */
  showPhoneMark: boolean;
  t: T;
  renderThreadRow: (thread: Thread) => ReactNode;
  startNewSession: (projectId?: string) => void;
  onContinue: (project: Project) => void;
  onRemoveProject: (project: Project) => void;
}) {
  return (
    <>
      {grouped.pinned.length > 0 && (
        <section
          aria-label={t("sessions.pinned")}
          data-slot="pinned-section"
          className="mb-3 flex flex-col gap-0.5"
        >
          <h2 className="flex h-7 items-center gap-1.5 px-2 text-xs font-semibold text-muted-foreground">
            <Pin aria-hidden="true" className="size-3.5 shrink-0" />
            <span className="truncate">{t("sessions.pinned")}</span>
          </h2>
          <ul className="flex flex-col gap-0.5">
            {grouped.pinned.map(renderThreadRow)}
          </ul>
        </section>
      )}

      {grouped.groups.map(({ project, threads: projectThreads }) => (
        <section
          key={project.id}
          aria-label={project.name}
          data-slot="project-group"
          data-project-id={project.id}
          className="mb-3 flex flex-col gap-0.5 last:mb-0"
        >
          <div className="group/project flex h-7 items-center gap-1 px-2">
            <Folder
              aria-hidden="true"
              className="size-3.5 shrink-0 text-muted-foreground"
            />
            <h2
              title={project.path}
              className="min-w-0 flex-1 truncate text-xs font-semibold text-muted-foreground"
            >
              {project.name}
            </h2>
            {project.missing && (
              <span
                data-slot="project-folder-gone"
                title={t("sessions.folderGoneHint", { path: project.path })}
                className="shrink-0 text-2xs text-muted-foreground"
              >
                {t("sessions.folderGone")}
              </span>
            )}
            {showPhoneMark && project.phone && (
              <span
                data-slot="project-phone-mark"
                title={t("sessions.openToPhones")}
                className="flex shrink-0 items-center text-muted-foreground"
              >
                <Smartphone aria-hidden="true" className="size-3.5" />
                <span className="sr-only">{t("sessions.openToPhones")}</span>
              </span>
            )}
            <div className="flex shrink-0 items-center gap-0.5 opacity-0 group-hover/project:opacity-100 group-focus-within/project:opacity-100 [@media(hover:none)]:opacity-100">
              {!project.missing && (
                <Button
                  type="button"
                  variant="ghost"
                  size="icon-xs"
                  aria-label={t("sessions.newSessionInProject", {
                    project: project.name,
                  })}
                  onClick={() => startNewSession(project.id)}
                >
                  <PlusIcon className="size-3.5" />
                </Button>
              )}
              {((canContinue && !project.missing) || canRemove) && (
                <DropdownMenu>
                  <DropdownMenuTrigger asChild>
                    <Button
                      type="button"
                      variant="ghost"
                      size="icon-xs"
                      aria-label={t("sessions.projectActions", {
                        project: project.name,
                      })}
                    >
                      <MoreHorizontal className="size-3.5" />
                    </Button>
                  </DropdownMenuTrigger>
                  <DropdownMenuContent align="end">
                    {canContinue && !project.missing && (
                      <DropdownMenuItem
                        data-slot="continue-session-item"
                        onSelect={() => onContinue(project)}
                      >
                        {t("sessions.elsewhere.menu")}
                      </DropdownMenuItem>
                    )}
                    {canContinue && !project.missing && canRemove && (
                      <DropdownMenuSeparator />
                    )}
                    {canRemove && (
                      <DropdownMenuItem
                        variant="destructive"
                        onSelect={() => onRemoveProject(project)}
                      >
                        {t("sessions.removeProject")}
                      </DropdownMenuItem>
                    )}
                  </DropdownMenuContent>
                </DropdownMenu>
              )}
            </div>
          </div>

          {projectThreads.length === 0 ? (
            <EmptyState
              slot="project-empty"
              className="mx-1 py-3"
              action={
                !project.missing && (
                  <Button
                    type="button"
                    variant="outline"
                    size="xs"
                    data-slot="project-empty-new"
                    aria-label={t("sessions.newSessionInProject", {
                      project: project.name,
                    })}
                    onClick={() => startNewSession(project.id)}
                  >
                    <PlusIcon className="size-3" />
                    <span>{t("sessions.newSession")}</span>
                  </Button>
                )
              }
            >
              {t("sessions.noThreads")}
            </EmptyState>
          ) : (
            <ul className="flex flex-col gap-0.5">
              {projectThreads.map(renderThreadRow)}
            </ul>
          )}
        </section>
      ))}
    </>
  );
}
