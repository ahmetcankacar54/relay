import { LoaderCircle } from "lucide-react";
import { RefreshIcon } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { useI18n } from "@/data/i18n";
import { FORMAT_LOCALE } from "../../shared/i18n/locales";
import { useRelay } from "@/data/relay-context";
import { formatRelative } from "@/lib/time";
import { overviewCards } from "@/lib/onboarding";
import { PageBody, PageFrame } from "@/app/PageFrame";
import { offerAfter, usePrank } from "@/pranks/PrankStage";
import type { Destination } from "@/app/routes";
import { GatewayLine } from "./overview/GatewayLine";
import { MetersCard } from "./overview/MetersCard";
import { Onboarding } from "./overview/Onboarding";
import { ProviderBoard } from "./overview/ProviderBoard";
import { SetupChecklist } from "./overview/SetupChecklist";
import { TodayCard } from "./overview/TodayCard";

export function Overview({
  go,
  now = Date.now(),
}: {
  go: (to: Destination) => void;
  /** Injected by tests; the page re-renders with the snapshot poll. */
  now?: number;
}) {
  const relay = useRelay();
  const prank = usePrank();
  const { t, language } = useI18n();
  const { accounts, usageBusy } = relay;
  const usage = relay.data?.usage ?? {};
  const date = new Intl.DateTimeFormat(FORMAT_LOCALE[language], {
    timeZone: relay.settings.planning.timeZone,
    weekday: "long",
    day: "numeric",
    month: "long",
  }).format(new Date(now));
  const latest = Object.values(usage)
    .map((u) => u.checkedAt)
    .filter((c): c is string => !!c && Number.isFinite(Date.parse(c)))
    .sort()
    .at(-1);
  const age = latest && formatRelative(latest, now, language);
  const refreshing = usageBusy.size > 0;
  // Today plans a connected account; automatic switching needs two.
  const cards = overviewCards(accounts);
  return (
    <PageFrame
      list
      title={t("overview.overview")}
      actions={
        <>
          {/* How old the figures are, beside the button that reads them again; the day is its title. */}
          {age && (
            <span className="text-xs text-muted-foreground" title={t("overview.updated", { date, formatRelative: age })}>
              {age}
            </span>
          )}
          <Button
            variant="ghost"
            size="icon"
            aria-label={t("common.refreshLimits")}
            title={t("common.refreshLimits")}
            disabled={refreshing || !accounts.length}
            onClick={(e) =>
              offerAfter(prank, "wheel", e, () => {
                for (const a of accounts) void relay.refreshUsage(a);
              })
            }
          >
            {refreshing ? <LoaderCircle className="animate-spin" /> : <RefreshIcon />}
          </Button>
          {relay.active && (
            <Button
              variant="soft"
              disabled={relay.desktopBusy}
              onClick={() => void relay.action("open", () => relay.api.openDesktop())}
            >
              {t("overview.openTheClaudeApp")}
            </Button>
          )}
        </>
      }
    >
      <PageBody className="gap-10 pt-4 pb-10">
        {/* Now: who is in use and who comes next, per provider; then what moves them, then today. */}
        {relay.data !== undefined && !relay.active && <Onboarding />}
        {/* Before the first account the checklist is the next step; after, the accounts come first. */}
        {accounts.length === 0 && relay.data !== undefined && <SetupChecklist go={go} />}
        <ProviderBoard now={now} />
        <GatewayLine go={go} now={now} />
        {cards.today && <TodayCard go={go} now={now} />}
        {/* The other tools' meters, read-only: after the accounts Relay switches. */}
        <MetersCard now={now} />
        {accounts.length > 0 && <SetupChecklist go={go} />}
      </PageBody>
    </PageFrame>
  );
}
