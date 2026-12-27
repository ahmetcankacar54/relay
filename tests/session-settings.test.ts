import test from "node:test";
import assert from "node:assert/strict";
import {
  DEFAULT_SESSION_SETTINGS,
  sessionSettings,
} from "../shared/session-settings";
import {
  DEFAULT_SETTINGS,
  type RelaySettings,
  type SettingsPatch,
} from "../shared/types";

test("a settings patch has no way to carry the CLI paths", () => {
  const patch: SettingsPatch = {
    sessions: { keepAwake: false, notify: { finished: true } },
  };
  const carried: SettingsPatch = {
    // @ts-expect-error The paths change only through sessionsSetCliPath and sessionsPickCli.
    sessions: { cliPaths: { codex: "/tmp/codex" } },
  };
  assert.ok(patch.sessions && carried.sessions);
});

/**
 * `default_session_settings()` as crates/relay-core writes it
 * (`session_settings_match_the_ts_defaults` in crates/relay-core/tests/shared_types.rs).
 */
const RUST_DEFAULT_SESSION_SETTINGS =
  '{"defaultAccess":"edit","notify":{"approval":true,"answer":true,"failure":true,"finished":false},"notificationTitles":true,"keepAwake":true,"delegation":true,"cliPaths":{}}';

test("a registry from before the Sessions settings reads as their defaults", () => {
  assert.equal("sessions" in DEFAULT_SETTINGS, false);
  // A new session starts as one did before the setting existed: it can edit.
  assert.equal(DEFAULT_SESSION_SETTINGS.defaultAccess, "edit");
  assert.deepEqual(sessionSettings(DEFAULT_SETTINGS), DEFAULT_SESSION_SETTINGS);
  assert.equal(
    JSON.stringify(sessionSettings(DEFAULT_SETTINGS)),
    RUST_DEFAULT_SESSION_SETTINGS,
  );
});

test("a saved choice wins over its default, a missing key or an empty path does not", () => {
  const settings: RelaySettings = {
    ...DEFAULT_SETTINGS,
    sessions: {
      defaultAccess: "ask",
      notify: { finished: true },
      cliPaths: { codex: "", antigravity: "/opt/agy/bin/agy" },
    },
  };
  assert.deepEqual(sessionSettings(settings), {
    defaultAccess: "ask",
    notify: { approval: true, answer: true, failure: true, finished: true },
    notificationTitles: true,
    keepAwake: true,
    delegation: true,
    cliPaths: { antigravity: "/opt/agy/bin/agy" },
  });
  // Titles left out of notifications only when the owner turned them off.
  assert.equal(
    sessionSettings({
      ...DEFAULT_SETTINGS,
      sessions: { notificationTitles: false },
    }).notificationTitles,
    false,
  );
});
