import { ChevronDown } from "lucide-react";
import type { Project } from "../../../shared/sessions";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectSeparator,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { useI18n } from "@/data/i18n";
import { cn, strictStyles } from "@/lib/utils";

const ADD_PROJECT_VALUE = "__add_project__";
/** Stands where the project goes in the sentence, whose word order is each language's own. */
const HERE = "\ufffc";

/** The project's name as part of the sentence: the heading's own type, and a chevron. */
const TRIGGER =
  "h-auto max-w-full min-w-0 gap-0.5 rounded-sm border-0 bg-transparent ps-1 pe-0 py-0 text-xl font-semibold text-foreground shadow-none hover:bg-accent dark:bg-transparent dark:hover:bg-accent";

/**
 * "What should we do in relay?", where the project's name is the menu that changes it. With no
 * project chosen yet it asks for one in the same place.
 */
export function NewSessionHeading({
  projects,
  projectId,
  disabled,
  canPickFolder,
  onSelectProject,
  onAddProject,
}: {
  projects: readonly Project[];
  projectId: string;
  disabled: boolean;
  canPickFolder: boolean;
  onSelectProject: (id: string) => void;
  onAddProject: () => void;
}) {
  const { t } = useI18n();
  const [before, after] = t("sessions.newSessionHeadingIn", {
    project: HERE,
  }).split(HERE);
  // A sentence that ends right after the project keeps its mark on the project's line.
  const mark = /^[^\p{L}]*$/u.test(after) ? after : "";
  const choose = (value: string) =>
    value === ADD_PROJECT_VALUE ? onAddProject() : onSelectProject(value);
  return (
    <h2
      data-slot="new-session-heading"
      className="text-center text-xl font-semibold text-balance text-foreground"
    >
      {before}
      <span className="inline-flex max-w-full items-baseline align-baseline">
        {strictStyles() ? (
          // Radix's select adds a `<style>` element, which the phone page's policy refuses: there
          // the phone's own picker chooses the project.
          <span className="relative inline-flex max-w-full items-center">
            <select
              aria-label={t("sessions.project")}
              data-slot="project-select"
              value={projectId}
              disabled={disabled}
              onChange={(event) => choose(event.target.value)}
              className={cn(
                TRIGGER,
                "min-h-11 [appearance:none] truncate pr-6 outline-none [field-sizing:content] focus-visible:ring-[3px] focus-visible:ring-ring/50 disabled:opacity-50",
              )}
            >
              {!projectId && (
                <option value="" disabled>
                  {t("sessions.chooseProject")}
                </option>
              )}
              {projects.map((project) => (
                <option
                  key={project.id}
                  value={project.id}
                  disabled={project.missing}
                >
                  {project.missing
                    ? `${project.name} · ${t("sessions.folderGone")}`
                    : project.name}
                </option>
              ))}
              {canPickFolder && (
                <option value={ADD_PROJECT_VALUE}>
                  {t("sessions.addProjectOption")}
                </option>
              )}
            </select>
            <ChevronDown
              aria-hidden="true"
              className="pointer-events-none absolute right-1 size-4 text-muted-foreground"
            />
          </span>
        ) : (
          <Select value={projectId} disabled={disabled} onValueChange={choose}>
            <SelectTrigger
              aria-label={t("sessions.project")}
              data-slot="project-select"
              className={cn(TRIGGER, "w-auto data-[size=default]:h-auto")}
            >
              <SelectValue placeholder={t("sessions.chooseProject")} />
            </SelectTrigger>
            <SelectContent position="popper" data-density="compact">
              {projects.map((project) => (
                <SelectItem
                  key={project.id}
                  value={project.id}
                  disabled={project.missing}
                  className="h-7"
                >
                  {project.name}
                  {project.missing && (
                    <span className="text-2xs text-muted-foreground">
                      {t("sessions.folderGone")}
                    </span>
                  )}
                </SelectItem>
              ))}
              {canPickFolder && (
                <>
                  <SelectSeparator />
                  <SelectItem value={ADD_PROJECT_VALUE} className="h-7">
                    {t("sessions.addProjectOption")}
                  </SelectItem>
                </>
              )}
            </SelectContent>
          </Select>
        )}
        {/* French keeps a space before its question mark. */}
        <span className="whitespace-pre">{mark}</span>
      </span>
      {!mark && after}
    </h2>
  );
}
