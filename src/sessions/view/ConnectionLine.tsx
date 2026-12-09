import { useEffect, useState, useSyncExternalStore } from "react";
import { Loader2 } from "lucide-react";
import { useI18n } from "@/data/i18n";
import type { ConnectionSource } from "../client/types";

/** How long the stream may be down before the line shows: a quick reconnect (the page seen again
 * after a moment away) passes without a flash. */
export const RECONNECTING_LINE_DELAY_MS = 1_000;

function noSubscribe(): () => void {
  return () => {};
}

/**
 * A slim line over the page while the client's stream is reconnecting: "Reconnecting…". Calls
 * made meanwhile wait for the stream (the HTTP client's rule), so the page itself stays as it is.
 * Its live region is always there, so a screen reader hears the line when it appears.
 */
export function ConnectionLine({
  connection,
}: {
  connection: ConnectionSource | undefined;
}) {
  const { t } = useI18n();
  const state = useSyncExternalStore(
    connection ? connection.subscribe : noSubscribe,
    () => connection?.get(),
    () => connection?.get(),
  );
  const reconnecting = state === "reconnecting";
  const [shown, setShown] = useState(false);
  useEffect(() => {
    if (!reconnecting) {
      setShown(false);
      return;
    }
    const timer = setTimeout(() => setShown(true), RECONNECTING_LINE_DELAY_MS);
    return () => clearTimeout(timer);
  }, [reconnecting]);

  return (
    <div role="status" aria-live="polite" data-slot="connection-line-region">
      {shown && reconnecting && (
        <p
          data-slot="connection-line"
          className="flex h-7 shrink-0 items-center justify-center gap-1.5 border-b border-border bg-muted px-3 text-xs text-muted-foreground"
        >
          <Loader2
            aria-hidden="true"
            className="size-3.5 shrink-0 motion-safe:animate-spin"
          />
          <span className="truncate">{t("sessions.reconnecting")}</span>
        </p>
      )}
    </div>
  );
}
