import type { TokenUsageView } from "../../../shared/token-usage-view";
import { PageSection } from "@/components/PageSection";
import { useI18n } from "@/data/i18n";
import { formatPercent } from "@/lib/meter";
import { modelName } from "@/lib/model-name";
import { cn } from "@/lib/utils";
import { formatCost } from "./format";
import { tokenColumns } from "./TokenUsage";

/** A model list names at most this many models; the rest add up to one "other" line. */
const MODELS = 6;

interface Line {
  key: string;
  name: string;
  cost: number;
  estimated: boolean;
  /** The "other models" line, fainter. */
  quiet?: boolean;
}

/** One line each: the name, its share of the whole and its amount, a hairline between them. */
function Lines({ lines, total }: { lines: Line[]; total: number }) {
  const { t, language } = useI18n();
  return (
    <ul className="divide-y border-y">
      {lines.map((line) => {
        const share = total > 0 ? (line.cost / total) * 100 : 0;
        return (
          <li key={line.key} data-slot="cost-line" className={cn("flex min-h-9 items-center gap-3 text-sm", line.quiet && "text-muted-foreground")}>
            <span className="min-w-0 flex-1 truncate" title={line.name}>{line.name}</span>
            <span className="shrink-0 text-muted-foreground tabular-nums">
              {share > 0 && share < 1 ? t("tokenUsage.under", { percent: formatPercent(1, language) }) : formatPercent(share, language)}
            </span>
            <span className="w-24 shrink-0 text-end font-medium tabular-nums">
              {line.estimated ? "≈" : ""}
              {formatCost(line.cost, language)}
            </span>
          </li>
        );
      })}
    </ul>
  );
}

/**
 * What the range's tokens would cost at the makers' API list prices, split by account and by
 * model. It shows only what the ledger priced; the subscription's own price is not compared,
 * since Relay does not know what each account pays. The total and the daily average are the
 * summary's tile.
 */
export function CostBreakdown({ view }: { view: TokenUsageView }) {
  const { t } = useI18n();
  const total = view.totals.cost ?? 0;
  if (total <= 0) return null;
  const names = new Map(tokenColumns(view, t).map((column) => [column.key, column.name]));
  const byAccount: Line[] = view.rows
    .map((row) => ({
      key: row.key,
      name: names.get(row.key) ?? row.key,
      cost: row.totals.cost ?? 0,
      estimated: row.estimated || row.totals.costEstimated === true,
    }))
    .filter((line) => line.cost > 0)
    .sort((a, b) => b.cost - a.cost);
  const priced = view.models
    .map((m) => ({
      key: m.model,
      name: modelName(m.model),
      cost: m.totals.cost ?? 0,
      estimated: m.totals.costEstimated === true,
    }))
    .filter((line) => line.cost > 0)
    .sort((a, b) => b.cost - a.cost);
  const rest = priced.slice(MODELS);
  const byModel: Line[] = rest.length
    ? [
        ...priced.slice(0, MODELS),
        {
          key: "other",
          name: t("costBreakdown.otherModels", { restLength: rest.length }),
          cost: rest.reduce((sum, line) => sum + line.cost, 0),
          estimated: rest.some((line) => line.estimated),
          quiet: true,
        },
      ]
    : priced;
  return (
    <PageSection slot="cost-breakdown" title={t("common.apiValue")}>
      <div className="grid min-w-0 gap-3">
        <p className="text-xs text-muted-foreground">
          {t("costBreakdown.theCostOfTheseTokensAt")}
        </p>
        <div className={cn("grid gap-x-10 gap-y-4", byAccount.length > 0 && byModel.length > 0 && "@4xl:grid-cols-2")}>
          {byAccount.length > 0 && (
            <section className="grid content-start gap-2">
              <h4 className="text-xs font-normal text-muted-foreground">{t("costBreakdown.byAccount")}</h4>
              <Lines lines={byAccount} total={total} />
            </section>
          )}
          {byModel.length > 0 && (
            <section className="grid content-start gap-2">
              <h4 className="text-xs font-normal text-muted-foreground">{t("costBreakdown.byModel")}</h4>
              <Lines lines={byModel} total={total} />
            </section>
          )}
        </div>
      </div>
    </PageSection>
  );
}
