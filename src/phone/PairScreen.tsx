import { useId, useState, type FormEvent } from "react";
import { AlertCircle } from "lucide-react";
import { Banner } from "@/components/Banner";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { useI18n, type T } from "@/data/i18n";
import type { PairedDevice } from "@/sessions/client/http";
import { SessionsError } from "@/sessions/client/types";
import { knownEngineText } from "@/sessions/lib/engine-text";
import {
  CODE_REFUSED_TEXT,
  MAX_CODE,
  MAX_DEVICE_NAME,
  cleanCode,
  suggestedDeviceName,
} from "./pairing";

/** Where a new code is made on the Mac: Settings → Phone access → Pair a device. */
function newCodePath(t: T): string {
  return [
    t("common.settings"),
    t("settings.phone.title"),
    t("settings.phone.pair"),
  ].join(" → ");
}

interface Refusal {
  text: string;
  /** The code was refused: say where a new one is made. */
  newCode: boolean;
}

/** Why pairing failed, in the page's words. */
function refusalOf(error: unknown, t: T, language: string): Refusal {
  const message = error instanceof Error ? error.message : String(error);
  const known = knownEngineText(message, t, language);
  const forbidden =
    error instanceof SessionsError && error.code === "forbidden";
  if (known) return { text: known, newCode: message === CODE_REFUSED_TEXT };
  // A refusal the page has no words for: a new code is still the one thing to try.
  const refused = forbidden;
  // No answer at all (the fetch failed): the Mac is asleep, or off the tailnet.
  if (error instanceof SessionsError && error.code === "busy")
    return { text: t("sessions.phone.unreachable"), newCode: false };
  return { text: message, newCode: refused };
}

/**
 * The first screen of a browser that is not paired: the one-time code (filled in when the address
 * carried it), a name for the device ("iPhone" suggested from the browser) and Pair. A refused
 * code says so and where to make a new one. `gone`: this browser was paired and is not any more.
 */
export function PairScreen({
  icon,
  initialCode,
  gone = false,
  pair,
  onPaired,
}: {
  /** The app's icon, shown above the title (a built file of the page). */
  icon?: string;
  initialCode?: string;
  gone?: boolean;
  pair: (code: string, name: string) => Promise<PairedDevice>;
  onPaired: () => void;
}) {
  const { t, language } = useI18n();
  const id = useId();
  const [code, setCode] = useState(initialCode ?? "");
  const [name, setName] = useState(() =>
    suggestedDeviceName(
      typeof navigator === "undefined" ? "" : navigator.userAgent,
      typeof navigator === "undefined" ? 0 : (navigator.maxTouchPoints ?? 0),
      t("sessions.phone.defaultName"),
    ),
  );
  const [busy, setBusy] = useState(false);
  const [refusal, setRefusal] = useState<Refusal>();

  const cleaned = cleanCode(code);
  const canPair = !busy && cleaned.length > 0 && name.trim().length > 0;

  async function submit(event: FormEvent<HTMLFormElement>) {
    // Never a form submission: the page's policy allows none, and the code must not reach an
    // address. The code goes in the body of the engine's pairing call only.
    event.preventDefault();
    if (!canPair) return;
    setBusy(true);
    setRefusal(undefined);
    try {
      await pair(cleaned, name.trim());
      onPaired();
    } catch (error) {
      setRefusal(refusalOf(error, t, language));
      setBusy(false);
    }
  }

  const errorId = `${id}-error`;
  return (
    <main
      data-slot="phone-pair"
      className="flex min-h-0 flex-1 flex-col items-center overflow-y-auto px-6 py-10"
    >
      <div className="flex w-full max-w-sm flex-col gap-6">
        <div className="flex flex-col items-center gap-3 text-center">
          {icon && (
            <img src={icon} alt="" width={56} height={56} className="size-14" />
          )}
          <h1 className="text-xl font-semibold">
            {t("sessions.phone.pairTitle")}
          </h1>
          <p className="text-sm text-muted-foreground">
            {t("sessions.phone.pairIntro")}
          </p>
        </div>

        {gone && (
          <Banner tone="warn" role="status">
            <AlertCircle
              aria-hidden="true"
              className="size-4 shrink-0 text-warn-foreground"
            />
            <span data-slot="phone-gone" className="min-w-0">
              {t("sessions.engine.deviceGone")}
            </span>
          </Banner>
        )}

        <form
          noValidate
          className="flex flex-col gap-4"
          onSubmit={(event) => void submit(event)}
        >
          <div className="flex flex-col gap-2">
            <Label htmlFor={`${id}-code`}>{t("sessions.phone.code")}</Label>
            <Input
              id={`${id}-code`}
              data-slot="phone-pair-code"
              value={code}
              onChange={(event) => setCode(event.target.value)}
              autoComplete="one-time-code"
              autoCapitalize="none"
              autoCorrect="off"
              spellCheck={false}
              maxLength={MAX_CODE}
              aria-invalid={refusal?.newCode ? true : undefined}
              aria-describedby={refusal ? errorId : undefined}
              className="h-11 font-mono"
            />
          </div>
          <div className="flex flex-col gap-2">
            <Label htmlFor={`${id}-name`}>
              {t("sessions.phone.deviceName")}
            </Label>
            <Input
              id={`${id}-name`}
              data-slot="phone-pair-name"
              value={name}
              onChange={(event) => setName(event.target.value)}
              autoComplete="off"
              maxLength={MAX_DEVICE_NAME}
              className="h-11"
            />
          </div>

          {refusal && (
            <div
              id={errorId}
              role="alert"
              data-slot="phone-pair-error"
              className="flex flex-col gap-1 text-sm"
            >
              <p className="text-crit">{refusal.text}</p>
              {refusal.newCode && (
                <p
                  data-slot="phone-pair-new-code"
                  className="text-muted-foreground"
                >
                  {t("sessions.phone.newCode", { path: newCodePath(t) })}
                </p>
              )}
            </div>
          )}

          <Button
            type="submit"
            size="lg"
            data-slot="phone-pair-submit"
            disabled={!canPair}
            className="h-11 w-full"
          >
            {busy ? t("sessions.phone.pairing") : t("sessions.phone.pair")}
          </Button>
        </form>
      </div>
    </main>
  );
}
