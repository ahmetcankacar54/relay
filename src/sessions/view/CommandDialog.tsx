import {
  useCallback,
  useEffect,
  useId,
  useRef,
  useState,
  type KeyboardEvent,
} from "react";
import { SearchIcon } from "@/components/icons";
import { ProviderLogo } from "@/components/ProviderLogo";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogTitle,
} from "@/components/ui/dialog";
import { useI18n, type MessageId } from "@/data/i18n";
import { cn } from "@/lib/utils";
import {
  COMMAND_GROUPS,
  type CommandGroup,
  type CommandGroups,
  type CommandItem,
} from "../lib/commands";
import { hasCommandKey, isImeKey } from "../lib/keys";
import { useReturnFocus } from "./useReturnFocus";

/**
 * Whether a dialog (or an alert dialog) is open on the page: the page's keys then do nothing. One
 * that is closed and only fades is not: a key pressed right after it is meant for the page.
 */
export function isDialogOpen(): boolean {
  if (typeof document === "undefined" || !document.querySelector) return false;
  return Boolean(
    document.querySelector(
      ':is([role="dialog"], [role="alertdialog"]):not([data-state="closed"])',
    ),
  );
}

/** ⌘K, or Ctrl+K off macOS: the key that opens and closes the palette. */
export function isPaletteKey(
  event: {
    key: string;
    metaKey: boolean;
    ctrlKey: boolean;
    altKey: boolean;
    shiftKey: boolean;
  },
  platform: string | undefined,
): boolean {
  return (
    hasCommandKey(event, platform) &&
    !event.altKey &&
    !event.shiftKey &&
    event.key.toLowerCase() === "k"
  );
}

export interface CommandPaletteState {
  open: boolean;
  /** The words typed into its field. */
  query: string;
  setQuery: (query: string) => void;
  close: () => void;
  /** Closes the palette and runs the command. */
  run: (item: CommandItem) => void;
  /** The dialog's `onCloseAutoFocus`: the focus goes back to where it was when the palette opened. */
  returnFocus: (event: Event) => void;
}

/**
 * ⌘K (Ctrl+K) opens the palette with an empty field and closes it while it is open; it does nothing
 * while another dialog is open, as the page's other keys. `onOpen` runs before it opens.
 */
export function useCommandPalette(
  platform: () => string | undefined,
  onOpen?: () => void,
): CommandPaletteState {
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  /** Where the focus was when the palette opened. */
  const openedFromRef = useRef<HTMLElement | null>(null);
  /** The command that closed the palette moved the focus itself. */
  const movedRef = useRef(false);
  const focus = useReturnFocus();
  const latest = useRef({ platform, onOpen });
  latest.current = { platform, onOpen };

  useEffect(() => {
    if (typeof window === "undefined") return;
    function onKeyDown(event: globalThis.KeyboardEvent) {
      if (!isPaletteKey(event, latest.current.platform())) return;
      if (open) {
        event.preventDefault();
        setOpen(false);
        return;
      }
      if (isDialogOpen()) return;
      event.preventDefault();
      const from = document.activeElement;
      openedFromRef.current =
        from instanceof HTMLElement && from !== document.body ? from : null;
      movedRef.current = false;
      latest.current.onOpen?.();
      setQuery("");
      setOpen(true);
    }
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open]);

  const close = useCallback(() => setOpen(false), []);
  return {
    open,
    query,
    setQuery,
    close,
    run: (item) => {
      if (item.inert || !item.run) return;
      movedRef.current = item.movesFocus === true;
      if (movedRef.current) focus.forget();
      setOpen(false);
      item.run();
    },
    returnFocus: (event) => {
      if (movedRef.current) {
        // The command put the focus where it belongs (the composer, the search field), or led away.
        event.preventDefault();
        return;
      }
      const from = openedFromRef.current;
      openedFromRef.current = null;
      if (from && from.isConnected !== false) {
        event.preventDefault();
        from.focus();
        return;
      }
      focus.restore(event);
    },
  };
}

/** Each group's name; the search's is for screen readers alone, its one item says the same. */
const GROUP_NAMES: Record<CommandGroup, MessageId> = {
  commands: "sessions.palette.title",
  pages: "sidebar.pages",
  accounts: "common.accounts",
  sessions: "sessions.title",
  search: "sessions.searchPlaceholder",
};

/**
 * The palette's window, the same on every page: a field that filters what its page lists, the items
 * under it by group. Up and Down move, Enter runs, Esc closes and gives the focus back.
 */
export function CommandDialog({
  palette,
  groups,
}: {
  palette: CommandPaletteState;
  /** What to list for the typed words. */
  groups: CommandGroups;
}) {
  const { t } = useI18n();
  const { open, query } = palette;
  /** The item chosen with the arrows or the pointer; the first until then, and again once more is typed. */
  const [chosen, setChosen] = useState<string>();
  const inputRef = useRef<HTMLInputElement | null>(null);
  const rowRefs = useRef(new Map<number, HTMLElement>());
  const listboxId = useId();

  // Each opening starts at the first item.
  useEffect(() => {
    if (open) setChosen(undefined);
  }, [open]);

  const flat = COMMAND_GROUPS.flatMap((group) => groups[group] ?? []);
  // By its key, not its place: items that arrive later (the sessions) do not put another under it.
  const chosenAt = flat.findIndex((item) => item.key === chosen);
  const activeIndex = flat.length === 0 ? -1 : Math.max(chosenAt, 0);

  // Keep the active row in view inside the list's own scroller.
  useEffect(() => {
    rowRefs.current.get(activeIndex)?.scrollIntoView?.({ block: "nearest" });
  }, [activeIndex]);

  function handleKeyDown(event: KeyboardEvent<HTMLInputElement>) {
    if (isImeKey(event)) return;
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      if (flat.length === 0) return;
      const step = event.key === "ArrowDown" ? 1 : -1;
      setChosen(flat[(activeIndex + step + flat.length) % flat.length]?.key);
      return;
    }
    if (event.key === "Enter") {
      event.preventDefault();
      const item = flat[activeIndex];
      if (item) palette.run(item);
    }
  }

  const optionId = (index: number) => `${listboxId}-${index}`;
  let index = -1;

  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        if (!next) palette.close();
      }}
    >
      <DialogContent
        data-slot="command-palette"
        data-density="compact"
        showCloseButton={false}
        onEscapeKeyDown={(event) => {
          if (isImeKey(event)) event.preventDefault();
        }}
        onOpenAutoFocus={(event) => {
          event.preventDefault();
          inputRef.current?.focus();
        }}
        onCloseAutoFocus={palette.returnFocus}
        className="top-[12vh] flex max-h-[min(32rem,calc(100dvh-14vh))] w-full max-w-[calc(100%-1rem)] translate-y-0 flex-col gap-0 overflow-hidden p-0 sm:max-w-[calc(100%-1rem)] min-[720px]:w-[560px]"
      >
        <DialogTitle className="sr-only">
          {t("sessions.palette.title")}
        </DialogTitle>
        <DialogDescription className="sr-only">
          {t("sessions.palette.hint")}
        </DialogDescription>
        <div className="relative shrink-0 border-b border-border">
          <SearchIcon
            aria-hidden="true"
            className="pointer-events-none absolute top-1/2 left-3.5 size-4 -translate-y-1/2 text-muted-foreground"
          />
          <input
            ref={inputRef}
            type="text"
            role="combobox"
            aria-expanded={flat.length > 0}
            aria-controls={listboxId}
            aria-autocomplete="list"
            aria-activedescendant={
              activeIndex >= 0 ? optionId(activeIndex) : undefined
            }
            aria-label={t("sessions.palette.placeholder")}
            placeholder={t("sessions.palette.placeholder")}
            autoComplete="off"
            autoCorrect="off"
            spellCheck={false}
            value={query}
            onChange={(event) => {
              palette.setQuery(event.target.value);
              setChosen(undefined);
            }}
            onKeyDown={handleKeyDown}
            data-slot="command-palette-input"
            className="h-11 w-full bg-transparent pr-3 pl-10 text-base text-foreground outline-none placeholder:text-muted-foreground"
          />
        </div>
        <div
          id={listboxId}
          role="listbox"
          aria-label={t("sessions.palette.title")}
          data-slot="command-palette-list"
          className="relative min-h-0 flex-1 overflow-y-auto p-1.5"
        >
          {COMMAND_GROUPS.map((group) => {
            const items = groups[group];
            if (!items?.length) return null;
            const name = t(GROUP_NAMES[group]);
            return (
              <div
                key={group}
                role="group"
                aria-label={name}
                data-slot={`command-palette-${group}`}
                className="flex flex-col not-first:mt-1.5"
              >
                {group !== "search" && (
                  <div
                    aria-hidden="true"
                    className="px-2.5 pt-1 pb-0.5 text-2xs font-medium text-muted-foreground"
                  >
                    {name}
                  </div>
                )}
                {items.map((item) => {
                  index += 1;
                  const at = index;
                  const selected = at === activeIndex;
                  return (
                    <div
                      key={item.key}
                      ref={(el) => {
                        if (el) rowRefs.current.set(at, el);
                        else rowRefs.current.delete(at);
                      }}
                      id={optionId(at)}
                      role="option"
                      aria-selected={selected}
                      aria-disabled={item.inert || undefined}
                      aria-keyshortcuts={item.shortcut?.aria}
                      title={
                        item.detail
                          ? `${item.label} · ${item.detail}`
                          : item.label
                      }
                      data-slot="command-palette-item"
                      data-command={item.key}
                      data-active={selected ? "true" : undefined}
                      onPointerMove={(event) => {
                        // Only a pointer that really moved: the list scrolling under a still
                        // pointer (Up, Down) must not take the active row from the keys.
                        if (event.movementX === 0 && event.movementY === 0) {
                          return;
                        }
                        if (at !== activeIndex) setChosen(item.key);
                      }}
                      onPointerDown={(event) => {
                        // The field keeps the focus.
                        event.preventDefault();
                      }}
                      onClick={() => palette.run(item)}
                      className={cn(
                        "flex min-h-7 w-full min-w-0 cursor-default items-center gap-2.5 rounded-sm px-2.5 py-0.5 text-sm text-foreground select-none",
                        selected && "bg-accent text-accent-foreground",
                        item.inert && "text-muted-foreground",
                      )}
                    >
                      {item.provider && (
                        <span className="shrink-0">
                          <ProviderLogo provider={item.provider} />
                        </span>
                      )}
                      <span className="min-w-0 flex-1 truncate">
                        {item.label}
                        {item.detail ? (
                          <span className="text-muted-foreground">
                            {" · "}
                            {item.detail}
                          </span>
                        ) : null}
                      </span>
                      {item.shortcut && (
                        <kbd
                          aria-hidden="true"
                          className="shrink-0 font-sans text-2xs text-muted-foreground"
                        >
                          {item.shortcut.text}
                        </kbd>
                      )}
                    </div>
                  );
                })}
              </div>
            );
          })}
        </div>
      </DialogContent>
    </Dialog>
  );
}
