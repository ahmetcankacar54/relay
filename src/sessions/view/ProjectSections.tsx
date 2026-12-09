import type { ReactNode } from "react";
import { Folder, MoreHorizontal, Pin } from "lucide-react";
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

/** The pinned threads, then each project with its threads, a New session button and its menu. */
export function ProjectSections({
  grouped,
  canContinue,
  t,
  renderThreadRow,
  startNewSession,
  onContinue,
  onRemoveProject,
}: {
  grouped: GroupedThreads;
  canContinue: boolean;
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
            <div className="flex shrink-0 items-center gap-0.5 opacity-0 group-hover/project:opacity-100 group-focus-within/project:opacity-100 [@media(hover:none)]:opacity-100">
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
                  {canContinue && (
                    <>
                      <DropdownMenuItem
                        data-slot="continue-session-item"
                        onSelect={() => onContinue(project)}
                      >
                        {t("sessions.elsewhere.menu")}
                      </DropdownMenuItem>
                      <DropdownMenuSeparator />
                    </>
                  )}
                  <DropdownMenuItem
                    variant="destructive"
                    onSelect={() => onRemoveProject(project)}
                  >
                    {t("sessions.removeProject")}
                  </DropdownMenuItem>
                </DropdownMenuContent>
              </DropdownMenu>
            </div>
          </div>

          {projectThreads.length === 0 ? (
            <EmptyState
              slot="project-empty"
              className="mx-1 py-3"
              action={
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
