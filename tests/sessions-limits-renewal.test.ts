import assert from "node:assert/strict";
import test from "node:test";
import { renewText } from "../src/sessions/lib/limits";
import { testT } from "./i18n";

const HOUR = 3_600_000;
const DAY = 24 * HOUR;
const en = testT("en");
const tr = testT("tr");

test("a renewal a weekday alone would place in this week says its date", () => {
  // Thursday 10 December 2026, 15:00 on this computer's clock.
  const now = new Date(2026, 11, 10, 15, 0).getTime();
  assert.equal(new Date(now).getDay(), 4);

  // Within a day: the clock.
  assert.match(
    renewText(now + 2 * HOUR, now, "en", en)!,
    /^Renews at \d{2}:\d{2}$/,
  );
  // Days away, another weekday: the weekday.
  assert.equal(
    renewText(new Date(2026, 11, 13, 9, 0).getTime(), now, "en", en),
    "Renews Sunday",
  );
  // Next Thursday 09:00 is not "Renews Thursday" (that reads as today): the date.
  const nextThursday = new Date(2026, 11, 17, 9, 0).getTime();
  assert.match(
    renewText(nextThursday, now, "en", en)!,
    /^Renews (December 17|17 December)$/,
  );
  assert.equal(
    renewText(nextThursday, now, "tr", tr),
    "17 Aralık günü yenilenir",
  );
  // Six days or more away, whatever the weekday: the date.
  const wednesday = new Date(2026, 11, 16, 16, 0).getTime();
  assert.ok(wednesday - now >= 6 * DAY);
  assert.match(
    renewText(wednesday, now, "en", en)!,
    /^Renews (December 16|16 December)$/,
  );
  // Five days away: still the weekday.
  assert.equal(
    renewText(new Date(2026, 11, 15, 9, 0).getTime(), now, "en", en),
    "Renews Tuesday",
  );
  // Passed: nothing.
  assert.equal(renewText(now - 1, now, "en", en), undefined);
});
