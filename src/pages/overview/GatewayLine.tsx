import type { Destination } from "@/app/routes";
import { QuietSection } from "@/components/QuietSection";
import { Button } from "@/components/ui/button";
import { useI18n } from "@/data/i18n";
import { useRelay } from "@/data/relay-context";
import { gatewayLine } from "@/lib/proxy-ui";
import { cn } from "@/lib/utils";

/** Terminal tools bound to the gateway do not follow the account in the Claude app: where they go. */
export function GatewayLine({
  go,
  now,
}: {
  go: (to: Destination) => void;
  now: number;
}) {
  const { desktop } = useRelay();
  const { t } = useI18n();
  const gateway = gatewayLine(desktop?.proxyStatus, t, now);
  if (!gateway) return null;
  return (
    <QuietSection
      title={t("common.gateway")}
      slot="gateway-line"
      aside={
        <Button
          size="xs"
          variant="ghost"
          className="text-muted-foreground"
          onClick={() => go("proxy")}
        >
          {t("body.open")}
        </Button>
      }
    >
      <p className={cn("text-sm", gateway.tone === "crit" && "text-crit")}>
        {gateway.text}
      </p>
    </QuietSection>
  );
}
