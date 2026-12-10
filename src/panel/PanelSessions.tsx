import { useEffect, useState, type ReactNode } from "react";
import { Button } from "@/components/ui/button";
import { StatusDot } from "@/components/StatusDot";
import { useI18n, type T } from "@/data/i18n";
import { useRelay } from "@/data/relay-context";
import { formatShortRelativeTime } from "../sessions/lib/threads";
import { agentLabel } from "../sessions/view/labels";
import { SessionSpinner, ThreadStateMark } from "../sessions/view/StateMark";
import type {
  RelayAPI,
  SessionsSummary,
  SessionsSummaryRow,
} from "../../shared/types";
import { panelCard, panelEyebrow } from "./PanelActiveCard";

/** How long the panel waits after a change before it reads the summary again. */
export const SUMMARY_REFETCH_MS = 150;

type SummaryApi = Pick<
  RelayAPI,
  "sessionsSummary" | "onPanelVisibility" | "onSessionsSummaryChanged"
>;

/**
 * The sessions summary as the app reads it: once when the panel's page loads, again each time
 * the panel is shown, and a moment after each change the app reports while it is shown (never
 * while it is hidden). An answer that comes after a newer request is dropped.
 */
export function useSessionsSummary(
  api: SummaryApi,
): SessionsSummary | undefined {
  const [summary, setSummary] = useState<SessionsSummary>();
  useEffect(() => {
    let alive = true;
    let shown = false;
    let asked = 0;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const stop = () => {
      if (timer !== undefined) clearTimeout(timer);
      timer = undefined;
    };
    const read = () => {
      stop();
      const request = ++asked;
      api.sessionsSummary().then(
        (next) => {
          if (alive && request === asked) setSummary(next);
        },
        // Not up yet, or the engine went away between two reads: the last summary stays.
        (error: unknown) => console.error(error),
      );
    };
    read();
    const offVisibility = api.onPanelVisibility((next) => {
      shown = next;
      if (next) read();
      else stop();
    });
    const offChanged = api.onSessionsSummaryChanged(() => {
      if (!shown) return;
      stop();
      timer = setTimeout(read, SUMMARY_REFETCH_MS);
    });
    return () => {
      alive = false;
      stop();
      offVisibility();
      offChanged();
    };
  }, [api]);
  return summary;
}

function Count({ mark, children }: { mark: ReactNode; children: ReactNode }) {
  return (
    <span className="inline-flex items-center gap-1.5 whitespace-nowrap">
      {mark}
      {children}
    </span>
  );
}

function SessionRow({
  row,
  now,
  t,
  onOpen,
}: {
  row: SessionsSummaryRow;
  now: number;
  t: T;
  onOpen: (threadId: string) => void;
}) {
  const title = row.title.trim() || t("sessions.untitled");
  const detail = [
    agentLabel(row.agent, t),
    row.project,
    formatShortRelativeTime(row.since, now, t),
  ]
    .filter(Boolean)
    .join(" · ");
  return (
    <div
      data-slot="panel-session-row"
      className="grid grid-cols-[auto_minmax(0,1fr)_auto] items-center gap-2 border-t px-1 py-1.5 first:border-0"
    >
      <ThreadStateMark
        thread={{ state: row.state, unread: false, updatedAt: row.since }}
        nowMs={now}
        t={t}
      />
      <div className="min-w-0">
        <div className="truncate font-semibold" title={title}>
          {title}
        </div>
        <div className="truncate text-xs text-muted-foreground" title={detail}>
          {detail}
        </div>
      </div>
      <Button
        size="xs"
        variant="outline"
        aria-label={t("panelSessions.openSession", { title })}
        onClick={() => onOpen(row.threadId)}
      >
        {t("sessions.open")}
      </Button>
    </div>
  );
}

/**
 * The sessions summary, read-only: one line of the non-zero counts with the Sessions page's
 * marks, then the sessions that wait for the owner or failed, each with Open, and "n more" when
 * there are more than the panel lists. Nothing while sessions are not available or every count
 * is 0.
 */
export function PanelSessionsView({
  summary,
  now,
  onOpen,
  onMore,
}: {
  summary: SessionsSummary | undefined;
  now: number;
  onOpen: (threadId: string) => void;
  onMore: () => void;
}) {
  const { t } = useI18n();
  if (!summary?.available) return null;
  const { waiting, stuck, unread, running, rows, more } = summary;
  if (waiting + stuck + unread + running === 0) return null;
  return (
    <section
      data-slot="panel-sessions"
      aria-labelledby="panel-sessions-title"
      className="px-3 py-1.5"
    >
      <div className={panelEyebrow}>
        <span id="panel-sessions-title">{t("sessions.title")}</span>
      </div>
      <div className={`${panelCard} px-2 py-1.5`}>
        <p
          data-slot="panel-sessions-counts"
          className="flex flex-wrap items-center gap-x-3 gap-y-0.5 px-1 py-0.5 text-xs"
        >
          {waiting > 0 && (
            <Count mark={<StatusDot tone="warn" />}>
              {t("panelSessions.waiting", { count: waiting })}
            </Count>
          )}
          {stuck > 0 && (
            <Count mark={<StatusDot tone="crit" />}>
              {t("panelSessions.stuck", { count: stuck })}
            </Count>
          )}
          {unread > 0 && (
            <Count
              mark={
                <span
                  aria-hidden="true"
                  className="inline-block size-2 shrink-0 rounded-full bg-brand"
                />
              }
            >
              {t("panelSessions.unread", { count: unread })}
            </Count>
          )}
          {running > 0 && (
            <Count mark={<SessionSpinner />}>
              {t("panelSessions.running", { count: running })}
            </Count>
          )}
        </p>
        {rows.length > 0 && (
          <div className="mt-1 border-t">
            {rows.map((row) => (
              <SessionRow
                key={row.threadId}
                row={row}
                now={now}
                t={t}
                onOpen={onOpen}
              />
            ))}
          </div>
        )}
        {more > 0 && (
          <div className="border-t px-1 pt-1">
            <Button
              variant="link"
              size="xs"
              className="h-auto px-0 text-xs"
              onClick={onMore}
            >
              {t("panelSessions.more", { count: more })}
            </Button>
          </div>
        )}
      </div>
    </section>
  );
}

/** The menu bar panel's sessions: what needs the owner, read from the app. */
export function PanelSessions({ now }: { now: number }) {
  const relay = useRelay();
  const summary = useSessionsSummary(relay.api);
  return (
    <PanelSessionsView
      summary={summary}
      now={now}
      onOpen={(threadId) =>
        void relay.report(() => relay.api.openSessionThread(threadId))
      }
      onMore={() => void relay.report(() => relay.api.openPage("oturumlar"))}
    />
  );
}
