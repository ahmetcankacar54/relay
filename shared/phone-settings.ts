import type { PhoneSettings, RelaySettings } from "./types";

/** Every phone setting with its choice (crates/relay-core shared/phone_settings.rs). */
export interface PhoneChoices {
  enabled: boolean;
  port: number;
  accounts: string[];
  cliLimits: boolean;
}

/** The loopback port phone access listens on unless the owner chose another. */
export const DEFAULT_PHONE_PORT = 8318;

/**
 * What a registry from before phone access reads as: off, on port 8318, no Claude account open to
 * phones and no CLI limits shown on them.
 */
export const DEFAULT_PHONE_SETTINGS: PhoneChoices = {
  enabled: false,
  port: DEFAULT_PHONE_PORT,
  accounts: [],
  cliLimits: false,
};

/** The saved choices over the defaults: a missing key reads as the default. */
export function phoneSettings(
  settings: Pick<RelaySettings, "phone">,
): PhoneChoices {
  const saved: PhoneSettings = settings.phone ?? {};
  const d = DEFAULT_PHONE_SETTINGS;
  return {
    enabled: saved.enabled ?? d.enabled,
    port: saved.port ?? d.port,
    accounts: saved.accounts ?? [...d.accounts],
    cliLimits: saved.cliLimits ?? d.cliLimits,
  };
}
