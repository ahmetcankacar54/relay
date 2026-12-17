import React, { type ReactNode } from "react";
import { createRoot } from "react-dom/client";
import appIcon from "../../assets/icons/app-128.png";
import { ErrorBoundary } from "../app/ErrorBoundary";
import { TooltipProvider } from "@/components/ui/tooltip";
import { I18nContext, loadOrEnglish, type Locale } from "../data/i18n";
import { guardFileDrops } from "../lib/file-drop-guard";
import { createHttpClient, pairDevice } from "@/sessions/client/http";
import type { SessionsClient } from "@/sessions/client/types";
import { resolveLocale } from "../../shared/i18n/locales";
import { tFor } from "../../shared/i18n/translate";
import { PhoneApp } from "./PhoneApp";
import { addressWithoutCode, codeFromFragment, forgetKept } from "./pairing";
import "../styles/theme.css";
import "./phone.css";

// The phone page (phone.html): the Sessions page for a paired phone, served by the engine at `/`
// and `/pair`, with no app shell. It talks to the engine over HTTP on its own origin only.

/** The engine's API on this page's origin. */
const API_BASE = "/api/v2";

// A pairing code arrives in the fragment (`/pair#<code>`): it is read once and cleared from the
// address at once, so it stays in no history entry, bookmark or screenshot of the address bar.
const initialCode = codeFromFragment(location.hash);
if (location.hash || location.pathname === "/pair")
  history.replaceState(null, "", addressWithoutCode(location));

guardFileDrops();

/** The browser's language when Relay speaks it, else English. */
const wanted = resolveLocale(
  "system",
  navigator.languages ?? [navigator.language],
);

function PhoneI18n({
  locale,
  children,
}: {
  locale: Locale;
  children: ReactNode;
}) {
  const value = React.useMemo(
    () => ({
      language: locale,
      pref: locale,
      // The phone follows its browser's language; there is no setting to change here.
      setLanguage: () => {},
      t: tFor(locale),
    }),
    [locale],
  );
  return <I18nContext.Provider value={value}>{children}</I18nContext.Provider>;
}

const makeClient = () => createHttpClient({ base: API_BASE });
const pair = (code: string, name: string) => pairDevice(API_BASE, code, name);
const forget = () =>
  forgetKept([
    typeof localStorage === "undefined" ? undefined : localStorage,
    typeof sessionStorage === "undefined" ? undefined : sessionStorage,
  ]);

/** Development only: `?demo` shows the page over the in-memory engine, as a phone sees it. */
async function previewClient(): Promise<SessionsClient | undefined> {
  if (!import.meta.env.DEV) return undefined;
  if (!new URLSearchParams(location.search).has("demo")) return undefined;
  const { createDemoClient } = await import("@/sessions/client/demo");
  return createDemoClient({
    desktop: false,
    openExternal: (url) => window.open(url, "_blank", "noopener"),
  });
}

void Promise.all([loadOrEnglish(wanted), previewClient()]).then(
  ([locale, client]) => {
    document.documentElement.lang = locale;
    createRoot(document.getElementById("root")!).render(
      <React.StrictMode>
        <ErrorBoundary>
          <PhoneI18n locale={locale}>
            <TooltipProvider delayDuration={300}>
              <PhoneApp
                makeClient={makeClient}
                pair={pair}
                initialCode={initialCode}
                forget={forget}
                client={client}
                icon={appIcon}
              />
            </TooltipProvider>
          </PhoneI18n>
        </ErrorBoundary>
      </React.StrictMode>,
    );
  },
);
