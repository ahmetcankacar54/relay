import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { TooltipProvider } from "@/components/ui/tooltip";
import { useI18n } from "@/data/i18n";
import { useRelay } from "@/data/relay-context";
import { api } from "@/data/useRelay";
import { sidebarStatus } from "@/data/selectors";
import { linkedSwitchAccount } from "../../shared/relay-link";
import { Usage } from "@/pages/Usage";
import { PlanningPage, Settings, settingsTabTitle, SwitchingPage } from "@/pages/Settings";
import { Accounts, intentBlock, intentGuards } from "@/pages/Accounts";
import { accountHash } from "@/pages/accounts/AccountDetail";
import { rowActions } from "@/features/AccountActions";
import { macWording, usePlatform } from "@/data/platform";
import type { CommandGroups } from "@/sessions/lib/commands";
import { isDialogOpen } from "@/sessions/view/CommandDialog";
import { ProxyPage } from "@/pages/Proxy";
import { blockReason } from "@/lib/onboarding";
import { cn } from "@/lib/utils";
import { Overview } from "@/pages/Overview";
import { Sessions } from "@/pages/Sessions";
import { MainWindowPranks } from "@/pranks/useMainWindowPranks";
import { RelayPrankStage } from "@/pranks/RelayPrankStage";
import { cardState, cardYields, desktopWorking } from "@/mascot/card-panda";
import { appCommands } from "./app-commands";
import { AppPalette } from "./AppPalette";
import { ErrorBoundary } from "./ErrorBoundary";
import { Sidebar } from "./Sidebar";
import { CardPanda, useCardPanda } from "./CardPanda";
import { DesktopActionDialog } from "./DesktopActionDialog";
import { ExistingRiskConsent } from "@/components/RiskConsent";
import { intentHash, shortcutPage } from "./routes";
import { useHashRoute } from "./useHashRoute";
import { useMediaQuery } from "./useMediaQuery";
import { useSidebarSize } from "./useSidebarSize";

export function Shell() {
  const relay = useRelay();
  const { t, language } = useI18n();
  const [page, go] = useHashRoute();
  // A narrow window or the Sessions page always shows the icon rail; elsewhere, what the user chose.
  const narrow = useMediaQuery("(max-width: 899px)");
  const sessions = page === "oturumlar";
  const forcedRail = narrow || sessions;
  const [sidebar, setSidebar] = useSidebarSize();
  const compact = forcedRail || sidebar.collapsed;
  const sidebarRef = useRef({ sidebar, forced: forcedRail });
  useEffect(() => {
    sidebarRef.current = { sidebar, forced: forcedRail };
  });
  // When the rail is forced, the toggle would only flip a hidden, saved state.
  const toggleSidebar = () => {
    const { sidebar: current, forced } = sidebarRef.current;
    if (!forced) setSidebar({ ...current, collapsed: !current.collapsed });
  };
  // The page toolbar shows its bottom edge once content scrolls under it.
  const [scrolled, setScrolled] = useState(false);
  const relayRef = useRef(relay);
  const mainRef = useRef<HTMLElement>(null);
  useEffect(() => {
    relayRef.current = relay;
  });
  const refreshLimits = () => {
    const current = relayRef.current;
    for (const a of current.accounts) void current.refreshUsage(a);
  };
  // What ⌘K lists on every page. One function for good, reading what the app has now: the Sessions
  // page takes it as a prop, and draws again only when a prop changes.
  const platform = usePlatform();
  const listCommands = (query: string) =>
    appCommands({
      query,
      t,
      language,
      mac: macWording(platform),
      accounts: relay.accounts,
      canSwitchTo: (a) => rowActions(a, relay, t, language).some((x) => x.key === "switch" && !x.disabled),
      sectionName: (tab) => settingsTabTitle(tab, t),
      go,
      onAccount: (id) => (window.location.hash = accountHash(id)),
      addBlocked: blockReason(intentBlock("ekle", intentGuards(relay)), t),
      onAddAccount: () => (window.location.hash = intentHash("hesaplar", "ekle")),
      onRefresh: refreshLimits,
      onSwitch: (a) => relay.requestDesktop(a, "switch"),
    });
  const listCommandsRef = useRef(listCommands);
  listCommandsRef.current = listCommands;
  const commands = useCallback((query: string): CommandGroups => listCommandsRef.current(query), []);
  // <main> is the scroller and outlives the page, so without this a page opens where the last one was left.
  useLayoutEffect(() => {
    if (mainRef.current) mainRef.current.scrollTop = 0;
  }, [page]);
  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      const target = shortcutPage(e, isDialogOpen());
      if (target) {
        e.preventDefault();
        go(target);
      } else if (e.metaKey && e.ctrlKey && e.key.toLowerCase() === "s") {
        // ⌃⌘S shows or hides the sidebar, as in the macOS apps.
        e.preventDefault();
        if (!e.repeat) toggleSidebar();
      } else if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "r") {
        e.preventDefault();
        if (!e.repeat) refreshLimits();
      }
    };
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  }, [go]);
  // An intent rides on the hash: the page reads it on mount or on the hash change.
  useEffect(
    () =>
      api.onNavigate((page, intent) => {
        if (intent) window.location.hash = intentHash(page, intent);
        else go(page);
      }),
    [go],
  );
  // A widget's Geç: the same switch review the app's Switch buttons open, once the accounts are known.
  const [linked, setLinked] = useState<string>();
  useEffect(() => {
    const take = () =>
      void api.takeSwitchRequest().then(
        (id) => id && setLinked(id),
        () => {},
      );
    take();
    return api.onSwitchRequest(take);
  }, []);
  useEffect(() => {
    const current = relayRef.current;
    if (!linked || !current.data) return;
    setLinked(undefined);
    const account = linkedSwitchAccount(
      linked,
      current.accounts,
      current.active?.id,
    );
    if (account) current.requestDesktop(account, "switch");
  }, [linked, relay.data]);
  const active = relay.active;
  const panda = useCardPanda({
    state: cardState(relay.data, relay.desktop, relay.busy, Date.now()),
    active: active?.id,
    busy: desktopWorking(relay.desktop, relay.busy),
    settings: relay.data && JSON.stringify(relay.data.settings),
    refreshing: relay.usageBusy.size > 0,
    yields: cardYields(page, relay.accounts, relay.settings.planning),
  });
  return (
    <TooltipProvider delayDuration={300}>
      <RelayPrankStage>
        <MainWindowPranks />
        <div className="flex h-screen overflow-hidden bg-sidebar text-foreground vibrant:bg-transparent">
          <Sidebar
            page={page}
            go={go}
            t={t}
            language={language}
            compact={compact}
            width={sidebar.width}
            collapsed={compact}
            onResize={forcedRail ? undefined : setSidebar}
            onToggle={forcedRail ? undefined : toggleSidebar}
            panda={<CardPanda view={panda.view} />}
            onPoke={panda.poke}
            status={sidebarStatus(relay.data, relay.desktop)}
            summary={
              active && {
                name: active.name,
                running: !!relay.desktop?.running,
                fiveHour: relay.data?.usage[active.id]?.fiveHour?.usedPercent,
              }
            }
          />
          <main
            className={cn(
              "group/main relative flex min-w-0 flex-1 flex-col border-l bg-background",
              sessions ? "overflow-hidden" : "overflow-y-auto",
            )}
            ref={mainRef}
            data-scrolled={scrolled || undefined}
            onScroll={(e) => setScrolled(e.currentTarget.scrollTop > 0)}
          >
            <div
              key={page}
              className={cn(
                "flex flex-1 flex-col animate-in fade-in-0 duration-150 motion-reduce:animate-none",
                sessions && "min-h-0 overflow-hidden",
              )}
            >
              {/* Keyed by the page: a page that fails to render clears when another opens. */}
              <ErrorBoundary key={page}>
                {page === "genel" && <Overview go={go} />}
                {page === "oturumlar" && <Sessions go={go} commands={commands} />}
                {page === "hesaplar" && <Accounts />}
                {page === "proxy" && <ProxyPage />}
                {page === "gecis" && <SwitchingPage />}
                {page === "planlama" && <PlanningPage />}
                {page === "kullanim" && <Usage section="limits" />}
                {page === "tokenlar" && <Usage section="tokens" />}
                {page === "rozetler" && <Usage section="lost" />}
                {page === "ayarlar" && <Settings />}
              </ErrorBoundary>
            </div>
          </main>
        </div>
        {/* The Sessions page has its own, with the open session's commands. */}
        {!sessions && <AppPalette api={api} platform={platform} commands={commands} />}
        {/* Features on from before Relay asked about their risks: asked once here, on any page. */}
        <ExistingRiskConsent />
        <DesktopActionDialog />
      </RelayPrankStage>
    </TooltipProvider>
  );
}
