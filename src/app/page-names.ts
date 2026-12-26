import type { MessageId } from "@/data/i18n";
import type { NavPage } from "./routes";

/** Every page's name, as the sidebar and the command palette show it. */
export const PAGE_NAMES: Record<NavPage, MessageId> = {
  genel: "sidebar.overview",
  oturumlar: "sidebar.sessions",
  hesaplar: "common.accounts",
  gecis: "common.switching",
  planlama: "sidebar.planning",
  kullanim: "sidebar.limitHistory",
  tokenlar: "sidebar.tokensAndCost",
  rozetler: "sidebar.pins",
  proxy: "sidebar.proxyGateway",
  ayarlar: "common.settings",
};
