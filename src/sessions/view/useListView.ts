// How the owner looks at the session list: which projects are closed (remembered), which show all
// their sessions, and what the list is narrowed to. The page holds it, so the list keeps it while
// its drawer is closed, and the page's keys walk what is listed.

import { useCallback, useState } from "react";
import { loadClosedProjects, saveClosedProjects } from "../lib/closed-projects";
import { NO_FILTER, type ListFilter } from "../lib/threads";

export interface ListView {
  closed: ReadonlySet<string>;
  /** Closed, a project also forgets that it showed all its sessions. */
  setClosed: (projectId: string, closed: boolean) => void;
  unfolded: ReadonlySet<string>;
  setUnfolded: (projectId: string, unfolded: boolean) => void;
  filter: ListFilter;
  setFilter: (filter: ListFilter) => void;
}

const withId = (set: ReadonlySet<string>, id: string, on: boolean) => {
  const next = new Set(set);
  if (on) next.add(id);
  else next.delete(id);
  return next;
};

export function useListView(): ListView {
  const [closed, setClosedSet] = useState(() => loadClosedProjects());
  const [unfolded, setUnfoldedSet] = useState<ReadonlySet<string>>(
    () => new Set(),
  );
  const [filter, setFilter] = useState(NO_FILTER);
  const setUnfolded = useCallback(
    (projectId: string, on: boolean) =>
      setUnfoldedSet((before) => withId(before, projectId, on)),
    [],
  );
  const setClosed = useCallback(
    (projectId: string, on: boolean) => {
      const next = withId(closed, projectId, on);
      setClosedSet(next);
      saveClosedProjects(next);
      if (on) setUnfolded(projectId, false);
    },
    [closed, setUnfolded],
  );
  return { closed, setClosed, unfolded, setUnfolded, filter, setFilter };
}
