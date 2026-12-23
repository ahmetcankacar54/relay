// The session list's filter: one agent, one state, and whether archived sessions are listed.

import { ListFilter as FilterIcon, X } from "lucide-react";
import type { Agent } from "../../../shared/sessions";
import { ProviderLogo } from "@/components/ProviderLogo";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuCheckboxItem,
  DropdownMenuContent,
  DropdownMenuLabel,
  DropdownMenuRadioGroup,
  DropdownMenuRadioItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import type { MessageId, T } from "@/data/i18n";
import { cn } from "@/lib/utils";
import {
  FILTER_STATES,
  isFiltering,
  NO_FILTER,
  type FilterState,
  type ListFilter,
} from "../lib/threads";
import { agentLabel } from "./labels";

const ALL = "all";

const STATE_LABELS: Record<FilterState, MessageId> = {
  running: "sessions.stateRunning",
  unread: "sessions.stateUnread",
  // The word the rows have for it.
  failed: "sessions.filter.failed",
};

/** The button beside the search field and its menu, which stays open while things are chosen. */
export function ListFilterMenu({
  filter,
  onFilter,
  agents,
  includeArchived,
  onIncludeArchived,
  roomy,
  t,
}: {
  filter: ListFilter;
  onFilter: (filter: ListFilter) => void;
  /** The agents the list has sessions of. */
  agents: readonly Agent[];
  includeArchived: boolean;
  onIncludeArchived: (on: boolean) => void;
  roomy: boolean;
  t: T;
}) {
  const active = isFiltering(filter);
  const stay = (event: Event) => event.preventDefault();
  const row = roomy ? "min-h-11" : "h-7 py-0";
  return (
    // Not modal: the list it narrows is not hidden from assistive tech while it is open.
    <DropdownMenu modal={false}>
      <DropdownMenuTrigger asChild>
        <Button
          type="button"
          variant="ghost"
          size="icon-sm"
          data-slot="list-filter"
          data-tauri-drag-region="false"
          data-active={active ? "" : undefined}
          aria-label={t("sessions.filter.title")}
          title={t("sessions.filter.title")}
          className={cn(
            "shrink-0 text-muted-foreground",
            active && "bg-brand/12 text-brand hover:text-brand",
          )}
        >
          <FilterIcon className="size-3.5" />
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent
        align="end"
        data-slot="list-filter-menu"
        data-density={roomy ? undefined : "compact"}
        className="min-w-52"
      >
        {agents.length > 1 && (
          <>
            <DropdownMenuLabel>{t("sessions.agent")}</DropdownMenuLabel>
            <DropdownMenuRadioGroup
              aria-label={t("sessions.agent")}
              value={filter.agent ?? ALL}
              onValueChange={(agent) =>
                onFilter({
                  ...filter,
                  agent: agent === ALL ? undefined : (agent as Agent),
                })
              }
            >
              <DropdownMenuRadioItem
                value={ALL}
                onSelect={stay}
                className={row}
              >
                {t("sessions.filter.all")}
              </DropdownMenuRadioItem>
              {agents.map((agent) => (
                <DropdownMenuRadioItem
                  key={agent}
                  value={agent}
                  onSelect={stay}
                  className={row}
                >
                  <ProviderLogo provider={agent} />
                  {agentLabel(agent, t)}
                </DropdownMenuRadioItem>
              ))}
            </DropdownMenuRadioGroup>
            <DropdownMenuSeparator />
          </>
        )}
        <DropdownMenuLabel>{t("sessions.filter.state")}</DropdownMenuLabel>
        <DropdownMenuRadioGroup
          aria-label={t("sessions.filter.state")}
          value={filter.state ?? ALL}
          onValueChange={(state) =>
            onFilter({
              ...filter,
              state: state === ALL ? undefined : (state as FilterState),
            })
          }
        >
          <DropdownMenuRadioItem value={ALL} onSelect={stay} className={row}>
            {t("sessions.filter.all")}
          </DropdownMenuRadioItem>
          {FILTER_STATES.map((state) => (
            <DropdownMenuRadioItem
              key={state}
              value={state}
              onSelect={stay}
              className={row}
            >
              {t(STATE_LABELS[state])}
            </DropdownMenuRadioItem>
          ))}
        </DropdownMenuRadioGroup>
        <DropdownMenuSeparator />
        <DropdownMenuCheckboxItem
          checked={includeArchived}
          onSelect={stay}
          onCheckedChange={(checked) => onIncludeArchived(checked === true)}
          className={row}
        >
          {t("sessions.showArchived")}
        </DropdownMenuCheckboxItem>
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

/** Above the list while it is narrowed: to what, and the button that ends it. */
export function ListFilterLine({
  filter,
  onFilter,
  t,
}: {
  filter: ListFilter;
  onFilter: (filter: ListFilter) => void;
  t: T;
}) {
  if (!isFiltering(filter)) return null;
  const words = [
    filter.agent && agentLabel(filter.agent, t),
    filter.state && t(STATE_LABELS[filter.state]),
  ].filter(Boolean);
  return (
    <div
      data-slot="list-filter-line"
      className="mb-2 flex h-7 items-center gap-1.5 rounded-sm bg-brand/10 pr-1 pl-2 text-2xs"
    >
      <FilterIcon aria-hidden="true" className="size-3 shrink-0 text-brand" />
      <span className="min-w-0 flex-1 truncate">{words.join(" · ")}</span>
      <Button
        type="button"
        variant="ghost"
        size="icon-xs"
        data-slot="list-filter-clear"
        aria-label={t("sessions.filter.clear")}
        title={t("sessions.filter.clear")}
        onClick={() => onFilter(NO_FILTER)}
      >
        <X className="size-3" />
      </Button>
    </div>
  );
}
