import { useId, type ReactNode } from "react";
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
import { cn } from "@/lib/utils";

/**
 * Under the pointer and while its menu is open a chip is tinted, which shows on any ground in both
 * themes (dark's `accent` is the composer's own colour).
 */
export const pickerChipClass =
  "inline-flex h-7 max-w-[280px] shrink-0 items-center gap-1.5 rounded-sm border border-transparent px-2 text-xs font-medium text-foreground transition-colors outline-none hover:bg-foreground/8 in-data-[density=compact]:text-sm focus-visible:border-ring focus-visible:ring-[3px] focus-visible:ring-ring/50 disabled:pointer-events-none disabled:opacity-50 aria-expanded:bg-foreground/8";

export interface PickerSurfaceProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onCloseAutoFocus?: (event: Event) => void;
  isNarrow: boolean;
  title: string;
  /** When a choice made here counts ("from your next message"): always said to screen readers. */
  appliesNote: string;
  /** Written under the menu too: while the agent works, when the choice does not count at once. */
  noteShown?: boolean;
  slot: string;
  /** Which end of the chip the menu lines up with. */
  align?: "start" | "end";
  trigger: ReactNode;
  popoverClassName?: string;
  sheetClassName?: string;
  children?: ReactNode;
}

/**
 * Shared responsive picker container: opens as a compact `Popover` anchored to the chip on wide
 * windows (>= 720 px) and as a bottom `Sheet` on narrow windows (< 720 px).
 */
export function PickerSurface({
  open,
  onOpenChange,
  onCloseAutoFocus,
  isNarrow,
  title,
  appliesNote,
  noteShown = false,
  slot,
  align = "start",
  trigger,
  popoverClassName,
  sheetClassName,
  children,
}: PickerSurfaceProps) {
  const noteId = useId();
  if (isNarrow) {
    return (
      <Sheet open={open} onOpenChange={onOpenChange}>
        <SheetTrigger asChild>{trigger}</SheetTrigger>
        <SheetContent
          side="bottom"
          onCloseAutoFocus={onCloseAutoFocus}
          data-picker={slot}
          data-picker-mode="sheet"
          className={cn(
            "max-h-[82dvh] gap-0 rounded-t-xl p-0 shadow-none",
            sheetClassName,
          )}
        >
          <div className="flex shrink-0 items-center border-b border-border px-4 py-3 pr-10">
            <SheetTitle className="text-sm font-semibold">{title}</SheetTitle>
            <SheetDescription className="sr-only">
              {appliesNote}
            </SheetDescription>
          </div>
          <div className="min-h-0 flex-1 overflow-y-auto">{children}</div>
          {noteShown && (
            <div
              data-slot="picker-applies-note"
              className="shrink-0 border-t border-border px-4 py-2 text-2xs text-muted-foreground"
            >
              {appliesNote}
            </div>
          )}
        </SheetContent>
      </Sheet>
    );
  }

  return (
    <Popover open={open} onOpenChange={onOpenChange}>
      <PopoverTrigger asChild>{trigger}</PopoverTrigger>
      {/* No taller than the room the window has on its side: past that, the list scrolls and
          the note under it stays. */}
      <PopoverContent
        side="top"
        align={align}
        sideOffset={6}
        collisionPadding={8}
        onCloseAutoFocus={onCloseAutoFocus}
        aria-label={title}
        aria-describedby={noteId}
        data-picker={slot}
        data-picker-mode="popover"
        data-density="compact"
        className={cn(
          "flex max-h-[var(--radix-popover-content-available-height)] flex-col overflow-hidden p-0",
          popoverClassName,
        )}
      >
        <div className="min-h-0 flex-1 overflow-y-auto">{children}</div>
        <div
          id={noteId}
          data-slot="picker-applies-note"
          className={cn(
            "shrink-0 border-t border-border px-3 py-1.5 text-2xs text-muted-foreground",
            !noteShown && "sr-only",
          )}
        >
          {appliesNote}
        </div>
      </PopoverContent>
    </Popover>
  );
}
