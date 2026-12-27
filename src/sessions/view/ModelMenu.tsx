// The composer's one menu for what answers: the agent (in a new session), its model and the model's
// effort, side by side, so both are chosen in one opening.

import {
  Fragment,
  useEffect,
  useRef,
  useState,
  type KeyboardEvent,
} from "react";
import { ChevronDown, SearchIcon } from "lucide-react";
import type { Agent, AgentInfo, Model } from "../../../shared/sessions";
import { ProviderLogo } from "@/components/ProviderLogo";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { useI18n, type T } from "@/data/i18n";
import { cn } from "@/lib/utils";
import { isImeKey } from "../lib/keys";
import {
  filterModels,
  findModelById,
  offeredEfforts,
  type ResolvedModelState,
} from "../lib/pickers";
import type { ModelsCacheEntry } from "../store";
import { useComposerMenu, type ComposerMenu } from "./ComposerMenus";
import { agentLabel, effortLabel } from "./labels";
import { MenuHeading, MenuOption, menuTitle, useMenuRows } from "./MenuParts";
import { PickerSurface, pickerChipClass } from "./PickerSurface";

/** A list longer than this shows its first models, and the rest behind one line. */
const FOLD_OVER = 7;
const FIRST_SHOWN = 5;
/** From here on the filter field is always there; below it, typing brings it. */
const FILTER_OVER = 12;

interface ModelRow {
  key: string;
  kind: "missing" | "default" | "model";
  modelId?: string;
  label: string;
  note?: string;
  isDefault?: boolean;
  /** An earlier version: listed under its own heading, after the current ones. */
  older?: boolean;
  /** The CLI here is too old for it: it is read, not chosen. */
  blocked?: boolean;
  selected: boolean;
}

/**
 * The model list's lines. "Default" is one only while no model is known to be it: else that model
 * says so itself. In an open session "Default" is offered only when it is what the session has:
 * without a model named, an agent goes on with the session's own.
 */
export function modelMenuRows({
  models,
  selectedModelId,
  newSession,
  t,
}: {
  models: readonly Model[];
  selectedModelId: string | undefined;
  newSession: boolean;
  t: T;
}): ModelRow[] {
  const listed = findModelById(models, selectedModelId)?.listed;
  const known = models.some((model) => model.isDefault);
  const rows: ModelRow[] = [];
  if (selectedModelId !== undefined && !listed) {
    rows.push({
      key: `missing:${selectedModelId}`,
      kind: "missing",
      modelId: selectedModelId,
      label: selectedModelId,
      selected: true,
    });
  }
  if (!known && (newSession || selectedModelId === undefined)) {
    rows.push({
      key: "__default__",
      kind: "default",
      label: t("sessions.default"),
      note: t("sessions.defaultModelNote"),
      selected: selectedModelId === undefined,
    });
  }
  for (const model of models) {
    rows.push({
      key: model.id,
      kind: "model",
      modelId: model.id,
      label: model.name,
      note: model.needsVersion
        ? t("sessions.modelNeedsVersion", { version: model.needsVersion })
        : model.note,
      isDefault: model.isDefault,
      older: model.older,
      blocked: model.needsVersion !== undefined,
      selected:
        selectedModelId === undefined ? model.isDefault : model === listed,
    });
  }
  return rows;
}

export interface ModelMenuContentProps {
  agents: readonly AgentInfo[];
  selectedAgent: Agent;
  selectedModelId?: string;
  modelState: ResolvedModelState;
  /** A new session chooses its agent too. */
  allowAgentSwitch: boolean;
  isNarrow: boolean;
  /** The list the keys start in. */
  openOn?: Exclude<ComposerMenu, "access">;
  modelsEntryFor: (agent: Agent) => ModelsCacheEntry | undefined;
  onRequestModels: (agent: Agent) => void;
  onSelectAgent?: (agent: Agent) => void;
  onSelectModel: (agent: Agent, modelId: string | undefined) => void;
  onSelectEffort: (effort: string | undefined) => void;
  onClose: () => void;
}

export function ModelMenuContent({
  agents,
  selectedAgent,
  selectedModelId,
  modelState,
  allowAgentSwitch,
  isNarrow,
  openOn = "model",
  modelsEntryFor,
  onRequestModels,
  onSelectAgent,
  onSelectModel,
  onSelectEffort,
  onClose,
}: ModelMenuContentProps) {
  const { t } = useI18n();
  const filterRef = useRef<HTMLInputElement | null>(null);
  const agentRefs = useRef<Array<HTMLButtonElement | null>>([]);
  /** What was typed to filter the list; undefined while the field is not there. */
  const [filter, setFilter] = useState<string>();
  const [unfolded, setUnfolded] = useState(false);
  /** The model the pointer or the keys are on: its note is written under the lists. */
  const [inView, setInView] = useState<string>();

  // The lists of every agent there is to choose are asked for at once, so changing to one shows
  // it (an entry that failed waits for Retry).
  const lacking = (
    allowAgentSwitch
      ? agents.filter((info) => info.available).map((info) => info.agent)
      : [selectedAgent]
  )
    .filter((agent) => !modelsEntryFor(agent))
    .join(" ");
  useEffect(() => {
    if (!lacking) return;
    for (const agent of lacking.split(" ")) onRequestModels(agent as Agent);
  }, [lacking, onRequestModels]);

  const entry = modelsEntryFor(selectedAgent);
  const models = entry?.models ?? [];
  const ready = entry?.status === "ready";
  const all = ready
    ? modelMenuRows({
        models,
        selectedModelId,
        newSession: allowAgentSwitch,
        t,
      })
    : [];
  const needle = filter?.trim();
  const found = needle
    ? new Set(filterModels(models, needle).map((model) => model.id))
    : undefined;
  // A list that says which versions are earlier ones shows them under their own heading: at once
  // where it scrolls, on request in a sheet, which would grow by them.
  const firstOlder = found ? -1 : all.findIndex((row) => row.older);
  const foldAt =
    firstOlder >= 0
      ? isNarrow
        ? firstOlder
        : all.length
      : all.length > FOLD_OVER
        ? FIRST_SHOWN
        : all.length;
  const folded =
    !found &&
    !unfolded &&
    foldAt < all.length &&
    !all.slice(foldAt).some((row) => row.selected);
  const rows = found
    ? all.filter((row) => row.kind === "model" && found.has(row.key))
    : folded
      ? all.slice(0, foldAt)
      : all;
  const rest = folded ? all.length - foldAt : 0;
  // A long list has the field at once; one with its earlier versions apart is short enough.
  const filterStays =
    models.length > FILTER_OVER && !all.some((row) => row.older);
  const filterShown = filter !== undefined || filterStays;

  const efforts = ready ? modelState.availableEfforts : [];
  const recommended = modelState.activeModel?.defaultEffort;
  const levels = efforts.length > 0 ? [undefined, ...efforts] : [];
  // One line past the last model is "n more".
  const modelKeys = useMenuRows(rows.length + (rest > 0 ? 1 : 0));
  const effortKeys = useMenuRows(levels.length);
  const selectedRow = Math.max(
    0,
    rows.findIndex((row) => row.selected),
  );
  const selectedLevel = Math.max(0, levels.indexOf(modelState.effectiveEffort));

  // The keys start on what is chosen, in the list the menu was opened for.
  const startRef = useRef({
    modelKeys,
    effortKeys,
    selectedRow,
    selectedLevel,
  });
  startRef.current = { modelKeys, effortKeys, selectedRow, selectedLevel };
  const hasLevels = levels.length > 0;
  const startOnLevels = openOn === "effort" && hasLevels;
  // Once, when the first list is there: the focus is the owner's from then on, or from the moment
  // another agent is chosen.
  const started = useRef(false);
  useEffect(() => {
    if (!ready || started.current) return;
    started.current = true;
    const at = startRef.current;
    if (startOnLevels) at.effortKeys.focus(at.selectedLevel);
    else at.modelKeys.focus(at.selectedRow);
  }, [ready, startOnLevels]);

  function chooseAgent(agent: Agent) {
    started.current = true;
    setFilter(undefined);
    setUnfolded(false);
    setInView(undefined);
    onSelectAgent?.(agent);
  }

  function chooseModel(row: ModelRow, byKey: boolean) {
    if (row.blocked) return;
    onSelectModel(selectedAgent, row.modelId);
    setFilter(undefined);
    // With an effort to choose next the menu stays; else there is nothing more to choose here.
    if (offeredEfforts(models, row.modelId).length === 0) onClose();
    else if (byKey) {
      requestAnimationFrame(() =>
        startRef.current.effortKeys.focus(startRef.current.selectedLevel),
      );
    }
  }

  /** Typing filters the models, wherever in the menu the focus is. */
  function handleTyping(event: KeyboardEvent<HTMLDivElement>) {
    if (event.target === filterRef.current || !ready || isImeKey(event)) return;
    if (
      event.key.length !== 1 ||
      event.key === " " ||
      event.metaKey ||
      event.ctrlKey ||
      event.altKey
    )
      return;
    event.preventDefault();
    setFilter((typed) => (typed ?? "") + event.key);
    filterRef.current?.focus();
  }

  function handleAgentKeys(
    event: KeyboardEvent<HTMLButtonElement>,
    index: number,
  ) {
    const step = { ArrowRight: 1, ArrowLeft: -1 }[event.key];
    if (!step) return;
    event.preventDefault();
    for (let offset = 1; offset < agents.length; offset++) {
      const at = (index + step * offset + agents.length) % agents.length;
      if (!agents[at].available) continue;
      agentRefs.current[at]?.focus();
      chooseAgent(agents[at].agent);
      return;
    }
  }

  const note = (
    rows.find((row) => row.key === inView) ?? rows.find((row) => row.selected)
  )?.note;
  const listClass = cn(
    "p-1 pt-0",
    !isNarrow && "min-h-0 flex-1 overflow-y-auto",
  );

  return (
    <div data-slot="model-menu-content" onKeyDown={handleTyping}>
      {allowAgentSwitch && (
        <div
          role="radiogroup"
          aria-label={t("sessions.agent")}
          data-slot="model-menu-agents"
          className="flex gap-0.5 border-b border-border p-1"
        >
          {agents.map((info, index) => {
            const on = info.agent === selectedAgent;
            const label = agentLabel(info.agent, t);
            return (
              <button
                key={info.agent}
                ref={(el) => {
                  agentRefs.current[index] = el;
                }}
                type="button"
                role="radio"
                aria-checked={on}
                tabIndex={on ? 0 : -1}
                disabled={!info.available}
                title={info.available ? undefined : t("sessions.notInstalled")}
                data-slot="model-menu-agent"
                data-agent={info.agent}
                onClick={() => {
                  if (!on) chooseAgent(info.agent);
                }}
                onKeyDown={(event) => handleAgentKeys(event, index)}
                className={cn(
                  "flex min-w-0 flex-1 items-center justify-center gap-1.5 rounded-sm px-1.5 font-medium text-muted-foreground outline-none transition-colors hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring/60 focus-visible:ring-inset disabled:cursor-not-allowed disabled:opacity-50 disabled:hover:text-muted-foreground",
                  isNarrow ? "min-h-11 text-xs" : "h-7 text-sm",
                  on && "bg-accent text-foreground",
                )}
              >
                <ProviderLogo provider={info.agent} size="sm" />
                <span className="truncate">{label}</span>
              </button>
            );
          })}
        </div>
      )}

      {/* One height whatever is in it: another agent, or a model with a note to write under the
          lists, moves no line. In a sheet, as tall as the longest list of efforts. */}
      <div
        className={cn(
          "flex flex-col",
          isNarrow ? "min-h-[23.5625rem]" : "h-[253px]",
        )}
      >
        <div
          className={cn(
            "grid min-h-0 flex-1",
            isNarrow ? "grid-cols-2" : "grid-cols-[minmax(0,1fr)_172px]",
          )}
        >
          <div className="flex min-h-0 min-w-0 flex-col pt-1">
            {filterShown ? (
              <div
                className={cn(
                  "relative mx-1 mb-0.5 shrink-0",
                  isNarrow ? "h-11" : "h-6",
                )}
              >
                <SearchIcon
                  aria-hidden="true"
                  className="pointer-events-none absolute top-1/2 left-2 size-3 -translate-y-1/2 text-muted-foreground"
                />
                <input
                  ref={filterRef}
                  type="text"
                  autoFocus={filter !== undefined}
                  aria-label={t("sessions.searchModels")}
                  placeholder={t("sessions.searchModels")}
                  value={filter ?? ""}
                  data-slot="model-menu-filter"
                  onChange={(event) => {
                    const typed = event.target.value;
                    setFilter(typed || undefined);
                    // Emptied, the field goes: the keys are back on the list, once it is there.
                    if (!typed && !filterStays)
                      requestAnimationFrame(() =>
                        startRef.current.modelKeys.focus(0),
                      );
                  }}
                  onKeyDown={(event) => {
                    if (isImeKey(event) || rows.length === 0) return;
                    if (event.key === "ArrowDown") {
                      event.preventDefault();
                      modelKeys.focus(0);
                    } else if (event.key === "Enter") {
                      event.preventDefault();
                      const first = rows.find((row) => !row.blocked);
                      if (first) chooseModel(first, true);
                    }
                  }}
                  className={cn(
                    "h-full w-full rounded-sm bg-accent/60 pr-2 pl-6.5 text-foreground outline-none placeholder:text-muted-foreground",
                    // A phone's browser zooms the page into a field with smaller text.
                    isNarrow ? "text-sm" : "text-2xs",
                  )}
                />
              </div>
            ) : (
              <MenuHeading className="px-3">{t("sessions.model")}</MenuHeading>
            )}
            <div className={listClass}>
              {!entry || entry.status === "loading" ? (
                <div
                  aria-busy="true"
                  data-slot="model-menu-loading"
                  className="grid gap-3 px-2 py-2"
                >
                  {["w-24", "w-28", "w-20"].map((width) => (
                    <Skeleton
                      key={width}
                      data-slot="model-skeleton"
                      className={cn("h-3.5", width)}
                    />
                  ))}
                </div>
              ) : entry.status === "error" ? (
                <div
                  data-slot="model-menu-error"
                  className="grid justify-items-start gap-2 px-2 py-2"
                >
                  <p className="text-2xs text-muted-foreground">
                    {t("sessions.modelsLoadFailed")}
                  </p>
                  <Button
                    type="button"
                    variant="outline"
                    size="xs"
                    data-slot="models-retry"
                    onClick={() => onRequestModels(selectedAgent)}
                  >
                    {t("sessions.retry")}
                  </Button>
                </div>
              ) : rows.length === 0 ? (
                <p className="px-2 py-2 text-2xs text-muted-foreground">
                  {t("sessions.noMatchingModels")}
                </p>
              ) : (
                <>
                  <div
                    role="listbox"
                    aria-label={t("sessions.model")}
                    onMouseLeave={() => setInView(undefined)}
                  >
                    {rows.map((row, index) => (
                      <Fragment key={row.key}>
                        {index === firstOlder && (
                          <MenuHeading
                            role="presentation"
                            data-slot="model-menu-older"
                          >
                            {t("sessions.olderModels")}
                          </MenuHeading>
                        )}
                        <MenuOption
                          ref={modelKeys.ref(index)}
                          label={row.label}
                          title={
                            row.note ? `${row.label} · ${row.note}` : undefined
                          }
                          selected={row.selected}
                          roomy={isNarrow}
                          tabIndex={index === selectedRow ? 0 : -1}
                          aria-disabled={row.blocked || undefined}
                          className={cn(row.blocked && "text-muted-foreground")}
                          mark={
                            row.kind === "missing" ? (
                              <Badge
                                variant="warn"
                                className="h-4 px-1 text-2xs"
                              >
                                {t("sessions.modelNotInList")}
                              </Badge>
                            ) : row.blocked ? (
                              t("sessions.modelNeedsUpdate")
                            ) : (
                              row.isDefault &&
                              !row.selected &&
                              t("sessions.modelIsDefault")
                            )
                          }
                          data-slot="model-row"
                          data-model-id={row.modelId ?? "__default__"}
                          data-model-kind={row.kind}
                          onFocus={() => setInView(row.key)}
                          onMouseEnter={() => setInView(row.key)}
                          onClick={(event) =>
                            chooseModel(row, event.detail === 0)
                          }
                          onKeyDown={(event) => {
                            if (modelKeys.onKeyDown(event, index)) return;
                            if (event.key === "ArrowRight" && hasLevels) {
                              event.preventDefault();
                              effortKeys.focus(selectedLevel);
                            }
                          }}
                        />
                      </Fragment>
                    ))}
                  </div>
                  {rest > 0 && (
                    <button
                      ref={modelKeys.ref(rows.length)}
                      type="button"
                      tabIndex={-1}
                      data-slot="model-menu-more"
                      onClick={() => {
                        setUnfolded(true);
                        requestAnimationFrame(() =>
                          startRef.current.modelKeys.focus(foldAt),
                        );
                      }}
                      onKeyDown={(event) =>
                        modelKeys.onKeyDown(event, rows.length)
                      }
                      className={cn(
                        "flex w-full items-center gap-1 rounded-sm px-2 text-left text-muted-foreground outline-none hover:bg-accent focus-visible:bg-accent focus-visible:ring-2 focus-visible:ring-ring/60 focus-visible:ring-inset",
                        isNarrow ? "min-h-11 text-xs" : "h-7 text-sm",
                      )}
                    >
                      <span className="truncate">
                        {t("sessions.moreModels", { count: rest })}
                      </span>
                      <ChevronDown aria-hidden="true" className="size-3" />
                    </button>
                  )}
                </>
              )}
            </div>
          </div>

          <div className="flex min-h-0 min-w-0 flex-col border-l border-border pt-1">
            <MenuHeading className="px-3">{t("sessions.effort")}</MenuHeading>
            <div className={listClass}>
              {hasLevels ? (
                <div role="listbox" aria-label={t("sessions.effort")}>
                  {levels.map((level, index) => (
                    <MenuOption
                      key={level ?? "__default__"}
                      ref={effortKeys.ref(index)}
                      label={
                        level === undefined
                          ? t("sessions.default")
                          : effortLabel(level, t)
                      }
                      selected={level === modelState.effectiveEffort}
                      roomy={isNarrow}
                      tabIndex={index === selectedLevel ? 0 : -1}
                      mark={
                        level !== undefined &&
                        level === recommended &&
                        level !== modelState.effectiveEffort &&
                        t("sessions.effortRecommended")
                      }
                      data-slot="effort-option"
                      data-effort={level ?? "__default__"}
                      onClick={() => {
                        onSelectEffort(level);
                        onClose();
                      }}
                      onKeyDown={(event) => {
                        if (effortKeys.onKeyDown(event, index)) return;
                        if (event.key === "ArrowLeft") {
                          event.preventDefault();
                          modelKeys.focus(selectedRow);
                        }
                      }}
                    />
                  ))}
                </div>
              ) : (
                ready && (
                  <p
                    data-slot="effort-none"
                    className="px-2 py-1.5 text-2xs text-muted-foreground"
                  >
                    {selectedModelId === undefined && !modelState.defaultModel
                      ? t("sessions.effortPickModel")
                      : t("sessions.effortNone")}
                  </p>
                )
              )}
            </div>
          </div>
        </div>

        {note && (
          <p
            data-slot="model-menu-note"
            title={note}
            className={cn(
              "shrink-0 truncate border-t border-border px-3 text-2xs text-muted-foreground",
              isNarrow ? "py-2.5" : "py-1",
            )}
          >
            {note}
          </p>
        )}
      </div>
    </div>
  );
}

export interface ModelMenuProps extends Omit<
  ModelMenuContentProps,
  "openOn" | "onClose"
> {
  disabled?: boolean;
  /** The agent works: a choice counts from the next message, and the menu says so. */
  running?: boolean;
}

/** The chip that says what answers ("Opus 5.5 High"), and its menu. */
export function ModelMenu({
  disabled = false,
  running = false,
  ...content
}: ModelMenuProps) {
  const { t } = useI18n();
  const menu = useComposerMenu(["model", "effort"], !disabled);
  // The list it was opened for, kept while it closes: what it shows does not change as it fades.
  const openedFor = useRef(menu.open);
  if (menu.open) openedFor.current = menu.open;
  const { selectedAgent, selectedModelId, modelState } = content;

  const model =
    selectedModelId === undefined
      ? modelState.defaultModel?.name
      : (modelState.matched?.name ?? selectedModelId);
  const effort =
    modelState.effectiveEffort && modelState.showEffortChip
      ? effortLabel(modelState.effectiveEffort, t)
      : undefined;
  // What nobody chose and nobody can name is said once.
  const nothing = model === undefined && effort === undefined;
  const main = nothing
    ? t(
        modelState.showEffortChip
          ? "sessions.modelEffortDefault"
          : "sessions.modelDefault",
      )
    : (model ?? t("sessions.modelDefault"));
  const level =
    effort ??
    (nothing || !modelState.showEffortChip
      ? undefined
      : t("sessions.effortDefault"));
  const missing = modelState.isMissingModel && t("sessions.modelNotInList");
  const said = [main, missing, level].filter(Boolean).join(" ");

  return (
    <PickerSurface
      open={menu.open !== undefined}
      onOpenChange={menu.setOpen}
      onCloseAutoFocus={menu.returnFocus}
      isNarrow={content.isNarrow}
      title={t("sessions.modelMenu")}
      appliesNote={t("sessions.appliesNextMessage")}
      noteShown={running}
      slot="model-menu"
      popoverClassName="w-[360px]"
      trigger={
        <button
          type="button"
          disabled={disabled}
          data-slot="model-chip"
          data-agent={selectedAgent}
          data-model-missing={missing ? "true" : undefined}
          aria-label={`${t("sessions.modelMenu")}: ${agentLabel(selectedAgent, t)} · ${said}`}
          title={menuTitle(t("sessions.modelMenu"), menu.keysText)}
          className={cn(pickerChipClass, missing && "border-warn/40")}
        >
          <ProviderLogo provider={selectedAgent} size="sm" />
          {nothing ? (
            <>
              <span className="truncate group-data-[compact]/chips:hidden">
                {main}
              </span>
              {/* A row too narrow for every chip says it in a word. */}
              <span className="hidden truncate group-data-[compact]/chips:inline">
                {t("sessions.default")}
              </span>
            </>
          ) : (
            <span className="truncate">{main}</span>
          )}
          {missing && (
            <>
              {/* Two words on screen are two words to whoever says the button's name. */}{" "}
              <Badge
                variant="warn"
                data-slot="model-missing-badge"
                className="h-4 px-1 text-2xs"
              >
                {missing}
              </Badge>
            </>
          )}
          {level && (
            <>
              {" "}
              <span
                data-slot="model-chip-effort"
                className={cn(
                  "shrink-0 font-normal text-muted-foreground",
                  // A row too narrow for every chip drops the words that name no choice.
                  !effort && "group-data-[compact]/chips:hidden",
                )}
              >
                {level}
              </span>
            </>
          )}
          <ChevronDown
            aria-hidden="true"
            className="size-3 shrink-0 text-muted-foreground group-data-[compact]/chips:hidden"
          />
        </button>
      }
    >
      <ModelMenuContent
        // From one key's list to the other's it starts again, on that list.
        key={openedFor.current}
        {...content}
        openOn={openedFor.current === "effort" ? "effort" : "model"}
        onClose={() => menu.setOpen(false)}
      />
    </PickerSurface>
  );
}
