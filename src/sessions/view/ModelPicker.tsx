import {
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent,
} from "react";
import { Check, ChevronDown } from "lucide-react";
import type { Agent, AgentInfo, Model } from "../../../shared/sessions";
import { SearchIcon } from "@/components/icons";
import { ProviderLogo } from "@/components/ProviderLogo";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { ScrollArea } from "@/components/ui/scroll-area";
import { Skeleton } from "@/components/ui/skeleton";
import { useI18n } from "@/data/i18n";
import { cn } from "@/lib/utils";
import { filterModels, findModelById, resolveModelState } from "../lib/pickers";
import { searchMatches } from "../lib/search-fold";
import type { ModelsCacheEntry } from "../store";
import { agentLabel } from "./labels";
import { PickerSurface, pickerChipClass } from "./PickerSurface";

interface ModelOptionRow {
  key: string;
  kind: "missing" | "default" | "model";
  modelId: string | undefined;
  label: string;
  note?: string;
  badge?: "default" | "missing";
  selected: boolean;
}

export interface ModelPickerContentProps {
  agents: readonly AgentInfo[];
  selectedAgent: Agent;
  selectedModelId?: string;
  allowAgentSwitch: boolean;
  isNarrow: boolean;
  modelsEntryFor: (agent: Agent) => ModelsCacheEntry | undefined;
  accountNameFor: (agent: Agent) => string | undefined;
  onRequestModels: (agent: Agent) => void;
  onSelect: (agent: Agent, modelId: string | undefined) => void;
}

export function ModelPickerContent({
  agents,
  selectedAgent,
  selectedModelId,
  allowAgentSwitch,
  isNarrow,
  modelsEntryFor,
  accountNameFor,
  onRequestModels,
  onSelect,
}: ModelPickerContentProps) {
  const { t } = useI18n();
  const listboxId = useId();
  const searchRef = useRef<HTMLInputElement | null>(null);
  const [viewedAgent, setViewedAgent] = useState<Agent>(selectedAgent);
  const [search, setSearch] = useState("");
  const [activeIndex, setActiveIndex] = useState(0);

  // Sync viewed agent when parent changes selectedAgent (e.g. thread switch).
  useEffect(() => {
    setViewedAgent(selectedAgent);
  }, [selectedAgent]);

  // Visible agents in the left column: all agents in a new session, or the thread's agent alone.
  const displayedAgents = useMemo(() => {
    if (allowAgentSwitch) return agents;
    const match = agents.find((info) => info.agent === selectedAgent);
    if (match) return [match];
    return [
      {
        agent: selectedAgent,
        available: true,
        capabilities: {
          agent: selectedAgent,
          access: [],
          images: false,
          imageMaxBytes: 0,
          questions: false,
          interrupt: false,
          steer: false,
          resume: false,
          import: false,
          accounts: selectedAgent === "claude",
        },
      },
    ];
  }, [agents, allowAgentSwitch, selectedAgent]);

  // Load models independently for every available displayed agent that has no list yet, or none
  // any more once its account is known (an already-errored entry waits for Retry).
  const lacking = displayedAgents
    .filter((info) => info.available && !modelsEntryFor(info.agent))
    .map((info) => info.agent)
    .join(" ");
  useEffect(() => {
    if (!lacking) return;
    for (const agent of lacking.split(" ")) onRequestModels(agent as Agent);
  }, [lacking, onRequestModels]);

  // Focus the search field when the picker opens.
  useEffect(() => {
    searchRef.current?.focus();
  }, []);

  const viewedAgentInfo = displayedAgents.find(
    (info) => info.agent === viewedAgent,
  );
  const viewedEntry = modelsEntryFor(viewedAgent);
  const viewedModels: readonly Model[] = useMemo(
    () => viewedEntry?.models ?? [],
    [viewedEntry],
  );
  const isViewedAvailable = viewedAgentInfo?.available ?? true;
  const isViewingSelectedAgent = viewedAgent === selectedAgent;

  const selectedState = useMemo(
    () =>
      resolveModelState({
        modelsEntry: isViewingSelectedAgent ? viewedEntry : undefined,
        selectedModelId: isViewingSelectedAgent ? selectedModelId : undefined,
      }),
    [isViewingSelectedAgent, viewedEntry, selectedModelId],
  );

  const defaultModel = useMemo(
    () => viewedModels.find((m) => m.isDefault),
    [viewedModels],
  );

  const rows: ModelOptionRow[] = useMemo(() => {
    if (!isViewedAvailable || viewedEntry?.status !== "ready") return [];
    const list: ModelOptionRow[] = [];
    const needle = search.trim();

    if (
      isViewingSelectedAgent &&
      selectedState.isMissingModel &&
      selectedModelId
    ) {
      if (
        !needle ||
        searchMatches(selectedModelId, needle) ||
        searchMatches(t("sessions.modelNotInList"), needle)
      ) {
        list.push({
          key: `missing:${selectedModelId}`,
          kind: "missing",
          modelId: selectedModelId,
          label: selectedModelId,
          badge: "missing",
          selected: true,
        });
      }
    }

    const defaultLabel = t("sessions.default");
    const defaultNote = defaultModel
      ? t("sessions.defaultModelUses", { model: defaultModel.name })
      : t("sessions.defaultModelNote");
    if (
      !needle ||
      searchMatches(defaultLabel, needle) ||
      searchMatches("default", needle)
    ) {
      list.push({
        key: "__default__",
        kind: "default",
        modelId: undefined,
        label: defaultLabel,
        note: defaultNote,
        selected: isViewingSelectedAgent && selectedModelId === undefined,
      });
    }

    const matchedSelectedId = isViewingSelectedAgent
      ? findModelById(viewedModels, selectedModelId)?.listed.id
      : undefined;

    for (const model of filterModels(viewedModels, search)) {
      list.push({
        key: model.id,
        kind: "model",
        modelId: model.id,
        label: model.name,
        note: model.note,
        badge: model.isDefault ? "default" : undefined,
        selected: matchedSelectedId === model.id,
      });
    }

    return list;
  }, [
    isViewedAvailable,
    viewedEntry?.status,
    viewedModels,
    search,
    isViewingSelectedAgent,
    selectedState.isMissingModel,
    selectedModelId,
    defaultModel,
    t,
  ]);

  // Keep activeIndex in bounds and reset to the chosen row on agent/search/load changes.
  const clampedActiveIndex =
    rows.length === 0
      ? -1
      : Math.min(Math.max(activeIndex, 0), rows.length - 1);

  const rowsRef = useRef(rows);
  rowsRef.current = rows;
  useEffect(() => {
    const selectedIdx = rowsRef.current.findIndex((row) => row.selected);
    setActiveIndex(selectedIdx >= 0 ? selectedIdx : 0);
  }, [viewedAgent, search, viewedEntry?.status]);

  function agentStatusLine(info: AgentInfo): string {
    if (!info.available) return t("sessions.notInstalled");
    if (info.capabilities.accounts) {
      return accountNameFor(info.agent) ?? t("sessions.chooseAccount");
    }
    return t("sessions.usesOwnSignIn");
  }

  function handleSearchKeyDown(event: KeyboardEvent<HTMLInputElement>) {
    if (event.key === "ArrowDown") {
      event.preventDefault();
      if (rows.length > 0) {
        setActiveIndex((prev) => Math.min(rows.length - 1, prev + 1));
      }
      return;
    }
    if (event.key === "ArrowUp") {
      event.preventDefault();
      if (rows.length > 0) {
        setActiveIndex((prev) => Math.max(0, prev - 1));
      }
      return;
    }
    if (event.key === "Home") {
      if (rows.length > 0) {
        event.preventDefault();
        setActiveIndex(0);
      }
      return;
    }
    if (event.key === "End") {
      if (rows.length > 0) {
        event.preventDefault();
        setActiveIndex(rows.length - 1);
      }
      return;
    }
    if (event.key === "Enter") {
      if (clampedActiveIndex >= 0 && rows[clampedActiveIndex]) {
        event.preventDefault();
        const chosen = rows[clampedActiveIndex];
        onSelect(viewedAgent, chosen.modelId);
      }
    }
  }

  function handleContainerKeyDown(event: KeyboardEvent<HTMLDivElement>) {
    if (event.target === searchRef.current) return;
    if (
      event.key.length === 1 &&
      !event.metaKey &&
      !event.ctrlKey &&
      !event.altKey
    ) {
      searchRef.current?.focus();
      setSearch((prev) => prev + event.key);
      event.preventDefault();
    }
  }

  function handleAgentKeyDown(
    event: KeyboardEvent<HTMLButtonElement>,
    index: number,
  ) {
    if (!allowAgentSwitch) return;
    const prevKey = isNarrow ? "ArrowLeft" : "ArrowUp";
    const nextKey = isNarrow ? "ArrowRight" : "ArrowDown";
    if (event.key !== prevKey && event.key !== nextKey) return;
    const step = event.key === nextKey ? 1 : -1;
    for (let offset = 1; offset <= displayedAgents.length; offset++) {
      const candidateIndex =
        (index + step * offset + displayedAgents.length) %
        displayedAgents.length;
      const candidate = displayedAgents[candidateIndex];
      if (candidate?.available) {
        event.preventDefault();
        setViewedAgent(candidate.agent);
        return;
      }
    }
  }

  /** The list is drawn only with rows in it: the field controls it only then. */
  const listShown = rows.length > 0;
  const activeOptionId =
    listShown && clampedActiveIndex >= 0
      ? `${listboxId}-opt-${clampedActiveIndex}`
      : undefined;

  return (
    <div
      data-slot="model-picker-content"
      onKeyDown={handleContainerKeyDown}
      className={cn(
        "flex min-w-0",
        isNarrow ? "flex-col" : "h-[336px] flex-row",
      )}
    >
      <div
        data-slot="model-picker-agents"
        aria-label={t("sessions.agent")}
        className={cn(
          "shrink-0 bg-muted/40",
          isNarrow
            ? "flex items-center gap-1 overflow-x-auto border-b border-border px-3 py-2"
            : "flex w-[176px] flex-col gap-0.5 border-r border-border p-1.5",
        )}
      >
        {displayedAgents.map((info, index) => {
          const isViewed = info.agent === viewedAgent;
          const status = agentStatusLine(info);

          if (!allowAgentSwitch) {
            return (
              <div
                key={info.agent}
                data-slot="model-picker-agent"
                data-agent={info.agent}
                data-active="true"
                className={cn(
                  "flex items-center gap-2 rounded-sm bg-accent px-2 py-1.5 text-left text-accent-foreground",
                  isNarrow ? "w-full" : "w-full",
                )}
              >
                <ProviderLogo provider={info.agent} size="md" />
                <div className="min-w-0 flex-1">
                  <div className="truncate text-xs font-medium text-foreground">
                    {agentLabel(info.agent, t)}
                  </div>
                  <div
                    title={status}
                    className="truncate text-2xs text-muted-foreground"
                  >
                    {status}
                  </div>
                </div>
              </div>
            );
          }

          return (
            <button
              key={info.agent}
              type="button"
              disabled={!info.available}
              aria-pressed={isViewed}
              data-slot="model-picker-agent"
              data-agent={info.agent}
              data-active={isViewed ? "true" : undefined}
              onClick={() => {
                setViewedAgent(info.agent);
                if (!modelsEntryFor(info.agent)) {
                  onRequestModels(info.agent);
                }
                searchRef.current?.focus();
              }}
              onKeyDown={(event) => handleAgentKeyDown(event, index)}
              className={cn(
                "flex items-center gap-2 rounded-sm px-2 py-1.5 text-left transition-colors outline-none hover:bg-accent focus-visible:ring-[3px] focus-visible:ring-ring/50 disabled:pointer-events-none disabled:opacity-50",
                isNarrow ? "shrink-0" : "w-full",
                isViewed && "bg-accent text-accent-foreground",
              )}
            >
              <ProviderLogo provider={info.agent} size="md" />
              <div className="min-w-0 flex-1">
                <div className="truncate text-xs font-medium text-foreground">
                  {agentLabel(info.agent, t)}
                </div>
                <div
                  title={status}
                  className="truncate text-2xs text-muted-foreground"
                >
                  {status}
                </div>
              </div>
            </button>
          );
        })}
      </div>

      <div className="flex min-h-0 min-w-0 flex-1 flex-col">
        <div className="shrink-0 border-b border-border p-2">
          <div className="relative">
            <SearchIcon
              aria-hidden="true"
              className="pointer-events-none absolute top-1/2 left-2.5 size-3.5 -translate-y-1/2 text-muted-foreground"
            />
            <Input
              ref={searchRef}
              type="search"
              role="combobox"
              aria-expanded={listShown}
              aria-controls={listShown ? listboxId : undefined}
              aria-activedescendant={activeOptionId}
              aria-label={t("sessions.searchModels")}
              placeholder={t("sessions.searchModels")}
              value={search}
              onChange={(event) => setSearch(event.target.value)}
              onKeyDown={handleSearchKeyDown}
              data-slot="model-picker-search"
              className="h-7 pl-8 pr-2 text-xs shadow-none"
            />
          </div>
        </div>

        <ScrollArea
          className={cn("min-h-0 flex-1", isNarrow && "max-h-[44dvh]")}
        >
          <div className="p-1.5">
            {!isViewedAvailable ? (
              <p className="px-2.5 py-6 text-center text-xs text-muted-foreground">
                {t("sessions.notInstalled")}
              </p>
            ) : !viewedEntry || viewedEntry.status === "loading" ? (
              <div
                aria-busy="true"
                data-slot="model-picker-loading"
                className="flex flex-col gap-1.5 p-1"
              >
                {[0, 1, 2].map((idx) => (
                  <div
                    key={idx}
                    data-slot="model-skeleton"
                    className="flex flex-col gap-1.5 rounded-sm px-2 py-2"
                  >
                    <Skeleton className="h-3.5 w-32" />
                    <Skeleton className="h-3 w-48" />
                  </div>
                ))}
              </div>
            ) : viewedEntry.status === "error" ? (
              <div
                data-slot="model-picker-error"
                className="flex flex-col items-center gap-2 px-3 py-6 text-center"
              >
                <p className="text-xs text-muted-foreground">
                  {t("sessions.modelsLoadFailed")}
                </p>
                <Button
                  type="button"
                  variant="outline"
                  size="xs"
                  data-slot="models-retry"
                  onClick={() => onRequestModels(viewedAgent)}
                >
                  {t("sessions.retry")}
                </Button>
              </div>
            ) : rows.length === 0 ? (
              <p className="px-2.5 py-6 text-center text-xs text-muted-foreground">
                {t("sessions.noMatchingModels")}
              </p>
            ) : (
              <div
                id={listboxId}
                role="listbox"
                aria-label={t("sessions.model")}
                className="flex flex-col gap-0.5"
              >
                {rows.map((row, idx) => {
                  const isActive = idx === clampedActiveIndex;
                  return (
                    <button
                      key={row.key}
                      id={`${listboxId}-opt-${idx}`}
                      type="button"
                      role="option"
                      tabIndex={-1}
                      aria-selected={row.selected}
                      data-slot="model-row"
                      data-model-id={row.modelId ?? "__default__"}
                      data-model-kind={row.kind}
                      data-active={isActive ? "true" : undefined}
                      onMouseEnter={() => setActiveIndex(idx)}
                      onClick={() => onSelect(viewedAgent, row.modelId)}
                      className={cn(
                        "flex w-full items-start justify-between gap-2 rounded-sm px-2.5 py-2 text-left transition-colors outline-none hover:bg-accent focus-visible:ring-[3px] focus-visible:ring-ring/50",
                        isActive && "bg-accent text-accent-foreground",
                      )}
                    >
                      <div className="min-w-0 flex-1">
                        <div className="flex items-center gap-1.5">
                          <span
                            data-slot="model-row-name"
                            title={row.label}
                            className="truncate text-xs font-medium text-foreground"
                          >
                            {row.label}
                          </span>
                          {row.badge === "default" && (
                            <Badge variant="secondary">
                              {t("sessions.default")}
                            </Badge>
                          )}
                          {row.badge === "missing" && (
                            <Badge variant="warn">
                              {t("sessions.modelNotInList")}
                            </Badge>
                          )}
                        </div>
                        {row.note && (
                          <p
                            data-slot="model-row-note"
                            title={row.note}
                            className="mt-0.5 truncate text-2xs text-muted-foreground"
                          >
                            {row.note}
                          </p>
                        )}
                      </div>
                      <span className="mt-0.5 flex size-4 shrink-0 items-center justify-center">
                        {row.selected && (
                          <Check
                            aria-hidden="true"
                            className="size-3.5 text-foreground"
                          />
                        )}
                      </span>
                    </button>
                  );
                })}
              </div>
            )}
          </div>
        </ScrollArea>
      </div>
    </div>
  );
}

export interface ModelPickerProps {
  agents: readonly AgentInfo[];
  selectedAgent: Agent;
  selectedModelId?: string;
  allowAgentSwitch: boolean;
  isNarrow: boolean;
  disabled?: boolean;
  modelsEntryFor: (agent: Agent) => ModelsCacheEntry | undefined;
  accountNameFor: (agent: Agent) => string | undefined;
  onRequestModels: (agent: Agent) => void;
  onSelect: (agent: Agent, modelId: string | undefined) => void;
}

export function ModelPicker({
  agents,
  selectedAgent,
  selectedModelId,
  allowAgentSwitch,
  isNarrow,
  disabled = false,
  modelsEntryFor,
  accountNameFor,
  onRequestModels,
  onSelect,
}: ModelPickerProps) {
  const { t } = useI18n();
  const [open, setOpen] = useState(false);

  const selectedEntry = modelsEntryFor(selectedAgent);
  const resolved = resolveModelState({
    modelsEntry: selectedEntry,
    selectedModelId,
  });

  const chipLabel =
    selectedModelId === undefined
      ? t("sessions.default")
      : (resolved.matched?.name ?? selectedModelId);
  const missingNote = resolved.isMissingModel && t("sessions.modelNotInList");

  const trigger = (
    <button
      type="button"
      disabled={disabled}
      data-slot="model-chip"
      data-agent={selectedAgent}
      data-model-missing={resolved.isMissingModel ? "true" : undefined}
      aria-label={`${t("sessions.model")}: ${agentLabel(selectedAgent, t)} · ${chipLabel}${missingNote ? ` ${missingNote}` : ""}`}
      className={cn(pickerChipClass, missingNote && "border-warn/40")}
    >
      <ProviderLogo provider={selectedAgent} size="sm" />
      <span className="truncate">{chipLabel}</span>
      {missingNote && (
        <>
          {/* Two words on screen are two words to whoever says the button's name. */}{" "}
          <Badge
            variant="warn"
            data-slot="model-missing-badge"
            className="h-4 px-1 text-2xs"
          >
            {missingNote}
          </Badge>
        </>
      )}
      <ChevronDown
        aria-hidden="true"
        className="size-3 shrink-0 text-muted-foreground"
      />
    </button>
  );

  return (
    <PickerSurface
      open={open}
      onOpenChange={setOpen}
      isNarrow={isNarrow}
      title={t("sessions.model")}
      appliesNote={t("sessions.appliesNextMessage")}
      slot="model-picker"
      trigger={trigger}
      popoverClassName="w-[520px] max-w-[calc(100vw-2rem)]"
    >
      <ModelPickerContent
        agents={agents}
        selectedAgent={selectedAgent}
        selectedModelId={selectedModelId}
        allowAgentSwitch={allowAgentSwitch}
        isNarrow={isNarrow}
        modelsEntryFor={modelsEntryFor}
        accountNameFor={accountNameFor}
        onRequestModels={onRequestModels}
        onSelect={(agent, modelId) => {
          onSelect(agent, modelId);
          setOpen(false);
        }}
      />
    </PickerSurface>
  );
}
