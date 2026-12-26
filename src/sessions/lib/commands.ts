// What a command palette lists, and what every palette of the app lists of the sessions: a new one,
// the next that waits for the owner, those the typed words find, and a search for the words.

import type { Project, Thread } from "../../../shared/sessions";
import type { AccountProvider } from "../../../shared/types";
import type { T } from "@/data/i18n";
import { filterPalette, nextWaitingThreadId, paletteSessions } from "./palette";

export interface CommandShortcut {
  /** As the key reads on screen: "⌘N" on macOS, "Ctrl+N" elsewhere. */
  text: string;
  /** `aria-keyshortcuts`. */
  aria: string;
}

export function commandShortcut(key: string, mac: boolean): CommandShortcut {
  return mac
    ? { text: `⌘${key}`, aria: `Meta+${key}` }
    : { text: `Ctrl+${key}`, aria: `Control+${key}` };
}

export interface CommandItem {
  key: string;
  label: string;
  /** What the typed words are compared with. */
  words: readonly string[];
  /** After the label, quieter: a session's project, the page a section is on. */
  detail?: string;
  /** Whose mark stands before the label: a session's agent, an account's provider. */
  provider?: AccountProvider;
  shortcut?: CommandShortcut;
  /** Shown, but does nothing ("Nothing waits for you"). */
  inert?: boolean;
  /** The command moves the focus itself; the palette does not give it back. */
  movesFocus?: boolean;
  run?: () => void;
}

export type CommandGroup =
  "commands" | "pages" | "accounts" | "sessions" | "search";
export type CommandGroups = Partial<
  Record<CommandGroup, readonly CommandItem[]>
>;

/** The groups in the order every page shows them. */
export const COMMAND_GROUPS: readonly CommandGroup[] = [
  "commands",
  "pages",
  "accounts",
  "sessions",
  "search",
];

/** Several makers' items as one list: in each group, the first maker's stand before the next's. */
export function joinCommands(...makers: readonly CommandGroups[]) {
  const joined: CommandGroups = {};
  for (const group of COMMAND_GROUPS) {
    joined[group] = makers.flatMap((maker) => maker[group] ?? []);
  }
  return joined;
}

export interface SessionCommandsInput {
  /** The typed words. */
  query: string;
  /** The list's thread ids in its order, as it shows them with nothing searched. */
  order: readonly string[];
  threads: readonly Thread[];
  projects: readonly Project[];
  openThreadId?: string;
  /** The sessions are still being read: what waits is not known yet. */
  reading?: boolean;
  /** Where ⌘N and ⌘F do the same as the commands: on the Sessions page. */
  keys?: { mac: boolean };
  t: T;
  onNewSession: () => void;
  onOpenThread: (threadId: string) => void;
  onSearch: (text: string) => void;
}

export function sessionCommands({
  query,
  order,
  threads,
  projects,
  openThreadId,
  reading = false,
  keys,
  t,
  onNewSession,
  onOpenThread,
  onSearch,
}: SessionCommandsInput): CommandGroups {
  const words = query.trim();
  const untitled = t("sessions.untitled");
  const newSession = t("sessions.newSession");
  const nextWaiting = t("sessions.palette.nextWaiting");
  const nothingWaits = t("sessions.palette.nothingWaits");
  const waiting = nextWaitingThreadId(order, threads, openThreadId);
  const commands: CommandItem[] = [
    {
      key: "new",
      label: newSession,
      words: [newSession],
      shortcut: keys && commandShortcut("N", keys.mac),
      movesFocus: true,
      run: onNewSession,
    },
    waiting
      ? {
          key: "next-waiting",
          label: nextWaiting,
          words: [nextWaiting],
          run: () => onOpenThread(waiting),
        }
      : {
          key: "next-waiting",
          label: reading ? nextWaiting : nothingWaits,
          words: [nextWaiting, nothingWaits],
          inert: true,
        },
  ];
  const names = new Map(projects.map((p) => [p.id, p.name]));
  return {
    commands: filterPalette(commands, words),
    sessions: paletteSessions(order, threads, projects, words, untitled).map(
      (thread) => ({
        key: `thread:${thread.id}`,
        label: thread.title || untitled,
        words: [],
        detail: names.get(thread.projectId) ?? "",
        provider: thread.agent,
        run: () => onOpenThread(thread.id),
      }),
    ),
    search: words
      ? [
          {
            key: "search",
            label: t("sessions.palette.searchFor", { query: words }),
            words: [],
            shortcut: keys && commandShortcut("F", keys.mac),
            movesFocus: true,
            run: () => onSearch(words),
          },
        ]
      : [],
  };
}
