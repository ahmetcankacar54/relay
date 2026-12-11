import type { ReactNode } from "react";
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

export const pickerChipClass =
  "inline-flex h-7 max-w-[240px] shrink-0 items-center gap-1.5 rounded-sm border border-transparent bg-secondary px-2 text-xs font-medium text-foreground transition-colors outline-none hover:bg-accent focus-visible:border-ring focus-visible:ring-[3px] focus-visible:ring-ring/50 disabled:pointer-events-none disabled:opacity-50";

export interface PickerSurfaceProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onCloseAutoFocus?: (event: Event) => void;
  isNarrow: boolean;
  title: string;
  appliesNote: string;
  slot: string;
  trigger: ReactNode;
  popoverClassName?: string;
  sheetClassName?: string;
  children?: ReactNode;
}

/**
 * Shared responsive picker container: opens as a `Popover` anchored to the chip
 * on wide windows (>= 720 px) and as a bottom `Sheet` on narrow windows (< 720 px).
 */
export function PickerSurface({
  open,
  onOpenChange,
  onCloseAutoFocus,
  isNarrow,
  title,
  appliesNote,
  slot,
  trigger,
  popoverClassName,
  sheetClassName,
  children,
}: PickerSurfaceProps) {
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
          <div
            data-slot="picker-applies-note"
            className="shrink-0 border-t border-border px-4 py-2 text-2xs text-muted-foreground"
          >
            {appliesNote}
          </div>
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
        align="start"
        sideOffset={6}
        collisionPadding={8}
        onCloseAutoFocus={onCloseAutoFocus}
        aria-label={title}
        data-picker={slot}
        data-picker-mode="popover"
        className={cn(
          "flex max-h-[var(--radix-popover-content-available-height)] flex-col overflow-hidden p-0",
          popoverClassName,
        )}
      >
        <div className="min-h-0 flex-1 overflow-y-auto">{children}</div>
        <div
          data-slot="picker-applies-note"
          className="shrink-0 border-t border-border px-3 py-2 text-2xs text-muted-foreground"
        >
          {appliesNote}
        </div>
      </PopoverContent>
    </Popover>
  );
}
