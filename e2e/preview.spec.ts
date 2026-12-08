import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Locator, type Page } from "@playwright/test";
import { demoSwatch } from "../src/sessions/client/demo-images";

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

/** Whether a box lies wholly inside another, to the pixel. */
function inside(
  box: { x: number; y: number; width: number; height: number } | null,
  frame: { x: number; y: number; width: number; height: number },
) {
  return (
    box !== null &&
    box.x >= frame.x - 1 &&
    box.y >= frame.y - 1 &&
    box.x + box.width <= frame.x + frame.width + 1 &&
    box.y + box.height <= frame.y + frame.height + 1
  );
}

/** Whether the page itself scrolls sideways. */
async function pageScrollsSideways(page: Page) {
  return page.evaluate(
    () =>
      document.documentElement.scrollWidth >
        document.documentElement.clientWidth ||
      document.body.scrollWidth > document.body.clientWidth,
  );
}

for (const viewport of [
  { width: 1280, height: 800 },
  { width: 390, height: 844 },
]) {
  test(`sessions images: five thumbnails, a sent message's images and the image dialog fit at ${viewport.width} px`, async ({
    page,
  }) => {
    await page.setViewportSize(viewport);
    await open(page, "#/oturumlar", "Sessions");
    const window = { x: 0, y: 0, ...viewport };
    if (viewport.width < 720) {
      await page.getByRole("button", { name: "Open sessions list" }).click();
    }
    await page
      .getByRole("link", { name: /Match the login page to the mock-ups/ })
      .click();

    // A sent message's images: under its text, at up to 120 px.
    const shown = page.locator(
      '[data-slot="message-image"][data-status="ready"]',
    );
    await expect(shown).toHaveCount(2);
    for (const tile of await shown.locator("img").all()) {
      const box = await tile.boundingBox();
      expect(box).not.toBeNull();
      expect(box!.width).toBeLessThanOrEqual(120.5);
      expect(box!.height).toBeLessThanOrEqual(120.5);
      expect(inside(box, window)).toBe(true);
    }

    // Each opens in a dialog: the picture fits inside the window and Close is in view.
    for (const name of ["login-desktop.png", "login-phone.png"]) {
      await page.getByRole("button", { name: `Open ${name}` }).click();
      const dialog = page.locator('[data-slot="image-dialog"]');
      await expect(dialog).toBeVisible();
      await expect(
        dialog.locator('[data-slot="image-dialog-name"]'),
      ).toHaveText(name);
      const picture = dialog.locator('[data-slot="image-dialog-picture"]');
      await expect(picture).toBeVisible();
      await expect
        .poll(() => picture.evaluate((img: HTMLImageElement) => img.complete))
        .toBe(true);
      expect(inside(await picture.boundingBox(), window)).toBe(true);
      expect(inside(await dialog.boundingBox(), window)).toBe(true);
      const close = dialog.getByRole("button", { name: "Close" });
      expect(inside(await close.boundingBox(), window)).toBe(true);
      expect(await pageScrollsSideways(page)).toBe(false);
      await page.keyboard.press("Escape");
      await expect(dialog).toHaveCount(0);
    }

    // Five thumbnails above the text: none cut off, Send still in view, no sideways scroll.
    await page.locator('[data-slot="composer-file-input"]').setInputFiles(
      Array.from({ length: 5 }, (_, i) => ({
        name: `swatch-${i + 1}.png`,
        mimeType: "image/png",
        buffer: Buffer.from(demoSwatch(i, 48)),
      })),
    );
    const thumbnails = page.locator(
      '[data-slot="composer-image"][data-status="ready"]',
    );
    await expect(thumbnails).toHaveCount(5);
    const composer = page.locator('[data-slot="composer"]');
    const composerBox = await composer.boundingBox();
    expect(composerBox).not.toBeNull();
    expect(inside(composerBox, window)).toBe(true);
    for (const thumbnail of await thumbnails.all()) {
      const box = await thumbnail.boundingBox();
      expect(box?.width).toBeCloseTo(56, 0);
      expect(box?.height).toBeCloseTo(56, 0);
      expect(inside(box, composerBox!)).toBe(true);
      const remove = thumbnail.locator('[data-slot="composer-image-remove"]');
      expect(inside(await remove.boundingBox(), window)).toBe(true);
    }
    const send = page.locator('[data-slot="composer-send"]');
    await expect(send).toBeEnabled();
    expect(inside(await send.boundingBox(), window)).toBe(true);
    expect(inside(await send.boundingBox(), composerBox!)).toBe(true);
    expect(await pageScrollsSideways(page)).toBe(false);
  });
}

/** Whether an element lies wholly inside a scroller's box, to the pixel. */
async function insideScroller(element: Locator, scroller: Locator) {
  const [box, frame] = await Promise.all([
    element.boundingBox(),
    scroller.boundingBox(),
  ]);
  return frame !== null && inside(box, frame);
}

for (const viewport of [
  { width: 1280, height: 800 },
  { width: 390, height: 844 },
]) {
  test(`sessions continue: a long list scrolls inside the dialog and the confirm for one open elsewhere fits at ${viewport.width} px`, async ({
    page,
  }) => {
    await page.setViewportSize(viewport);
    await open(page, "#/oturumlar", "Sessions");
    const window = { x: 0, y: 0, ...viewport };
    if (viewport.width < 720) {
      await page.getByRole("button", { name: "Open sessions list" }).click();
    }
    await page.getByRole("button", { name: "storefront actions" }).click();
    await page
      .getByRole("menuitem", { name: "Continue a session…", exact: true })
      .click();

    const dialog = page.locator('[data-slot="continue-dialog"]');
    await expect(dialog).toBeVisible();
    const rows = dialog.locator('[data-slot="continue-row"]');
    await expect(rows).toHaveCount(44);
    const dialogBox = await dialog.boundingBox();
    expect(inside(dialogBox, window)).toBe(true);
    if (viewport.width < 720) {
      // Full width below 720 px, less a small margin.
      expect(dialogBox!.width).toBeGreaterThan(viewport.width - 20);
    } else {
      expect(dialogBox!.width).toBeCloseTo(560, 0);
    }

    // The list scrolls inside the dialog to its last row; the search field, the failed line with
    // Try again, and Close stay in view.
    const scroller = dialog.locator('[data-slot="continue-scroller"]');
    const scrolls = await scroller.evaluate(
      (el) => el.scrollHeight > el.clientHeight,
    );
    expect(scrolls).toBe(true);
    const search = dialog.locator('[data-slot="continue-search"]');
    const failed = dialog.locator('[data-slot="continue-failed"]');
    await expect(failed).toHaveText(/Could not read Codex sessions/);
    const fixed = [
      search,
      failed,
      failed.getByRole("button", { name: "Try again" }),
      dialog.getByRole("button", { name: "Close" }),
    ];
    for (const element of fixed) {
      expect(inside(await element.boundingBox(), dialogBox!)).toBe(true);
    }

    const serious = await seriousViolations(page);
    expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);

    await search.press("PageDown");
    await expect(rows.last()).toHaveAttribute("data-active", "true");
    expect(await insideScroller(rows.last(), scroller)).toBe(true);
    for (const element of fixed) {
      expect(inside(await element.boundingBox(), window)).toBe(true);
    }

    // A very long title wraps within its row, at most two lines, never sideways.
    const titles = dialog.locator('[data-slot="continue-title"]');
    const overflow = await titles.evaluateAll((els) =>
      els.map((el) => ({
        sideways: el.scrollWidth - el.clientWidth,
        lines: Math.round(
          el.getBoundingClientRect().height /
            parseFloat(getComputedStyle(el).lineHeight),
        ),
      })),
    );
    expect(overflow.every((o) => o.sideways <= 1 && o.lines <= 2)).toBe(true);
    expect(await pageScrollsSideways(page)).toBe(false);

    // One that looks open elsewhere asks first; Esc goes back to the list.
    await search.fill("speed up the product grid (2)");
    await expect(rows).toHaveCount(1);
    await expect(
      rows.first().locator('[data-slot="continue-live"]'),
    ).toHaveText(/Open in another program/);
    await search.press("Enter");
    const confirm = dialog.locator('[data-slot="continue-confirm"]');
    await expect(confirm).toContainText(
      "This session looks open in another program.",
    );
    const accept = confirm.getByRole("button", { name: "Continue here" });
    const cancel = confirm.getByRole("button", { name: "Cancel" });
    for (const element of [dialog, accept, cancel]) {
      expect(inside(await element.boundingBox(), window)).toBe(true);
    }
    await expect(cancel).toBeFocused();
    await page.keyboard.press("Escape");
    await expect(confirm).toHaveCount(0);
    await expect(search).toBeVisible();

    // Confirmed, it becomes a thread here and opens with its messages and the notice.
    await search.press("Enter");
    await accept.click();
    await expect(dialog).toHaveCount(0);
    await expect(
      page.locator('[data-slot="thread-header"]').getByRole("heading"),
    ).toHaveText("Speed up the product grid (2)");
    await expect(page.locator('[data-slot="notice-row"]')).toHaveText(
      /Earlier steps of this session are in Claude Code/,
    );
    expect(await pageScrollsSideways(page)).toBe(false);
  });
}

/**
 * Drags a small PNG onto the element `selector` finds, as the browser does for a file from
 * Finder: `dragenter`, `dragover` and `drop` with a DataTransfer holding a File. Answers whether
 * the drop was cancelled (nothing opened in place of the page).
 */
async function dropFile(page: Page, selector: string, bytes: number[]) {
  return page.evaluate(
    ([target, data]) => {
      const transfer = new DataTransfer();
      transfer.items.add(
        new File([new Uint8Array(data)], "dropped.png", { type: "image/png" }),
      );
      const el = document.querySelector(target)!;
      let cancelled = false;
      for (const type of ["dragenter", "dragover", "drop"]) {
        const event = new DragEvent(type, {
          dataTransfer: transfer,
          bubbles: true,
          cancelable: true,
        });
        el.dispatchEvent(event);
        if (type === "drop") cancelled = event.defaultPrevented;
      }
      return cancelled;
    },
    [selector, bytes] as const,
  );
}

test("sessions images: a file dropped anywhere on a page that is not Sessions is cancelled", async ({
  page,
}) => {
  await open(page, "#/genel", "Overview");
  const before = page.url();
  expect(await dropFile(page, "body", [...demoSwatch(0, 16)])).toBe(true);
  expect(page.url()).toBe(before);
});

test("sessions images: a file dropped on the composer becomes a thumbnail; dropped on the thread list it adds nothing", async ({
  page,
}) => {
  await openImageSession(page);
  const before = page.url();
  const thumbnails = page.locator('[data-slot="composer-image"]');

  expect(
    await dropFile(page, '[data-slot="thread-list"] [data-slot="thread-row"]', [
      ...demoSwatch(1, 16),
    ]),
  ).toBe(true);
  await page.waitForTimeout(300);
  await expect(thumbnails).toHaveCount(0);
  expect(page.url()).toBe(before);
  await expect(
    page.locator('[data-slot="message-image"][data-status="ready"]'),
  ).toHaveCount(2);

  expect(
    await dropFile(page, '[data-slot="composer"] textarea', [
      ...demoSwatch(2, 16),
    ]),
  ).toBe(true);
  await expect(
    page.locator('[data-slot="composer-image"][data-status="ready"]'),
  ).toHaveCount(1);
  await expect(thumbnails.first()).toHaveAttribute("title", "dropped.png");
  expect(page.url()).toBe(before);
});

/** Opens the seeded Codex session (it takes images of up to 10 MB) at the default size. */
async function openImageSession(page: Page) {
  await open(page, "#/oturumlar", "Sessions");
  await page
    .getByRole("link", { name: /Match the login page to the mock-ups/ })
    .click();
  await expect(
    page.locator('[data-slot="message-image"][data-status="ready"]'),
  ).toHaveCount(2);
}

/** Whether the page answers a trivial script within `ms`. */
async function answers(page: Page, ms: number) {
  return Promise.race([
    page.evaluate(() => true),
    new Promise<false>((resolve) => setTimeout(() => resolve(false), ms)),
  ]);
}

test("sessions images: four images of about 8 MB each are sent, stay drawn and the page keeps answering", async ({
  page,
}) => {
  test.setTimeout(120_000);
  await openImageSession(page);

  // Made in the page: random pixels with random alpha make a PNG that does not compress, about 8 MB.
  const sizes = await page.evaluate(async () => {
    const side = 1_414;
    const files: File[] = [];
    for (let n = 0; n < 4; n++) {
      const canvas = document.createElement("canvas");
      canvas.width = side;
      canvas.height = side;
      const context = canvas.getContext("2d")!;
      const pixels = context.createImageData(side, side);
      for (let at = 0; at < pixels.data.length; at += 65_536) {
        crypto.getRandomValues(pixels.data.subarray(at, at + 65_536));
      }
      context.putImageData(pixels, 0, 0);
      const blob = await new Promise<Blob>((resolve) =>
        canvas.toBlob((made) => resolve(made!), "image/png"),
      );
      files.push(new File([blob], `noise-${n + 1}.png`, { type: "image/png" }));
    }
    const input = document.querySelector<HTMLInputElement>(
      '[data-slot="composer-file-input"]',
    )!;
    const transfer = new DataTransfer();
    for (const file of files) transfer.items.add(file);
    input.files = transfer.files;
    input.dispatchEvent(new Event("change", { bubbles: true }));
    return files.map((file) => file.size);
  });
  for (const size of sizes) {
    expect(size).toBeGreaterThan(7.5 * 1024 * 1024);
    expect(size).toBeLessThan(10 * 1024 * 1024);
  }
  await expect(
    page.locator('[data-slot="composer-image"][data-status="ready"]'),
  ).toHaveCount(4, { timeout: 30_000 });
  await page.locator('[data-slot="composer-send"]').click();

  const sent = page
    .locator('[data-slot="user-message"]')
    .filter({ hasText: "(image)" });
  await expect(
    sent.locator('[data-slot="message-image"][data-status="ready"]'),
  ).toHaveCount(4, { timeout: 10_000 });
  expect(await answers(page, 2_000)).toBe(true);

  // The same four pictures stay drawn: nothing is dropped and loaded again.
  const marked = await sent.evaluate((message) => {
    const imgs = [...message.querySelectorAll("img")];
    imgs.forEach((img, i) => img.setAttribute("data-mark", String(i)));
    return imgs.length;
  });
  expect(marked).toBe(4);
  await page.waitForTimeout(2_000);
  expect(await answers(page, 2_000)).toBe(true);
  expect(
    await sent.evaluate(
      (message) =>
        [...message.querySelectorAll("img")].map((img) =>
          img.getAttribute("data-mark"),
        ),
      undefined,
      { timeout: 5_000 },
    ),
  ).toEqual(["0", "1", "2", "3"]);
});

for (const viewport of [
  { width: 1280, height: 800 },
  { width: 390, height: 844 },
]) {
  test(`sessions limits: the row at the foot of the list, the popover with four entries and the composer line at 86 % fit at ${viewport.width} px`, async ({
    page,
  }) => {
    await page.setViewportSize(viewport);
    await open(page, "#/oturumlar", "Sessions");
    const window = { x: 0, y: 0, ...viewport };
    const narrow = viewport.width < 720;
    if (narrow) {
      await page.getByRole("button", { name: "Open sessions list" }).click();
    }

    // The row: "Limits" and a ring per entry in use, at the foot of the list, nothing cut off.
    const list = page.locator('[data-slot="thread-list"]');
    const row = list.locator('[data-slot="limits-row"]');
    await expect(row).toBeVisible();
    await expect(row).toContainText("Limits");
    const rings = row.locator('[data-slot="limits-ring"]');
    await expect(rings).toHaveCount(4);
    expect(
      await rings.evaluateAll((els) =>
        els.map((el) => el.getAttribute("title")),
      ),
    ).toEqual([
      "Claude · Personal: 5-hour period 86% used",
      "Claude · Work: Sign-in ended",
      "Codex · Plus: Weekly period 58% used",
      "Antigravity: Gemini Pro 72% used · Usage data is out of date",
    ]);
    const listBox = await list.boundingBox();
    expect(listBox).not.toBeNull();
    const rowBox = await row.boundingBox();
    expect(inside(rowBox, listBox!)).toBe(true);
    expect(inside(rowBox, window)).toBe(true);
    for (const ring of await rings.all()) {
      expect(inside(await ring.boundingBox(), rowBox!)).toBe(true);
    }
    // The list above it still scrolls: with more than fits, its last line can be reached and the
    // row stays where it is.
    const scrolled = await list.evaluate(async (nav) => {
      const scroller = nav.querySelector<HTMLElement>(".overflow-y-auto")!;
      const filler = document.createElement("div");
      filler.style.height = "2000px";
      const last = document.createElement("div");
      last.textContent = "last";
      last.style.height = "20px";
      scroller.append(filler, last);
      scroller.scrollTop = scroller.scrollHeight;
      await new Promise((resolve) =>
        requestAnimationFrame(() => resolve(null)),
      );
      const box = scroller.getBoundingClientRect();
      const end = last.getBoundingClientRect();
      const foot = nav
        .querySelector('[data-slot="limits-foot"]')!
        .getBoundingClientRect();
      const result = {
        scrolls: scroller.scrollHeight > scroller.clientHeight,
        lastInside: end.top >= box.top - 1 && end.bottom <= box.bottom + 1,
        footBelow: foot.top >= box.bottom - 1,
        footInList: foot.bottom <= nav.getBoundingClientRect().bottom + 1,
      };
      filler.remove();
      last.remove();
      return result;
    });
    expect(scrolled).toEqual({
      scrolls: true,
      lastInside: true,
      footBelow: true,
      footInList: true,
    });

    // A click opens every entry: a popover beside the list, a bottom sheet below 720 px.
    await row.click();
    const surface = page.locator('[data-slot="limits-surface"]');
    await expect(surface).toBeVisible();
    await expect(surface).toHaveAttribute(
      "data-mode",
      narrow ? "sheet" : "popover",
    );
    const blocks = surface.locator('[data-slot="limits-block"]');
    await expect(blocks).toHaveCount(4);
    const surfaceBox = await surface.boundingBox();
    expect(inside(surfaceBox, window)).toBe(true);
    const scroller = surface.locator('[data-slot="limits-scroller"]');
    await scroller.evaluate(async (el) => {
      el.scrollTop = el.scrollHeight;
      await new Promise((resolve) =>
        requestAnimationFrame(() => resolve(null)),
      );
    });
    expect(await insideScroller(blocks.last(), scroller)).toBe(true);
    await expect(blocks.last()).toContainText("Antigravity");
    await expect(blocks.last()).toContainText("Signed in to the CLI");
    await expect(blocks.last()).toContainText("Usage data is out of date");
    // Each block's lines stay in their box, a long one truncated rather than spilling sideways.
    expect(
      await scroller.evaluate((el) => el.scrollWidth - el.clientWidth),
    ).toBeLessThanOrEqual(1);
    const serious = await seriousViolations(page);
    expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);
    await page.keyboard.press("Escape");
    await expect(surface).toHaveCount(0);
    expect(await pageScrollsSideways(page)).toBe(false);

    // The thread on the account near its limit: one slim line above the chips, Send in view.
    if (narrow) {
      // The drawer stays open after the sheet closes.
      await expect(row).toBeVisible();
    }
    await page
      .getByRole("link", { name: /Add sessions client and store/ })
      .click();
    const line = page.locator('[data-slot="composer-limit-line"]');
    await expect(line).toBeVisible();
    await expect(line).toHaveAttribute("data-tone", "warn");
    await expect(line).toContainText(
      /^5-hour period: 86% used · Renews at \d{2}:\d{2}$/,
    );
    const composer = page.locator('[data-slot="composer"]');
    const composerBox = await composer.boundingBox();
    expect(inside(composerBox, window)).toBe(true);
    const lineBox = await line.boundingBox();
    expect(inside(lineBox, composerBox!)).toBe(true);
    const chips = page.locator('[data-slot="composer-chips"]');
    const chipsBox = await chips.boundingBox();
    expect(inside(chipsBox, composerBox!)).toBe(true);
    expect(lineBox!.y + lineBox!.height).toBeLessThanOrEqual(chipsBox!.y + 1);
    const send = page.locator('[data-slot="composer-send"]');
    expect(inside(await send.boundingBox(), window)).toBe(true);
    expect(inside(await send.boundingBox(), composerBox!)).toBe(true);
    expect(await pageScrollsSideways(page)).toBe(false);

    // The last message hit a limit: the line says so in place of the percentage; Send stays.
    const textarea = composer.locator("textarea");
    await textarea.fill("limit hit");
    await textarea.press("Enter");
    await expect(line).toHaveAttribute("data-tone", "hit");
    await expect(line).toContainText(
      /^The last message hit a limit · Renews at \d{2}:\d{2}$/,
    );
    expect(inside(await line.boundingBox(), composerBox!)).toBe(true);
    expect(inside(await send.boundingBox(), window)).toBe(true);

    // Twelve more accounts that no session runs on: the popover still lists the four in use, with
    // one line (and its button) pointing to Accounts for the rest, all reachable.
    await textarea.fill("limit stress");
    await textarea.press("Enter");
    await expect(
      page
        .locator('[data-slot="user-message"]')
        .filter({ hasText: "limit stress" }),
    ).toHaveCount(1);
    if (narrow) {
      await page.getByRole("button", { name: "Open sessions list" }).click();
    }
    await expect(rings).toHaveCount(4);
    await expect(rings.first()).toHaveAttribute("data-state", "full");
    await row.click();
    await expect(surface).toBeVisible();
    await expect(blocks).toHaveCount(4);
    await expect(blocks.first()).toHaveAttribute("data-hit", "");
    const others = surface.locator('[data-slot="limits-others"]');
    await expect(others).toContainText(
      "The limits of your other accounts are on the Accounts page.",
    );
    await scroller.evaluate(async (el) => {
      el.scrollTop = el.scrollHeight;
      await new Promise((resolve) =>
        requestAnimationFrame(() => resolve(null)),
      );
    });
    expect(await insideScroller(others, scroller)).toBe(true);
    expect(inside(await surface.boundingBox(), window)).toBe(true);
    const seriousWithHit = await seriousViolations(page);
    expect(seriousWithHit, JSON.stringify(seriousWithHit, null, 2)).toEqual([]);
    expect(await pageScrollsSideways(page)).toBe(false);
  });
}
