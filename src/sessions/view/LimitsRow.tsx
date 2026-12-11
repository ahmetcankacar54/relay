import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { UsageRing } from "@/components/UsageRing";
import {
  Popover,
  PopoverContent,
  PopoverTrigger,
} from "@/components/ui/popover";
import {
  Sheet,
  SheetContent,
  SheetDescription,
  SheetTitle,
  SheetTrigger,
} from "@/components/ui/sheet";
import { useI18n } from "@/data/i18n";
import {
  hasOtherEntries,
  ringText,
  slotsInUse,
  type LimitsSlot,
} from "../lib/limits";
import { useMediaQuery } from "../lib/use-media-query";
import { useSessions, useSessionsStore } from "../store";
import { LimitsPanel } from "./LimitsPanel";

/** At most this many rings in the row; the popover lists every entry in use. */
const MAX_RINGS = 6;
/** While the popover is open its renewal countdowns and ages move on this often. */
const OPEN_TICK_MS = 30_000;

/** The time now, moving on only while `active` (a timer for nothing on screen is a defect). */
function useNow(active: boolean): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!active) return;
    setNow(Date.now());
    const timer = setInterval(() => setNow(Date.now()), OPEN_TICK_MS);
    return () => clearInterval(timer);
  }, [active]);
  return active ? now : Date.now();
}

/** One entry in use at a glance: the ring of its fullest window, with its reading said in words. */
export function LimitsRing({ slot, now }: { slot: LimitsSlot; now: number }) {
  const { t, language } = useI18n();
  const ring = ringText(slot, now, language, t);
  return (
    <span
      data-slot="limits-ring"
      data-key={slot.key}
      data-state={ring.state}
      title={ring.label}
      className="inline-flex shrink-0"
    >
      <UsageRing
        outer={ring.used}
        size={18}
        state={ring.state}
        label={ring.label}
      />
    </span>
  );
}

/** The rings of the entries in use, at most `MAX_RINGS`, then how many more. */
export function LimitsRings({
  slots,
  now,
}: {
  slots: readonly LimitsSlot[];
  now: number;
}) {
  const { t } = useI18n();
  const shown = slots.slice(0, MAX_RINGS);
  const more = slots.length - shown.length;
  return (
    <span className="flex min-w-0 items-center gap-1.5 overflow-hidden">
      {shown.map((slot) => (
        <LimitsRing key={slot.key} slot={slot} now={now} />
      ))}
      {more > 0 && (
        <span
          data-slot="limits-more"
          className="shrink-0 text-2xs text-muted-foreground tabular-nums"
        >
          {t("sessions.limits.more", { count: more })}
        </span>
      )}
    </span>
  );
}

function LimitsSurface({
  open,
  onOpenChange,
  isNarrow,
  title,
  trigger,
  children,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  isNarrow: boolean;
  title: string;
  trigger: ReactNode;
  children: ReactNode;
}) {
  const scrollerRef = useRef<HTMLDivElement | null>(null);
  // Focus goes to the list, which the keys scroll, not to a button inside it.
  const focusList = (event: Event) => {
    event.preventDefault();
    scrollerRef.current?.focus();
  };
  const scroller = (
    <div
      ref={scrollerRef}
      tabIndex={0}
      role="group"
      aria-label={title}
      data-slot="limits-scroller"
      className="min-h-0 flex-1 overflow-y-auto outline-none focus-visible:ring-[3px] focus-visible:ring-ring/50 focus-visible:ring-inset"
    >
      {children}
    </div>
  );
  if (isNarrow) {
    return (
      <Sheet open={open} onOpenChange={onOpenChange}>
        <SheetTrigger asChild>{trigger}</SheetTrigger>
        <SheetContent
          side="bottom"
          onOpenAutoFocus={focusList}
          data-slot="limits-surface"
          data-mode="sheet"
          className="max-h-[82dvh] gap-0 rounded-t-xl p-0 shadow-none"
        >
          <div className="flex shrink-0 items-center border-b border-border px-4 py-3 pr-10">
            <SheetTitle className="text-sm font-semibold">{title}</SheetTitle>
            <SheetDescription className="sr-only">{title}</SheetDescription>
          </div>
          {scroller}
        </SheetContent>
      </Sheet>
    );
  }
  return (
    <Popover open={open} onOpenChange={onOpenChange}>
      <PopoverTrigger asChild>{trigger}</PopoverTrigger>
      <PopoverContent
        side="top"
        align="start"
        sideOffset={6}
        collisionPadding={8}
        onOpenAutoFocus={focusList}
        aria-label={title}
        data-slot="limits-surface"
        data-mode="popover"
        className="flex max-h-[min(32rem,var(--radix-popover-content-available-height))] w-80 max-w-[calc(100vw-2rem)] flex-col overflow-hidden p-0"
      >
        <div className="shrink-0 border-b border-border px-3 py-2 text-xs font-semibold text-muted-foreground">
          {title}
        </div>
        {scroller}
      </PopoverContent>
    </Popover>
  );
}

/**
 * The foot of the thread list: "Limits" and a ring per entry in use (accounts and agents of the
 * threads that are not archived). A click opens the same entries (a popover, a bottom sheet below
 * 720 px), with one line pointing to Accounts for the others; only while it is open does the page
 * ask the engine for fresh numbers, at most every five minutes.
 */
export function LimitsRow() {
  const { t } = useI18n();
  const store = useSessionsStore();
  const limits = useSessions((s) => s.limits);
  const limitsRead = useSessions((s) => s.limitsRead);
  const threads = useSessions((s) => s.threads);
  const isNarrow = useMediaQuery("(max-width: 719px)");
  const [open, setOpen] = useState(false);
  const now = useNow(open);

  const inUse = useMemo(() => slotsInUse(limits, threads), [limits, threads]);
  const others = useMemo(() => hasOtherEntries(limits, inUse), [limits, inUse]);

  useEffect(() => {
    store.setLimitsOpen(open);
  }, [store, open]);
  useEffect(() => () => store.setLimitsOpen(false), [store]);

  // Nothing in use: no row (every account's limits are on the Accounts page). Nothing read yet
  // (`limits.get` failed, or the engine does not answer it): no row of empty rings either.
  if (!limitsRead || inUse.length === 0) return null;

  const title = t("sessions.limits.title");
  const onOpenAccounts = store.client.openPage
    ? () => {
        setOpen(false);
        store.client.openPage?.("hesaplar");
      }
    : undefined;

  const trigger = (
    <button
      type="button"
      data-slot="limits-row"
      className="flex h-8 w-full min-w-0 items-center gap-2 rounded-sm px-2 text-left outline-none hover:bg-accent focus-visible:ring-[3px] focus-visible:ring-ring/50"
    >
      <span className="shrink-0 text-xs font-medium text-muted-foreground">
        {title}
      </span>
      <span className="ms-auto flex min-w-0 justify-end">
        <LimitsRings slots={inUse} now={now} />
      </span>
    </button>
  );

  return (
    <div
      data-slot="limits-foot"
      className="shrink-0 border-t border-border px-2 py-1"
    >
      <LimitsSurface
        open={open}
        onOpenChange={setOpen}
        isNarrow={isNarrow}
        title={title}
        trigger={trigger}
      >
        <LimitsPanel
          slots={inUse}
          now={now}
          others={others}
          onOpenAccounts={onOpenAccounts}
        />
      </LimitsSurface>
    </div>
  );
}
