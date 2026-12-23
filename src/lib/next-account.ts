import type { Relay } from "@/data/relay-context";
import { tempoRateNow, windowAccounts } from "@/data/selectors";
import { antigravityAccountState } from "@/features/AntigravityAccount";
import { limitHeadline } from "../../shared/quota-windows";
import { freshUsage, switchTarget } from "../../shared/usage";
import type { ProviderId, ProviderView } from "./provider-view";

/** From here on the account in use is nearly spent, and moving on is worth offering. */
const NEARLY_SPENT = 90;

export interface NextAccount {
  id: string;
  /** The account in use is near its limit: its row's button is the filled one. */
  due: boolean;
}

/**
 * The account that comes after the one in use, per provider. Claude: the one automatic switching
 * would choose (`switchTarget`), due once Relay suggests it. Antigravity: the roomiest other account
 * whose app sign-in is saved, due once the one in use is nearly spent. Codex moves through the
 * gateway by itself: its next pick, never due, since nobody has to act.
 */
export function nextAccounts(
  relay: Relay,
  views: readonly ProviderView[],
  now: number,
): Partial<Record<ProviderId, NextAccount>> {
  const { data, settings, active, suggestion } = relay;
  const usage = data?.usage ?? {};
  const next: Partial<Record<ProviderId, NextAccount>> = {};
  const inWindows = windowAccounts(data);
  const claude =
    suggestion ??
    switchTarget(
      active,
      relay.accounts.filter((a) => !inWindows.has(a.id)),
      usage,
      settings,
      now,
      tempoRateNow(data, settings, now),
    );
  if (claude) next.claude = { id: claude.id, due: !!suggestion };

  const google = views.find((view) => view.id === "antigravity");
  const roomiest = google?.accounts
    .filter(
      (a) =>
        a.id !== google.current?.id &&
        antigravityAccountState(data?.antigravity, a.id) === "saved" &&
        freshUsage(usage[a.id], now),
    )
    .map((a) => ({
      id: a.id,
      used: limitHeadline(usage[a.id], now)?.usedPercent ?? 100,
    }))
    .sort((a, b) => a.used - b.used)[0];
  if (google?.current && roomiest && roomiest.used < NEARLY_SPENT)
    next.antigravity = {
      id: roomiest.id,
      due: (google.head?.usedPercent ?? 0) >= NEARLY_SPENT,
    };

  const codex = views.find((view) => view.id === "codex");
  const pick =
    codex?.via === "gateway"
      ? relay.desktop?.proxyStatus?.nextPick?.codex?.accountId
      : undefined;
  if (
    pick &&
    pick !== codex?.current?.id &&
    codex?.accounts.some((a) => a.id === pick)
  )
    next.codex = { id: pick, due: false };
  return next;
}
