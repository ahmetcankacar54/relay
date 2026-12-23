import { ListFilter, X } from "lucide-react";
import { ProviderLogo } from "@/components/ProviderLogo";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuRadioGroup,
  DropdownMenuRadioItem,
  DropdownMenuSeparator,
  DropdownMenuSub,
  DropdownMenuSubContent,
  DropdownMenuSubTrigger,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { useI18n, type T } from "@/data/i18n";
import { cn } from "@/lib/utils";
import type { AccountProvider } from "../../../shared/types";
import type { AccountGroupBy, AccountSort } from "./accountGroups";
import {
  providerShortLabel,
  type AccountFilter,
  type ProviderFilter,
} from "./accountLabels";

interface Choice<V extends string> {
  value: V;
  label: string;
  provider?: AccountProvider;
  count?: number;
}

/** One line of the menu: what is chosen, by name, and the choices beside it. */
function Choose<V extends string>({
  name,
  value,
  choices,
  onChange,
}: {
  name: string;
  value: V;
  choices: Choice<V>[];
  onChange: (value: V) => void;
}) {
  const chosen = choices.find((c) => c.value === value) ?? choices[0];
  return (
    <DropdownMenuSub>
      <DropdownMenuSubTrigger className="h-7 gap-3 py-0 [&>svg:last-child]:ml-0 [&>svg:last-child]:size-3.5">
        <span className="grow">{name}</span>
        <span className="max-w-40 truncate text-muted-foreground">
          {chosen?.label}
        </span>
      </DropdownMenuSubTrigger>
      <DropdownMenuSubContent data-density="compact" className="min-w-44">
        <DropdownMenuRadioGroup
          aria-label={name}
          value={value}
          onValueChange={(v) => onChange(v as V)}
        >
          {choices.map((c) => (
            <DropdownMenuRadioItem
              key={c.value}
              value={c.value}
              className="h-7 py-0"
            >
              {c.provider && <ProviderLogo provider={c.provider} />}
              <span className="grow">{c.label}</span>
              {c.count !== undefined && (
                <span className="text-2xs text-muted-foreground tabular-nums">
                  {c.count}
                </span>
              )}
            </DropdownMenuRadioItem>
          ))}
        </DropdownMenuRadioGroup>
      </DropdownMenuSubContent>
    </DropdownMenuSub>
  );
}

const showChoices = (t: T): Choice<AccountFilter>[] => [
  { value: "all", label: t("accounts.all") },
  { value: "connected", label: t("accounts.claudeAppSignInSaved") },
  { value: "personal", label: t("common.personal") },
  { value: "work", label: t("common.work") },
];

/** How the list is shown, behind one button: which accounts, grouped by what, in what order. */
export function AccountsViewMenu({
  provider,
  onProvider,
  counts,
  total,
  filter,
  onFilter,
  groupBy,
  onGroupBy,
  sort,
  onSort,
}: {
  provider: ProviderFilter;
  onProvider: (provider: ProviderFilter) => void;
  counts: Record<AccountProvider, number>;
  total: number;
  filter: AccountFilter;
  onFilter: (filter: AccountFilter) => void;
  groupBy: AccountGroupBy;
  onGroupBy: (groupBy: AccountGroupBy) => void;
  sort: AccountSort;
  onSort: (sort: AccountSort) => void;
}) {
  const { t } = useI18n();
  const providers = (
    ["claude", "codex", "antigravity", "gemini"] as const
  ).filter((p) => counts[p] > 0);
  const changed =
    provider !== "all" ||
    filter !== "all" ||
    groupBy !== "provider" ||
    sort !== "default";
  return (
    // Not modal: the list it changes stays reachable while it is open.
    <DropdownMenu modal={false}>
      <DropdownMenuTrigger asChild>
        <Button
          type="button"
          variant="ghost"
          size="icon"
          data-slot="accounts-view"
          data-active={changed ? "" : undefined}
          aria-label={t("accounts.view")}
          title={t("accounts.view")}
          className={cn(
            "text-muted-foreground",
            changed && "bg-brand/12 text-brand hover:text-brand",
          )}
        >
          <ListFilter />
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent
        align="end"
        data-density="compact"
        className="min-w-60"
      >
        {/* A list of one provider's accounts has nothing to choose between. */}
        {providers.length > 1 && (
          <Choose
            name={t("common.provider")}
            value={provider}
            onChange={onProvider}
            choices={[
              {
                value: "all" as ProviderFilter,
                label: t("accounts.all"),
                count: total,
              },
              ...providers.map((p) => ({
                value: p as ProviderFilter,
                label: providerShortLabel(p),
                provider: p,
                count: counts[p],
              })),
            ]}
          />
        )}
        <Choose
          name={t("accounts.show")}
          value={filter}
          onChange={onFilter}
          choices={showChoices(t)}
        />
        <DropdownMenuSeparator />
        <Choose
          name={t("accounts.groupBy")}
          value={groupBy}
          onChange={onGroupBy}
          choices={[
            { value: "provider", label: t("common.provider") },
            { value: "workGroup", label: t("accounts.workGroup") },
            { value: "none", label: t("accounts.none") },
          ]}
        />
        <Choose
          name={t("accounts.sort")}
          value={sort}
          onChange={onSort}
          choices={[
            { value: "default", label: t("accounts.default") },
            { value: "name", label: t("accounts.name") },
            { value: "usage", label: t("accounts.n5HourUse") },
            { value: "reset", label: t("accounts.nextReset") },
          ]}
        />
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

/** Above the list while it is narrowed: to what, and the button that ends it. */
export function AccountsFilterLine({
  provider,
  filter,
  onClear,
}: {
  provider: ProviderFilter;
  filter: AccountFilter;
  onClear: () => void;
}) {
  const { t } = useI18n();
  if (provider === "all" && filter === "all") return null;
  const words = [
    provider !== "all" && providerShortLabel(provider),
    filter !== "all" && showChoices(t).find((c) => c.value === filter)?.label,
  ].filter(Boolean);
  return (
    <div
      data-slot="accounts-filter-line"
      className="flex h-8 items-center gap-2 rounded-md bg-brand/10 pr-1 pl-3 text-xs"
    >
      <ListFilter aria-hidden="true" className="size-3.5 shrink-0 text-brand" />
      <span className="min-w-0 flex-1 truncate">{words.join(" · ")}</span>
      <Button
        type="button"
        variant="ghost"
        size="icon-xs"
        aria-label={t("sessions.filter.clear")}
        title={t("sessions.filter.clear")}
        onClick={onClear}
      >
        <X className="size-3.5" />
      </Button>
    </div>
  );
}
