import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Locator, type Page } from "@playwright/test";

// One fixed moment: the sample data (src/preview.ts) is laid out around Date.now, and every page
// prints relative times ("updated 1 min ago", "resets in 2 h").
const NOW = new Date("2026-11-18T09:30:00Z");

const PAGES = [
  { name: "overview", hash: "#/genel", title: "Overview" },
  { name: "sessions", hash: "#/oturumlar", title: "Sessions" },
  { name: "accounts", hash: "#/hesaplar", title: "Accounts" },
  { name: "planning", hash: "#/planlama", title: "Planning" },
  { name: "usage", hash: "#/kullanim", title: "Limit history" },
  { name: "gateway", hash: "#/proxy", title: "Proxy & Gateway" },
  { name: "settings-general", hash: "#/ayarlar/genel", title: "Settings" },
] as const;

/** Loads a page of the preview with its 50 sample accounts. */
async function load(page: Page, hash: string) {
  await page.clock.setFixedTime(NOW);
  await page.goto(`/?demo=50${hash}`);
}

/** Opens a page settled for a screenshot or a scan. */
async function open(page: Page, hash: string, title: string) {
  await load(page, hash);
  // The sample settings have risky features on from before the consent existed, so once the first
  // snapshot is in, the shell asks about all of them in one dialog (src/components/RiskConsent.tsx).
  // Waiting for it is also waiting for the data. Accept, as a user keeping them would.
  const accept = page.locator('[data-slot="risk-accept"]');
  await expect(accept).toBeVisible({ timeout: 15_000 });
  await accept.click();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(
    page.getByRole("heading", { level: 1, name: title, exact: true }),
  ).toBeVisible();
  await page.waitForLoadState("networkidle");
  await page.evaluate(() => document.fonts.ready);
}

/** Serious and critical WCAG 2.1 A/AA violations, summarised for the failure message. */
async function seriousViolations(page: Page) {
  const { violations } = await new AxeBuilder({ page })
    .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa"])
    // Limits read long ago, or of an account out of the gateway's pool, are faded on purpose
    // (opacity-60 in src/components/LimitLine.tsx and AccountCard.tsx): not the figures to act on.
    .exclude('[data-slot="limit-line"].opacity-60')
    .exclude('[data-slot="row-limits"].opacity-60')
    .exclude('[data-slot="cost-line"].opacity-60')
    .analyze();
  return violations
    .filter((v) => v.impact === "serious" || v.impact === "critical")
    .map((v) => ({
      rule: v.id,
      impact: v.impact,
      help: v.help,
      count: v.nodes.length,
      targets: v.nodes.slice(0, 5).map((n) => n.target.join(" ")),
    }));
}

for (const { name, hash, title } of PAGES) {
  test.describe(name, () => {
    test("looks as before", async ({ page }) => {
      // The baselines are macOS renders: other systems draw text with other fonts.
      test.skip(
        process.platform !== "darwin",
        "screenshots are compared on macOS only",
      );
      await open(page, hash, title);
      await expect(page).toHaveScreenshot(`${name}.png`);
    });

    test("has no serious accessibility violations", async ({ page }) => {
      await open(page, hash, title);
      const serious = await seriousViolations(page);
      expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);
    });
  });
}

test("the risk consent dialog has no serious accessibility violations", async ({
  page,
}) => {
  await load(page, "#/genel");
  await expect(page.locator('[data-slot="risk-accept"]')).toBeVisible({
    timeout: 15_000,
  });
  const serious = await seriousViolations(page);
  expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);
});

test.describe("sessions narrow", () => {
  test.use({ viewport: { width: 390, height: 844 } });

  test("looks as before", async ({ page }) => {
    test.skip(
      process.platform !== "darwin",
      "screenshots are compared on macOS only",
    );
    await open(page, "#/oturumlar", "Sessions");
    await expect(page).toHaveScreenshot("sessions-390.png");
  });

  test("has no serious accessibility violations", async ({ page }) => {
    await open(page, "#/oturumlar", "Sessions");
    const serious = await seriousViolations(page);
    expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);
  });
});

/**
 * Whether every diff block in a scroller keeps its full height, whether the scroller scrolls, and
 * whether the last line of the last diff is inside the scroller's box once scrolled to the end.
 */
async function reachLines(scroller: Locator) {
  return scroller.evaluate(async (el) => {
    const blocks = [...el.querySelectorAll('[data-slot="approval-diff"]')];
    const clipped = blocks.map(
      (block) => block.scrollHeight - block.clientHeight,
    );
    const scrolls = el.scrollHeight > el.clientHeight;
    el.scrollTop = el.scrollHeight;
    await new Promise((resolve) => requestAnimationFrame(() => resolve(null)));
    const lines = blocks.at(-1)?.querySelectorAll("pre > span") ?? [];
    const last = lines[lines.length - 1]?.getBoundingClientRect();
    const box = el.getBoundingClientRect();
    const lastInside =
      last !== undefined &&
      last.top >= box.top - 1 &&
      last.bottom <= box.bottom + 1;
    return { blocks: blocks.length, clipped, scrolls, lastInside };
  });
}

/** Whether the answer buttons are on screen and not inside the scroller. */
async function buttonsInView(page: Page, actions: Locator, scroller: Locator) {
  await actions.scrollIntoViewIfNeeded();
  const box = await actions.boundingBox();
  const viewport = page.viewportSize();
  const inside = await scroller.evaluate(
    (el, target) => el.contains(target),
    await actions.elementHandle(),
  );
  return {
    inViewport:
      box !== null &&
      viewport !== null &&
      box.y >= 0 &&
      box.x >= 0 &&
      box.y + box.height <= viewport.height &&
      box.x + box.width <= viewport.width,
    inScroller: inside,
  };
}

for (const viewport of [
  { width: 1280, height: 800 },
  { width: 390, height: 844 },
]) {
  test(`sessions approval: every line of a waiting edit can be reached at ${viewport.width} px`, async ({
    page,
  }) => {
    await page.setViewportSize(viewport);
    await open(page, "#/oturumlar", "Sessions");
    if (viewport.width < 720) {
      await page.getByRole("button", { name: "Open sessions list" }).click();
    }
    await page.getByRole("link", { name: /Run database migration/ }).click();

    const card = page
      .locator('[data-slot="approval-card"][data-status="in-progress"]')
      .filter({ has: page.locator('[data-slot="approval-diff"]') })
      .first();
    await expect(card).toBeVisible();
    const scroller = card.locator('[data-slot="approval-scroller"]');
    const inCard = await reachLines(scroller);
    expect(inCard.blocks).toBeGreaterThan(0);
    expect(
      inCard.clipped.every((gap) => gap <= 1),
      JSON.stringify(inCard),
    ).toBe(true);
    expect(inCard.scrolls).toBe(true);
    expect(inCard.lastInside).toBe(true);
    expect(
      await buttonsInView(
        page,
        card.locator('[data-slot="approval-actions"]'),
        scroller,
      ),
    ).toEqual({ inViewport: true, inScroller: false });

    await card.locator('[data-slot="approval-open-larger"]').click();
    const dialog = page.locator('[data-slot="approval-dialog"]');
    await expect(dialog).toBeVisible();
    const dialogScroller = dialog.locator(
      '[data-slot="approval-dialog-scroller"]',
    );
    const inDialog = await reachLines(dialogScroller);
    expect(inDialog.blocks).toBeGreaterThan(0);
    expect(
      inDialog.clipped.every((gap) => gap <= 1),
      JSON.stringify(inDialog),
    ).toBe(true);
    expect(inDialog.scrolls).toBe(true);
    expect(inDialog.lastInside).toBe(true);
    expect(
      await buttonsInView(
        page,
        dialog.locator('[data-slot="approval-actions"]'),
        dialogScroller,
      ),
    ).toEqual({ inViewport: true, inScroller: false });
    await page.keyboard.press("Escape");
    await expect(dialog).toHaveCount(0);

    // Answered, the diff folds; opened again it keeps its full height.
    const id = await card.getAttribute("data-item-id");
    const answered = page.locator(
      `[data-slot="approval-card"][data-item-id="${id}"]`,
    );
    // The page clock is fixed, so let the click guard of the card run out.
    await page.clock.runFor(1000);
    await answered
      .locator('[data-slot="approval-option"][data-choice="allow-once"]')
      .click();
    await expect(answered).toHaveAttribute("data-status", "completed");
    await answered.locator('[data-slot="diff-toggle"]').first().click();
    const reopened = await reachLines(
      answered.locator('[data-slot="approval-scroller"]'),
    );
    expect(
      reopened.clipped.every((gap) => gap <= 1),
      JSON.stringify(reopened),
    ).toBe(true);
    expect(reopened.lastInside).toBe(true);
  });
}
