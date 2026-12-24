import { useEffect, useMemo, useState } from "react";
import { useI18n } from "@/data/i18n";
import { createTauriClient } from "@/sessions/client/tauri";
import {
  joinCommands,
  sessionCommands,
  type CommandGroups,
} from "@/sessions/lib/commands";
import { arrangeList, NO_FILTER } from "@/sessions/lib/threads";
import {
  CommandDialog,
  useCommandPalette,
} from "@/sessions/view/CommandDialog";
import type { Project, Thread } from "../../shared/sessions";
import type { RelayAPI } from "../../shared/types";
import { newSessionHash, sessionsOpenHash, sessionsSearchHash } from "./routes";

const NONE: ReadonlySet<string> = new Set();
const go = (hash: string) => {
  window.location.hash = hash;
};

interface Sessions {
  projects: Project[];
  threads: Thread[];
}

/** The sessions, read each time the palette opens and forgotten when it closes: what waited then may
 * be answered by now. "failed" where they cannot be read. */
function useSessionsRead(api: RelayAPI, open: boolean) {
  const [sessions, setSessions] = useState<Sessions | "failed">();
  useEffect(() => {
    if (!open) return;
    let live = true;
    void Promise.resolve()
      .then(() => createTauriClient(api).call("state.get", {}))
      .then(
        (state) => live && setSessions(state),
        () => live && setSessions("failed"),
      );
    return () => {
      live = false;
      setSessions(undefined);
    };
  }, [api, open]);
  return sessions;
}

/**
 * The command palette on every page but Sessions, whose own has its open session's commands besides
 * (src/sessions/view/CommandPalette.tsx). It lists the same everywhere: what `commands` says of the
 * app, and the sessions, which open on their page.
 */
export function AppPalette({
  api,
  platform,
  commands,
}: {
  api: RelayAPI;
  platform: string | undefined;
  commands: (query: string) => CommandGroups;
}) {
  const { t } = useI18n();
  const palette = useCommandPalette(() => platform);
  const { open, query } = palette;
  const sessions = useSessionsRead(api, open);
  const read = typeof sessions === "object" ? sessions : undefined;
  const order = useMemo(
    () =>
      read
        ? arrangeList({
            ...read,
            query: "",
            untitled: t("sessions.untitled"),
            filter: NO_FILTER,
            closed: NONE,
            unfolded: NONE,
            openThreadId: undefined,
          }).orderedIds
        : [],
    [read, t],
  );
  const listed = () => {
    const own = sessionCommands({
      query,
      order,
      threads: read?.threads ?? [],
      projects: read?.projects ?? [],
      reading: !read,
      t,
      onNewSession: () => go(newSessionHash()),
      onOpenThread: (id) => go(sessionsOpenHash(id)),
      onSearch: (words) => go(sessionsSearchHash(words)),
    });
    // Sessions that cannot be read leave nothing to say of which one waits.
    if (sessions === "failed")
      own.commands = own.commands?.filter((c) => c.key !== "next-waiting");
    // Each opens on the Sessions page: the focus does not go back to the page it was asked from.
    own.commands = own.commands?.map((c) => ({ ...c, movesFocus: true }));
    own.sessions = own.sessions?.map((s) => ({ ...s, movesFocus: true }));
    return joinCommands(own, commands(query));
  };
  const groups = open ? listed() : {};
  return <CommandDialog palette={palette} groups={groups} />;
}
