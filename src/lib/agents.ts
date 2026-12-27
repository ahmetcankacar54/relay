import type { TokenAgent } from "../../shared/token-usage-view";
import type { AccountProvider } from "../../shared/types";

/** The agents by the names of their products, the same in every language. */
export const AGENT_NAMES: Record<TokenAgent, string> = {
  claude: "Claude",
  codex: "Codex",
  antigravity: "Antigravity",
};

/** The agent whose tokens and limits an account has; none for a provider Relay counts none of. */
export const agentOf = (account: {
  provider?: AccountProvider;
}): TokenAgent | undefined => {
  const provider = account.provider ?? "claude";
  return provider === "gemini" ? undefined : provider;
};
