import { Fragment, type ReactNode } from "react";
import type { Item, Thread } from "../../../shared/sessions";
import { FORMAT_LOCALE } from "../../../shared/i18n/locales";
import { ProviderLogo } from "@/components/ProviderLogo";
import { Button } from "@/components/ui/button";
import { useI18n, type Locale, type T } from "@/data/i18n";
import { modelName } from "@/lib/model-name";
import { engineText } from "../lib/engine-text";
import { plainWords } from "../lib/snippet";
import { waitsForOwner } from "../lib/threads";
import { formatDuration } from "../lib/timeline";
import { agentLabel, effortLabel, threadStateLabel } from "./labels";
import { useKnownThread } from "./useKnownThread";
import { useNow } from "./useNow";

export type DelegationItem = Extract<Item, { type: "delegation" }>;

/** A state's name among a line's facts, where it starts no sentence. */
const inLine = (words: string, language: Locale) =>
  words.charAt(0).toLocaleLowerCase(FORMAT_LOCALE[language]) + words.slice(1);

/** What became of the work, in a word, and whether that word asks for the owner's eye. */
function outcome(
  item: DelegationItem,
  child: Thread | undefined,
  t: T,
): { words: string; tone?: string; working?: boolean } {
  switch (item.status) {
    case "completed":
      return { words: t("sessions.sub.done") };
    case "failed":
      return { words: t("sessions.stateFailed"), tone: "text-crit" };
    case "cancelled":
      return { words: t("sessions.mark.interrupted") };
    case "in-progress":
      if (child && waitsForOwner(child))
        return {
          words: threadStateLabel(child.state, t),
          tone: "text-warn-foreground",
        };
      if (child?.state === "queued")
        return { words: threadStateLabel("queued", t) };
      return { words: threadStateLabel("running", t), working: true };
  }
}

/** How long the work has been going on. */
function Elapsed({ since, t }: { since: number; t: T }) {
  return formatDuration(Math.max(0, useNow(since) - since), t);
}

/**
 * Work the thread's agent gave to another agent: whose it is, what it is called and how it stands,
 * then the first words of the brief, or of the answer once there is one. The work itself is in its
 * own session, which "Open session" opens.
 */
export function DelegationRow({
  item,
  onOpen,
}: {
  item: DelegationItem;
  /** Opens the sub-session. */
  onOpen: (threadId: string) => void;
}) {
  const { t, language } = useI18n();
  const child = useKnownThread(item.childId);
  const state = outcome(item, child, t);
  const answer =
    item.answer && item.status === "failed"
      ? engineText(item.answer, t, language)
      : item.answer;
  const said = plainWords(
    item.status === "in-progress" ? item.task : answer || item.task,
  );
  // A brief without a name of its own is named by its first line.
  const words = said === item.title ? "" : said;
  const agent = agentLabel(item.agent, t);
  const facts: [key: string, fact: ReactNode][] = [];
  if (item.continued) facts.push(["same", t("sessions.sub.sameSession")]);
  if (item.model) facts.push(["model", modelName(item.model)]);
  if (item.effort) facts.push(["effort", effortLabel(item.effort, t)]);
  if (state.working)
    facts.push(["time", <Elapsed since={item.createdAt} t={t} />]);
  else if (item.status !== "in-progress")
    facts.push([
      "time",
      formatDuration(Math.max(0, item.updatedAt - item.createdAt), t),
    ]);
  facts.push([
    "state",
    <span data-slot="delegation-state" className={state.tone}>
      {inLine(state.words, language)}
    </span>,
  ]);

  return (
    <div
      data-slot="delegation"
      data-item-id={item.id}
      data-status={item.status}
      className="flex min-w-0 flex-col gap-1 border-l border-border pl-3 text-xs text-muted-foreground"
    >
      {/* Where the stream has no room for all of it (a phone's, the smallest window's), the facts
          go under the title. */}
      <div className="flex min-w-0 flex-wrap items-center gap-x-2 @min-[640px]/stream:flex-nowrap">
        <span title={agent} className="flex shrink-0">
          <ProviderLogo provider={item.agent} />
          <span className="sr-only">{agent}</span>
        </span>
        <span
          title={item.title}
          data-slot="delegation-title"
          className="min-w-0 flex-1 truncate text-sm font-medium text-foreground @min-[640px]/stream:flex-initial"
        >
          {item.title}
        </span>
        <span
          data-slot="delegation-facts"
          className="order-last basis-full tabular-nums @min-[640px]/stream:order-none @min-[640px]/stream:shrink-0 @min-[640px]/stream:basis-auto"
        >
          {facts.map(([key, fact], index) => (
            <Fragment key={key}>
              {index > 0 && " · "}
              <span className="whitespace-nowrap">{fact}</span>
            </Fragment>
          ))}
        </span>
        {child && (
          <Button
            type="button"
            variant="link"
            data-slot="delegation-open"
            aria-label={t("sessions.sub.openNamed", { title: item.title })}
            onClick={() => onOpen(item.childId)}
            // As tall as a finger on a phone, without a taller line.
            className="-my-3 ml-auto h-auto gap-1 px-0 text-xs font-normal text-muted-foreground hover:text-foreground"
          >
            {t("sessions.sub.open")}
            <span aria-hidden="true">→</span>
          </Button>
        )}
      </div>
      {words && (
        <p
          data-slot="delegation-words"
          className="line-clamp-2 break-words [overflow-wrap:anywhere]"
        >
          {words}
        </p>
      )}
    </div>
  );
}
