import { LimitLine, countdown } from "@/components/LimitLine";
import { DetailsCard, useDetailsCard } from "@/components/DetailsCard";
import { MeterLogo } from "@/components/MeterLogo";
import { QuietSection } from "@/components/QuietSection";
import { useI18n, type T } from "@/data/i18n";
import { useRelay } from "@/data/relay-context";
import { formatPercent, meterTone } from "@/lib/meter";
import { formatRelative } from "@/lib/time";
import { cn } from "@/lib/utils";
import { FORMAT_LOCALE, type Locale } from "../../../shared/i18n/locales";
import {
  METER_NAMES,
  type MeterIssue,
  type MeterReading,
  type MeterWindow,
  type MeterWindowName,
} from "../../../shared/meters";

const WINDOW_NAMES = {
  premium: "meters.windowPremium",
  chat: "meters.windowChat",
  completions: "meters.windowCompletions",
  included: "meters.windowIncluded",
  auto: "meters.windowAuto",
  api: "meters.windowApi",
  "on-demand": "meters.windowOnDemand",
  requests: "meters.windowRequests",
  pro: "meters.windowPro",
  flash: "meters.windowFlash",
  "flash-lite": "meters.windowFlashLite",
} as const satisfies Record<MeterWindowName, string>;

const ISSUES = {
  "not-signed-in": "meters.issueNotSignedIn",
  expired: "meters.issueExpired",
  encrypted: "meters.issueEncrypted",
  "not-available": "meters.issueNotAvailable",
  "unsupported-auth": "meters.issueUnsupportedAuth",
  "rate-limited": "meters.issueRateLimited",
  unavailable: "meters.issueUnavailable",
  unsupported: "meters.issueUnsupported",
} as const satisfies Record<MeterIssue, string>;

/** Why a meter has no current reading, in one short line. Gemini CLI's refusal says whom it leaves out. */
export function meterIssueText(
  reading: MeterReading,
  t: T,
): string | undefined {
  const issue = reading.error?.issue;
  if (!issue) return;
  if (issue === "not-available" && reading.provider === "gemini-cli")
    return t("meters.issueNotAvailableGemini");
  return t(ISSUES[issue], { tool: METER_NAMES[reading.provider] });
}

/** "186 of 300", or "$18.20 of $20.00" for a budget. */
function amount(
  window: MeterWindow,
  t: T,
  language: Locale,
): string | undefined {
  if (window.used === undefined || window.limit === undefined) return;
  const format = new Intl.NumberFormat(
    FORMAT_LOCALE[language],
    window.unit === "$"
      ? { style: "currency", currency: "USD", currencyDisplay: "narrowSymbol" }
      : { maximumFractionDigits: 0 },
  );
  return t("meters.usedOf", {
    used: format.format(window.used),
    limit: format.format(window.limit),
  });
}

/**
 * Where the meter's figures came from and when, worded as a limit line's tooltip is
 * (`limitLine.source*`): "Source: Unofficial endpoint · 4 min ago".
 */
export function meterOriginText(
  reading: MeterReading,
  now: number,
  t: T,
  language: Locale,
): string {
  const source = t(
    reading.source === "official"
      ? "limitLine.sourceOfficial"
      : "meters.sourceUnofficial",
  );
  return reading.readAt
    ? t("limitLine.sourceAge", {
        source,
        age: formatRelative(reading.readAt, now, language),
      })
    : t("limitLine.source", { source });
}

/** Every limit of a tool with its amount and reset, and where the figures came from. */
export function MeterDetails({ reading, now }: { reading: MeterReading; now: number }) {
  const { t, language } = useI18n();
  const origin = meterOriginText(reading, now, t, language);
  const windows = reading.windows.filter((w) => w.usedPercent !== undefined);
  return (
    <div data-slot="meter-details" className="grid gap-3 text-xs">
      <p className="flex min-w-0 items-center gap-1.5 font-semibold">
        <MeterLogo provider={reading.provider} />
        {METER_NAMES[reading.provider]}
        {reading.label && <span className="ms-auto truncate font-normal text-muted-foreground">{reading.label}</span>}
      </p>
      {windows.map((w) => {
        const label = t(WINDOW_NAMES[w.name]);
        const used = amount(w, t, language);
        const reset = countdown(w.resetsAt, now, t);
        const figure = [label, used, reset ? `${formatPercent(w.usedPercent, language)} · ${reset}` : formatPercent(w.usedPercent, language)]
          .filter(Boolean)
          .join(" ");
        return (
          <LimitLine
            key={w.name}
            label={used ? `${label} · ${used}` : label}
            usedPercent={w.usedPercent!}
            resetsAt={w.resetsAt}
            now={now}
            t={t}
            // Read before the last attempt failed: still shown, but quieter.
            faded={!!reading.error}
            title={`${figure}\n${origin}`}
          />
        );
      })}
      <p className="text-2xs text-muted-foreground">{origin}</p>
    </div>
  );
}

/** A tool and its fullest limit; the rest opens over it, by the pointer, the focus or a press. */
function Meter({ reading, now }: { reading: MeterReading; now: number }) {
  const { t, language } = useI18n();
  const used = reading.windows.map((w) => w.usedPercent).filter((p): p is number => p !== undefined);
  const card = useDetailsCard(used.length > 0);
  const fullest = used.length ? Math.max(...used) : undefined;
  const tone = meterTone(fullest);
  return (
    <span className="relative" onPointerEnter={card.line.onPointerEnter} onPointerLeave={card.line.onPointerLeave}>
      <button
        type="button"
        data-slot="meter-row"
        data-meter={reading.provider}
        aria-expanded={used.length ? card.open : undefined}
        onClick={() => used.length > 0 && card.setOpen(true)}
        {...card.name}
        className="flex h-7 items-center gap-2 rounded-xs text-sm outline-none focus-visible:ring-[3px] focus-visible:ring-ring/50"
      >
        <MeterLogo provider={reading.provider} />
        {METER_NAMES[reading.provider]}
        <span
          className={cn(
            "text-muted-foreground tabular-nums",
            tone === "warn" && "text-warn-foreground",
            tone === "crit" && "text-crit",
            reading.error && "opacity-60",
          )}
        >
          {fullest !== undefined
            ? formatPercent(fullest, language)
            : !reading.error && t(reading.readAt ? "meters.noLimits" : "meters.notReadYet")}
        </span>
      </button>
      <DetailsCard card={card}>{used.length > 0 && <MeterDetails reading={reading} now={now} />}</DetailsCard>
    </span>
  );
}

/**
 * The other tools' usage on the Overview: each meter turned on in Settings → Other tools with its
 * fullest limit, on one line, and why a read failed when one did. Hidden while no meter is on.
 */
export function MetersCard({ now }: { now: number }) {
  const { data } = useRelay();
  const { t } = useI18n();
  const readings = data?.meters ?? [];
  if (!readings.length) return null;
  return (
    <QuietSection title={t("meters.otherTools")} slot="meters">
      <div className="flex flex-wrap gap-x-9 gap-y-1">
        {readings.map((reading) => (
          <Meter key={reading.provider} reading={reading} now={now} />
        ))}
      </div>
      {readings.map((reading) => {
        const issue = meterIssueText(reading, t);
        return (
          issue && (
            <p key={reading.provider} data-slot="meter-issue" data-issue={reading.error?.issue} className="text-xs text-warn-foreground">
              {METER_NAMES[reading.provider]}: {issue}
            </p>
          )
        );
      })}
    </QuietSection>
  );
}
