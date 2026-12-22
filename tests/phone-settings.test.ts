import test from "node:test";
import assert from "node:assert/strict";
import {
  DEFAULT_PHONE_SETTINGS,
  phoneSettings,
} from "../shared/phone-settings";
import {
  DEFAULT_SETTINGS,
  type RelaySettings,
  type SettingsPatch,
} from "../shared/types";

test("a settings patch carries the phone port and nothing that opens something to a phone", () => {
  const patch: SettingsPatch = { phone: { port: 9000 } };
  const on: SettingsPatch = {
    // @ts-expect-error Phone access is turned on only through phoneSetEnabled.
    phone: { enabled: true },
  };
  const account: SettingsPatch = {
    // @ts-expect-error An account opens to phones only through phoneSetAccount.
    phone: { accounts: ["7b0f1c8e-1111-4c3a-9a55-000000000001"] },
  };
  const limits: SettingsPatch = {
    // @ts-expect-error The CLIs' limits show on phones only through phoneSetCliLimits.
    phone: { cliLimits: true },
  };
  assert.ok(patch.phone && on.phone && account.phone && limits.phone);
});

/**
 * `default_phone_settings()` as crates/relay-core writes it
 * (`phone_settings_match_the_ts_defaults` in crates/relay-core/tests/shared_types.rs).
 */
const RUST_DEFAULT_PHONE_SETTINGS =
  '{"enabled":false,"port":8318,"accounts":[],"cliLimits":false}';

test("a registry from before phone access reads as off, with nothing open to phones", () => {
  assert.equal("phone" in DEFAULT_SETTINGS, false);
  assert.deepEqual(phoneSettings(DEFAULT_SETTINGS), DEFAULT_PHONE_SETTINGS);
  assert.equal(
    JSON.stringify(phoneSettings(DEFAULT_SETTINGS)),
    RUST_DEFAULT_PHONE_SETTINGS,
  );
});

test("a saved choice wins over its default, a missing key does not", () => {
  const settings: RelaySettings = {
    ...DEFAULT_SETTINGS,
    phone: { port: 9000, accounts: ["7b0f1c8e-1111-4c3a-9a55-000000000001"] },
  };
  assert.deepEqual(phoneSettings(settings), {
    enabled: false,
    port: 9000,
    accounts: ["7b0f1c8e-1111-4c3a-9a55-000000000001"],
    cliLimits: false,
  });
  // The defaults are not shared with an answer.
  phoneSettings(DEFAULT_SETTINGS).accounts.push("x");
  assert.deepEqual(DEFAULT_PHONE_SETTINGS.accounts, []);
});
