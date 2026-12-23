// Which of the composer's menus is open. It is held in one place, so a key can open one as well as
// its chip: ⌘⇧M the models, ⌘⇧E the efforts, ⌘⇧A the access (Ctrl elsewhere).

import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { hasCommandKey, isImeKey, shortcutLetter } from "../lib/keys";
import { usePlatform } from "../store";
import { isDialogOpen } from "./CommandPalette";

export type ComposerMenu = "model" | "effort" | "access";

const LETTERS: Readonly<Record<ComposerMenu, string>> = {
  model: "M",
  effort: "E",
  access: "A",
};

interface Menus {
  open: ComposerMenu | undefined;
  /** By a menu's own chip, or to close it. */
  setOpen: (menu: ComposerMenu | undefined) => void;
  /** The menus there are now; the answer takes them back. */
  offer: (menus: readonly ComposerMenu[]) => () => void;
  /** Opened by a key, a menu gives the focus back to where it was (the message), not to its chip. */
  returnFocus: (event: Event) => void;
}

const Context = createContext<Menus | undefined>(undefined);

export function ComposerMenus({ children }: { children: ReactNode }) {
  const platform = usePlatform();
  const [open, setOpen] = useState<ComposerMenu>();
  const offered = useRef(new Set<ComposerMenu>());
  const offer = useCallback((menus: readonly ComposerMenu[]) => {
    for (const menu of menus) offered.current.add(menu);
    return () => {
      for (const menu of menus) offered.current.delete(menu);
    };
  }, []);

  const openRef = useRef(open);
  openRef.current = open;
  const cameFrom = useRef<HTMLElement | null>(null);
  const returnFocus = useCallback((event: Event) => {
    // Another menu took this one's place: the focus is there, and goes back when that one closes.
    if (openRef.current !== undefined) return event.preventDefault();
    const from = cameFrom.current;
    cameFrom.current = null;
    if (!from?.isConnected) return;
    event.preventDefault();
    from.focus();
  }, []);
  const openByChip = useCallback((menu: ComposerMenu | undefined) => {
    // What a key left behind is over: the focus goes back to the chip.
    if (menu !== undefined) cameFrom.current = null;
    setOpen(menu);
  }, []);
  useEffect(() => {
    if (typeof window === "undefined") return;
    function onKeyDown(event: KeyboardEvent) {
      if (!event.shiftKey || event.altKey || isImeKey(event)) return;
      if (!hasCommandKey(event, platform)) return;
      const letter = shortcutLetter(event);
      const menu = [...offered.current].find((m) => LETTERS[m] === letter);
      // From one menu to another is fine; over a dialog the page's keys rest.
      if (!menu || (openRef.current === undefined && isDialogOpen())) return;
      event.preventDefault();
      if (openRef.current === undefined)
        cameFrom.current = document.activeElement as HTMLElement | null;
      setOpen(menu);
    }
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [platform]);

  const menus = useMemo(
    () => ({ open, setOpen: openByChip, offer, returnFocus }),
    [open, openByChip, offer, returnFocus],
  );
  return <Context.Provider value={menus}>{children}</Context.Provider>;
}

const NONE: readonly ComposerMenu[] = [];

/**
 * A menu's own open state: which of its `names` it was opened by (its chip opens the first), and
 * the keys that open it as a tooltip says them.
 */
export function useComposerMenu(
  names: readonly [ComposerMenu, ...ComposerMenu[]],
  enabled: boolean,
) {
  const menus = useContext(Context);
  const platform = usePlatform();
  const [own, setOwn] = useState<ComposerMenu>();
  const offer = menus?.offer;
  const key = names.join(" ");
  useEffect(
    () => offer?.(enabled ? (key.split(" ") as readonly ComposerMenu[]) : NONE),
    [offer, enabled, key],
  );
  const held = menus ? menus.open : own;
  const mac = platform === "darwin";
  return {
    open: held !== undefined && names.includes(held) ? held : undefined,
    setOpen: (next: boolean) =>
      (menus?.setOpen ?? setOwn)(next ? names[0] : undefined),
    returnFocus: menus?.returnFocus,
    /** "⇧⌘M": only where the platform is known, so never on a phone. */
    keysText: platform
      ? names
          .map((name) =>
            mac ? `⇧⌘${LETTERS[name]}` : `Ctrl+Shift+${LETTERS[name]}`,
          )
          .join(", ")
      : undefined,
  };
}
