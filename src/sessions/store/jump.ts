// Opening a thread at one of its items, from a search result: the engine answers the page that
// holds it (`thread.open { around }`, B6a). An engine that does not answer such a page gets the
// newest one, and the earlier pages are loaded until the item is there (at most 10); past that the
// thread opens at the nearest loaded item.

import type { OpenThreadState, SessionsState } from "./store";

/** How many earlier pages are loaded, at most, to reach an item the first page does not hold. */
export const JUMP_MAX_PAGES = 10;

export interface JumpDeps {
  getState: () => SessionsState;
  setState: (next: SessionsState) => void;
  openThread: (id: string, around?: string) => Promise<void>;
  loadEarlier: () => Promise<void>;
  /** The store's open generation: it moves when another thread opens or this one closes. */
  generation: () => number;
}

function openState(deps: JumpDeps, id: string): OpenThreadState | undefined {
  const open = deps.getState().openThread;
  return open?.id === id && !open.loading ? open : undefined;
}

const holds = (open: OpenThreadState, itemId: string) =>
  open.items.some((item) => item.id === itemId);

export async function openAtItem(
  deps: JumpDeps,
  id: string,
  itemId: string,
  key: number,
): Promise<void> {
  await deps.openThread(id, itemId);
  const gen = deps.generation();
  let open = openState(deps, id);
  for (
    let page = 0;
    open && !holds(open, itemId) && open.more && page < JUMP_MAX_PAGES;
    page += 1
  ) {
    await deps.loadEarlier();
    if (deps.generation() !== gen) return;
    open = openState(deps, id);
    // A page that failed says so in the timeline; the thread stays where it is.
    if (open?.error) break;
  }
  if (!open || deps.generation() !== gen) return;
  const found = holds(open, itemId);
  const nearest = found ? itemId : open.items[0]?.id;
  if (!nearest) return;
  const state = deps.getState();
  if (state.openThread?.id !== id) return;
  deps.setState({
    ...state,
    openThread: { ...state.openThread, jump: { itemId: nearest, found, key } },
  });
}
