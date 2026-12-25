import { useEffect, useRef, useState, type ReactNode } from "react";
import { Link2 } from "lucide-react";
import { PlusIcon } from "@/components/icons";
import { Panda } from "@/components/Panda";
import { SearchField } from "@/components/SearchField";
import { Button } from "@/components/ui/button";
import { useI18n } from "@/data/i18n";
import { useRelay, type Relay } from "@/data/relay-context";
import { macWording, usePlatform } from "@/data/platform";
import { ListSkeleton } from "@/components/ListCard";
import { PageBody, PageFrame } from "@/app/PageFrame";
import { parseIntent, routeHash, routeQuery, type AddProvider } from "@/app/routes";
import { AccountsTable } from "./accounts/AccountsTable";
import {
  AccountDetail,
  accountFromHash,
  accountHash,
} from "./accounts/AccountDetail";
import { AddAccountDialog } from "./accounts/AddAccountDialog";
import { LinkDesktopDialog } from "./accounts/LinkDesktopDialog";
import { RemoveAccountDialog } from "./accounts/RemoveAccountDialog";
import { EditAccountDialog } from "./accounts/EditAccountDialog";
import {
  filterAccounts,
  providerCounts,
  type AccountFilter,
  type ProviderFilter,
} from "./accounts/accountLabels";
import {
  ACCOUNTS_VIEW_KEYS,
  readAccountsView,
  type AccountsView,
} from "./accounts/accountGroups";
import { AccountsFilterLine, AccountsViewMenu } from "./accounts/AccountsViewMenu";
import { blockReason, type Block } from "@/lib/onboarding";
import { hasCommandKey } from "@/sessions/lib/keys";
import { isDialogOpen } from "@/sessions/view/CommandDialog";

type IntentGuards = {
  busy: boolean;
  pending: boolean;
  recovery: boolean;
  count: number;
  unclaimed: boolean;
  unlinked: boolean;
};
/** What of the app's state can hold back adding or linking an account. */
export function intentGuards(relay: Relay): IntentGuards {
  return {
    busy: relay.desktopBusy,
    pending: !!relay.pendingDesktop,
    recovery: !!relay.desktop?.recoveryRequired,
    count: relay.accounts.length,
    unclaimed: relay.hasUnclaimedDesktop,
    unlinked: relay.accounts.some((a) => !a.desktop),
  };
}
/** Why the add / link header button is disabled; undefined while it is enabled. */
export function intentBlock(
  intent: "ekle" | "eslestir",
  g: IntentGuards,
): Block | undefined {
  if (g.recovery) return "recovery";
  if (g.pending) return "pending";
  if (g.busy) return "busy";
  if (intent === "ekle") return g.count < 50 ? undefined : "limit";
  return g.unlinked ? undefined : "all-linked";
}

/** Whether a `?ekle` / `?eslestir` intent may open its dialog; mirrors the header buttons. */
export function intentAllowed(intent: string, g: IntentGuards): boolean {
  if (intent === "ekle") return !intentBlock(intent, g);
  if (intent === "eslestir") return g.unclaimed && !intentBlock(intent, g);
  return false;
}

/**
 * Effect that forgets the global setup target when the Accounts page closes, so a
 * stale setup can’t reopen the sheet on a later visit. `get` returns the current
 * setter. The clear is deferred so StrictMode’s immediate re-mount keeps it.
 */
export function forgetSetupOnLeave(
  get: () => (id: string | undefined) => void,
  defer: (fn: () => void) => void = queueMicrotask,
) {
  let mounted = 0;
  return () => {
    mounted++;
    return () => {
      mounted--;
      defer(() => {
        if (!mounted) get()(undefined);
      });
    };
  };
}

export function Accounts() {
  const relay = useRelay();
  const { t, language } = useI18n();
  const {
    accounts,
    setupId,
    setSetupId,
  } = relay;
  const guards = intentGuards(relay);
  const addBlock = intentBlock("ekle", guards);
  const linkBlock = intentBlock("eslestir", guards);
  const guardsRef = useRef(guards);
  guardsRef.current = guards;
  const [query, setQuery] = useState("");
  const [filter, setFilter] = useState<AccountFilter>("all");
  const [provider, setProvider] = useState<ProviderFilter>("all");
  const [view, setViewState] = useState<AccountsView>(() => readAccountsView((key) => window.localStorage.getItem(key)));
  const setView = <K extends keyof AccountsView>(key: K, value: AccountsView[K]) => {
    setViewState((current) => ({ ...current, [key]: value }));
    try {
      window.localStorage.setItem(ACCOUNTS_VIEW_KEYS[key], typeof value === "string" ? value : JSON.stringify(value));
    } catch {
      // Without storage the choice lasts until the window closes.
    }
  };
  const toggleSection = (key: string) =>
    setView("collapsed", view.collapsed.includes(key) ? view.collapsed.filter((k) => k !== key) : [...view.collapsed, key]);
  const platform = usePlatform();
  const mac = macWording(platform);
  const [adding, setAdding] = useState(false);
  const [addProvider, setAddProvider] = useState<AddProvider>();
  const [linking, setLinking] = useState(false);
  const [removing, setRemoving] = useState<string>();
  const [editing, setEditing] = useState<string>();
  // The open account lives in the hash (`#/hesaplar/<id>`), so Back and the panel can reach it.
  const [selected, setSelectedState] = useState<string | undefined>(() =>
    typeof window === "undefined" ? undefined : accountFromHash(window.location.hash),
  );
  useEffect(() => {
    const read = () => setSelectedState(accountFromHash(window.location.hash));
    window.addEventListener("hashchange", read);
    return () => window.removeEventListener("hashchange", read);
  }, []);
  const setSelected = (id: string | undefined) => {
    const hash = id ? accountHash(id) : routeHash("hesaplar");
    if (window.location.hash !== hash) window.location.hash = hash;
    setSelectedState(id);
  };
  // An account removed elsewhere (the CLI, the panel) takes its open page with it.
  const known = relay.data?.accounts;
  useEffect(() => {
    if (selected && known && !known.some((a) => a.id === selected)) setSelected(undefined);
  }, [selected, known]);
  // A new page opens at its top; <main> is the scroller and outlives this one.
  useEffect(() => {
    document.querySelector("main")?.scrollTo?.(0, 0);
  }, [selected]);
  const search = useRef<HTMLInputElement>(null);
  const setSetupIdRef = useRef(setSetupId);
  setSetupIdRef.current = setSetupId;
  const [forgetSetup] = useState(() =>
    forgetSetupOnLeave(() => setSetupIdRef.current),
  );
  useEffect(forgetSetup, [forgetSetup]);
  // ⌘F focuses the search while the list is open, as on the Sessions page; ⌘K is the palette's.
  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      if (e.key.toLowerCase() !== "f" || e.altKey || e.shiftKey || !hasCommandKey(e, platform)) return;
      if (!search.current || isDialogOpen()) return;
      e.preventDefault();
      search.current.focus();
      search.current.select();
    };
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  }, [platform]);
  // `#/hesaplar?ekle` and `#/hesaplar?eslestir` (Overview onboarding) open a dialog.
  useEffect(() => {
    const read = () => {
      const [intent, provider] = parseIntent(routeQuery(window.location.hash));
      if (!intent) return;
      if (intentAllowed(intent, guardsRef.current)) {
        if (intent === "ekle") {
          // `?ekle=codex` opens the dialog on Codex, never on another provider's sign-in.
          setAddProvider(provider);
          setAdding(true);
        } else setLinking(true);
      }
      history.replaceState(null, "", routeHash("hesaplar"));
    };
    read();
    window.addEventListener("hashchange", read);
    return () => window.removeEventListener("hashchange", read);
  }, []);
  // Arriving with a setup target (e.g. "Claude uygulaması girişini kaydet" on Overview) opens that
  // account; the add dialog sets one too but keeps the setup inside the dialog.
  useEffect(() => {
    if (setupId && !adding) setSelected(setupId);
  }, [setupId]);
  const show = (id: string) => {
    setSelected(id);
    setQuery("");
    setFilter("all");
    setProvider("all");
  };
  const visible = filterAccounts(accounts, query, filter, language, provider);
  const counts = providerCounts(accounts);
  // A provider filter whose last account went away would leave an empty list with no way back.
  const providerGone = provider !== "all" && counts[provider] === 0;
  useEffect(() => {
    if (providerGone) setProvider("all");
  }, [providerGone]);
  const account = accounts.find((a) => a.id === selected);
  const dialogs = (
    <>
      <AddAccountDialog
        open={adding}
        provider={addProvider}
        onOpenChange={(open) => {
          setAdding(open);
          if (!open) setAddProvider(undefined);
          // The dialog owns the new profile’s setup; don’t reopen it on the account page.
          if (!open) setSetupId(undefined);
        }}
      />
      <LinkDesktopDialog
        open={linking}
        onOpenChange={setLinking}
        picked={(id) => {
          setLinking(false);
          setSetupId(id);
          show(id);
        }}
      />
      <EditAccountDialog
        account={accounts.find((a) => a.id === editing)}
        onOpenChange={(open) => !open && setEditing(undefined)}
      />
      <RemoveAccountDialog
        account={accounts.find((a) => a.id === removing)}
        close={() => setRemoving(undefined)}
        removed={(id) => {
          setRemoving(undefined);
          if (setupId === id) setSetupId(undefined);
          // Its page is gone with it: back to the list.
          if (selected === id) setSelected(undefined);
        }}
      />
    </>
  );
  if (account)
    return (
      <>
        <AccountDetail
          key={account.id}
          account={account}
          remove={setRemoving}
          edit={setEditing}
          back={() => {
            if (setupId && setupId === selected) setSetupId(undefined);
            setSelected(undefined);
          }}
        />
        {dialogs}
      </>
    );
  return (
    <PageFrame
      title={t("common.accounts")}
      actions={
        <>
          {accounts.length > 0 && (
            <>
              <SearchField
                ref={search}
                label={t("accounts.searchAccounts")}
                keys={mac ? "⌘F" : "Ctrl+F"}
                openWidth="has-[input:is(:focus,:not(:placeholder-shown))]:w-52"
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key !== "Escape") return;
                  setQuery("");
                  e.currentTarget.blur();
                }}
              />
              <AccountsViewMenu
                provider={provider}
                onProvider={setProvider}
                counts={counts}
                total={accounts.length}
                filter={filter}
                onFilter={setFilter}
                groupBy={view.groupBy}
                onGroupBy={(value) => setView("groupBy", value)}
                sort={view.sort}
                onSort={(value) => setView("sort", value)}
              />
            </>
          )}
          {/* Linking needs a profile; with none, adding one links it in the dialog. */}
          {relay.hasUnclaimedDesktop && accounts.length > 0 && (
            <>
              <Button
                variant="outline"
                disabled={!!linkBlock}
                onClick={() => setLinking(true)}
              >
                <Link2 />
                {t("accounts.linkClaudeAppAccount")}
              </Button>
              {/* A lock both buttons share is said once, after the second. */}
              {linkBlock && linkBlock !== addBlock && (
                <Reason>{blockReason(linkBlock, t)}</Reason>
              )}
            </>
          )}
          <Button
            variant="soft"
            disabled={!!addBlock}
            onClick={() => {
              setSetupId(undefined);
              setAdding(true);
            }}
          >
            <PlusIcon />
            {t("common.addAccount")}
          </Button>
          {addBlock && <Reason>{blockReason(addBlock, t)}</Reason>}
        </>
      }
    >
      <PageBody className="pt-3">
        <AccountsFilterLine
          provider={provider}
          filter={filter}
          onClear={() => {
            setProvider("all");
            setFilter("all");
          }}
        />
        {visible.length ? (
          <AccountsTable
            accounts={visible}
            groupBy={view.groupBy}
            sort={view.sort}
            // A search shows every match, closed sections included, without forgetting which were closed;
            // its headers are plain labels meanwhile, so a click cannot change the saved closed set unseen.
            collapsed={query.trim() ? [] : view.collapsed}
            toggle={query.trim() ? undefined : toggleSection}
            open={setSelected}
            remove={setRemoving}
            edit={setEditing}
            link={(id) => {
              setSetupId(id);
              relay.cancelDesktopRequest();
              setSelected(id);
            }}
          />
        ) : relay.data === undefined ? (
          <ListSkeleton />
        ) : (
          <AccountsEmpty
            hasAccounts={accounts.length > 0}
            query={query}
            clearQuery={() => {
              setQuery("");
              search.current?.focus();
            }}
          />
        )}
      </PageBody>
      {dialogs}
    </PageFrame>
  );
}

/** Why the header button before it is disabled, next to it. */
function Reason({ children }: { children: ReactNode }) {
  return (
    <span className="max-w-56 self-center text-xs text-muted-foreground">
      {children}
    </span>
  );
}

/**
 * The empty table: a greeting before any account, a lookout when a search or a filter hides them all.
 * A search that matches nothing is named, with a link that clears it.
 */
export function AccountsEmpty({
  hasAccounts,
  query = "",
  clearQuery,
}: {
  hasAccounts: boolean;
  query?: string;
  clearQuery?: () => void;
}) {
  const { t } = useI18n();
  const searched = hasAccounts ? query.trim() : "";
  return (
    <div className="grid justify-items-center gap-1.5 rounded-lg border border-dashed px-6 py-10 text-center">
      <Panda scene={hasAccounts ? "lookout" : "welcome"} size={72} playful />
      <h3 className="font-semibold break-words">
        {searched
          ? t("accounts.noAccountsMatch", { searched })
          : hasAccounts
            ? t("accounts.noAccountsMatchTheFilter")
            : t("accounts.noAccountsYet")}
      </h3>
      {searched && clearQuery ? (
        <Button variant="link" size="sm" className="h-auto px-0" onClick={clearQuery}>
          {t("accounts.clearSearch")}
        </Button>
      ) : (
        <p className="text-sm text-muted-foreground">
          {hasAccounts
            ? t("accounts.changeTheSearchOrTheFilter")
            : t("accounts.addTheAccountOpenInThe")}
        </p>
      )}
    </div>
  );
}
