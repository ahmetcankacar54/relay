import { Panda } from "@/components/Panda";
import { PlusIcon } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { useI18n } from "@/data/i18n";
import { useRelay } from "@/data/relay-context";
import { intentHash } from "@/app/routes";
import { blockReason, desktopBlock } from "@/lib/onboarding";

/** While no saved account is open in the Claude app: the first one to add, or the open one to link. */
export function Onboarding() {
  const relay = useRelay();
  const { t } = useI18n();
  const { accounts, hasUnclaimedDesktop } = relay;
  const first = !accounts.length;
  // The account open in Claude belongs to no profile yet.
  const unlinked = hasUnclaimedDesktop && !first;
  // The button links it only to a profile without a Claude app sign-in; otherwise it is added
  // (and linked in the dialog). The label and the click both follow this.
  const linking = hasUnclaimedDesktop && accounts.some((a) => !a.desktop);
  const block = desktopBlock(relay);
  const reason = blockReason(block, t);
  return (
    <Card className="gap-0 px-4 py-3">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex min-w-0 items-center gap-3">
          <Panda
            scene={first ? "welcome" : "lookout"}
            size={first ? 88 : 56}
            playful
          />
          <div className="min-w-0">
            <div className="text-lg font-semibold">
              {first
                ? t("activeAccountCard.addYourFirstAccount")
                : unlinked
                  ? t("activeAccountCard.claudeAppAccountNotLinked")
                  : t("activeAccountCard.connectYourFirstAccount")}
            </div>
            <p className="mt-0.5 text-sm text-muted-foreground">
              {unlinked
                ? t("activeAccountCard.linkTheAccountOpenInThe")
                : t("activeAccountCard.connectEachAccountOneTimeThen")}
            </p>
          </div>
        </div>
        <div className="grid max-w-64 justify-items-end gap-1">
          <Button
            disabled={!!block}
            onClick={() => {
              // The Accounts page opens the matching dialog for the query.
              window.location.hash = linking
                ? "#/hesaplar?eslestir"
                : intentHash("hesaplar", "ekle");
            }}
          >
            <PlusIcon />
            {linking
              ? t("activeAccountCard.linkAccount")
              : t("common.addAccount")}
          </Button>
          {reason && (
            <p className="text-right text-xs text-muted-foreground">{reason}</p>
          )}
        </div>
      </div>
    </Card>
  );
}
