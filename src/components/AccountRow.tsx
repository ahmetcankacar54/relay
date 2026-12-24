import {
  createContext,
  useContext,
  useId,
  type KeyboardEvent,
  type MouseEvent,
  type ReactNode,
} from "react";
import { ChevronDown } from "lucide-react";
import { DetailsCard, useDetailsCard } from "@/components/DetailsCard";
import { ProviderLogo } from "@/components/ProviderLogo";
import { useI18n } from "@/data/i18n";
import { isFull, limitName, type ShownLimit } from "@/lib/account-limits";
import { formatPercent, meterFill, meterTone } from "@/lib/meter";
import { cn } from "@/lib/utils";
import type { AccountProvider } from "../../shared/types";

/*
 * The accounts as a list to read down, the same on every page: who they belong to once on the left,
 * then a line each with the name, its one state or step, one limit as a bar and a figure, and when
 * that changes. No boxes, no tags and no dots; a colour only where a limit is nearly used up or is.
 * What a line leaves out opens over it (`details`) and is on the account's page.
 *
 * The list is one grid and every group and line a subgrid of it, so the columns line up in every
 * language without a width written for the longest one; only the name gives way.
 */

const LISTS = {
  /** The owner's column on the left, then the lines; below 56rem the owner stands above its lines. */
  labelled:
    "@4xl:grid-cols-[8.5rem_minmax(0,1fr)_fit-content(10.5rem)_7.5rem_auto_fit-content(13rem)_auto]",
  /** Lines alone, each with its provider's mark. */
  plain:
    "@4xl:grid-cols-[minmax(0,1fr)_fit-content(10.5rem)_7.5rem_auto_fit-content(13rem)_auto]",
} as const;
/** Without the owner's column; under 40rem without the bar too, so the names keep their room. */
const NARROW =
  "grid-cols-[minmax(0,1fr)_fit-content(8.5rem)_auto_fit-content(12rem)_auto] @[40rem]:grid-cols-[minmax(0,1fr)_fit-content(10.5rem)_4.5rem_auto_fit-content(13rem)_auto]";

const stop = (e: MouseEvent | KeyboardEvent) => e.stopPropagation();

/** Whether the heading above a line names its provider, so that the line needs no mark of it. */
const ProviderNamedContext = createContext(false);

/** The elements the arrow keys move between: the owners' names, where they close, and the accounts'. */
const NAV = "[data-list-nav]";

/**
 * Arrow keys move between the names in reading order; Home and End go to the first and the last. On an
 * owner, Left closes its lines and Right opens them; on an account, Left goes to its owner. Keys typed
 * in any other control of a line are left to it.
 */
export function navigateAccounts(e: KeyboardEvent<HTMLElement>) {
  const target = e.target as HTMLElement;
  if (!target.matches(NAV)) return;
  const stops = [...e.currentTarget.querySelectorAll<HTMLElement>(NAV)];
  const at = stops.indexOf(target);
  const owner = target.dataset.slot === "list-group";
  let next: HTMLElement | null | undefined;
  switch (e.key) {
    case "ArrowDown":
      next = stops[at + 1];
      break;
    case "ArrowUp":
      next = stops[at - 1];
      break;
    case "Home":
      next = stops[0];
      break;
    case "End":
      next = stops.at(-1);
      break;
    case "ArrowLeft":
      if (owner) {
        if (target.getAttribute("aria-expanded") !== "true") return;
        target.click();
      } else
        next = target
          .closest("[data-slot=list-section]")
          ?.querySelector<HTMLElement>(`button[data-slot=list-group]`);
      break;
    case "ArrowRight":
      if (!owner || target.getAttribute("aria-expanded") !== "false") return;
      target.click();
      break;
    default:
      return;
  }
  e.preventDefault();
  next?.focus();
}

export function AccountRows({
  label,
  slot,
  labelled = false,
  children,
}: {
  label: string;
  slot: string;
  labelled?: boolean;
  children: ReactNode;
}) {
  return (
    // The type of a page to read: 14 px names, 13 px words beside them.
    <div
      data-slot={slot}
      data-density="reading"
      className="@container"
      role="group"
      aria-label={label}
      onKeyDown={navigateAccounts}
    >
      <div
        className={cn(
          "grid items-center gap-x-3.5 @4xl:gap-x-5",
          NARROW,
          LISTS[labelled ? "labelled" : "plain"],
        )}
      >
        {children}
      </div>
    </div>
  );
}

/** Whose accounts these are, once, and their lines. With `onToggle` the name opens and closes them. */
export function AccountGroup({
  id,
  provider,
  name,
  count,
  open = true,
  onToggle,
  children,
}: {
  id: string;
  provider?: AccountProvider;
  name: string;
  /** How many there are: said while they are closed. */
  count: number;
  open?: boolean;
  onToggle?: () => void;
  children: ReactNode;
}) {
  const { t } = useI18n();
  const label = (
    <>
      {provider && <ProviderLogo provider={provider} />}
      <span className="min-w-0 truncate">{name}</span>
    </>
  );
  const box =
    "col-span-full flex h-9 min-w-0 items-center gap-2.5 text-sm text-muted-foreground @4xl:col-span-1 @4xl:col-start-1 @4xl:row-start-1 @4xl:h-9.5";
  return (
    <div
      data-slot="list-section"
      className="col-span-full grid grid-cols-subgrid border-t py-3 first:border-t-0 first:pt-0 @4xl:py-4.5"
    >
      {onToggle ? (
        <button
          type="button"
          data-slot="list-group"
          data-provider={provider}
          data-list-nav=""
          aria-expanded={open}
          aria-controls={id}
          onClick={onToggle}
          className={cn(
            box,
            "group/owner justify-self-start rounded-sm text-start outline-none hover:text-foreground focus-visible:ring-[3px] focus-visible:ring-ring/50",
          )}
        >
          {label}
          {/* Open lines need no mark; the pointer, the focus or closed lines bring it. */}
          <ChevronDown
            aria-hidden="true"
            className={cn(
              "size-3.5 shrink-0 transition-[transform,opacity]",
              open
                ? "opacity-0 group-hover/owner:opacity-100 group-focus-visible/owner:opacity-100"
                : "-rotate-90",
            )}
          />
        </button>
      ) : (
        <div data-slot="list-group" data-provider={provider} className={box}>
          {label}
        </div>
      )}
      {/* Closed, the lines stay in the page (the name points at them) but hold nothing. */}
      <div
        id={id}
        role="group"
        aria-label={name}
        className="col-span-full grid grid-cols-subgrid @4xl:col-start-2 @4xl:row-start-1"
      >
        {open ? (
          <ProviderNamedContext.Provider value={!!provider}>
            {children}
          </ProviderNamedContext.Provider>
        ) : (
          <p className="col-span-full flex h-9.5 items-center text-xs text-muted-foreground">
            {t("accounts.accounts", { accountsLength: count })}
          </p>
        )}
      </div>
    </div>
  );
}

const TONES = {
  ok: "",
  warn: "text-warn-foreground",
  crit: "text-crit",
  none: "",
} as const;

/** One account. The figure is the limit that decides whether it works now; `words` say when that changes. */
export function AccountRow({
  name,
  provider,
  tags,
  onOpen,
  state,
  step,
  waits,
  limit,
  words,
  wordsTitle,
  tone,
  faded,
  quiet,
  details,
  end,
  data,
}: {
  name: string;
  /** Its mark stands before the name where no heading names the provider. */
  provider?: AccountProvider;
  /** Right after the name: that it is open in a window of its own. */
  tags?: ReactNode;
  /** Opens the account's page: a click anywhere on the line, or its name with the keyboard. */
  onOpen?: () => void;
  /** Its one state ("in use"); beside the name while a step takes its place. */
  state?: ReactNode;
  /** The one step to take: Switch, Save sign-in, Refresh. */
  step?: ReactNode;
  /** The step is possible but nothing asks for it: it shows under the pointer or the focus. */
  waits?: boolean;
  limit?: ShownLimit;
  /** When the limit resets or opens, or what is wrong; without a figure, why. */
  words?: string;
  /** What the words rest on, where that needs saying. */
  wordsTitle?: string;
  /** The words name a problem to act on. */
  tone?: "warn" | "crit";
  /** An old reading: shown, but quieter. */
  faded?: boolean;
  /** Out of play (out of the pool): faded, still readable. */
  quiet?: boolean;
  details?: ReactNode;
  /** The ⋯ menu, the pool's switch. */
  end?: ReactNode;
  data?: Record<`data-${string}`, string>;
}) {
  const { t, language } = useI18n();
  const id = useId();
  const providerNamed = useContext(ProviderNamedContext);
  const card = useDetailsCard(!!details);
  const full = !!limit && isFull(limit);
  const percent = limit && formatPercent(limit.usedPercent, language);
  const figure = full ? t("common.full") : percent;
  const colour = limit ? TONES[meterTone(limit.usedPercent)] : "";
  const dim = (faded || quiet) && "opacity-60";
  return (
    <div
      data-slot="list-row"
      {...data}
      {...card.line}
      onClick={onOpen}
      className={cn(
        "group/row relative col-span-full grid min-h-9.5 grid-cols-subgrid items-center py-1",
        // The ground under the pointer reaches past the text, so the text stays in line with the page.
        "before:pointer-events-none before:absolute before:-inset-x-3 before:inset-y-px before:rounded-md hover:before:bg-foreground/4 has-[[data-list-nav]:focus-visible]:before:bg-foreground/5",
        onOpen && "cursor-pointer",
      )}
    >
      <span
        className={cn(
          "relative flex min-w-0 items-center gap-2",
          quiet && "opacity-60",
        )}
      >
        {provider && !providerNamed && <ProviderLogo provider={provider} />}
        {onOpen ? (
          <button
            type="button"
            data-list-nav=""
            title={name}
            aria-describedby={`${id}state ${id}limit`}
            onClick={(e) => {
              stop(e);
              onOpen();
            }}
            {...card.name}
            className="min-w-0 truncate rounded-xs text-start text-sm font-medium outline-none focus-visible:ring-[3px] focus-visible:ring-ring/50"
          >
            {name}
          </button>
        ) : (
          <span className="min-w-0 truncate text-sm font-medium" title={name}>
            {name}
          </span>
        )}
        {tags}
        {state && step && (
          <span className="shrink-0 text-xs text-muted-foreground">
            {state}
          </span>
        )}
      </span>
      <span
        id={`${id}state`}
        data-slot={step ? "row-step" : "row-state"}
        data-waits={(step && waits) || undefined}
        // A press on a step, a disabled one too, is not a press on the line.
        onClick={step ? stop : undefined}
        className={cn(
          "relative flex min-w-0 items-center justify-end text-xs text-muted-foreground",
          step &&
            waits &&
            "opacity-0 transition-opacity group-hover/row:opacity-100 focus-within:opacity-100 [@media(hover:none)]:opacity-100",
        )}
      >
        {step ||
          (typeof state === "string" ? (
            <span className="truncate">{state}</span>
          ) : (
            state
          ))}
      </span>
      {limit ? (
        <span
          role="meter"
          aria-label={`${limitName(limit, t)} ${figure}`}
          aria-valuemin={0}
          aria-valuemax={100}
          aria-valuenow={Math.round(limit.usedPercent)}
          className={cn(
            "relative hidden h-1 rounded-full bg-track @[40rem]:block",
            dim,
          )}
        >
          <span
            className={cn(
              "absolute inset-y-0 left-0 rounded-full",
              meterFill(limit.usedPercent),
            )}
            style={{ width: `${Math.min(100, limit.usedPercent)}%` }}
          />
        </span>
      ) : (
        // Nothing was read: an empty bar would say that nothing is used.
        <span aria-hidden="true" className="hidden @[40rem]:block" />
      )}
      <span id={`${id}limit`} className="contents">
        <span
          data-slot="row-figure"
          className={cn(
            "relative text-end text-sm font-medium whitespace-nowrap tabular-nums",
            colour,
            dim,
          )}
        >
          {figure}
        </span>
        <span
          data-slot="row-words"
          title={wordsTitle ?? words}
          className={cn(
            "relative min-w-0 truncate text-xs text-muted-foreground",
            tone && TONES[tone],
          )}
        >
          {words}
        </span>
      </span>
      <span onClick={stop} className="relative flex items-center justify-end">
        {end}
      </span>
      <DetailsCard card={card}>{details}</DetailsCard>
    </div>
  );
}

/** A line of its own under an account: a question to answer, a few steps. */
export function AccountNotice({
  children,
  className,
}: {
  children: ReactNode;
  className?: string;
}) {
  return (
    <div className={cn("col-span-full py-1.5", className)}>{children}</div>
  );
}
