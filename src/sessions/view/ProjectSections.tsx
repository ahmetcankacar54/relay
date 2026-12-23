import type { KeyboardEvent, ReactNode } from "react";
import { ChevronRight, MoreHorizontal, Smartphone } from "lucide-react";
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
import { cn } from "@/lib/utils";
import {
  hiddenMark,
  type ArrangedList,
  type ListedProject,
} from "../lib/threads";
import { StateMark } from "./StateMark";
import type { ListView } from "./useListView";

/** A project's line and its "n more" among the list's rows, for the keys that walk them. */
export const projectRowKey = (projectId: string) => `project:${projectId}`;
export const moreRowKey = (projectId: string) => `more:${projectId}`;

/** A project's buttons show at the end of its line while the pointer is on it or they are used, and
 * always on a touch screen. Then the line leaves them their room, and, but for a touch screen, what
 * stands there at rest gives way. */
const ROOM: Record<number, string> = {
  0: "",
  1: "group-hover/project:pr-8 group-has-[[data-slot=project-actions]_:is(:focus-visible,[data-state=open])]/project:pr-8 [@media(hover:none)]:pr-11!",
  2: "group-hover/project:pr-14.5 group-has-[[data-slot=project-actions]_:is(:focus-visible,[data-state=open])]/project:pr-14.5 [@media(hover:none)]:pr-20!",
};
const AT_REST_ONLY =
  "group-hover/project:hidden group-has-[[data-slot=project-actions]_:is(:focus-visible,[data-state=open])]/project:hidden [@media(hover:none)]:flex!";

const ROW =
  "flex w-full min-w-0 items-center rounded-sm pr-2 text-left outline-none hover:bg-accent focus-visible:ring-[3px] focus-visible:ring-ring/50";

/** The sessions of one kind from every project, under what they have in common. */
function Section({
  slot,
  name,
  children,
}: {
  slot: string;
  name: string;
  children: ReactNode;
}) {
  return (
    <section aria-label={name} data-slot={slot} className="mb-3">
      <SectionName>{name}</SectionName>
      <ul>{children}</ul>
    </section>
  );
}

/** What the lines under it have in common. */
export function SectionName({ children }: { children: ReactNode }) {
  return (
    <h2 className="flex h-6 items-center px-2 text-2xs text-muted-foreground">
      <span className="truncate">{children}</span>
    </h2>
  );
}

export interface ProjectSectionsProps {
  arranged: ArrangedList;
  view: ListView;
  /** Words or a filter: every match is shown, and nothing opens or closes. */
  narrowed: boolean;
  /** In a drawer (a narrow window, a phone) every line is as tall as a finger. */
  roomy: boolean;
  canContinue: boolean;
  /** Projects may be removed here (the desktop; a phone may not). */
  canRemove: boolean;
  /** Mark the projects open to phones (the desktop; a phone sees only those). */
  showPhoneMark: boolean;
  t: T;
  renderThreadRow: (thread: Thread, indented: boolean) => ReactNode;
  registerRow: (key: string, element: HTMLElement | null) => void;
  /** The keys that walk the list, from one of its lines. */
  onWalk: (event: KeyboardEvent<HTMLElement>, key: string) => void;
  focusRow: (key: string) => void;
  startNewSession: (projectId?: string) => void;
  onContinue: (project: Project) => void;
  onRemoveProject: (project: Project) => void;
}

/**
 * What waits for the owner, the pinned sessions, then each project with its own: a line that opens
 * and closes it, and carries New session and its menu. On the desktop a project open to phones has
 * a phone mark; a phone may not remove a project, so its menu offers only what the client allows.
 */
export function ProjectSections(props: ProjectSectionsProps) {
  const { arranged, renderThreadRow, t } = props;
  const { waiting, pinned, groups } = arranged;
  const above = waiting.length + pinned.length > 0;
  return (
    <>
      {waiting.length > 0 && (
        <Section slot="waiting-section" name={t("sessions.waitingForYou")}>
          {waiting.map((thread) => renderThreadRow(thread, false))}
        </Section>
      )}
      {pinned.length > 0 && (
        <Section slot="pinned-section" name={t("sessions.pinned")}>
          {pinned.map((thread) => renderThreadRow(thread, false))}
        </Section>
      )}
      {above && groups.length > 0 && (
        <SectionName>{t("sessions.projects")}</SectionName>
      )}
      {groups.map((group) => (
        <ProjectGroup key={group.project.id} group={group} {...props} />
      ))}
    </>
  );
}

function ProjectGroup({
  group,
  view,
  narrowed,
  roomy,
  canContinue,
  canRemove,
  showPhoneMark,
  t,
  renderThreadRow,
  registerRow,
  onWalk,
  focusRow,
  startNewSession,
  onContinue,
  onRemoveProject,
}: ProjectSectionsProps & { group: ListedProject }) {
  const { project, threads, shown, hidden, closed, folds } = group;
  const listId = `sessions-project-${project.id}`;
  const line = roomy ? "min-h-11 text-xs" : "h-7 text-sm";
  const mark = hiddenMark(hidden);
  const empty = threads.length === 0 && !group.elsewhere && !closed;
  const hasMenu = canRemove || (canContinue && !project.missing);
  const buttons = (project.missing ? 0 : 1) + (hasMenu ? 1 : 0);

  const name = (
    <>
      <span data-slot="project-name" className="min-w-0 truncate font-medium">
        {project.name}
      </span>
      {showPhoneMark && project.phone && (
        <span
          data-slot="project-phone-mark"
          title={t("sessions.openToPhones")}
          className="ml-1 flex shrink-0 items-center text-muted-foreground"
        >
          <Smartphone aria-hidden="true" className="size-3" />
          <span className="sr-only">{t("sessions.openToPhones")}</span>
        </span>
      )}
      <span
        className={cn(
          "ml-auto flex shrink-0 items-center gap-2 pl-2 text-2xs text-muted-foreground",
          buttons > 0 && AT_REST_ONLY,
        )}
      >
        {project.missing && (
          <span data-slot="project-folder-gone">
            {t("sessions.folderGone")}
          </span>
        )}
        {closed && mark && <StateMark mark={mark} words t={t} />}
        {closed && threads.length > 0 && (
          <span data-slot="project-count" className="tabular-nums">
            <span aria-hidden="true">{threads.length}</span>
            <span className="sr-only">
              {t("sessions.sessionCount", { count: threads.length })}
            </span>
          </span>
        )}
      </span>
    </>
  );

  return (
    <section
      aria-label={project.name}
      data-slot="project-group"
      data-project-id={project.id}
      data-closed={closed ? "" : undefined}
      className={cn("mb-0.5", !closed && "not-last:mb-2")}
    >
      <div className="group/project relative">
        <h2
          title={
            project.missing
              ? t("sessions.folderGoneHint", { path: project.path })
              : project.path
          }
        >
          {narrowed ? (
            <span
              className={cn(
                ROW,
                line,
                ROOM[buttons],
                "pl-6 hover:bg-transparent",
              )}
            >
              {name}
            </span>
          ) : (
            <button
              ref={(element) => registerRow(projectRowKey(project.id), element)}
              type="button"
              data-slot="project-toggle"
              aria-expanded={!closed}
              aria-controls={listId}
              onClick={() => view.setClosed(project.id, !closed)}
              onKeyDown={(event) => {
                // Right opens it, then goes in; Left closes it.
                const { key } = event;
                if (key !== "ArrowRight" && key !== "ArrowLeft") {
                  onWalk(event, projectRowKey(project.id));
                  return;
                }
                event.preventDefault();
                if (key === "ArrowLeft") view.setClosed(project.id, true);
                else if (closed) view.setClosed(project.id, false);
                else if (shown[0]) focusRow(shown[0].id);
              }}
              className={cn(ROW, line, ROOM[buttons], "gap-1.5 pl-1")}
            >
              <ChevronRight
                aria-hidden="true"
                className={cn(
                  "size-3.5 shrink-0 text-muted-foreground motion-safe:transition-transform",
                  !closed && "rotate-90",
                )}
              />
              {name}
            </button>
          )}
        </h2>
        <ProjectActions
          project={project}
          roomy={roomy}
          canContinue={canContinue}
          canRemove={canRemove}
          t={t}
          startNewSession={startNewSession}
          onContinue={onContinue}
          onRemoveProject={onRemoveProject}
        />
      </div>

      <ul id={listId}>
        {shown.map((thread) => renderThreadRow(thread, true))}
      </ul>
      {folds && !closed && (
        <button
          ref={(element) => registerRow(moreRowKey(project.id), element)}
          type="button"
          data-slot="project-more"
          onClick={() => view.setUnfolded(project.id, hidden.length > 0)}
          onKeyDown={(event) => onWalk(event, moreRowKey(project.id))}
          className={cn(
            ROW,
            "gap-2 pl-6 text-2xs text-muted-foreground hover:text-foreground",
            roomy ? "min-h-11" : "h-7",
          )}
        >
          <span className="min-w-0 flex-1 truncate">
            {hidden.length > 0
              ? t("sessions.moreSessions", { count: hidden.length })
              : t("sessions.fewerSessions")}
          </span>
          {mark && <StateMark mark={mark} words t={t} />}
        </button>
      )}
      {empty && (
        <p
          data-slot="project-empty"
          className="flex min-h-7 flex-wrap items-center gap-x-1 pr-2 pl-6 text-2xs text-muted-foreground"
        >
          {t("sessions.noThreads")}
          {!project.missing && (
            <Button
              type="button"
              variant="link"
              size="xs"
              data-slot="project-empty-new"
              aria-label={t("sessions.newSessionInProject", {
                project: project.name,
              })}
              onClick={() => startNewSession(project.id)}
              className={cn("px-0 text-2xs", roomy && "min-h-11")}
            >
              {t("sessions.newSession")}
            </Button>
          )}
        </p>
      )}
    </section>
  );
}

/** New session and the project's menu, at the end of its line while the pointer is on it. */
function ProjectActions({
  project,
  roomy,
  canContinue,
  canRemove,
  t,
  startNewSession,
  onContinue,
  onRemoveProject,
}: Pick<
  ProjectSectionsProps,
  | "roomy"
  | "canContinue"
  | "canRemove"
  | "t"
  | "startNewSession"
  | "onContinue"
  | "onRemoveProject"
> & { project: Project }) {
  const canContinueHere = canContinue && !project.missing;
  const size = roomy ? "h-11 w-9" : undefined;
  return (
    <div
      data-slot="project-actions"
      className="absolute inset-y-0 right-1 flex items-center gap-0.5 opacity-0 group-hover/project:opacity-100 has-[:focus-visible]:opacity-100 has-[[data-state=open]]:opacity-100 [@media(hover:none)]:opacity-100"
    >
      {!project.missing && (
        <Button
          type="button"
          variant="ghost"
          size="icon-xs"
          aria-label={t("sessions.newSessionInProject", {
            project: project.name,
          })}
          title={t("sessions.newSessionInProject", { project: project.name })}
          onClick={() => startNewSession(project.id)}
          className={size}
        >
          <PlusIcon className="size-3.5" />
        </Button>
      )}
      {(canContinueHere || canRemove) && (
        <DropdownMenu>
          <DropdownMenuTrigger asChild>
            <Button
              type="button"
              variant="ghost"
              size="icon-xs"
              aria-label={t("sessions.projectActions", {
                project: project.name,
              })}
              className={size}
            >
              <MoreHorizontal className="size-3.5" />
            </Button>
          </DropdownMenuTrigger>
          <DropdownMenuContent
            align="end"
            data-density={roomy ? undefined : "compact"}
          >
            {canContinueHere && (
              <DropdownMenuItem
                data-slot="continue-session-item"
                onSelect={() => onContinue(project)}
              >
                {t("sessions.elsewhere.menu")}
              </DropdownMenuItem>
            )}
            {canContinueHere && canRemove && <DropdownMenuSeparator />}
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
  );
}
