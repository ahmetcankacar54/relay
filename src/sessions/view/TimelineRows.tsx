import { useEffect, useState } from "react";
import { AlertCircle, AlertTriangle, Info } from "lucide-react";
import type { Agent, Item } from "../../../shared/sessions";
import { Button } from "@/components/ui/button";
import { useI18n, type T } from "@/data/i18n";
import { engineText, noticeText } from "../lib/engine-text";
import { formatDuration, isImageOnly } from "../lib/timeline";
import type { PendingMessage } from "../store";
import { SessionSpinner } from "./StateMark";

export function NoticeRow({
  item,
  agent,
  t,
}: {
  item: Extract<Item, { type: "notice" }>;
  /** The thread's agent, which an import's notice names. */
  agent: Agent;
  t: T;
}) {
  const { language } = useI18n();
  const text = noticeText(item, t, agent, language);
  if (item.level === "error") {
    return (
      <div
        data-slot="notice-row"
        data-level="error"
        role="alert"
        className="flex items-start gap-2 rounded-lg border border-destructive/30 bg-destructive/8 px-3 py-2 text-xs text-crit"
      >
        <AlertCircle aria-hidden="true" className="mt-0.5 size-4 shrink-0" />
        <span className="min-w-0 whitespace-pre-wrap break-words">{text}</span>
      </div>
    );
  }
  if (item.level === "warning") {
    return (
      <div
        data-slot="notice-row"
        data-level="warning"
        className="flex items-start gap-2 rounded-lg border border-warn/35 bg-warn/8 px-3 py-2 text-xs text-warn-foreground"
      >
        <AlertTriangle aria-hidden="true" className="mt-0.5 size-4 shrink-0" />
        <span className="min-w-0 whitespace-pre-wrap break-words">{text}</span>
      </div>
    );
  }
  return (
    <div
      data-slot="notice-row"
      data-level="info"
      className="flex items-center gap-2 text-xs text-muted-foreground"
    >
      <Info aria-hidden="true" className="size-3.5 shrink-0" />
      <span className="min-w-0 whitespace-pre-wrap break-words">{text}</span>
    </div>
  );
}

export function PendingRow({
  entry,
  onRetry,
  t,
}: {
  entry: PendingMessage;
  onRetry: () => void;
  t: T;
}) {
  const { language } = useI18n();
  return (
    <div className="flex justify-end">
      <div className="max-w-[85%] rounded-lg border border-dashed border-border bg-muted/60 px-3.5 py-2.5">
        {!isImageOnly(entry, t("sessions.images.imageOnly")) && (
          <p className="text-sm whitespace-pre-wrap break-words text-foreground">
            {entry.text}
          </p>
        )}
        {entry.status === "sending" && (
          <p className="mt-1 text-2xs text-muted-foreground">
            {t("sessions.sending")}
          </p>
        )}
        {entry.status === "failed" && (
          <div className="mt-2 flex flex-wrap items-center gap-2">
            <span role="alert" className="text-xs text-crit">
              {entry.error && engineText(entry.error, t, language)}
            </span>
            <Button type="button" variant="outline" size="xs" onClick={onRetry}>
              {t("sessions.retry")}
            </Button>
          </div>
        )}
      </div>
    </div>
  );
}

export function WorkingRow({ startedAt, t }: { startedAt: number; t: T }) {
  const [nowMs, setNowMs] = useState(() => Date.now());

  useEffect(() => {
    setNowMs(Date.now());
    const timer = setInterval(() => setNowMs(Date.now()), 1000);
    return () => clearInterval(timer);
  }, [startedAt]);

  const elapsedMs = Math.max(0, nowMs - startedAt);
  return (
    <div
      data-slot="working-row"
      className="flex items-center gap-2 text-xs text-muted-foreground"
    >
      <SessionSpinner />
      <span>{t("sessions.stateRunning")}</span>
      <span className="tabular-nums">{formatDuration(elapsedMs, t)}</span>
    </div>
  );
}
