import {
  useEffect,
  useRef,
  useState,
  type FocusEvent,
  type PointerEvent,
  type ReactNode,
} from "react";
import {
  HoverCard,
  HoverCardContent,
  HoverCardTrigger,
} from "@/components/ui/hover-card";

/** How long the pointer rests on a line, or the focus on its name, before its details open. */
const OPEN_MS = 450;
/** How long they stay after the pointer leaves, so it can reach them. */
const CLOSE_MS = 120;

export interface DetailsCardState {
  open: boolean;
  setOpen: (open: boolean) => void;
  /** For the line: the pointer resting on it opens the card. */
  line: {
    onPointerEnter?: (e: PointerEvent) => void;
    onPointerLeave?: (e: PointerEvent) => void;
    onPointerDown?: (e: PointerEvent) => void;
  };
  /** For the line's name: the keyboard's focus opens it too. */
  name: { onFocus?: (e: FocusEvent<HTMLElement>) => void; onBlur?: () => void };
}

/**
 * Whether the pointer is on the line itself or in its card. React also sends a line the events of
 * whatever else opens from it, its menu among them, and the details would cover that.
 */
function onLine(e: PointerEvent) {
  const at = e.target as Element;
  return (
    e.pointerType !== "touch" &&
    (e.currentTarget.contains(at) ||
      !!at.closest("[data-slot=hover-card-content]"))
  );
}

/** Closes the card that is open: one gives way to the next, whether the pointer or the keyboard opens it. */
let closeOpen: (() => void) | undefined;

/**
 * The details of a line, opened by a rest on it and never by a touch or a click: a finger goes to the
 * account's page, which has them all.
 */
export function useDetailsCard(enabled: boolean): DetailsCardState {
  const [open, setOpen] = useState(false);
  const timer = useRef<ReturnType<typeof setTimeout>>(undefined);
  const [close] = useState(() => () => setOpen(false));
  useEffect(
    () => () => {
      clearTimeout(timer.current);
      if (closeOpen === close) closeOpen = undefined;
    },
    [close],
  );
  const set = (value: boolean) => {
    clearTimeout(timer.current);
    if (value && closeOpen !== close) {
      closeOpen?.();
      closeOpen = close;
    }
    setOpen(value);
  };
  const after = (ms: number, value: boolean) => {
    clearTimeout(timer.current);
    timer.current = setTimeout(() => set(value), ms);
  };
  if (!enabled) return { open: false, setOpen: set, line: {}, name: {} };
  return {
    open,
    setOpen: set,
    line: {
      onPointerEnter: (e) => onLine(e) && after(OPEN_MS, true),
      onPointerLeave: (e) =>
        e.pointerType !== "touch" && after(CLOSE_MS, false),
      // A press on the line is for the page or a button: the details step aside. One in the card is its own.
      onPointerDown: (e) =>
        e.currentTarget.contains(e.target as Element) && set(false),
    },
    name: {
      onFocus: (e) =>
        e.currentTarget.matches(":focus-visible") && after(OPEN_MS, true),
      onBlur: () => set(false),
    },
  };
}

/** The card, at the end of the line it is drawn in (which is `relative`). */
export function DetailsCard({
  card,
  children,
}: {
  card: DetailsCardState;
  children: ReactNode;
}) {
  if (!children) return null;
  return (
    <HoverCard open={card.open} onOpenChange={card.setOpen}>
      {/* Only the place the card opens at: the line itself takes the pointer. */}
      <HoverCardTrigger asChild>
        <span
          aria-hidden="true"
          className="pointer-events-none absolute inset-y-0 right-0 w-px"
        />
      </HoverCardTrigger>
      <HoverCardContent
        align="end"
        sideOffset={2}
        collisionPadding={12}
        data-density="reading"
        className="w-76 p-3.5"
        onClick={(e) => e.stopPropagation()}
        // The line's own handlers see the pointer in here too (a portal's events go up the React tree).
        // Radix's would close the card a moment after the pointer went back to its line.
        onPointerEnter={(e) => e.preventDefault()}
        onPointerLeave={(e) => e.preventDefault()}
      >
        {children}
      </HoverCardContent>
    </HoverCard>
  );
}
