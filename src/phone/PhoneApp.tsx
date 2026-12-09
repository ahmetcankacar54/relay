import { useCallback, useEffect, useState } from "react";
import { Loader2 } from "lucide-react";
import { Button } from "@/components/ui/button";
import { useI18n } from "@/data/i18n";
import type { PairedDevice } from "@/sessions/client/http";
import type { SessionsClient } from "@/sessions/client/types";
import { knownEngineText } from "@/sessions/lib/engine-text";
import { SessionsPage } from "@/sessions/view/SessionsPage";
import { PairScreen } from "./PairScreen";
import { useVisualViewport } from "./viewport";

type Phase =
  | { kind: "checking" }
  | { kind: "pair"; gone: boolean }
  | { kind: "failed"; text?: string }
  | { kind: "ready"; client: SessionsClient };

export interface PhoneAppProps {
  /** A new client of the engine (an HTTP client on `/api/v2`, carrying the device's cookie). */
  makeClient: () => SessionsClient;
  /** Pairs this browser with a one-time code (the engine sets the device's cookie). */
  pair: (code: string, name: string) => Promise<PairedDevice>;
  /** The code the address carried (`/pair#<code>`), already cleared from it. */
  initialCode?: string;
  /** Forgets what the page kept in the browser, once it is not (or no longer) paired. */
  forget: () => void;
  /** A client to show at once, without asking the engine first (the development preview). */
  client?: SessionsClient;
  /** The app's icon for the pairing screen. */
  icon?: string;
}

/**
 * The phone page without the app's shell: it asks the engine once whether this browser is a
 * paired device, then shows the Sessions page, or the pairing screen. The page holds the
 * device's view only: when the engine says the device is not paired (any more) the page drops
 * the Sessions page and what it kept, and asks to pair again.
 */
export function PhoneApp({
  makeClient,
  pair,
  initialCode,
  forget,
  client,
  icon,
}: PhoneAppProps) {
  const { t, language } = useI18n();
  useVisualViewport();
  const [phase, setPhase] = useState<Phase>(() =>
    client ? { kind: "ready", client } : { kind: "checking" },
  );
  // The code the address brought fills the form once: after a pairing it is used up, and a
  // device removed later starts from an empty form.
  const [startCode, setStartCode] = useState(initialCode);

  const check = useCallback(async () => {
    setPhase({ kind: "checking" });
    const next = makeClient();
    try {
      await next.call("state.get", {});
      setPhase({ kind: "ready", client: next });
    } catch (error) {
      if (next.connection?.get() === "unpaired") {
        forget();
        setPhase({ kind: "pair", gone: false });
        return;
      }
      const message = error instanceof Error ? error.message : "";
      setPhase({
        kind: "failed",
        text: knownEngineText(message, t, language),
      });
    }
    // `t` and `language` only word a failure; a change of language does not ask again.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [makeClient, forget]);

  useEffect(() => {
    if (client) return;
    void check();
  }, [check, client]);

  // Once the Sessions page shows, a refusal as not paired (the device was removed on the Mac)
  // takes it away at once.
  const readyClient = phase.kind === "ready" ? phase.client : undefined;
  useEffect(() => {
    const connection = readyClient?.connection;
    if (!connection) return;
    const leave = () => {
      forget();
      setPhase({ kind: "pair", gone: true });
    };
    if (connection.get() === "unpaired") {
      leave();
      return;
    }
    return connection.subscribe((next) => {
      if (next === "unpaired") leave();
    });
  }, [readyClient, forget]);

  return (
    <div
      data-slot="phone-root"
      className="flex flex-col overflow-hidden bg-background text-foreground"
    >
      {phase.kind === "ready" ? (
        <SessionsPage client={phase.client} />
      ) : phase.kind === "pair" ? (
        <PairScreen
          icon={icon}
          initialCode={phase.gone ? undefined : startCode}
          gone={phase.gone}
          pair={pair}
          onPaired={() => {
            setStartCode(undefined);
            setPhase({ kind: "ready", client: makeClient() });
          }}
        />
      ) : phase.kind === "failed" ? (
        <main
          data-slot="phone-failed"
          className="flex flex-1 flex-col items-center justify-center gap-4 px-6 text-center"
        >
          <p role="alert" className="max-w-sm text-sm text-muted-foreground">
            {phase.text ?? t("sessions.phone.unreachable")}
          </p>
          <Button
            type="button"
            variant="outline"
            size="lg"
            className="h-11"
            onClick={() => void check()}
          >
            {t("sessions.retry")}
          </Button>
        </main>
      ) : (
        <main
          data-slot="phone-checking"
          aria-busy="true"
          className="flex flex-1 flex-col items-center justify-center gap-2 px-6 text-sm text-muted-foreground"
        >
          <Loader2
            aria-hidden="true"
            className="size-5 motion-safe:animate-spin"
          />
          <p role="status">{t("sessions.phone.connecting")}</p>
        </main>
      )}
    </div>
  );
}
