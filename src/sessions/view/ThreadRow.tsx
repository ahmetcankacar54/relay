import type { KeyboardEvent, MouseEvent, ReactNode } from "react";
import type { Thread } from "../../../shared/sessions";
import { ProviderLogo } from "@/components/ProviderLogo";
import { Badge } from "@/components/ui/badge";
import type { T } from "@/data/i18n";
import { cn } from "@/lib/utils";
import { ThreadStateMark } from "./StateMark";

/** One thread in the list: its agent, title, archived tag and its state, in a word where it has one,
 * with its sub-sessions under it. */
export function ThreadRow({
  thread,
  projectName,
  parentTitle,
  indented,
  roomy,
  openThreadId,
  untitled,
  hasDraft,
  nowMs,
  t,
  canRename,
  registerRow,
  onOpen,
  onContextMenu,
  onKeyDown,
  children,
}: {
  thread: Thread;
  /** Where the row stands outside its project: said with its title. */
  projectName?: string;
  /** The session that gave it its work, where the row does not stand under that one. */
  parentTitle?: string;
  /** Under its project's line. */
  indented: boolean;
  /** As tall as a finger. */
  roomy: boolean;
  openThreadId: string | undefined;
  untitled: string;
  hasDraft: boolean;
  nowMs: number;
  t: T;
  canRename: boolean;
  registerRow: (key: string, element: HTMLElement | null) => void;
  onOpen: (thread: Thread) => void;
  onContextMenu: (event: MouseEvent<HTMLAnchorElement>) => void;
  onKeyDown: (event: KeyboardEvent<HTMLAnchorElement>, thread: Thread) => void;
  /** The rows of its sub-sessions listed now, if any. */
  children?: ReactNode;
}) {
  const selected = thread.id === openThreadId;
  return (
    <li>
      <a
        href="#/oturumlar"
        ref={(el) => registerRow(thread.id, el)}
        data-slot="thread-row"
        data-thread-id={thread.id}
        aria-current={selected ? "true" : undefined}
        aria-keyshortcuts={canRename ? "Shift+F10 F2" : "Shift+F10"}
        onClick={(event) => {
          event.preventDefault();
          onOpen(thread);
        }}
        onContextMenu={onContextMenu}
        onKeyDown={(event) => onKeyDown(event, thread)}
        className={cn(
          "flex w-full min-w-0 items-center gap-2 rounded-sm pr-2 text-foreground outline-none hover:bg-accent focus-visible:ring-[3px] focus-visible:ring-ring/50",
          roomy ? "min-h-11 text-xs" : "h-7 text-sm",
          indented ? "pl-6" : "pl-2",
          selected && "bg-accent text-accent-foreground",
        )}
      >
        <ProviderLogo provider={thread.agent} size={roomy ? "lg" : "md"} />
        <span
          data-slot="thread-row-title"
          title={[thread.title || untitled, parentTitle, projectName]
            .filter(Boolean)
            .join(" · ")}
          className={cn(
            "min-w-0 flex-1 truncate",
            thread.unread && "font-medium",
          )}
        >
          {thread.title || untitled}
        </span>
        {thread.archived && (
          <Badge variant="secondary" data-slot="archived-tag">
            {t("sessions.archived")}
          </Badge>
        )}
        <ThreadStateMark
          thread={thread}
          hasDraft={hasDraft}
          nowMs={nowMs}
          words
          t={t}
        />
      </a>
      {children && (
        // Along a line that runs down from the middle of the logo above.
        <ul
          aria-label={t("sessions.sub.list", {
            title: thread.title || untitled,
          })}
          data-slot="sub-sessions"
          className={cn(
            "border-l border-border",
            indented ? "ml-[31px]" : "ml-[15px]",
          )}
        >
          {children}
        </ul>
      )}
    </li>
  );
}
