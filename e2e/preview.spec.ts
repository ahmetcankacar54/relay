import AxeBuilder from "@axe-core/playwright";
import {
  expect,
  test,
  type Locator,
  type Page,
  type TestInfo,
} from "@playwright/test";
import { demoSwatch } from "../src/sessions/client/demo-images";
import { longSessionItems } from "../src/sessions/client/demo-long";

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

/** Loads a page of the preview with its 50 sample accounts; `query` adds to the address. */
async function load(page: Page, hash: string, query = "") {
  await page.clock.setFixedTime(NOW);
  await page.goto(`/?demo=50${query}${hash}`);
}

/** Opens a page settled for a screenshot or a scan. */
async function open(page: Page, hash: string, title: string, query = "") {
  await load(page, hash, query);
  // The sample settings have risky features on from before the consent existed, so once the first
  // snapshot is in, the shell asks about all of them in one dialog (src/components/RiskConsent.tsx).
  // Waiting for it is also waiting for the data. Accept, as a user keeping them would.
  const accept = page.locator('[data-slot="risk-accept"]');
  await expect(accept).toBeVisible({ timeout: 15_000 });
  await accept.click();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  // Off the page: the pointer would rest on whatever the dialog covered, and a line opens its details then.
  await page.mouse.move(0, 0);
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
    // Limits read long ago, and an account out of the gateway's pool, are faded on purpose
    // (opacity-60 in src/components/LimitLine.tsx and AccountRow.tsx): not the figures to act on.
    .exclude('[data-slot="limit-line"].opacity-60')
    .exclude('[data-slot="row-figure"].opacity-60')
    .exclude('[data-slot="hero-figure"].opacity-60')
    .exclude('[data-slot="list-row"] > .opacity-60')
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

// --- The account lists ---------------------------------------------------------------------------

/** The lines of an account list, and the account in use on the Overview. */
const accountLines = (page: Page) => page.locator('[data-slot="list-row"]');
const accountDetails = (page: Page) =>
  page.locator('[data-slot="account-details"]');

/**
 * What of the account pages is drawn wrong: a line's cell that runs into the next or out of the line,
 * a name left no room to be read, a page wider than its window, words that spill out of the account in use.
 */
const misdrawn = (page: Page) =>
  page.evaluate(() => {
    const wrong: string[] = [];
    const main = document.querySelector("main")!;
    if (main.scrollWidth > main.clientWidth + 1)
      wrong.push("the page scrolls sideways");
    for (const line of document.querySelectorAll<HTMLElement>(
      '[data-slot="list-row"]',
    )) {
      const box = line.getBoundingClientRect();
      const cells = [...line.children]
        .flatMap((cell) =>
          getComputedStyle(cell).display === "contents"
            ? [...cell.children]
            : [cell],
        )
        .filter(
          (cell) =>
            getComputedStyle(cell).position !== "absolute" &&
            cell.getBoundingClientRect().width > 0,
        );
      let end = box.left;
      for (const cell of cells) {
        const { left, right } = cell.getBoundingClientRect();
        if (left < end - 1 || right > box.right + 1)
          wrong.push(`${line.textContent}: ${cell.textContent}`);
        end = right;
      }
      const name = line.querySelector("[data-list-nav]")!;
      if (name.scrollWidth > name.clientWidth && name.clientWidth < 60)
        wrong.push(`${name.textContent} has ${name.clientWidth} px`);
    }
    for (const part of document.querySelectorAll<HTMLElement>(
      '[data-slot="account-in-use"] *',
    )) {
      const style = getComputedStyle(part);
      if (
        style.position !== "absolute" &&
        style.display !== "inline" &&
        style.overflowX === "visible" &&
        part.scrollWidth > part.clientWidth + 1
      )
        wrong.push(`in use: ${part.textContent}`);
    }
    return wrong;
  });

// Two of the longest of the fifteen languages, beside the least room each page has for them.
for (const language of ["de", "fr"])
  test.describe(`account lists in ${language}`, () => {
    test.use({ locale: language });
    for (const width of [720, 1000, 1280, 1451])
      test(`account lists: in ${language} at ${width} px every line keeps its cells apart and inside and its name readable, on each page that shows accounts`, async ({
        page,
      }) => {
        await page.addInitScript(
          (to) => localStorage.setItem("relay-language", to),
          language,
        );
        await page.setViewportSize({ width, height: 900 });
        await load(page, "#/hesaplar", "&scenario=proxy-waiting");
        await page.locator('[data-slot="risk-accept"]').click();
        await page.mouse.move(0, 0);
        for (const [hash, slot] of [
          ["#/hesaplar", "accounts-list"],
          ["#/genel", "provider-board"],
          ["#/proxy", "pool-accounts"],
        ]) {
          await page.evaluate((to) => {
            location.hash = to;
          }, hash);
          await expect(page.locator(`[data-slot="${slot}"]`)).toBeVisible();
          await expect(accountLines(page).first()).toBeVisible();
          expect(await misdrawn(page), hash).toEqual([]);
        }
      });
  });

test("account lists: a rest of the pointer or the keyboard's focus opens an account's details, Escape and leaving close them, and axe finds nothing", async ({
  page,
}) => {
  await open(page, "#/hesaplar", "Accounts");
  const line = accountLines(page).nth(1);
  await line.hover();
  await expect(accountDetails(page)).toBeVisible();
  // The pointer can go into them, to read or to copy.
  await accountDetails(page).hover();
  await page.waitForTimeout(300);
  await expect(accountDetails(page)).toBeVisible();
  const serious = await seriousViolations(page);
  expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);
  // Its address is blurred until it is pressed, which neither closes them nor opens the account.
  const address = accountDetails(page).locator("[data-private]");
  await address.click({ position: { x: 12, y: 7 } });
  await expect(address).toHaveAttribute("data-private", "shown");
  expect(new URL(page.url()).hash).toBe("#/hesaplar");
  await page.mouse.move(4, 4);
  await expect(accountDetails(page)).toHaveCount(0);
  // A line's menu is not the line: the pointer resting in it opens nothing over it.
  await line.hover();
  await line.locator('button[aria-haspopup="menu"]').click();
  const menu = (await page.getByRole("menu").boundingBox())!;
  await page.mouse.move(4, 4);
  await page.mouse.move(menu.x + 40, menu.y + 40, { steps: 4 });
  await page.waitForTimeout(700);
  await expect(accountDetails(page)).toHaveCount(0);
  await page.keyboard.press("Escape");
  await expect(page.getByRole("menu")).toHaveCount(0);
  await page.mouse.move(4, 4);
  // The arrows walk the names, from an owner to its accounts; the focus opens the same details.
  const owner = page.locator('button[data-slot="list-group"]').first();
  await owner.focus();
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("ArrowDown");
  await expect(line.locator("[data-list-nav]")).toBeFocused();
  await expect(accountDetails(page)).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(accountDetails(page)).toHaveCount(0);
  await expect(line.locator("[data-list-nav]")).toBeFocused();
  // Left goes to the owner and closes its accounts, saying how many; Right opens them again.
  await page.keyboard.press("ArrowLeft");
  await expect(owner).toBeFocused();
  const before = await accountLines(page).count();
  await page.keyboard.press("ArrowLeft");
  await expect(owner).toHaveAttribute("aria-expanded", "false");
  expect(await accountLines(page).count()).toBeLessThan(before);
  await page.keyboard.press("ArrowRight");
  await expect(accountLines(page)).toHaveCount(before);
});

test("account lists: a switch nothing asks for shows under the pointer and to the keyboard, takes no room on the Overview before, and leaves the page", async ({
  page,
}) => {
  // The few accounts of the sample, one of them linked and full: nothing asks to switch to it.
  await page.clock.setFixedTime(NOW);
  await page.goto("/?scenario=limit-full#/genel");
  await page.locator('[data-slot="risk-accept"]').click();
  await page.mouse.move(4, 4);
  const waiting = page
    .locator('[data-slot="provider-board"] [data-slot="list-row"]')
    .filter({ has: page.locator("[data-waits]") })
    .first();
  const step = waiting.locator('[data-slot="row-step"]');
  const width = async () => (await step.boundingBox())!.width;
  expect(await width()).toBeLessThanOrEqual(1);
  await waiting.hover();
  await expect.poll(width).toBeGreaterThan(20);
  await page.mouse.move(4, 4);
  await waiting.locator("[data-list-nav]").focus();
  await page.keyboard.press("Tab");
  await expect(step.getByRole("button")).toBeFocused();
  await expect.poll(width).toBeGreaterThan(20);
  // It asks first, as every switch does, and the account's page stays closed.
  await page.keyboard.press("Enter");
  await expect(page.getByRole("dialog")).toBeVisible();
  expect(new URL(page.url()).hash).toBe("#/genel");
});

// --- What every page shares ----------------------------------------------------------------------

/** Every page with the app's header, and Settings' sections: all but Sessions, which fills its window. */
const FRAMED = [
  "genel",
  "hesaplar",
  "gecis",
  "planlama",
  "kullanim",
  "tokenlar",
  "rozetler",
  "proxy",
  "ayarlar/genel",
];

for (const width of [720, 1000, 1451, 1920])
  test(`every page: the title, the banners and the content start and end at the same place on every page at ${width} px`, async ({
    page,
  }) => {
    await page.setViewportSize({ width, height: 900 });
    await open(page, "#/genel", "Overview");
    const places: Record<string, string[]> = {};
    for (const hash of FRAMED) {
      await page.evaluate((to) => {
        location.hash = `#/${to}`;
      }, hash);
      await expect(page.locator('main [data-slot="page-body"]')).toBeVisible();
      places[hash] = await page.evaluate(() => {
        const main = document.querySelector("main")!;
        /** Where what is in `el` may start and end. */
        const inside = (el: Element) => {
          const { left, right } = el.getBoundingClientRect();
          const { paddingLeft, paddingRight } = getComputedStyle(el);
          return [
            left + parseFloat(paddingLeft),
            right - parseFloat(paddingRight),
          ]
            .map(Math.round)
            .join("–");
        };
        const banner = main.querySelector('[data-slot="banners"] > *');
        const { left, right } = (banner ?? main).getBoundingClientRect();
        const found = [
          inside(main.querySelector('[data-slot="toolbar"] > div')!),
          inside(main.querySelector('[data-slot="page-body"]')!),
          ...(banner ? [[left, right].map(Math.round).join("–")] : []),
        ];
        if (main.scrollWidth > main.clientWidth + 1) found.push("sideways");
        return [...new Set(found)];
      });
    }
    // On each page one start and one end for all three, and the same on every page.
    const [first] = Object.values(places);
    expect(first, JSON.stringify(places)).toHaveLength(1);
    for (const [hash, found] of Object.entries(places))
      expect(found, hash).toEqual(first);
  });

test("tokens and limits: every agent's accounts under its name, and the filter narrows both pages to one agent", async ({
  page,
}) => {
  await open(page, "#/tokenlar", "Tokens and cost");
  const groups = page.locator('[data-slot="trend-group"]');
  await expect(groups).toHaveCount(3);
  await expect(groups.nth(0)).toContainText("Claude");
  await expect(groups.nth(1)).toContainText("Codex");
  await expect(groups.nth(2)).toContainText("Antigravity");
  const serious = await seriousViolations(page);
  expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);

  // The agents stand over their accounts, and can be chosen too.
  await page.locator("#usage-account").click();
  await page.getByRole("option", { name: "Codex", exact: true }).click();
  await expect(groups).toHaveCount(1);
  await expect(page.locator('[data-slot="trend-series"]')).toContainText(
    "OpenAI · Codex",
  );
  await expect(page.locator('[data-slot="trend-series"]')).not.toContainText(
    "Personal · Max",
  );

  // The limits keep the choice: that agent's weeks alone, and nothing of Claude's five hours.
  await page.evaluate(() => {
    location.hash = "#/kullanim";
  });
  const weeks = page.locator('[data-slot="weekly-limits-row"]');
  await expect(weeks).toHaveCount(1);
  await expect(weeks).toContainText("OpenAI · Codex");
  await expect(page.locator('[data-slot="five-hour-statistics"]')).toHaveCount(
    0,
  );
  await page.locator("#usage-account").click();
  await page.getByRole("option", { name: "All accounts" }).click();
  await expect(weeks).toHaveCount(6);
  await expect(page.locator('[data-slot="five-hour-statistics"]')).toHaveCount(
    1,
  );
  // On a narrow window the meters keep their place and nothing runs off the page.
  await page.setViewportSize({ width: 720, height: 800 });
  await expect(weeks.first()).toBeVisible();
  expect(await pageScrollsSideways(page)).toBe(false);
});

test("every menu: 28 px rows of 13 px text, whatever page it is on, and it stays inside the window", async ({
  page,
}) => {
  await open(page, "#/hesaplar", "Accounts", "&scenario=macos");
  const menus: [string, string][] = [
    ["hesaplar", '[data-slot="accounts-view"]'],
    ["hesaplar", '[data-slot="list-row"] button[aria-haspopup="menu"]'],
    ["kullanim", "#usage-account"],
    ["gecis", "#history-transfer"],
    ["gecis", "#switch-strategy"],
    ["ayarlar/genel", "#language"],
    ["ayarlar/genel", "ol button[aria-haspopup=menu]"],
    ["ayarlar/oturumlar", "#sessions-default-access"],
    ["ayarlar/bildirimler", "#notification-ready"],
    ["ayarlar/bildirimler", "#remote-notify-kind"],
  ];
  for (const [hash, trigger] of menus) {
    await page.evaluate((to) => {
      location.hash = `#/${to}`;
    }, hash);
    await page.locator(trigger).first().click();
    const menu = page.locator('[role="menu"], [role="listbox"]').last();
    await expect(menu).toBeVisible();
    expect(
      inside(await settledBox(menu), { x: 0, y: 0, width: 1280, height: 800 }),
      `${hash} ${trigger}`,
    ).toBe(true);
    const rows = await menu
      .locator('[role^="menuitem"], [role="option"]')
      .evaluateAll((items) =>
        items.map((item) => ({
          words: item.textContent,
          height: Math.round(item.getBoundingClientRect().height),
          font: getComputedStyle(item).fontSize,
          // What an item says under its words (why it cannot be chosen) gives it a second line.
          lines: item.querySelector(".grid") ? 2 : 1,
        })),
      );
    expect(rows.length, `${hash} ${trigger}`).toBeGreaterThan(1);
    for (const row of rows) {
      expect(row.font, JSON.stringify(row)).toBe("13px");
      if (row.lines === 1) expect(row.height, JSON.stringify(row)).toBe(28);
    }
    await page.keyboard.press("Escape");
    await expect(menu).toHaveCount(0);
  }
});

test("the command palette opens on ⌘K on any page and does the same there: a page, a section of Settings, an account, a switch that asks first, a session", async ({
  page,
}) => {
  // The few accounts of the sample, one of them linked and not in use.
  await page.clock.setFixedTime(NOW);
  await page.goto("/#/hesaplar");
  await page.locator('[data-slot="risk-accept"]').click();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  const palette = page.locator('[data-slot="command-palette"]');
  const input = page.locator('[data-slot="command-palette-input"]');
  const items = palette.locator('[data-slot="command-palette-item"]');
  const ask = async (words: string) => {
    await page.keyboard.press("ControlOrMeta+k");
    await expect(input).toBeFocused();
    await input.fill(words);
  };
  const hash = () => new URL(page.url()).hash;

  // ⌘F is the accounts' search, as it is the sessions' on their page.
  await page.keyboard.press("ControlOrMeta+f");
  const search = page.getByRole("searchbox", { name: "Search accounts" });
  await expect(search).toBeFocused();
  await ask("");
  await expect(items.first()).toHaveText("New session");
  await expect(palette.getByRole("option", { name: "Planning" })).toBeVisible();
  await expectNothingCut(palette, "the palette on Accounts");
  const serious = await seriousViolations(page);
  expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);
  // Esc gives the focus back to where it was.
  await page.keyboard.press("Escape");
  await expect(palette).toHaveCount(0);
  await expect(search).toBeFocused();

  await ask("limit history");
  await page.keyboard.press("Enter");
  await expect(
    page.getByRole("heading", { level: 1, name: "Limit history" }),
  ).toBeVisible();
  await ask("phone");
  await expect(items.first()).toHaveText("Phone access · Settings");
  await page.keyboard.press("Enter");
  expect(hash()).toBe("#/ayarlar/telefon");
  // From a section to another: the name that had the focus does not open its section again.
  await page.getByRole("tab", { name: "Sessions" }).click();
  expect(hash()).toBe("#/ayarlar/oturumlar");
  await ask("other tools");
  await page.keyboard.press("Enter");
  await expect(palette).toHaveCount(0);
  // Nor when the palette is opened again and closed, which gives the focus back to the last control.
  await page.keyboard.press("ControlOrMeta+k");
  await expect(input).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(palette).toHaveCount(0);
  await page.waitForTimeout(300);
  expect(hash()).toBe("#/ayarlar/araclar");
  await expect(page.getByRole("tab", { selected: true })).toHaveText(
    "Other tools",
  );

  // An account opens its page; the switch to one asks first, with the focus in the question.
  await ask("personal · backup");
  const account = palette.locator('[data-command^="account:"]').first();
  await expect(account).toHaveText("Personal · Backup");
  await account.click();
  await expect(
    page.getByRole("heading", { level: 1, name: "Personal · Backup" }),
  ).toBeVisible();
  await ask("switch to personal · backup");
  await expect(items.first()).toHaveText("Switch to Personal · Backup");
  await page.keyboard.press("Enter");
  await expect(palette).toHaveCount(0);
  const question = page.getByRole("dialog");
  await expect(question).toContainText("Personal · Backup");
  expect(
    await question.evaluate((el) => el.contains(document.activeElement)),
  ).toBe(true);
  // ⌘K does nothing over a question.
  await page.keyboard.press("ControlOrMeta+k");
  await expect(palette).toHaveCount(0);
  await page.keyboard.press("Escape");
  await expect(question).toHaveCount(0);

  // A session opens on its page, and words are searched for in its list.
  await ask("clean build");
  await expect(items.first()).toHaveText("Clean build caches · relay");
  await page.keyboard.press("Enter");
  await expect(page.locator('[data-slot="thread-header"]')).toContainText(
    "Clean build caches",
  );
  expect(hash()).toBe("#/oturumlar");
  await page.keyboard.press("ControlOrMeta+1");
  await ask("release notes");
  await items.last().click();
  await expect(page.locator('[data-slot="thread-search"]')).toBeFocused();
  await expect(page.locator('[data-slot="thread-search"]')).toHaveValue(
    "release notes",
  );
  // There the page's own palette has the same pages, after its own commands.
  await ask("");
  await expect(palette.getByRole("option", { name: "Planning" })).toBeVisible();
  await page.keyboard.press("Escape");
  await page.keyboard.press("ControlOrMeta+4");
  await ask("new session");
  await page.keyboard.press("Enter");
  await expect(page.locator('[data-slot="composer"] textarea')).toBeFocused();
  await expect(page.locator('[data-slot="thread-header"]')).toHaveCount(0);
});

test("the command palette: where no account can be added, Add account says why and leads nowhere", async ({
  page,
}) => {
  // The sample's 50 accounts are the most there can be.
  await open(page, "#/genel", "Overview");
  await page.keyboard.press("ControlOrMeta+k");
  await page.locator('[data-slot="command-palette-input"]').fill("add acc");
  const add = page.locator('[data-slot="command-palette-item"]').first();
  await expect(add).toHaveText("Add account · You can add up to 50 accounts.");
  await expect(add).toHaveAttribute("aria-disabled", "true");
  await page.keyboard.press("Enter");
  await expect(add).toBeVisible();
  expect(new URL(page.url()).hash).toBe("#/genel");
});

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

    // Two approvals wait. The stream has a line for each and asks nothing; the card above the
    // composer asks the first one, and allows a change to a file only through Review.
    const stream = page.locator('[data-slot="timeline-scroller"]');
    const waiting = stream.locator(
      '[data-slot="approval-trace"][data-status="in-progress"]',
    );
    await expect(waiting).toHaveCount(2);
    await expect(stream.locator('[data-slot="approval-option"]')).toHaveCount(
      0,
    );
    const bar = page.locator('[data-slot="approval-bar"]');
    await expect(
      bar.locator('[data-slot="approval-option"]'),
      "Deny alone",
    ).toHaveText(["Deny"]);
    const id = await bar
      .locator('[data-slot="approval-bar-card"]')
      .getAttribute("data-item-id");
    const line = page.locator(
      `[data-slot="approval-trace"][data-item-id="${id}"]`,
    );
    await expect(line).toHaveAttribute("data-status", "in-progress");

    await bar.locator('[data-slot="approval-review"]').click();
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

    // Allowed in the dialog, its line says so and opens every line again.
    await bar.locator('[data-slot="approval-review"]').click();
    // The page clock is fixed, so let the dialog's click guard run out.
    await page.clock.runFor(1000);
    await dialog
      .locator('[data-slot="approval-option"][data-choice="allow-once"]')
      .click();
    await expect(dialog).toHaveCount(0);
    await expect(line).toHaveAttribute("data-status", "completed");
    await expect(line.locator('[data-slot="approval-result"]')).toHaveText(
      "Allowed once",
    );
    await line.locator('[data-slot="approval-show"]').click();
    await expect(dialog).toBeVisible();
    await expect(dialog.locator('[data-slot="approval-option"]')).toHaveCount(
      0,
    );
    const reopened = await reachLines(dialogScroller);
    expect(
      reopened.clipped.every((gap) => gap <= 1),
      JSON.stringify(reopened),
    ).toBe(true);
    expect(reopened.lastInside).toBe(true);
  });
}

test("sessions approvals: answered by keyboard, the focus goes to the next card, never onto a button, then to the composer; an Enter held down answers and sends nothing", async ({
  page,
}) => {
  await open(page, "#/oturumlar", "Sessions");
  await page.getByRole("link", { name: /Run database migration/ }).click();
  const composer = page.locator('[data-slot="composer"] textarea');
  await composer.fill("A draft that is not finished");
  const card = page.locator('[data-slot="approval-bar-card"]');
  const waiting = page.locator(
    '[data-slot="approval-trace"][data-status="in-progress"]',
  );
  await expect(card).toHaveAccessibleName("Change this file? Edit");

  // Review, then allow in the dialog.
  await card.getByRole("button", { name: "Review" }).press("Enter");
  const dialog = page.locator('[data-slot="approval-dialog"]');
  const allowInDialog = dialog.getByRole("button", { name: "Allow once" });
  await page.clock.runFor(1000);
  await expect(allowInDialog).toHaveAttribute("data-armed", "true");
  await allowInDialog.press("Enter");
  await expect(dialog).toHaveCount(0);
  await expect(card).toHaveAccessibleName("Run this command? bash");
  await expect(card).toBeFocused();
  await page.clock.runFor(1000);
  await page.keyboard.press("Enter");
  await expect(waiting).toHaveCount(1);

  // Tab reaches its first button.
  const allow = card.getByRole("button", { name: "Allow once" });
  await page.keyboard.press("Tab");
  await expect(allow).toBeFocused();
  await expect(allow).toHaveAttribute("data-armed", "true");
  // Held down: the first press answers, and what comes after it goes nowhere.
  await page.keyboard.down("Enter");
  await expect(card).toHaveCount(0);
  await expect(composer).toBeFocused();
  await page.keyboard.down("Enter");
  await page.keyboard.up("Enter");
  await expect(composer).toHaveValue("A draft that is not finished");
  await expect(page.locator('[data-slot="user-message"]')).toHaveCount(1);
});

for (const [width, lines] of [
  [1280, 1],
  [720, 2],
  [390, 2],
] as const) {
  test(`sessions approvals: a line of the stream says the file whole, on a second line where there is no room beside its state, at ${width} px`, async ({
    page,
  }) => {
    await page.setViewportSize({ width, height: 844 });
    await open(page, "#/oturumlar", "Sessions");
    await openThread(page, /Run database migration/);
    const line = page
      .locator('[data-slot="approval-trace"][data-status="in-progress"]')
      .first();
    await expect(line).toContainText("Needs approval");
    const file = line.locator('[data-slot="approval-subject"]');
    await expect(file).toHaveText("migrations/004.sql");
    expect(
      await file.evaluate((el) => el.scrollWidth <= el.clientWidth + 1),
      "the file is whole",
    ).toBe(true);
    const { height } = (await line.getByRole("button").boundingBox())!;
    expect(height > 38 ? 2 : 1, `${height} px high`).toBe(lines);
  });
}

test("sessions approvals: one answered by keyboard and the next with the mouse, from its line in the stream: the focus is left alone", async ({
  page,
}) => {
  await open(page, "#/oturumlar", "Sessions");
  await page.getByRole("link", { name: /Run database migration/ }).click();
  const card = page.locator('[data-slot="approval-bar-card"]');
  const dialog = page.locator('[data-slot="approval-dialog"]');
  await card.getByRole("button", { name: "Review" }).press("Enter");
  await page.clock.runFor(1000);
  await dialog.getByRole("button", { name: "Allow once" }).press("Enter");
  await expect(card).toHaveAccessibleName("Run this command? bash");
  await expect(card).toBeFocused();

  // The next is not answered on its card, which is what the keyboard's focus went to.
  await page
    .locator('[data-slot="approval-trace"][data-status="in-progress"]')
    .getByRole("button", { name: "Show" })
    .click();
  await page.clock.runFor(1000);
  await dialog.getByRole("button", { name: "Allow once" }).click();
  await expect(card).toHaveCount(0);
  await expect(dialog).toHaveCount(0);
  await expect(
    page.locator('[data-slot="composer"] textarea'),
  ).not.toBeFocused();
});

test("sessions approvals: a Deny that ends the turn leaves the focus in the composer; after the mouse the focus is left alone", async ({
  page,
}) => {
  await open(page, "#/oturumlar", "Sessions");
  const composer = page.locator('[data-slot="composer"] textarea');
  const bar = page.locator('[data-slot="approval-bar"]');
  await page.getByRole("link", { name: /Run database migration/ }).click();
  await page.clock.runFor(1000);
  await bar.getByRole("button", { name: "Deny" }).press("Enter");
  await expect(bar).toHaveCount(0);
  await expect(composer).toBeFocused();

  // A question, answered with the mouse: a phone would open its keyboard.
  await page.getByRole("link", { name: /Choose cache backend/ }).click();
  const question = page.locator('[data-slot="question-bar-card"]');
  await expect(question).toHaveAccessibleName(
    "Which cache backend should I use?",
  );
  await question.getByRole("button", { name: "SQLite" }).click();
  await expect(question).toHaveCount(0);
  await expect(composer).not.toBeFocused();
});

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

/**
 * The box of a popover, menu, dialog or drawer once it has been placed: it is measured frame by
 * frame until it is inside the window and has stopped moving (for five seconds at most). Right
 * after it appears, a floating surface (or a drawer sliding in) may still be at its first position,
 * and stay there for many frames where drawing is slow (a Mac of the CI has no graphics card). What
 * is returned is the last box, settled or not, so a surface that really ends up outside the window
 * still fails.
 */
async function settledBox(target: Locator) {
  const page = target.page();
  const frame = () =>
    page.evaluate(
      () =>
        new Promise((resolve) => requestAnimationFrame(() => resolve(null))),
    );
  const viewport = page.viewportSize();
  const window = { x: 0, y: 0, width: 0, height: 0, ...viewport };
  const until = Date.now() + 5_000;
  let previous = await target.boundingBox();
  while (Date.now() < until) {
    await frame();
    const box = await target.boundingBox();
    const still =
      box !== null &&
      previous !== null &&
      Math.abs(box.x - previous.x) < 0.5 &&
      Math.abs(box.y - previous.y) < 0.5 &&
      Math.abs(box.width - previous.width) < 0.5 &&
      Math.abs(box.height - previous.height) < 0.5;
    previous = box;
    if (still && inside(box, window)) break;
  }
  return previous;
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
    for (const tile of await shown
      .locator('[data-slot="message-image-picture"]')
      .all()) {
      const box = await tile.boundingBox();
      expect(box).not.toBeNull();
      expect(box!.width).toBeLessThanOrEqual(120.5);
      expect(box!.height).toBeLessThanOrEqual(120.5);
      expect(inside(box, window)).toBe(true);
    }

    // Each opens in a dialog: the picture fits inside the window and Close is in view.
    for (const name of ["login-desktop.png", "login-phone.png"]) {
      const opener = page.getByRole("button", { name: `Open ${name}` });
      await opener.click();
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
      expect(inside(await settledBox(dialog), window)).toBe(true);
      expect(inside(await picture.boundingBox(), window)).toBe(true);
      const close = dialog.getByRole("button", { name: "Close" });
      expect(inside(await close.boundingBox(), window)).toBe(true);
      expect(await pageScrollsSideways(page)).toBe(false);
      await page.keyboard.press("Escape");
      await expect(dialog).toHaveCount(0);
      // Focus is back on the picture that opened it.
      await expect(opener).toBeFocused();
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
    // 54 Claude conversations, of which the engine lists the 50 most recent, and 26 of Antigravity.
    await expect(rows).toHaveCount(76);
    const dialogBox = await settledBox(dialog);
    expect(inside(dialogBox, window)).toBe(true);
    if (viewport.width < 720) {
      // Full width below 720 px, less a small margin.
      expect(dialogBox!.width).toBeGreaterThan(viewport.width - 20);
    } else {
      expect(dialogBox!.width).toBeCloseTo(560, 0);
    }

    // The list scrolls inside the dialog to its last row; the search field, the line that says
    // only the most recent show, the failed line with Try again, and Close stay in view.
    const scroller = dialog.locator('[data-slot="continue-scroller"]');
    const scrolls = await scroller.evaluate(
      (el) => el.scrollHeight > el.clientHeight,
    );
    expect(scrolls).toBe(true);
    const search = dialog.locator('[data-slot="continue-search"]');
    const capped = dialog.locator('[data-slot="continue-capped"]');
    await expect(capped).toHaveText(
      "Showing the 50 most recent of each agent.",
    );
    const failed = dialog.locator('[data-slot="continue-failed"]');
    await expect(failed).toHaveText(/Could not read Codex sessions/);
    const fixed = [
      search,
      capped,
      failed,
      failed.getByRole("button", { name: "Try again" }),
      dialog.getByRole("button", { name: "Close" }),
    ];
    for (const element of fixed) {
      expect(inside(await element.boundingBox(), dialogBox!)).toBe(true);
    }
    await expectNothingCut(dialog, "import dialog");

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
      // The engine's notice of an import, in the page's words with the page's name of the agent.
      "Earlier steps of this session are in Claude. Up to here, only its messages are shown.",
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

  // A message of images only: its images, and no bubble with the word sent in place of a text.
  const sent = page
    .locator('[data-slot="user-message"]')
    .filter({ has: page.locator('[data-slot="message-images"]') })
    .last();
  await expect(
    sent.locator('[data-slot="message-image"][data-status="ready"]'),
  ).toHaveCount(4, { timeout: 10_000 });
  await expect(sent.locator('[data-slot="user-message-text"]')).toHaveCount(0);
  await expect(sent).not.toContainText("(image)");
  expect(await answers(page, 2_000)).toBe(true);

  // The same four pictures stay drawn: nothing is dropped and loaded again.
  const marked = await sent.evaluate((message) => {
    const imgs = [
      ...message.querySelectorAll('[data-slot="message-image-picture"]'),
    ];
    imgs.forEach((img, i) => img.setAttribute("data-mark", String(i)));
    return imgs.length;
  });
  expect(marked).toBe(4);
  await page.waitForTimeout(2_000);
  expect(await answers(page, 2_000)).toBe(true);
  expect(
    await sent.evaluate(
      (message) =>
        [
          ...message.querySelectorAll('[data-slot="message-image-picture"]'),
        ].map((img) => img.getAttribute("data-mark")),
      undefined,
      { timeout: 5_000 },
    ),
  ).toEqual(["0", "1", "2", "3"]);
});

for (const viewport of [
  { width: 1280, height: 800 },
  { width: 390, height: 844 },
]) {
  test(`sessions limits: the account chip says how full the session's account is, in view where the chips scroll too, its menu shows the limits, and the composer line only a limit that was hit, at ${viewport.width} px`, async ({
    page,
  }) => {
    await page.setViewportSize(viewport);
    await open(page, "#/oturumlar", "Sessions");
    const window = { x: 0, y: 0, ...viewport };
    const narrow = viewport.width < 720;
    const composer = page.locator('[data-slot="composer"]');
    const chip = composer.locator('[data-slot="account-chip"]');
    const surface = page.locator('[data-picker="account-limits"]');
    const block = surface.locator('[data-slot="limits-block"]');

    // The session on the account near its limit: the chip warns, in the row's view, and no line
    // takes room for it.
    await openThread(page, /Add sessions client and store/);
    const line = page.locator('[data-slot="composer-limit-line"]');
    await expect(line).toHaveCount(0);
    const composerBox = await composer.boundingBox();
    expect(inside(composerBox, window)).toBe(true);
    const chips = page.locator('[data-slot="composer-chips"]');
    const chipsBox = await chips.boundingBox();
    expect(inside(chipsBox, composerBox!)).toBe(true);
    // Beside the chips, which scroll where the composer is not wide: it never goes out of view.
    const chipBox = await chip.boundingBox();
    expect(inside(chipBox, composerBox!)).toBe(true);
    expect(chipBox!.x).toBeGreaterThanOrEqual(
      chipsBox!.x + chipsBox!.width - 4,
    );
    await expect(chip).toHaveText(/^Personal\s86%$/);
    await expect(
      chip.locator('[data-slot="account-chip-name"]'),
      "the name gives way to the figure",
    ).toBeVisible({ visible: !narrow });
    await expect(chip.locator('[data-slot="account-chip-used"]')).toHaveClass(
      /text-warn-foreground/,
    );
    const send = page.locator('[data-slot="composer-send"]');
    expect(inside(await send.boundingBox(), window)).toBe(true);
    expect(inside(await send.boundingBox(), composerBox!)).toBe(true);

    // The chip, and the menu it opens: a popover above it, a bottom sheet below 720 px.
    await expect(chip).toHaveAccessibleName("Account: Personal 86%");
    await expect(chip).toHaveAttribute(
      "title",
      /^Claude · Personal: 5-hour period 86% used · Renews at \d{2}:\d{2}$/,
    );
    await chip.click();
    await expect(surface).toHaveAttribute(
      "data-picker-mode",
      narrow ? "sheet" : "popover",
    );
    await expect(block).toHaveCount(1);
    await expect(block).toContainText("86%");
    await expect(surface).toContainText(
      "A session keeps the account it starts with.",
    );
    expect(inside(await settledBox(surface), window)).toBe(true);
    await expectNothingCut(surface, "account limits");
    const serious = await seriousViolations(page);
    expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);
    await page.keyboard.press("Escape");
    await expect(surface).toHaveCount(0);
    await expect(chip).toBeFocused();
    expect(await pageScrollsSideways(page)).toBe(false);

    // The last message hit a limit: the line, the chip and the menu say so; Send stays.
    await sendMessage(page, "limit hit");
    await expect(line).toHaveAttribute("data-tone", "hit");
    await expect(line).toContainText(
      /^The last message hit a limit · Renews at \d{2}:\d{2}$/,
    );
    const lineBox = await line.boundingBox();
    expect(inside(lineBox, (await composer.boundingBox())!)).toBe(true);
    expect(lineBox!.y + lineBox!.height).toBeLessThanOrEqual(
      (await chips.boundingBox())!.y + 1,
    );
    expect(inside(await send.boundingBox(), window)).toBe(true);
    await expect(chip).toHaveAccessibleName("Account: Personal Full");
    await chip.click();
    await expect(block).toHaveAttribute("data-hit", "");
    const seriousWithHit = await seriousViolations(page);
    expect(seriousWithHit, JSON.stringify(seriousWithHit, null, 2)).toEqual([]);
    await page.keyboard.press("Escape");
    await expect(surface).toHaveCount(0);

    // An agent with its CLI's own sign-in: that account, and an old reading says it is old.
    await openThread(page, /Choose cache backend/);
    await expect(chip).toHaveAccessibleName("Account: Plus 58%");
    await openThread(page, /Scan workspace diagnostics/);
    // Which of its pools the session draws from is not known: a ring, and no figure.
    await expect(chip).toHaveAccessibleName("Account: Antigravity");
    await expect(chip).toHaveAttribute(
      "title",
      "Antigravity: Gemini Pro 72% used · Usage data is out of date",
    );
    await chip.click();
    await expect(block).toContainText("Signed in to the CLI");
    await expect(block).toContainText("Usage data is out of date");
    await expect(block).toContainText(
      "Which of these a session uses is not known.",
    );
    expect(inside(await settledBox(surface), window)).toBe(true);
    await expectNothingCut(surface, "the CLI's limits");
    expect(await pageScrollsSideways(page)).toBe(false);
  });

  test(`sessions limits: an entry the engine says is gone loses its figures in the open menu and the chip at once, and the composer says its account was removed, at ${viewport.width} px`, async ({
    page,
  }) => {
    await page.setViewportSize(viewport);
    await open(page, "#/oturumlar", "Sessions");
    const window = { x: 0, y: 0, ...viewport };
    await openThread(page, /Add sessions client and store/);
    const line = page.locator('[data-slot="composer-limit-line"]');
    await expect(line).toHaveCount(0);

    // The removal comes a little later, while the menu is open.
    await sendMessage(page, "pause 1500\nlimit gone");
    const chip = page.locator('[data-slot="account-chip"]');
    await chip.click();
    const surface = page.locator('[data-picker="account-limits"]');
    const block = surface.locator('[data-slot="limits-block"]');
    await expect(block).toContainText("86%");

    // Gone: in the menu, still open, the account has no figures (as any whose entry the engine has
    // not sent); the chip says the same.
    await expect(block).toContainText(
      "Not known yet. It fills in after the first message.",
      { timeout: 10_000 },
    );
    await expect(block).not.toContainText("86%");
    await expect(chip).toHaveAttribute(
      "title",
      "Claude · Personal: Not known yet",
    );
    expect(inside(await settledBox(surface), window)).toBe(true);
    await expectNothingCut(surface, "account limits after a removal");
    await page.keyboard.press("Escape");
    await expect(surface).toHaveCount(0);
    await expect(chip).toHaveAccessibleName("Account: Personal");

    // The entry went with its account, which `accounts.get` no longer names: the thread's composer
    // says the account was removed from Relay instead of figures it can no longer have.
    await expect(line).toHaveAttribute("data-tone", "removed");
    await expect(line).toHaveText("This account was removed from Relay.");
    expect(inside(await line.boundingBox(), window)).toBe(true);
    const send = page.locator('[data-slot="composer-send"]');
    expect(inside(await send.boundingBox(), window)).toBe(true);
    const serious = await seriousViolations(page);
    expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);
    expect(await pageScrollsSideways(page)).toBe(false);
  });

  test(`sessions: the commands a turn left running show in the thread header with Stop, and go when they end, at ${viewport.width} px`, async ({
    page,
  }) => {
    await page.setViewportSize(viewport);
    await open(page, "#/oturumlar", "Sessions");
    const window = { x: 0, y: 0, ...viewport };
    await openThread(page, /Review checkout layout/);
    const header = page.locator('[data-slot="thread-header"]');
    const commands = header.locator('[data-slot="background-commands"]');
    await expect(commands).toBeVisible();
    await expect(commands).toHaveAttribute("title", "2 commands still running");
    const stop = commands.getByRole("button", {
      name: "Stop the commands still running",
    });
    expect(inside(await commands.boundingBox(), window)).toBe(true);
    expect(inside(await stop.boundingBox(), window)).toBe(true);
    // The title keeps a place beside it.
    const title = header.getByRole("heading", {
      name: "Review checkout layout",
    });
    expect((await title.boundingBox())?.width ?? 0).toBeGreaterThan(24);
    const serious = await seriousViolations(page);
    expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);
    expect(await pageScrollsSideways(page)).toBe(false);

    await stop.click();
    await expect(commands).toHaveCount(0);
  });

  test(`sessions: a usage limit offers to continue when it renews, then says when with Cancel, at ${viewport.width} px`, async ({
    page,
  }) => {
    await page.setViewportSize(viewport);
    await open(page, "#/oturumlar", "Sessions");
    const window = { x: 0, y: 0, ...viewport };
    await openThread(page, /Generate product copy/);
    const banner = page.locator('[data-slot="failure-banner"]');
    await expect(banner).toContainText(/Usage limit reached\. · Renews at/);
    const offer = banner.getByRole("button", {
      name: "Continue when it renews",
    });
    await expect(offer).toBeVisible();
    expect(inside(await offer.boundingBox(), window)).toBe(true);
    await offer.click();

    const scheduled = banner.locator('[data-slot="continue-at"]');
    await expect(scheduled).toContainText(/^Continues at \d{2}:\d{2}/);
    const cancel = scheduled.getByRole("button", { name: "Cancel" });
    expect(inside(await cancel.boundingBox(), window)).toBe(true);
    await expectNothingCut(banner, "a scheduled continuation");
    const serious = await seriousViolations(page);
    expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);
    expect(await pageScrollsSideways(page)).toBe(false);

    await cancel.click();
    await expect(scheduled).toHaveCount(0);
    await expect(offer).toBeVisible();
  });
}

test("sessions list: the arrows walk projects and sessions, Right and Left open and close, and the focus follows a session that starts to wait", async ({
  page,
}) => {
  await open(page, "#/oturumlar", "Sessions");
  const focused = page.locator(":focus");
  const toggle = page.locator('[data-slot="project-toggle"]').first();
  await page.locator('[data-slot="thread-search"]').focus();
  await page.keyboard.press("ArrowDown");
  await expect(focused).toHaveText(/Choose cache backend/);
  for (let i = 0; i < 3; i++) await page.keyboard.press("ArrowDown");
  await expect(toggle).toBeFocused();
  await page.keyboard.press("ArrowRight");
  await expect(focused).toHaveText(/Scan workspace diagnostics/);
  await page.keyboard.press("ArrowLeft");
  await expect(toggle).toBeFocused();
  await page.keyboard.press("ArrowLeft");
  await expect(toggle).toHaveAttribute("aria-expanded", "false");
  await page.keyboard.press("ArrowDown");
  await expect(focused).toHaveText(/storefront/);
  await page.keyboard.press("ArrowUp");
  await page.keyboard.press("ArrowRight");
  await expect(toggle).toHaveAttribute("aria-expanded", "true");
  await page.keyboard.press("End");
  await expect(focused).toHaveText(/Match the login page/);

  // ⌘[ and ⌘] walk what is listed: from the last session to the first.
  await page.keyboard.press("Enter");
  const title = page.locator('[data-slot="thread-header"] h2');
  await expect(title).toHaveText(/Match the login page/);
  await page.keyboard.press("Control+]");
  await expect(title).toHaveText("Choose cache backend");

  // The pinned session's row has the focus when its agent asks: it moves up, the focus with it.
  const pinned = page.getByRole("link", { name: /Add sessions client/ });
  await pinned.click();
  const textarea = page.locator('[data-slot="composer"] textarea');
  await textarea.fill("ask Bash");
  await textarea.press("Enter");
  // Once the message is sent the composer leaves the focus alone.
  await expect(page.locator('[data-slot="composer-stop"]')).toBeVisible();
  await pinned.focus();
  await expect(pinned).toBeFocused();
  await page.clock.runFor(3000);
  const waiting = page.locator('[data-slot="waiting-section"]');
  await expect(
    waiting.getByRole("link", { name: /Add sessions client/ }),
  ).toBeFocused();
});

test("sessions list: the filter narrows it to an agent and a state, says so above it, hides no session that waits, and is cleared there", async ({
  page,
}) => {
  await open(page, "#/oturumlar", "Sessions");
  const list = page.locator('[data-slot="thread-list"]');
  const button = list.getByRole("button", { name: "Filter sessions" });
  // Closed, a project still shows what the filter finds in it.
  await page.locator('[data-slot="project-toggle"]').last().click();
  await button.click();
  const menu = page.locator('[data-slot="list-filter-menu"]');
  await menu.getByRole("menuitemradio", { name: "Codex" }).click();
  await menu.getByRole("menuitemradio", { name: "Unread" }).click();
  const serious = await seriousViolations(page);
  expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);
  await page.keyboard.press("Escape");
  await expect(menu).toHaveCount(0);
  await expect(button).toBeFocused();
  const line = list.locator('[data-slot="list-filter-line"]');
  await expect(line).toHaveText("Codex · Unread");
  const rows = list.locator('[data-slot="thread-row-title"]');
  await expect(rows).toHaveText([
    "Choose cache backend",
    "Run database migration",
    "Review checkout layout",
  ]);

  // Nothing matches: it says so, and one press brings the list back.
  await button.click();
  await menu.getByRole("menuitemradio", { name: "Antigravity" }).click();
  await page.keyboard.press("Escape");
  await expect(rows).toHaveCount(2);
  const nothing = list.locator('[data-slot="search-nothing"]');
  await expect(nothing).toContainText("No session matches the filter.");
  await nothing.getByRole("button", { name: "Clear the filter" }).click();
  await expect(line).toHaveCount(0);
  await expect(page.locator('[data-slot="project-toggle"]')).toHaveCount(2);
});

test("sessions list: ⌘] opens what a search lists, an archived session among it", async ({
  page,
}) => {
  await open(page, "#/oturumlar", "Sessions");
  await searchStress(page, false);
  const list = page.locator('[data-slot="thread-list"]');
  await list.locator('[data-slot="thread-search"]').fill("needle search 60");
  // The engine is asked 250 ms after the last key; the page clock is fixed.
  await page.clock.runFor(300);
  await expect(list.locator('[data-slot="thread-row"]')).toHaveText([
    /Needle search 60.*Archived/,
  ]);
  await page.keyboard.press("Control+]");
  await expect(page.locator('[data-slot="thread-header"] h2')).toHaveText(
    "Needle search 60",
  );
});

/**
 * Sends `search stress` in the pinned sample thread: sixty sessions holding "needle" (one pinned,
 * unread and waiting for approval, one with a title of 300 characters, one archived), each with a
 * message holding it.
 */
async function searchStress(page: Page, narrow: boolean) {
  if (narrow) {
    await page.getByRole("button", { name: "Open sessions list" }).click();
  }
  await page
    .getByRole("link", { name: /Add sessions client and store/ })
    .click();
  const textarea = page.locator('[data-slot="composer"] textarea');
  await textarea.fill("search stress");
  await textarea.press("Enter");
  if (narrow) {
    await page.getByRole("button", { name: "Open sessions list" }).click();
  }
  await expect(moreSessions(page, "relay")).toHaveText(/^\d\d more sessions/);
}

/** The line under a project's first five sessions: how many more there are, or "Show less". */
const moreSessions = (page: Page, project: string) =>
  page
    .locator('[data-slot="project-group"]')
    .filter({ has: page.getByRole("heading", { name: project }) })
    .locator('[data-slot="project-more"]');

for (const viewport of [
  { width: 1280, height: 800 },
  { width: 390, height: 844 },
]) {
  test(`sessions search: a long list of results scrolls to its last one, the field stays in view, and a result opens its thread at the message at ${viewport.width} px`, async ({
    page,
  }) => {
    await page.setViewportSize(viewport);
    await open(page, "#/oturumlar", "Sessions");
    const window = { x: 0, y: 0, ...viewport };
    const narrow = viewport.width < 720;
    await searchStress(page, narrow);

    const list = page.locator('[data-slot="thread-list"]');
    const field = list.locator('[data-slot="thread-search"]');
    await field.fill("needle");
    // The engine is asked 250 ms after the last key; the page clock is fixed.
    await page.clock.runFor(300);
    const rows = list.locator('[data-slot="search-message-row"]');
    await expect(rows).toHaveCount(50);
    await expect(list.locator('[data-slot="search-messages"]')).toContainText(
      "In messages",
    );

    // The list scrolls to its last result; the field and the list's foot stay where they are.
    const scroller = list.locator(".overflow-y-auto").first();
    await scroller.evaluate(async (el) => {
      el.scrollTop = el.scrollHeight;
      await new Promise((resolve) =>
        requestAnimationFrame(() => resolve(null)),
      );
    });
    expect(await insideScroller(rows.last(), scroller)).toBe(true);
    expect(inside(await field.boundingBox(), window)).toBe(true);
    expect(await field.isVisible()).toBe(true);
    const foot = list.locator('[data-slot="session-settings"]');
    expect(inside(await foot.boundingBox(), window)).toBe(true);
    // Nothing spills sideways: not a snippet of 160 characters without a space, not a long title.
    expect(
      await scroller.evaluate((el) => el.scrollWidth - el.clientWidth),
    ).toBeLessThanOrEqual(1);
    const noSpace = rows.filter({ hasText: "xxxxxxxx" });
    await noSpace.scrollIntoViewIfNeeded();
    const listBox = await list.boundingBox();
    expect(inside(await noSpace.boundingBox(), listBox!)).toBe(true);
    await expect(noSpace.locator('[data-slot="search-match"]')).toHaveText(
      "needle",
    );
    expect(
      inside(
        await noSpace.locator('[data-slot="search-match"]').boundingBox(),
        (await noSpace.boundingBox())!,
      ),
    ).toBe(true);
    // Markup in a snippet is text.
    await expect(rows.filter({ hasText: "<b>needle</b>" })).toHaveCount(1);
    await expectNothingCut(list, "search results");
    const serious = await seriousViolations(page);
    expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);

    // Esc on a result row (Down from the field) leaves the search: the field is cleared, the
    // results go, and focus is on a control again.
    await field.focus();
    await page.keyboard.press("ArrowDown");
    await page.keyboard.press("ArrowDown");
    await expect(
      list.locator(
        '[data-slot="thread-row"]:focus, [data-slot="search-message-row"]:focus',
      ),
    ).toHaveCount(1);
    await page.keyboard.press("Escape");
    await expect(field).toHaveValue("");
    await expect(rows).toHaveCount(0);
    expect(
      await page.evaluate(
        () =>
          document.activeElement !== null &&
          document.activeElement !== document.body,
      ),
    ).toBe(true);
    await field.fill("needle");
    await page.clock.runFor(300);
    await expect(rows).toHaveCount(50);

    // A query of 200 characters (the field's own limit) wraps in "Nothing found".
    await field.fill("q".repeat(260));
    expect(await field.inputValue()).toHaveLength(200);
    await page.clock.runFor(300);
    const nothing = list.locator('[data-slot="search-nothing"]');
    await expect(nothing).toBeVisible();
    expect(inside(await nothing.boundingBox(), listBox!)).toBe(true);
    expect(
      await scroller.evaluate((el) => el.scrollWidth - el.clientWidth),
    ).toBeLessThanOrEqual(1);

    // The long session: its message is 450 items back, opened in place and marked (reduced
    // motion: a still outline), with "Show later" below.
    await field.fill("needle number 5?");
    await page.clock.runFor(300);
    await expect(rows).toHaveCount(1);
    await rows.first().focus();
    await page.keyboard.press("Enter");
    const marked = page.locator(
      '[data-slot="user-message"][data-mark="still"]',
    );
    await expect(marked).toContainText("Where is the needle number 5?");
    const timeline = page.locator('[data-slot="timeline-scroller"]');
    expect(await insideScroller(marked, timeline)).toBe(true);
    await expect(page.locator('[data-slot="show-later"]')).toHaveCount(1);
    // The outline stays until the next click.
    await page.clock.runFor(3000);
    await expect(marked).toHaveCount(1);
    await page.locator('[data-slot="thread-header"]').click();
    await expect(marked).toHaveCount(0);
    expect(await pageScrollsSideways(page)).toBe(false);
  });

  test(`sessions list: with five projects and sixty sessions what waits is seen without scrolling, a closed project says what it hides and stays closed, and axe finds nothing at ${viewport.width} px`, async ({
    page,
  }) => {
    await page.setViewportSize(viewport);
    await open(page, "#/oturumlar", "Sessions");
    const narrow = viewport.width < 720;
    const openList = async () => {
      if (narrow)
        await page.getByRole("button", { name: "Open sessions list" }).click();
    };
    await openList();
    await page.getByRole("link", { name: /Add sessions client/ }).click();
    const textarea = page.locator('[data-slot="composer"] textarea');
    await textarea.fill("projects stress");
    await textarea.press("Enter");
    await openList();
    const list = page.locator('[data-slot="thread-list"]');
    const groups = list.locator('[data-slot="project-group"]');
    await expect(groups).toHaveCount(5);

    // Both that wait, from two agents, at the top of the window.
    const waiting = list.locator('[data-slot="waiting-section"]');
    await expect(waiting.locator('[data-slot="thread-row"]')).toHaveText([
      /Choose cache backend.*answer/,
      /Run database migration.*approval/,
    ]);
    for (const row of await waiting.locator("a").all())
      expect(inside(await settledBox(row), { x: 0, y: 0, ...viewport })).toBe(
        true,
      );
    // Each open project shows five of its own, and says how many more there are.
    const group = (name: string) =>
      groups.filter({ has: page.getByRole("heading", { name }) });
    await expect(group("api").locator("li")).toHaveCount(5);
    const more = moreSessions(page, "api");
    await expect(more).toHaveText(/^4 more sessions.*error/);
    await more.click();
    await expect(group("api").locator("li")).toHaveCount(9);
    await expect(more).toHaveText("Show less");
    // Every line is as tall as a finger in the drawer, and 28 px beside the page.
    const tall = await list
      .locator('a, [data-slot="project-toggle"], [data-slot="project-more"]')
      .evaluateAll((lines) => lines.map((line) => line.clientHeight));
    expect(new Set(tall)).toEqual(new Set([narrow ? 44 : 28]));

    // Under the pointer the project's buttons take the place at the end of its line, never of
    // its name.
    if (!narrow) {
      const long = group("client-portal");
      await long.locator('[data-slot="project-toggle"]').hover();
      // Polled: with less motion every change of style still takes one frame.
      await expect
        .poll(async () => {
          const name = await long
            .locator('[data-slot="project-name"]')
            .boundingBox();
          const buttons = await long
            .locator('[data-slot="project-actions"]')
            .boundingBox();
          return name!.x + name!.width <= buttons!.x;
        })
        .toBe(true);
    }

    // A session shown at work can be stopped, as any other.
    await group("client-portal").getByRole("link").first().click();
    await page.locator('[data-slot="composer-stop"]').click();
    await expect(page.locator('[data-slot="composer-stop"]')).toHaveCount(0);
    await openList();

    // Closed, a project says how many it holds and what is most telling; opened again it is
    // folded as before.
    const toggle = group("api").locator('[data-slot="project-toggle"]');
    await toggle.click();
    await expect(toggle).toHaveAttribute("aria-expanded", "false");
    await expect(group("api").locator("li")).toHaveCount(0);
    await expect(toggle.locator('[data-slot="project-count"]')).toContainText(
      "9",
    );
    await expect(toggle.locator('[data-state-mark="failed"]')).toHaveCount(1);
    await expectNothingCut(list, "the list with a closed project");
    const serious = await seriousViolations(page);
    expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);
    await toggle.click();
    await expect(group("api").locator("li")).toHaveCount(5);

    // The open session stays under its closed project, and closed projects are remembered.
    await group("storefront").getByRole("link").first().click();
    await openList();
    await group("storefront").locator('[data-slot="project-toggle"]').click();
    await expect(group("storefront").getByRole("link")).toHaveCount(1);
    await expect(group("storefront").getByRole("link")).toHaveAttribute(
      "aria-current",
      "true",
    );
    await page.goto("about:blank");
    await open(page, "#/oturumlar", "Sessions");
    await openList();
    await expect(
      group("storefront").locator('[data-slot="project-toggle"]'),
    ).toHaveAttribute("aria-expanded", "false");
    await expect(
      group("relay").locator('[data-slot="project-toggle"]'),
    ).toHaveAttribute("aria-expanded", "true");
  });

  test(`sessions row: a row with every mark at once and the archived tag keeps them in the row, and its menu fits above the list's foot at ${viewport.width} px`, async ({
    page,
  }) => {
    await page.setViewportSize(viewport);
    await open(page, "#/oturumlar", "Sessions");
    const window = { x: 0, y: 0, ...viewport };
    const narrow = viewport.width < 720;
    await searchStress(page, narrow);
    await moreSessions(page, "relay").click();
    const list = page.locator('[data-slot="thread-list"]');

    /** The row's own parts lie inside it and side by side, none over another. */
    const laidOut = (row: ReturnType<typeof list.locator>) =>
      row.evaluate((el) => {
        const box = el.getBoundingClientRect();
        const parts = [...el.children].map((child) =>
          child.getBoundingClientRect(),
        );
        const within = parts.every(
          (p) =>
            p.left >= box.left - 1 &&
            p.right <= box.right + 1 &&
            p.top >= box.top - 1 &&
            p.bottom <= box.bottom + 1,
        );
        const apart = parts.every(
          (p, i) => i === 0 || p.left >= parts[i - 1].right - 0.5,
        );
        const title = el.querySelector<HTMLElement>(
          '[data-slot="thread-row-title"]',
        )!;
        return {
          within,
          apart,
          titleCut: title.scrollWidth > title.clientWidth,
          rowSpills: el.scrollWidth > el.clientWidth + 1,
        };
      });

    // Pinned, unread and waiting for approval: logo, title, word. It stands with what waits.
    const marked = list
      .locator('[data-slot="waiting-section"] [data-slot="thread-row"]')
      .filter({ hasText: "Needle search 1" });
    await expect(
      marked.locator('[data-state-mark="waiting-approval"]'),
    ).toHaveCount(1);
    await expect(marked.locator('[data-slot="thread-row-title"]')).toHaveClass(
      /font-medium/,
    );
    expect(await laidOut(marked)).toMatchObject({
      within: true,
      apart: true,
      rowSpills: false,
    });
    // A title of 300 characters is cut, not spilled.
    const long = list
      .locator('[data-slot="thread-row"]')
      .filter({ hasText: "Needle in a very long title" });
    expect(await laidOut(long)).toEqual({
      within: true,
      apart: true,
      titleCut: true,
      rowSpills: false,
    });

    // Archived shown: the tag sits between the title and the time.
    await list.getByRole("button", { name: "Filter sessions" }).click();
    // The menu stays while things are chosen; Esc closes it, and not the drawer it is over.
    await page.getByRole("menuitemcheckbox", { name: "Show archived" }).click();
    await page.keyboard.press("Escape");
    await expect(page.getByRole("menuitemcheckbox")).toHaveCount(0);
    await expect(list).toBeVisible();
    const archived = list
      .locator('[data-slot="thread-row"]')
      .filter({ has: page.locator('[data-slot="archived-tag"]') })
      .first();
    await expect(archived).toBeAttached();
    await archived.scrollIntoViewIfNeeded();
    expect(await laidOut(archived)).toMatchObject({
      within: true,
      apart: true,
      rowSpills: false,
    });
    // The whole list, sixty rows and the archived ones: it reaches its end, nothing cut unseen.
    await expectNothingCut(list, "thread list");

    // The menu of a row at the bottom of the list, from the keyboard: inside the window.
    const scroller = list.locator(".overflow-y-auto").first();
    await scroller.evaluate((el) => {
      el.scrollTop = el.scrollHeight;
    });
    const rows = list.locator('[data-slot="thread-row"]');
    const lastRow = rows.last();
    await lastRow.focus();
    await page.keyboard.press("Shift+F10");
    const menu = page.locator('[data-slot="thread-row-menu"]');
    await expect(menu).toBeVisible();
    await expect(menu.getByRole("menuitem").first()).toHaveText("Rename");
    await expect(menu.getByRole("menuitem").last()).toHaveText("Remove");
    // Measured once placed: right after it appears it can still be at its unplaced position.
    expect(inside(await settledBox(menu), window)).toBe(true);
    const serious = await seriousViolations(page);
    expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);
    await page.keyboard.press("Escape");
    await expect(menu).toHaveCount(0);
    await expect(lastRow).toBeFocused();

    // Remove from the row's menu, cancelled: focus is back on the row.
    await lastRow.focus();
    await page.keyboard.press("Shift+F10");
    await expect(menu).toBeVisible();
    await menu.getByRole("menuitem", { name: "Remove" }).click();
    const removeDialog = page.locator('[data-slot="remove-thread-dialog"]');
    await expect(removeDialog).toBeVisible();
    expect(inside(await settledBox(removeDialog), window)).toBe(true);
    await page.keyboard.press("Escape");
    await expect(removeDialog).toHaveCount(0);
    await expect(lastRow).toBeFocused();
    expect(await pageScrollsSideways(page)).toBe(false);
  });
}

test("sessions address: #/oturumlar/<thread id> opens that thread, from another page and while the page is shown; anything else after the slash opens none", async ({
  page,
}) => {
  await open(page, "#/oturumlar", "Sessions");
  // A session the demo engine makes has an id like the engine's: 32 hexadecimal characters.
  await searchStress(page, false);
  await moreSessions(page, "relay").click();
  const created = page.locator('[data-slot="thread-row"]').filter({
    has: page.locator('[data-slot="thread-row-title"]', {
      hasText: /^Needle search 7$/,
    }),
  });
  await expect(created).toHaveCount(1);
  const id = (await created.getAttribute("data-thread-id"))!;
  expect(id).toMatch(/^[0-9a-f]{32}$/);
  const title = page.locator('[data-slot="thread-header"] h2');

  // While the page is shown, with another thread open.
  await page.getByRole("link", { name: /Choose cache backend/ }).click();
  await expect(title).toHaveText("Choose cache backend");
  await page.evaluate((thread) => {
    location.hash = `#/oturumlar/${thread}`;
  }, id);
  await expect(title).toHaveText("Needle search 7");
  // The address goes back to the page's own, so the same click works again.
  await expect
    .poll(() => page.evaluate(() => location.hash))
    .toBe("#/oturumlar");

  // From another page.
  await page.getByRole("link", { name: /Choose cache backend/ }).click();
  await page.evaluate(() => {
    location.hash = "#/genel";
  });
  await expect(title).toHaveCount(0);
  await page.evaluate((thread) => {
    location.hash = `#/oturumlar/${thread}`;
  }, id);
  await expect(title).toHaveText("Needle search 7");

  // An id that is not the engine's opens nothing new.
  await page.getByRole("link", { name: /Choose cache backend/ }).click();
  await page.evaluate(() => {
    location.hash = "#/oturumlar/demo-thread-idle";
  });
  await expect(title).toHaveText("Choose cache backend");
  // One that no longer exists leaves the open thread open.
  await page.evaluate(() => {
    location.hash = `#/oturumlar/${"0".repeat(32)}`;
  });
  await page.clock.runFor(500);
  await expect(title).toHaveText("Choose cache backend");
});

// ---------------------------------------------------------------------------------------------
// Nothing cut off, every state reachable (B8b-1). The fake DOM of the unit tests has no layout:
// what is seen and reached is checked here, in a real browser, at 1280 × 800 and 390 × 844.

const SIZES = [
  { width: 1280, height: 800 },
  { width: 390, height: 844 },
] as const;

/** What `audit` found in a surface: its scrollers, and what is cut without a way to reach it. */
interface Audit {
  /** Each scroller in the surface (the surface too, when it scrolls), scrolled to its end. */
  scrollers: { name: string; scrolls: boolean; endInside: boolean }[];
  /** Boxes that hide part of their content and do not scroll (an ellipsis or a clamp is not one). */
  clipped: string[];
  /** Text cut with an ellipsis and no `title` that holds its whole text. */
  cutWithoutTitle: string[];
}

/**
 * Goes through a surface (a popover, a sheet, a dialog, a panel): every scroller in it is
 * scrolled to its end, down and sideways, and its content must then end inside its box; no box
 * may hide part of its content without scrolling, except text cut with an ellipsis (which must
 * carry its whole text as a `title`) or a line clamp. A part drawn for screen readers only
 * (`sr-only`) is not looked at.
 */
async function audit(surface: Locator): Promise<Audit> {
  return surface.evaluate(async (root) => {
    const frame = () =>
      new Promise((resolve) => requestAnimationFrame(() => resolve(null)));
    const scrolling = (v: string) => v === "auto" || v === "scroll";
    const clipping = (v: string) => v === "hidden" || v === "clip";
    const name = (el: Element) => {
      const slot = el.getAttribute("data-slot");
      const text = (el.textContent ?? "").trim().slice(0, 48);
      return `${el.tagName.toLowerCase()}${slot ? `[${slot}]` : ""} “${text}”`;
    };
    const hidden = (style: CSSStyleDeclaration) =>
      style.display === "none" ||
      style.visibility === "hidden" ||
      (style.position === "absolute" && style.clipPath !== "none");
    const all = [root, ...root.querySelectorAll("*")].filter(
      (el) => !hidden(getComputedStyle(el)),
    );
    const scrollers = all.filter((el) => {
      const style = getComputedStyle(el);
      return scrolling(style.overflowY) || scrolling(style.overflowX);
    });
    const result: {
      scrollers: { name: string; scrolls: boolean; endInside: boolean }[];
      clipped: string[];
      cutWithoutTitle: string[];
    } = { scrollers: [], clipped: [], cutWithoutTitle: [] };
    for (const el of scrollers) {
      const scrolls =
        el.scrollHeight > el.clientHeight + 1 ||
        el.scrollWidth > el.clientWidth + 1;
      el.scrollTop = el.scrollHeight;
      el.scrollLeft = el.scrollWidth;
      await frame();
      const box = el.getBoundingClientRect();
      // The far end of what the scroller holds, not going into the scrollers inside it.
      let bottom = -Infinity;
      let right = -Infinity;
      const walk = (node: Element) => {
        for (const child of node.children) {
          const style = getComputedStyle(child);
          if (hidden(style)) continue;
          const rect = child.getBoundingClientRect();
          if (rect.width > 0 && rect.height > 0) {
            bottom = Math.max(bottom, rect.bottom);
            right = Math.max(right, rect.right);
          }
          if (scrolling(style.overflowY) || scrolling(style.overflowX)) {
            continue;
          }
          walk(child);
        }
      };
      walk(el);
      result.scrollers.push({
        name: name(el),
        scrolls,
        endInside: bottom <= box.bottom + 1 && right <= box.right + 1,
      });
    }
    for (const el of all) {
      const style = getComputedStyle(el);
      const overX = el.scrollWidth > el.clientWidth + 1;
      const overY = el.scrollHeight > el.clientHeight + 1;
      if (clipping(style.overflowX) && overX) {
        if (style.textOverflow !== "ellipsis") result.clipped.push(name(el));
        else if (!el.closest("[title]")) result.cutWithoutTitle.push(name(el));
      }
      if (
        clipping(style.overflowY) &&
        overY &&
        style.webkitLineClamp === "none" &&
        style.textOverflow !== "ellipsis"
      ) {
        result.clipped.push(name(el));
      }
    }
    return result;
  });
}

/** Every scroller of `surface` reaches its end, and nothing in it is cut without a way to reach it. */
async function expectNothingCut(surface: Locator, what: string) {
  const found = await audit(surface);
  const detail = `${what}: ${JSON.stringify(found, null, 2)}`;
  expect(
    found.scrollers.every((s) => s.endInside),
    detail,
  ).toBe(true);
  expect(found.clipped, detail).toEqual([]);
  expect(found.cutWithoutTitle, detail).toEqual([]);
  return found;
}

/** Opens a seeded thread from the list (from the drawer below 720 px). */
async function openThread(page: Page, title: RegExp) {
  if ((page.viewportSize()?.width ?? 1280) < 720) {
    await page.getByRole("button", { name: "Open sessions list" }).click();
  }
  await page.getByRole("link", { name: title }).click();
  await expect(page.locator('[data-slot="thread-header"]')).toBeVisible();
}

/** Sends `text` from the open thread's composer. */
async function sendMessage(page: Page, text: string) {
  const textarea = page.locator('[data-slot="composer"] textarea');
  await textarea.fill(text);
  await textarea.press("Enter");
}

/** Whether the element that has the focus is the one `target` finds. */
async function hasFocus(target: Locator) {
  return target.evaluate((el) => el === document.activeElement);
}

for (const viewport of SIZES) {
  test(`sessions pickers: each menu's lists reach their end, a long model note is cut with its whole text as a title, axe finds nothing, and focus comes back to the chip at ${viewport.width} px`, async ({
    page,
  }) => {
    await page.setViewportSize(viewport);
    await open(page, "#/oturumlar", "Sessions");
    const window = { x: 0, y: 0, ...viewport };
    const composer = page.locator('[data-slot="composer"]');

    /** Opens the picker of `chip`, checks it, closes it with Esc. */
    async function check(chip: Locator, picker: string) {
      await chip.click();
      const surface = page.locator(`[data-picker="${picker}"]`);
      await expect(surface).toBeVisible();
      expect(inside(await settledBox(surface), window), picker).toBe(true);
      await expectNothingCut(surface, picker);
      const serious = await seriousViolations(page);
      expect(serious, `${picker}: ${JSON.stringify(serious, null, 2)}`).toEqual(
        [],
      );
      await page.keyboard.press("Escape");
      await expect(surface).toHaveCount(0);
      // Focus is given back to the chip that opened it.
      await expect.poll(() => hasFocus(chip), picker).toBe(true);
    }

    // A new session: the model menu with its agents, whose tab is the choice itself.
    await expect(composer).toBeVisible();
    const modelChip = composer.locator('[data-slot="model-chip"]');
    await modelChip.click();
    const models = page.locator('[data-picker="model-menu"]');
    const agent = (id: string) =>
      models.locator(`[data-slot="model-menu-agent"][data-agent="${id}"]`);
    await agent("codex").click();
    await expect(modelChip).toHaveAttribute("data-agent", "codex");
    const long = models
      .locator('[data-slot="model-row"]')
      .filter({ hasText: "GPT-6.2-Astra" });
    await long.hover();
    const note = models.locator('[data-slot="model-menu-note"]');
    await expect(note).toHaveAttribute(
      "title",
      "The generation before, for complex coding and professional work",
    );
    // The menu keeps its size from one agent to the next: the tabs never move under the pointer.
    const box = await settledBox(models);
    await expectNothingCut(models, "Codex's models");
    await agent("claude").click();
    expect((await settledBox(models))!.height).toBe(box!.height);
    // Claude's earlier versions stand under their own heading: at once where the list scrolls, on
    // request on a phone, whose sheet would grow by them.
    const older = models.locator('[data-slot="model-menu-older"]');
    const more = models.locator('[data-slot="model-menu-more"]');
    if (viewport.width < 768) {
      await expect(older).toHaveCount(0);
      await more.click();
    }
    await expect(more).toHaveCount(0);
    await expect(older).toHaveText("Earlier versions");
    await expectNothingCut(models, "Claude's models");
    // Typing filters; what matches nothing says so, and axe finds nothing.
    await page.keyboard.type("zzzz");
    await expect(models.locator('[data-slot="model-menu-filter"]')).toHaveValue(
      "zzzz",
    );
    await expect(models.locator('[data-slot="model-row"]')).toHaveCount(0);
    const unmatched = await seriousViolations(page);
    expect(unmatched, JSON.stringify(unmatched, null, 2)).toEqual([]);
    await page.keyboard.press("Escape");
    await expect(models).toHaveCount(0);

    await check(modelChip, "model-menu");
    await check(composer.locator('[data-slot="access-chip"]'), "access-picker");
    await check(
      composer.locator('[data-slot="account-chip"]'),
      "account-picker",
    );
    await check(page.locator('[data-slot="where-chip"]'), "where-picker");

    // An open thread: axe on the page, then its menus.
    await openThread(page, /Add sessions client and store/);
    const serious = await seriousViolations(page);
    expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);
    await check(composer.locator('[data-slot="model-chip"]'), "model-menu");
    await check(composer.locator('[data-slot="access-chip"]'), "access-picker");
    expect(await pageScrollsSideways(page)).toBe(false);
  });

  test(`sessions approvals: each shape real agents send is asked in a card that fits and shown whole in a dialog with every line in reach, the input as labelled lines, and focus comes back at ${viewport.width} px`, async ({
    page,
  }) => {
    await page.setViewportSize(viewport);
    await open(page, "#/oturumlar", "Sessions");
    const window = { x: 0, y: 0, ...viewport };
    await openThread(page, /Add sessions client and store/);
    const shapes = [
      "codex-edit",
      "codex-new",
      "write",
      "part",
      "agy-edit",
      "cut",
    ] as const;
    await sendMessage(page, shapes.map((shape) => `ask ${shape}`).join("\n"));

    for (const shape of shapes) {
      const card = page.locator('[data-slot="approval-bar-card"]');
      await expect(card, shape).toBeVisible();
      const id = await card.getAttribute("data-item-id");
      const line = page.locator(
        `[data-slot="approval-trace"][data-item-id="${id}"]`,
      );
      // Its line in the stream: one line on a wide window, two on a narrow one, inside the column.
      await line.scrollIntoViewIfNeeded();
      const lineBox = await settledBox(line);
      expect(inside(lineBox, window), shape).toBe(true);
      expect(lineBox!.height, shape).toBeLessThanOrEqual(
        viewport.width < 720 ? 52 : 32,
      );
      // The card asks: all of it is on screen, and nothing serious for axe.
      expect(inside(await settledBox(card), window), shape).toBe(true);
      await expectNothingCut(card, `${shape} card`);
      const waiting = await seriousViolations(page);
      expect(waiting, `${shape}: ${JSON.stringify(waiting, null, 2)}`).toEqual(
        [],
      );

      // Review opens the whole of it: inside the window, every line in reach.
      const review = card.locator('[data-slot="approval-review"]');
      await review.click();
      const dialog = page.locator('[data-slot="approval-dialog"]');
      await expect(dialog).toBeVisible();
      expect(inside(await settledBox(dialog), window), shape).toBe(true);
      await expectNothingCut(dialog, `${shape} dialog`);
      const scroller = dialog.locator('[data-slot="approval-dialog-scroller"]');
      // Every diff block keeps its lines; the last line of the last one can be reached.
      const lines = await reachLines(scroller);
      expect(lines.blocks, shape).toBeGreaterThan(0);
      expect(
        lines.clipped.every((gap) => gap <= 1),
        `${shape}: ${JSON.stringify(lines)}`,
      ).toBe(true);
      if (shape !== "cut") expect(lines.lastInside, shape).toBe(true);

      const detail = dialog.locator('[data-slot="approval-detail"]');
      if (shape === "codex-edit" || shape === "cut") {
        // Only diffs: no text box above them.
        await expect(detail).toHaveCount(0);
      } else if (shape === "agy-edit") {
        await expect(detail).toHaveAttribute("data-shape", "fields");
        const fields = detail.locator('[data-slot="approval-field"]');
        await expect(fields).toHaveCount(2);
        await expect(fields.first()).toHaveText(
          /^Path:\/Users\/demo\/projects\/relay\/docs\/meeting-notes\/.*\.txt$/,
        );
        await expect(fields.last()).toHaveText(
          "Instruction:Add the action items from today",
        );
      } else if (shape === "write") {
        await expect(detail).toHaveAttribute("data-shape", "fields");
        await expect(detail).toContainText(
          "Replaces the file that is there now; what it holds now is not shown.",
        );
        await expect(
          detail.locator('[data-slot="approval-field"]'),
        ).toHaveCount(1);
        await expect(dialog.locator("pre").last()).toContainText(
          "--- /dev/null",
        );
      } else if (shape === "codex-new") {
        await expect(detail).toContainText("reason: Add the cache settings");
        await expect(dialog.locator("pre").last()).toContainText(
          "--- /dev/null",
        );
      } else if (shape === "part") {
        // A boolean in it: the input stays as it came.
        await expect(detail).not.toHaveAttribute("data-shape", "fields");
        await expect(detail).toContainText('"replace_all": false');
        await expect(dialog).toContainText("\\ Ends with a line break");
      }
      if (shape === "cut") {
        const cutLines = dialog.locator('[data-slot="diff-cut"]');
        await expect(cutLines).toHaveCount(2);
        await expect(cutLines.first()).toHaveText(
          "The rest of this change is not shown",
        );
        // Each is in reach in the dialog's scroller.
        for (const line of await cutLines.all()) {
          await line.scrollIntoViewIfNeeded();
          expect(await insideScroller(line, scroller)).toBe(true);
        }
      }
      if (shape === "agy-edit") {
        // The `---` and `+++` lines stay whole: the block scrolls sideways to their end.
        const pre = dialog.locator('[data-slot="approval-diff"] pre').first();
        const sideways = await pre.evaluate(async (el) => {
          const scrolls = el.scrollWidth > el.clientWidth;
          el.scrollLeft = el.scrollWidth;
          await new Promise((resolve) =>
            requestAnimationFrame(() => resolve(null)),
          );
          const first = el.querySelector("span")!;
          const range = document.createRange();
          range.selectNodeContents(first);
          const text = range.getBoundingClientRect();
          const box = el.getBoundingClientRect();
          return {
            scrolls,
            starts: first.textContent!.startsWith("--- a/Users/"),
            endInside: text.right <= box.right + 1,
          };
        });
        expect(sideways, JSON.stringify(sideways)).toEqual({
          scrolls: true,
          starts: true,
          endInside: true,
        });
      }
      // The answer buttons are on screen, under the scroller, never in it.
      expect(
        await buttonsInView(
          page,
          dialog.locator('[data-slot="approval-actions"]'),
          scroller,
        ),
        shape,
      ).toEqual({ inViewport: true, inScroller: false });
      const serious = await seriousViolations(page);
      expect(serious, `${shape}: ${JSON.stringify(serious, null, 2)}`).toEqual(
        [],
      );
      await page.keyboard.press("Escape");
      await expect(dialog).toHaveCount(0);
      await expect.poll(() => hasFocus(review), shape).toBe(true);

      // Allowed, the next one comes.
      await review.click();
      await page.clock.runFor(1000);
      await dialog
        .locator('[data-slot="approval-option"][data-choice="allow-once"]')
        .click();
      await expect(line).toHaveAttribute("data-status", "completed");
    }
    expect(await pageScrollsSideways(page)).toBe(false);
  });

  test(`sessions changes: the panel and its file list reach their ends, axe finds nothing, and Close gives the focus back to Changes at ${viewport.width} px`, async ({
    page,
  }) => {
    await page.setViewportSize(viewport);
    await open(page, "#/oturumlar", "Sessions");
    await openThread(page, /Add sessions client and store/);
    const button = page.locator('[data-slot="changes-button"]');
    await button.click();
    const panel = page.locator('[data-slot="changes-panel"]');
    await expect(panel).toBeVisible();
    await expect(panel.locator('[data-slot="changes-list"]')).toBeVisible();
    expect(inside(await settledBox(panel), { x: 0, y: 0, ...viewport })).toBe(
      true,
    );
    const found = await expectNothingCut(panel, "changes panel");
    expect(found.scrollers.length).toBeGreaterThan(0);
    const serious = await seriousViolations(page);
    expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);
    await panel.locator('[data-slot="changes-close"]').click();
    await expect(panel).toHaveCount(0);
    await expect.poll(() => hasFocus(button)).toBe(true);
    expect(await pageScrollsSideways(page)).toBe(false);
  });

  test(`sessions comments: a comment on lines of the demo diff shows under them and in the tray, goes with the next message, nothing is cut and axe finds nothing at ${viewport.width} px`, async ({
    page,
  }) => {
    await page.setViewportSize(viewport);
    await open(page, "#/oturumlar", "Sessions");
    await openThread(page, /Add sessions client and store/);
    const button = page.locator('[data-slot="changes-button"]');
    await button.click();
    const panel = page.locator('[data-slot="changes-panel"]');
    const file = panel
      .locator('[data-slot="changes-file"]')
      .filter({ hasText: "format-time.ts" });
    // One line number is a Tab stop; the others are reached with the arrow keys.
    await expect(
      file.locator('[data-slot="line-pick"][tabindex="0"]'),
    ).toHaveCount(1);
    await file.getByRole("button", { name: "New line 1", exact: true }).click();
    await file
      .getByRole("button", { name: "New line 2", exact: true })
      .click({ modifiers: ["Shift"] });
    await expect(panel.locator('[data-slot="comment-pick-bar"]')).toContainText(
      "new lines 1–2",
    );
    await panel.locator('[data-slot="comment-start"]').click();
    const box = panel.getByRole("textbox", {
      name: "Comment on new lines 1–2",
    });
    await expect(box).toBeFocused();
    await box.fill("Keep the old name: other files still import formatTime.");
    await panel.locator('[data-slot="comment-save"]').click();
    await expect(file.locator('[data-slot="diff-comment"]')).toContainText(
      "Keep the old name",
    );
    expect(inside(await settledBox(panel), { x: 0, y: 0, ...viewport })).toBe(
      true,
    );
    await expectNothingCut(panel, "changes panel with a comment");
    let serious = await seriousViolations(page);
    expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);

    await panel.locator('[data-slot="changes-close"]').click();
    await expect(panel).toHaveCount(0);
    const tray = page.locator('[data-slot="comment-tray"]');
    await expect(tray).toContainText("1 comment goes with your next message");
    await expect(tray.locator('[data-slot="tray-show"]')).toContainText(
      "src/lib/format-time.ts",
    );
    expect(inside(await settledBox(tray), { x: 0, y: 0, ...viewport })).toBe(
      true,
    );
    await expectNothingCut(tray, "comment tray");
    serious = await seriousViolations(page);
    expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);

    // Its entry opens Changes at the comment.
    await tray.locator('[data-slot="tray-show"]').click();
    await expect
      .poll(() => hasFocus(file.locator('[data-slot="diff-comment"]')))
      .toBe(true);
    await panel.locator('[data-slot="changes-close"]').click();

    await sendMessage(page, "Please look at my comment.");
    await expect(tray).toHaveCount(0);
    const sent = page.locator('[data-slot="user-message"]').last();
    await expect(sent).toContainText("Please look at my comment.");
    await expect(sent).toContainText(
      "1. `src/lib/format-time.ts`, new lines 1–2",
    );
    await expect(sent).toContainText(
      "> Keep the old name: other files still import formatTime.",
    );
    await expect(sent).toContainText(
      "export function formatClockTime(ms: number): string {",
    );
    expect(await pageScrollsSideways(page)).toBe(false);
  });

  test(`sessions comments: when the agent changes the commented lines the comment is detached, listed in Changes and the tray, Send asks first, and Reattach takes new lines at ${viewport.width} px`, async ({
    page,
  }) => {
    await page.setViewportSize(viewport);
    await open(page, "#/oturumlar", "Sessions");
    await openThread(page, /Add sessions client and store/);
    // The demo's turn waits a moment, then edits the file the comment is about.
    await sendMessage(page, "pause 3000\nedit src/lib/format-time.ts");
    await page.locator('[data-slot="changes-button"]').click();
    const panel = page.locator('[data-slot="changes-panel"]');
    const file = panel
      .locator('[data-slot="changes-file"]')
      .filter({ hasText: "format-time.ts" });
    await file.getByRole("button", { name: "New line 1", exact: true }).click();
    await panel.locator('[data-slot="comment-start"]').click();
    await panel
      .getByRole("textbox", { name: "Comment on new line 1" })
      .fill("Keep the old name.");
    await panel.locator('[data-slot="comment-save"]').click();

    const detached = panel.locator('[data-slot="comments-detached"]');
    await expect(detached).toContainText("Comments whose lines changed", {
      timeout: 15_000,
    });
    await expect(detached).toContainText("Keep the old name.");
    await expectNothingCut(panel, "changes panel with a detached comment");
    let serious = await seriousViolations(page);
    expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);

    await panel.locator('[data-slot="changes-close"]').click();
    const tray = page.locator('[data-slot="comment-tray"]');
    await expect(tray.locator('[data-slot="tray-lines-changed"]')).toHaveText(
      "Lines changed",
    );
    // Send asks before anything goes.
    const textarea = page.locator('[data-slot="composer"] textarea');
    await textarea.fill("Rename it back");
    await textarea.press("Enter");
    await expect(tray.locator('[data-slot="comment-ask"]')).toContainText(
      "1 comment lost its lines",
    );
    await expect(textarea).toHaveValue("Rename it back");
    await expectNothingCut(tray, "comment tray asking");
    serious = await seriousViolations(page);
    expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);

    // Reattach from the tray: Changes opens with the comment waiting for its lines.
    await tray.locator('[data-slot="tray-reattach"]').click();
    await expect(panel.locator('[data-slot="reattach-hint"]')).toBeVisible();
    // The edited file is the last block now (folded): its row opens it.
    await panel
      .locator('[data-slot="changes-row"]')
      .filter({ hasText: "format-time.ts" })
      .click();
    await file.getByRole("button", { name: "New line 1", exact: true }).click();
    await panel.locator('[data-slot="comment-attach"]').click();
    await expect(detached).toHaveCount(0);
    await expect(file.locator('[data-slot="diff-comment"]')).toContainText(
      "Keep the old name.",
    );
    await expect(tray.locator('[data-slot="comment-ask"]')).toHaveCount(0);
    expect(await pageScrollsSideways(page)).toBe(false);
  });

  test(`sessions work and queue: a step's long output scrolls to its end, the queue popover holds every waiting message in reach, and focus comes back at ${viewport.width} px`, async ({
    page,
  }) => {
    await page.setViewportSize(viewport);
    await open(page, "#/oturumlar", "Sessions");
    await openThread(page, /Add sessions client and store/);

    // A command with 64 KiB of output: the output scrolls inside its step.
    const groups = page.locator('[data-slot="work-group"]');
    const before = await groups.count();
    await sendMessage(page, "big 64");
    await expect(groups).toHaveCount(before + 1);
    const group = groups.nth(before);
    await expect(group).toHaveAttribute("data-finished", "true");
    if ((await group.getAttribute("data-state")) !== "open") {
      await group.getByRole("button").first().click();
    }
    const step = group.locator('[data-slot="step-row"]').last();
    await expect(step).toContainText("big 64");
    if ((await step.getAttribute("data-state")) !== "open") {
      await step.getByRole("button").first().click();
    }
    const output = step.locator("pre").last();
    await expect(output).toBeVisible();
    await expect
      .poll(() => output.evaluate((el) => el.textContent?.length ?? 0))
      .toBeGreaterThan(60_000);
    const found = await expectNothingCut(group, "work group");
    expect(found.scrollers.some((s) => s.scrolls)).toBe(true);

    // A turn that waits, and five messages behind it: three chips, then "+2 more".
    await sendMessage(page, "wait");
    await expect(page.locator('[data-slot="working-row"]')).toBeVisible();
    const long = `say ${"a long queued message that does not fit ".repeat(4)}`;
    for (const text of ["say one", "say two", "say three", long, "say five"]) {
      await sendMessage(page, text);
    }
    const more = page.locator('[data-slot="queued-more"]');
    await expect(more).toHaveText("+2 more");
    await more.click();
    const popover = page.locator('[data-slot="queued-popover"]');
    await expect(popover).toBeVisible();
    await expect(
      popover.locator('[data-slot="queued-popover-item"]'),
    ).toHaveCount(5);
    expect(inside(await settledBox(popover), { x: 0, y: 0, ...viewport })).toBe(
      true,
    );
    await expectNothingCut(popover, "queue popover");
    const serious = await seriousViolations(page);
    expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);
    await page.keyboard.press("Escape");
    await expect(popover).toHaveCount(0);
    await expect.poll(() => hasFocus(more)).toBe(true);
    expect(await pageScrollsSideways(page)).toBe(false);
  });

  test(`sessions full access: the confirm on Continue fits, axe finds nothing, and Esc gives the focus back at ${viewport.width} px`, async ({
    page,
  }) => {
    await page.setViewportSize(viewport);
    await open(page, "#/oturumlar", "Sessions");
    await openThread(page, /Clean build caches/);
    const resume = page.locator('[data-slot="interrupted-continue"]');
    await resume.click();
    const dialog = page.locator('[data-slot="full-access-dialog"]');
    await expect(dialog).toBeVisible();
    expect(inside(await settledBox(dialog), { x: 0, y: 0, ...viewport })).toBe(
      true,
    );
    await expectNothingCut(dialog, "full access");
    await expect(
      dialog.locator('[data-slot="full-access-cancel"]'),
    ).toBeFocused();
    const serious = await seriousViolations(page);
    expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);
    await page.keyboard.press("Escape");
    await expect(dialog).toHaveCount(0);
    await expect.poll(() => hasFocus(resume)).toBe(true);
  });

  test(`sessions full access: when the waiting message changed before Confirm reached the engine, the confirm says so and shows the new one, fits, and axe finds nothing at ${viewport.width} px`, async ({
    page,
  }) => {
    await page.setViewportSize(viewport);
    await open(page, "#/oturumlar", "Sessions");
    await openThread(page, /Clean build caches/);
    await expect(
      page.locator('[data-slot="queued-item"]').first(),
    ).toHaveAttribute("data-message-id", "seed-msg-7b-queued");
    // Elsewhere (as from another device, which the page is not told about): the waiting
    // message is taken off the queue and another one that asks for full access waits first.
    await page.evaluate(async () => {
      // The page's own instance of the module: the dev server may have given its address a
      // version (`?t=`), and another address would be another instance with its own engine. The
      // module that loads it names the address the server gives out now.
      const importer = await (await fetch("/src/data/useRelay.ts")).text();
      const address = /import\("(\/src\/preview\.ts[^"]*)"\)/.exec(
        importer,
      )?.[1];
      if (!address)
        throw new Error("The preview module's address is not found.");
      const { previewApi } = (await import(/* @vite-ignore */ address)) as {
        previewApi: {
          sessionsCall: (method: string, params: unknown) => Promise<unknown>;
        };
      };
      const call = previewApi.sessionsCall;
      const id = "demo-thread-full-waiting";
      await call("queue.remove", {
        threadId: id,
        messageId: "seed-msg-7b-queued",
      });
      await call("thread.send", {
        id,
        clientMsgId: "e2e-run-first",
        text: "say one two three four five six seven eight",
      });
      await call("thread.send", {
        id,
        clientMsgId: "e2e-full-next",
        text: "delete the build folder and every cache under it",
        options: { access: "full" },
      });
      await call("thread.stop", { id });
    });
    // Stopped, the thread shows Continue again; the page still holds the queue it read.
    const resume = page.locator(
      '[data-slot="interrupted-continue"], [data-slot="queued-continue"]',
    );
    await expect(resume).toBeVisible();
    await expect(
      page.locator('[data-slot="queued-item"]').first(),
    ).toHaveAttribute("data-message-id", "seed-msg-7b-queued");
    await resume.click();
    const dialog = page.locator('[data-slot="full-access-dialog"]');
    await expect(
      dialog.locator('[data-slot="full-access-quote"]'),
    ).toContainText("run cargo clean");
    await dialog.locator('[data-slot="full-access-confirm"]').click();

    // The engine refused: the confirm is shown again, about the message that waits now.
    const changed = dialog.locator('[data-slot="full-access-changed"]');
    await expect(changed).toHaveText(
      "The waiting message changed. This is the one waiting now: read it before you confirm.",
    );
    await expect(
      dialog.locator('[data-slot="full-access-quote"]'),
    ).toContainText("delete the build folder and every cache under it");
    const window = { x: 0, y: 0, ...viewport };
    const box = await settledBox(dialog);
    expect(inside(box, window)).toBe(true);
    for (const part of [
      changed,
      dialog.locator('[data-slot="full-access-quote"]'),
      dialog.locator('[data-slot="full-access-cancel"]'),
      dialog.locator('[data-slot="full-access-confirm"]'),
    ]) {
      expect(inside(await part.boundingBox(), box!)).toBe(true);
    }
    await expectNothingCut(dialog, "full access changed");
    await expect(
      dialog.locator('[data-slot="full-access-cancel"]'),
    ).toBeFocused();
    const serious = await seriousViolations(page);
    expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);

    // Confirmed, it is the new message that runs.
    const confirm = dialog.locator('[data-slot="full-access-confirm"]');
    await expect(confirm).toHaveAttribute("data-armed", "true");
    await confirm.click();
    await expect(dialog).toHaveCount(0);
    await expect(
      page.locator('[data-slot="user-message"]').last(),
    ).toContainText("delete the build folder and every cache under it");
  });

  test(`sessions approvals: each path is drawn exactly as the engine sent it and whole, in the card and the dialog, at ${viewport.width} px`, async ({
    page,
  }) => {
    await page.setViewportSize(viewport);
    await open(page, "#/oturumlar", "Sessions");
    await openThread(page, /Add sessions client and store/);
    await sendMessage(page, "ask paths");
    const root = "/Users/demo/projects/relay";
    const sent = [
      "src/a/../b/config.ts",
      `  ${root}/notes.txt `,
      `${root}/tab\\u{9}name.ts`,
      `${root}/${"very-long-folder-name/".repeat(8)}and-a-file-name-that-goes-on-and-on.ts`,
    ];
    /** The paths in `surface`: their text, tooltip, whether any is cut, and the width of the
     * two spaces the second one starts with. */
    const drawn = (surface: Locator, slot: string) =>
      surface.locator(`[data-slot="${slot}"]`).evaluateAll((els) =>
        els.map((el) => {
          const text = el.firstChild!;
          const range = document.createRange();
          range.setStart(text, 0);
          range.setEnd(text, Math.min(2, text.textContent!.length));
          return {
            text: el.textContent,
            title: el.getAttribute("title"),
            cut:
              el.scrollWidth > el.clientWidth + 1 ||
              getComputedStyle(el).textOverflow === "ellipsis",
            lead: range.getBoundingClientRect().width,
          };
        }),
      );
    const expectSent = async (surface: Locator, slot: string, what: string) => {
      const paths = await drawn(surface, slot);
      expect(
        paths.map((p) => p.text),
        what,
      ).toEqual(sent);
      expect(
        paths.map((p) => p.title),
        what,
      ).toEqual(sent);
      expect(
        paths.every((p) => !p.cut),
        `${what}: ${JSON.stringify(paths)}`,
      ).toBe(true);
      // The spaces before the second path take room: they are drawn, not dropped.
      expect(paths[1].lead, what).toBeGreaterThan(4);
    };

    const bar = page.locator('[data-slot="approval-bar"]');
    await expect(bar).toBeVisible();
    await expectSent(bar, "approval-summary-path", "card");
    await expectNothingCut(bar, "paths card");

    await bar.locator('[data-slot="approval-review"]').click();
    const dialog = page.locator('[data-slot="approval-dialog"]');
    await expect(dialog).toBeVisible();
    await expectSent(dialog, "diff-path", "dialog");
    await expectNothingCut(dialog, "paths dialog");
    expect(inside(await settledBox(dialog), { x: 0, y: 0, ...viewport })).toBe(
      true,
    );
    // The last path, the longest, is reached in the dialog's scroller by keyboard.
    const scroller = dialog.locator('[data-slot="approval-dialog-scroller"]');
    await scroller.focus();
    await page.keyboard.press("End");
    expect(
      await insideScroller(
        dialog.locator('[data-slot="diff-path"]').last(),
        scroller,
      ),
    ).toBe(true);
    const serious = await seriousViolations(page);
    expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);
    expect(await pageScrollsSideways(page)).toBe(false);
  });

  test(`sessions approvals: an allow the agent never got says so in its line and its dialog, and the turn's failure says why, at ${viewport.width} px`, async ({
    page,
  }) => {
    await page.setViewportSize(viewport);
    await open(page, "#/oturumlar", "Sessions");
    const window = { x: 0, y: 0, ...viewport };
    await openThread(page, /Add sessions client and store/);
    await sendMessage(page, "undelivered deploy");

    const card = page.locator('[data-slot="approval-bar-card"]');
    await expect(card).toBeVisible();
    const id = await card.getAttribute("data-item-id");
    const answered = page.locator(
      `[data-slot="approval-trace"][data-item-id="${id}"]`,
    );
    // The page clock is fixed, so let the click guard of the card run out.
    await page.clock.runFor(1000);
    await card
      .locator('[data-slot="approval-option"][data-choice="allow-once"]')
      .click();

    // The engine took the answer back: cancelled, no decision, and said so.
    await expect(answered).toHaveAttribute("data-status", "cancelled");
    const result = answered.locator('[data-slot="approval-result"]');
    await expect(result).toHaveAttribute("data-decision", "not-passed-on");
    await expect(result).toHaveText("Not passed on to the agent");
    await result.scrollIntoViewIfNeeded();
    expect(inside(await settledBox(result), window)).toBe(true);
    await expectNothingCut(answered, "not passed on line");

    // The turn's failure says why, in the page's words, not "The agent stopped unexpectedly."
    const banner = page.locator('[data-slot="failure-banner"]');
    await expect(banner).toHaveAttribute("data-failure-class", "transport");
    await expect(banner).toContainText(
      "Relay could not pass your permission to Claude Code, so nothing was allowed and the turn ended.",
    );
    await expect(banner).not.toContainText("The agent stopped unexpectedly.");
    expect(inside(await settledBox(banner), window)).toBe(true);
    await expectNothingCut(banner, "not passed on banner");

    // The whole of it says the same.
    await answered.locator('[data-slot="approval-show"]').click();
    const dialog = page.locator('[data-slot="approval-dialog"]');
    await expect(dialog).toBeVisible();
    const inDialog = dialog.locator('[data-slot="approval-result"]');
    await expect(inDialog).toHaveAttribute("data-decision", "not-passed-on");
    await expect(inDialog).toHaveText("Not passed on to the agent");
    expect(inside(await settledBox(inDialog), window)).toBe(true);
    await expectNothingCut(dialog, "not passed on dialog");
    const serious = await seriousViolations(page);
    expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);
    await page.keyboard.press("Escape");
    await expect(dialog).toHaveCount(0);
    expect(await pageScrollsSideways(page)).toBe(false);
  });

  test(`sessions empty: no project and a project with no session each say what to do, with the action that fills them, at ${viewport.width} px`, async ({
    page,
  }) => {
    await page.setViewportSize(viewport);
    await open(page, "#/oturumlar", "Sessions", "&sessions=empty");
    const narrow = viewport.width < 720;
    const window = { x: 0, y: 0, ...viewport };
    // The page says it once: the sentence and its button in the new-session view, one short line
    // without a button in the list.
    const view = page.locator('[data-slot="new-session-empty"]');
    await expect(view).toContainText("Add a project folder to start.");
    const add = view.getByRole("button", { name: "Add project" });
    await expect(add).toBeVisible();
    if (narrow) {
      await page.getByRole("button", { name: "Open sessions list" }).click();
    }
    const list = page.locator('[data-slot="thread-list-empty"]');
    await expect(list).toHaveText("No projects yet.");
    expect(inside(await settledBox(list), window)).toBe(true);
    await expect(page.getByText("Add a project folder to start.")).toHaveCount(
      1,
    );
    await expect(
      page
        .locator('[data-slot="thread-list"]')
        .getByRole("button", { name: "Add project" }),
    ).toHaveCount(0);
    let serious = await seriousViolations(page);
    expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);

    // Add project fills it: the project, with no session yet, offers one.
    if (narrow) {
      await page.keyboard.press("Escape");
      await expect(list).toBeHidden();
    }
    await add.click();
    if (narrow) {
      await page.getByRole("button", { name: "Open sessions list" }).click();
    }
    const project = page.locator('[data-slot="project-empty"]');
    await expect(project).toContainText("No sessions yet.");
    const start = project.getByRole("button", {
      name: "New session in sample",
    });
    await expect(start).toBeVisible();
    expect(inside(await settledBox(start), window)).toBe(true);
    serious = await seriousViolations(page);
    expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);
    await start.click();
    await expect(page.locator('[data-slot="composer"] textarea')).toBeFocused();
    expect(await pageScrollsSideways(page)).toBe(false);
  });

  test(`sessions empty: in Turkish, no project is said once, with its button in the new-session view, at ${viewport.width} px`, async ({
    page,
  }) => {
    await page.addInitScript(() =>
      localStorage.setItem("relay-language", "tr"),
    );
    await page.setViewportSize(viewport);
    await open(page, "#/oturumlar", "Oturumlar", "&sessions=empty");
    const window = { x: 0, y: 0, ...viewport };
    const view = page.locator('[data-slot="new-session-empty"]');
    await expect(view).toContainText("Başlamak için bir proje klasörü ekle.");
    const add = view.getByRole("button", { name: "Proje ekle" });
    await expect(add).toBeVisible();
    expect(inside(await settledBox(add), window)).toBe(true);
    if (viewport.width < 720) {
      await page.getByRole("button", { name: "Oturum listesini aç" }).click();
    }
    const list = page.locator('[data-slot="thread-list-empty"]');
    await expect(list).toHaveText("Henüz proje yok.");
    expect(inside(await settledBox(list), window)).toBe(true);
    await expect(
      page.getByText("Başlamak için bir proje klasörü ekle."),
    ).toHaveCount(1);
    await expect(
      page
        .locator('[data-slot="thread-list"]')
        .getByRole("button", { name: "Proje ekle" }),
    ).toHaveCount(0);
    expect(await pageScrollsSideways(page)).toBe(false);
  });

  test(`sessions empty: a session with no message, its Changes panel with nothing changed and a folder with no session elsewhere each say so at ${viewport.width} px`, async ({
    page,
  }) => {
    // As a session stays when its first message was refused: there, with nothing in it.
    await page.setViewportSize(viewport);
    await open(page, "#/oturumlar", "Sessions", "&sessions=empty-thread");
    await openThread(page, /Sample/);
    const empty = page.locator('[data-slot="thread-empty"]');
    await expect(empty).toHaveText(
      "Send a message below to start this session.",
    );
    expect(inside(await empty.boundingBox(), { x: 0, y: 0, ...viewport })).toBe(
      true,
    );
    let serious = await seriousViolations(page);
    expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);

    // Nothing changed in its folder: the Changes panel says so.
    const changes = page.locator('[data-slot="changes-button"]');
    await changes.click();
    const none = page.locator('[data-slot="changes-none"]');
    await expect(none).toHaveText("No changes since the last commit");
    expect(inside(await settledBox(none), { x: 0, y: 0, ...viewport })).toBe(
      true,
    );
    serious = await seriousViolations(page);
    expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);
    await page.locator('[data-slot="changes-close"]').click();
    await expect.poll(() => hasFocus(changes)).toBe(true);

    // No session elsewhere to continue in its folder: the dialog says so; Esc gives the focus
    // back to the project's menu button.
    if (viewport.width < 720) {
      await page.getByRole("button", { name: "Open sessions list" }).click();
    }
    const menu = page.getByRole("button", { name: "sample actions" });
    await menu.click();
    await page
      .getByRole("menuitem", { name: "Continue a session…", exact: true })
      .click();
    const nothing = page.locator('[data-slot="continue-empty"]');
    await expect(nothing).toHaveText("No sessions found for this folder");
    serious = await seriousViolations(page);
    expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);
    await page.keyboard.press("Escape");
    await expect(page.locator('[data-slot="continue-dialog"]')).toHaveCount(0);
    await expect.poll(() => hasFocus(menu)).toBe(true);
    if (viewport.width < 720) {
      await page.keyboard.press("Escape");
      await expect(page.locator('[data-slot="thread-list"]')).toHaveCount(0);
    }

    // A message fills it.
    await sendMessage(page, "say Hello.");
    await expect(page.locator('[data-slot="assistant-message"]')).toHaveText(
      "Hello.",
    );
    await expect(empty).toHaveCount(0);
  });

  test(`sessions limits: with no answer to limits.get the account chip gives a name and no figure at ${viewport.width} px`, async ({
    page,
  }) => {
    await page.setViewportSize(viewport);
    await open(page, "#/oturumlar", "Sessions", "&sessions=no-limits");
    await openThread(page, /Add sessions client and store/);
    await page.clock.runFor(1000);
    const chip = page.locator('[data-slot="account-chip"]');
    await expect(chip).toHaveAccessibleName("Account: Personal");
    await expect(chip).toHaveAttribute("data-reading", "unknown");
  });
}

test("sessions pickers: a menu that closes fades as it was, with every model of its unfolded list", async ({
  page,
}) => {
  await page.emulateMedia({ reducedMotion: "no-preference" });
  await open(page, "#/oturumlar", "Sessions");
  await page.locator('[data-slot="model-chip"]').click();
  const models = page.locator('[data-picker="model-menu"]');
  await models
    .locator('[data-slot="model-menu-agent"][data-agent="codex"]')
    .click();
  await models.locator('[data-slot="model-menu-more"]').click();
  const shown = await models.locator('[data-slot="model-row"]').count();
  expect(shown).toBeGreaterThan(7);
  const closing = await models
    .locator('[data-slot="effort-option"]')
    .last()
    .evaluate(async (option: HTMLElement) => {
      const menu = option.closest<HTMLElement>("[data-picker]")!;
      option.click();
      await new Promise(requestAnimationFrame);
      const rows = menu.querySelectorAll('[data-slot="model-row"]').length;
      return { state: menu.dataset.state, rows };
    });
  expect(closing).toEqual({ state: "closed", rows: shown });
  await expect(models).toHaveCount(0);
});

test.describe("sessions chips on a phone in Turkish", () => {
  // A phone's page speaks the browser's language.
  test.use({ locale: "tr-TR", viewport: { width: 390, height: 844 } });

  test("the model chip names the model and its effort, a fade marks the edge with more, and Tab brings every chip clear into view; the account stays beside them", async ({
    page,
  }) => {
    // The window is never this narrow: only a phone's page is.
    await openPhone(page);
    await page.getByRole("button", { name: "Oturum listesini aç" }).click();
    await page
      .getByRole("link", { name: /Add sessions client and store/ })
      .click();
    const row = page.locator('[data-slot="composer-chips"]');
    await expect(row).toBeVisible();
    // The model with its effort, and the access. The account stays in view beside them.
    const chips = row.locator("button");
    await expect(chips).toHaveCount(2);

    // Too narrow for every chip whole, the effort that was chosen is still written.
    await expect(row).toHaveAttribute("data-compact", "");
    await expect(row.locator('[data-slot="model-chip-effort"]')).toBeVisible();
    await expect(chips.first()).toHaveAccessibleName(
      "Model ve düşünme düzeyi: Claude · Opus 5.5 Orta",
    );

    // Still wider than the row: the end that has more fades.
    const state = () =>
      row.evaluate((el) => ({
        scrolls: el.scrollWidth > el.clientWidth,
        start: el.hasAttribute("data-more-start"),
        end: el.hasAttribute("data-more-end"),
        mask: getComputedStyle(el).maskImage,
      }));
    const before = await state();
    expect(before).toMatchObject({ scrolls: true, start: false, end: true });
    expect(before.mask).toContain("linear-gradient");

    // Tab reaches every chip, each brought into view clear of the fades.
    const count = await chips.count();
    await chips.first().focus();
    for (let i = 0; i < count; i++) {
      const chip = chips.nth(i);
      if (i > 0) await page.keyboard.press("Tab");
      await expect(chip).toBeFocused();
      const placed = await chip.evaluate(async (el) => {
        await new Promise((resolve) =>
          requestAnimationFrame(() => resolve(null)),
        );
        const holder = el.closest('[data-slot="composer-chips"]')!;
        const box = holder.getBoundingClientRect();
        const own = el.getBoundingClientRect();
        const fade = (side: string) =>
          holder.hasAttribute(`data-more-${side}`) ? 24 : 0;
        return {
          left: own.left >= box.left + fade("start") - 1,
          right: own.right <= box.right - fade("end") + 1,
        };
      });
      expect(placed, `chip ${i}`).toEqual({ left: true, right: true });
    }
    // At the last chip the row is at its end: the fade has moved to the start.
    expect(await state()).toMatchObject({ start: true, end: false });
    // The account near its limit says its figure; a calm one is its ring alone.
    const account = page.locator('[data-slot="account-chip"]');
    await expect(
      account.locator('[data-slot="account-chip-used"]'),
    ).toBeVisible();
    await page.getByRole("button", { name: "Oturum listesini aç" }).click();
    await page.getByRole("link", { name: /Choose cache backend/ }).click();
    await expect(account).toHaveAccessibleName("Hesap: Plus %58");
    await expect(
      account.locator('[data-slot="account-chip-used"]'),
    ).toBeHidden();
    expect(await pageScrollsSideways(page)).toBe(false);
  });
});

test("sessions keys: ⇧ and the command key open the models, the efforts and the access from the message, the arrows and Enter choose, and the focus goes back to the message", async ({
  page,
}) => {
  await open(page, "#/oturumlar", "Sessions");
  const message = page.locator('[data-slot="composer"] textarea');
  const chip = page.locator('[data-slot="model-chip"]');
  const menu = page.locator('[data-picker="model-menu"]');
  const focused = (slot: string) => page.locator(`[data-slot="${slot}"]:focus`);
  await message.fill("Fix the header");

  await page.keyboard.press("Control+Shift+E");
  await expect(focused("effort-option")).toHaveText("Default");
  for (let i = 0; i < 3; i++) await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Enter");
  await expect(menu).toHaveCount(0);
  await expect(chip).toContainText("High");
  await expect(message).toBeFocused();

  // From the models: typing finds one, Enter chooses it and goes on to its efforts.
  await page.keyboard.press("Control+Shift+M");
  await expect(focused("model-row")).toHaveCount(1);
  await page.keyboard.type("son");
  await expect(menu.locator('[data-slot="model-row"]')).toHaveText([
    "Sonnet 5.5",
    "Sonnet 5",
  ]);
  await page.keyboard.press("Enter");
  await expect(focused("effort-option")).toHaveText("High");
  await page.keyboard.press("ArrowLeft");
  await expect(focused("model-row")).toHaveText("Sonnet 5.5");
  await page.keyboard.press("Escape");
  await expect(chip).toHaveText("Sonnet 5.5 High");
  await expect(message).toBeFocused();
  await expect(message).toHaveValue("Fix the header");

  await page.keyboard.press("Control+Shift+A");
  await expect(focused("access-option")).toHaveText("Can edit");
  await page.keyboard.press("Home");
  await page.keyboard.press("Enter");
  await expect(page.locator('[data-slot="access-chip"]')).toHaveText(
    "Read only",
  );
  await expect(message).toBeFocused();

  // Over a dialog the page's keys rest.
  await page.keyboard.press("Control+K");
  await expect(page.getByRole("dialog")).toBeVisible();
  await page.keyboard.press("Control+Shift+M");
  await expect(menu).toHaveCount(0);
});

test("sessions keys: one menu gives way to another opened by its key, and each gives the focus back to where it was opened from, animations on", async ({
  page,
}) => {
  // A menu that fades is still there when the next one opens.
  await page.emulateMedia({ reducedMotion: "no-preference" });
  await open(page, "#/oturumlar", "Sessions");
  const message = page.locator('[data-slot="composer"] textarea');
  const chip = page.locator('[data-slot="model-chip"]');
  const models = page.locator('[data-picker="model-menu"]');
  const access = page.locator('[data-picker="access-picker"]');
  const focused = (slot: string) => page.locator(`[data-slot="${slot}"]:focus`);

  await message.click();
  await page.keyboard.press("Control+Shift+M");
  await expect(focused("model-row")).toHaveCount(1);
  await page.keyboard.press("Control+Shift+A");
  await expect(models).toHaveCount(0);
  await expect(focused("access-option")).toHaveText("Can edit");
  await page.keyboard.press("Control+Shift+E");
  await expect(access).toHaveCount(0);
  await expect(focused("effort-option")).toHaveText("Default");
  await page.keyboard.press("Escape");
  await expect(models).toHaveCount(0);
  await expect(message).toBeFocused();

  // Full access asks once more, over a menu that on a slow machine still fades when the answer
  // comes. After it, a menu opened by its chip gives the focus to the chip.
  await page.addStyleTag({
    content:
      '[data-picker="access-picker"] { animation-duration: 2s !important; }',
  });
  await page.keyboard.press("Control+Shift+A");
  await expect(focused("access-option")).toHaveCount(1);
  await page.keyboard.press("End");
  await page.keyboard.press("Enter");
  await expect(focused("full-access-cancel")).toHaveCount(1);
  // The dialog hears Esc a moment after it has the focus.
  await expect(async () => {
    await page.keyboard.press("Escape");
    await expect(page.locator('[data-slot="full-access-dialog"]')).toHaveCount(
      0,
      { timeout: 500 },
    );
  }).toPass();
  await expect(message).toBeFocused();
  await chip.click();
  await expect(focused("model-row")).toHaveCount(1);
  await page.keyboard.press("Escape");
  await expect(models).toHaveCount(0);
  await expect(chip).toBeFocused();

  // A filter that found nothing, emptied again: the keys are on the list.
  await chip.click();
  await page.keyboard.type("zz");
  await expect(models.locator('[data-slot="model-row"]')).toHaveCount(0);
  await page.keyboard.press("Backspace");
  await page.keyboard.press("Backspace");
  await expect(focused("model-row")).toHaveCount(1);
  await page.keyboard.press("Escape");
  await expect(models).toHaveCount(0);

  // On a Cyrillic layout the M key types "Ь"; on a French one "Q" stands where our "A" does.
  const press = (key: string, code: string) =>
    message.dispatchEvent("keydown", {
      key,
      code,
      ctrlKey: true,
      shiftKey: true,
    });
  await press("Q", "KeyA");
  await expect(access).toHaveCount(0);
  await press("Ь", "KeyM");
  await expect(focused("model-row")).toHaveCount(1);
});

test("sessions chips: at 1280 px in English the row fits whole, every label drawn and no fade", async ({
  page,
}) => {
  await open(page, "#/oturumlar", "Sessions");
  await page
    .getByRole("link", { name: /Add sessions client and store/ })
    .click();
  const row = page.locator('[data-slot="composer-chips"]');
  await expect(row).toBeVisible();
  await expect(row).not.toHaveAttribute("data-compact", "");
  await expect(row).not.toHaveAttribute("data-more-end", "");
  await expect(row.locator('[data-slot="model-chip"]')).toHaveText(
    "Opus 5.5 Medium",
  );
  // The account stands beside Send, with its name.
  const chip = page.locator('[data-slot="account-chip"]');
  await expect(chip.locator('[data-slot="account-chip-name"]')).toBeVisible();
  const account = await chip.boundingBox();
  const send = await page.locator('[data-slot="composer-send"]').boundingBox();
  expect(send!.x - (account!.x + account!.width)).toBeLessThan(12);
});

test("sessions chips: a model its agent does not list any more says so on screen and to screen readers, and axe finds nothing", async ({
  page,
}) => {
  await open(page, "#/oturumlar", "Sessions");
  await page.getByRole("link", { name: /Update shipping rates/ }).click();
  const chip = page.locator('[data-slot="model-chip"]');
  await expect(chip).toHaveText("gpt-5-astra Not in the list");
  await expect(chip).toHaveAccessibleName(
    "Model and effort: Codex · gpt-5-astra Not in the list",
  );
  const serious = await seriousViolations(page);
  expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);
});

test("sessions images: the paperclip of an agent that takes no images is reached by Tab, says why on screen and to screen readers, and opens no chooser", async ({
  page,
}) => {
  await open(page, "#/oturumlar", "Sessions");
  await page.getByRole("link", { name: /Scan workspace diagnostics/ }).click();
  const attach = page.locator('[data-slot="composer-attach"]');
  await expect(attach).toHaveAttribute("aria-disabled", "true");
  await expect(attach).toHaveAccessibleDescription(
    "This agent does not take images.",
  );
  const reason = page.locator('[data-slot="composer-attach-reason"]');
  await expect(reason).toBeHidden();
  // From the message box, Tab lands on it.
  await page.locator('[data-slot="composer"] textarea').focus();
  await page.keyboard.press("Tab");
  await expect(attach).toBeFocused();
  await expect(reason).toBeVisible();
  await expect(reason).toHaveText("This agent does not take images.");
  expect(
    inside(await reason.boundingBox(), {
      x: 0,
      y: 0,
      width: 1280,
      height: 800,
    }),
  ).toBe(true);
  let chooser = false;
  page.on("filechooser", () => {
    chooser = true;
  });
  await page.keyboard.press("Enter");
  await page.keyboard.press("Space");
  // A pointer too (forced: an `aria-disabled` control is one Playwright will not click).
  await attach.click({ force: true });
  await page.waitForTimeout(200);
  expect(chooser).toBe(false);
  const serious = await seriousViolations(page);
  expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);
});

test("sessions images: a placeholder far from the view stays still", async ({
  page,
}) => {
  await page.emulateMedia({ reducedMotion: "no-preference" });
  await openImageSession(page);
  // A message with an image, then enough text after it that it is far above the view.
  await page.locator('[data-slot="composer-file-input"]').setInputFiles({
    name: "far.png",
    mimeType: "image/png",
    buffer: Buffer.from(demoSwatch(3, 48)),
  });
  await expect(
    page.locator('[data-slot="composer-image"][data-status="ready"]'),
  ).toHaveCount(1);
  await sendMessage(page, "say with an image");
  await sendMessage(
    page,
    Array.from(
      { length: 12 },
      (_, i) =>
        `say Part ${i + 1}. ${"A long answer goes on and on here. ".repeat(18)}`,
    ).join("\n"),
  );
  await expect(
    page.locator('[data-slot="assistant-message"]').last(),
  ).toContainText("Part 12.", { timeout: 15_000 });
  // Opened again, its images load only near the view.
  await page.getByRole("link", { name: /Choose cache backend/ }).click();
  await page
    .getByRole("link", { name: /Match the login page to the mock-ups/ })
    .click();
  const far = page.locator(
    '[data-slot="message-image-loading"][data-near="false"]',
  );
  await expect(far.first()).toBeAttached();
  const animations = await far.evaluateAll((els) =>
    els.map((el) => getComputedStyle(el).animationName),
  );
  expect(animations.length).toBeGreaterThan(0);
  expect(animations.every((name) => name === "none")).toBe(true);
});

// ---- A long session, and one with twenty large images: how fast it opens and how it scrolls ----

/** What a scroll of the timeline from its end to its start cost, frame by frame. */
interface ScrollCost {
  /** Frames the scroll took. */
  frames: number;
  /** Frames that were not drawn in time (a frame is 1/60 s). */
  dropped: number;
  /** The longest frame, in ms. */
  longestMs: number;
  /** How far it scrolled, in px. */
  distance: number;
  /** Which frames (counted from the first) took longer than 25 ms. */
  lateAt: number[];
  /** The three slowest frames: their script, style-and-layout and rendering time, in ms. */
  slowest: Array<{
    ms: number;
    scriptMs: number;
    styleLayoutMs: number;
    renderMs: number;
    /** The scripts that took 5 ms or more, and where they come from. */
    by: string[];
  }>;
}

/**
 * Scrolls the timeline from its end to its start, a third of its height each frame (a fast
 * fling), and counts the frames that came late.
 */
async function scrollToStart(page: Page): Promise<ScrollCost> {
  return page
    .locator('[data-slot="timeline-scroller"]')
    .evaluate(async (el) => {
      const frame = () =>
        new Promise<number>((resolve) => requestAnimationFrame(resolve));
      el.scrollTop = el.scrollHeight;
      await frame();
      await frame();
      const distance = el.scrollTop;
      const step = Math.max(1, Math.round(el.clientHeight / 3));
      // What the slow frames spent their time on (Long Animation Frames, where the browser has it).
      type Slow = PerformanceEntry & {
        renderStart: number;
        styleAndLayoutStart: number;
        scripts: Array<{
          duration: number;
          invoker: string;
          sourceFunctionName: string;
          sourceURL: string;
        }>;
      };
      const slow: Slow[] = [];
      const observer = PerformanceObserver.supportedEntryTypes.includes(
        "long-animation-frame",
      )
        ? new PerformanceObserver((list) =>
            slow.push(...(list.getEntries() as Slow[])),
          )
        : undefined;
      observer?.observe({ type: "long-animation-frame" });
      const stamps = [await frame()];
      while (el.scrollTop > 0 && stamps.length < 5_000) {
        el.scrollTop = Math.max(0, el.scrollTop - step);
        stamps.push(await frame());
      }
      stamps.push(await frame());
      observer?.disconnect();
      const deltas = stamps.slice(1).map((at, i) => at - stamps[i]);
      const budget = 1000 / 60;
      const end = (entry: Slow) => entry.startTime + entry.duration;
      return {
        slowest: slow
          .sort((a, b) => b.duration - a.duration)
          .slice(0, 3)
          .map((entry) => ({
            ms: Math.round(entry.duration),
            scriptMs: Math.round(
              entry.scripts.reduce((sum, s) => sum + s.duration, 0),
            ),
            styleLayoutMs: entry.styleAndLayoutStart
              ? Math.round(end(entry) - entry.styleAndLayoutStart)
              : 0,
            renderMs: entry.renderStart
              ? Math.round(end(entry) - entry.renderStart)
              : 0,
            by: entry.scripts
              .filter((script) => script.duration >= 5)
              .map(
                (script) =>
                  `${script.invoker} ${script.sourceFunctionName} ${script.sourceURL.split("/").pop()?.split("?")[0] ?? ""} ${Math.round(script.duration)} ms`,
              ),
          })),
        lateAt: deltas.flatMap((delta, i) => (delta > 25 ? [i] : [])),
        frames: deltas.length,
        dropped: deltas.reduce(
          (sum, delta) => sum + Math.max(0, Math.round(delta / budget) - 1),
          0,
        ),
        longestMs: Math.round(Math.max(...deltas)),
        distance: Math.round(distance),
      };
    });
}

/**
 * Clicks a session's row and times, in the page, how long until the last element `selector` finds
 * holds `text` and a frame with it was drawn; with the long tasks the main thread ran meanwhile.
 */
async function timeOpen(
  page: Page,
  title: string,
  selector: string,
  text: string,
) {
  return page.evaluate(
    async ({ title, selector, text }) => {
      const tasks: number[] = [];
      const observer = new PerformanceObserver((list) => {
        for (const entry of list.getEntries()) tasks.push(entry.duration);
      });
      observer.observe({ type: "longtask" });
      const row = [
        ...document.querySelectorAll<HTMLAnchorElement>(
          '[data-slot="thread-row"]',
        ),
      ].find((el) => el.textContent?.includes(title));
      if (!row) throw new Error(`no row ${title}`);
      const start = performance.now();
      row.click();
      await new Promise<void>((resolve, reject) => {
        const check = () => {
          const found = [...document.querySelectorAll(selector)].at(-1);
          if (found?.textContent?.includes(text)) resolve();
          else if (performance.now() - start > 30_000)
            reject(new Error(`${text} was not drawn`));
          else requestAnimationFrame(check);
        };
        check();
      });
      // Drawn: the frame after the one that holds it.
      await new Promise((resolve) =>
        requestAnimationFrame(() => setTimeout(resolve, 0)),
      );
      const ms = performance.now() - start;
      await new Promise((resolve) => setTimeout(resolve, 50));
      observer.disconnect();
      return {
        ms: Math.round(ms),
        longTasks: tasks.length,
        longestTaskMs: Math.round(Math.max(0, ...tasks)),
      };
    },
    { title, selector, text },
  );
}

/**
 * Whether frame counts say something about the page here. A CI runner (`CI` set) renders without
 * a GPU: its slow frames show almost no script, style, layout or paint, so a dropped-frame bound
 * there measures the runner, not the page. There the numbers are logged and noted on the test,
 * and only the frame bounds are not checked.
 */
function checkFrames(testInfo: TestInfo): boolean {
  if (!process.env.CI) return true;
  testInfo.annotations.push({
    type: "frames not checked",
    description:
      "CI renders without a GPU; the dropped frames are in the numbers.",
  });
  return false;
}

/** Sends a message from the composer; with `wait`, until its turn has ended. */
async function sendAndSettle(page: Page, text: string) {
  await sendMessage(page, text);
  await expect(page.locator('[data-slot="composer-stop"]')).toHaveCount(0, {
    timeout: 30_000,
  });
}

test("sessions long: a session of 2,000 items opens usable within a second and scrolls from its end to its start dropping at most a few frames", async ({
  page,
}, testInfo) => {
  test.setTimeout(180_000);
  await open(page, "#/oturumlar", "Sessions");
  await openThread(page, /Add sessions client and store/);
  await sendAndSettle(page, "long 2000");
  const title = "Long session of 2000 items";
  await expect(
    page.locator('[data-slot="thread-row"]').filter({ hasText: title }),
  ).toHaveCount(1);
  const answered = longSessionItems(2000).filter(
    ({ kind }) => kind.type === "assistant-message",
  );
  const lastAnswer = `Step ${answered.at(-1)!.turn} is done.`;

  // Opened: its newest page (200 items, as the engine answers) drawn, the composer there.
  const opened = await timeOpen(
    page,
    title,
    '[data-slot="assistant-message"]',
    lastAnswer,
  );
  await expect(page.locator('[data-slot="thread-header"]')).toContainText(
    title,
  );
  expect(await answers(page, 1_000)).toBe(true);
  const firstPage = await scrollToStart(page);

  // Every earlier page loaded, so all 2,000 items are drawn at once: the worst case.
  const earlier = page.getByRole("button", { name: "Show earlier" });
  const drawn = page.locator(
    '[data-slot="timeline-scroller"] [data-slot="user-message"]',
  );
  const loadStart = Date.now();
  for (let n = 0; n < 20 && (await earlier.count()) > 0; n++) {
    const before = await drawn.count();
    await earlier.click();
    await expect.poll(() => drawn.count()).toBeGreaterThan(before);
  }
  const allLoadedMs = Date.now() - loadStart;
  await expect(
    page.locator('[data-slot="user-message"]').first(),
  ).toContainText("Step 1:");
  const whole = await scrollToStart(page);

  const numbers = { opened, firstPage, allLoadedMs, whole };
  console.log(`sessions long: ${JSON.stringify(numbers)}`);
  testInfo.annotations.push({
    type: "numbers",
    description: JSON.stringify(numbers),
  });
  expect(opened.ms).toBeLessThan(1_000);
  if (checkFrames(testInfo)) {
    expect(firstPage.dropped).toBeLessThanOrEqual(5);
    expect(whole.dropped).toBeLessThanOrEqual(5);
  }
});

test("sessions long: a session with twenty images of 8 megapixels opens usable within a second and scrolls dropping at most a few frames", async ({
  page,
}, testInfo) => {
  test.setTimeout(240_000);
  await openImageSession(page);

  // Twenty photos of 3,264 × 2,448 (8 megapixels), made in the page as JPEG, five per message.
  for (let message = 0; message < 4; message++) {
    await page.evaluate(async (message) => {
      const width = 3_264;
      const height = 2_448;
      const files: File[] = [];
      for (let n = 0; n < 5; n++) {
        const canvas = document.createElement("canvas");
        canvas.width = width;
        canvas.height = height;
        const context = canvas.getContext("2d")!;
        const gradient = context.createLinearGradient(0, 0, width, height);
        gradient.addColorStop(0, `hsl(${(message * 5 + n) * 17}, 70%, 55%)`);
        gradient.addColorStop(
          1,
          `hsl(${(message * 5 + n) * 17 + 120}, 60%, 35%)`,
        );
        context.fillStyle = gradient;
        context.fillRect(0, 0, width, height);
        for (let k = 0; k < 400; k++) {
          context.fillStyle = `hsla(${(k * 37) % 360}, 80%, 60%, 0.5)`;
          context.fillRect(
            (k * 7919) % width,
            (k * 104729) % height,
            40 + ((k * 31) % 300),
            40 + ((k * 17) % 300),
          );
        }
        const blob = await new Promise<Blob>((resolve) =>
          canvas.toBlob((made) => resolve(made!), "image/jpeg", 0.92),
        );
        files.push(
          new File([blob], `photo-${message * 5 + n + 1}.jpg`, {
            type: "image/jpeg",
          }),
        );
      }
      const input = document.querySelector<HTMLInputElement>(
        '[data-slot="composer-file-input"]',
      )!;
      const transfer = new DataTransfer();
      for (const file of files) transfer.items.add(file);
      input.files = transfer.files;
      input.dispatchEvent(new Event("change", { bubbles: true }));
    }, message);
    await expect(
      page.locator('[data-slot="composer-image"][data-status="ready"]'),
    ).toHaveCount(5, { timeout: 60_000 });
    await sendAndSettle(page, `say Photos ${message + 1}`);
  }
  await expect(
    page.locator('[data-slot="message-images"] [data-slot="message-image"]'),
  ).toHaveCount(22);

  // Opened again: everything is loaded anew, near the view first.
  await page.getByRole("link", { name: /Choose cache backend/ }).click();
  await expect(page.locator('[data-slot="message-image"]')).toHaveCount(0);
  const opened = await timeOpen(
    page,
    "Match the login page to the mock-ups",
    '[data-slot="user-message"]',
    "Photos 4",
  );
  expect(await answers(page, 1_000)).toBe(true);
  const nearLoadStart = Date.now();
  // The last message's five photos, in view at the end, drawn.
  await expect(
    page
      .locator('[data-slot="message-images"]')
      .last()
      .locator('[data-slot="message-image"][data-status="ready"]'),
  ).toHaveCount(5, { timeout: 30_000 });
  const nearDrawnMs = Date.now() - nearLoadStart;
  const scroll = await scrollToStart(page);
  // And back down, once every photo had its turn to load.
  await page.waitForTimeout(3_000);
  const again = await scrollToStart(page);

  // A tile draws a copy scaled once to its size; the full picture is drawn only in the larger view.
  await expect(page.locator('[data-slot="message-images"] img')).toHaveCount(0);
  const tile = page.locator('[data-slot="message-image-picture"]').last();
  expect(
    await tile.evaluate((canvas: HTMLCanvasElement) =>
      Math.max(canvas.width, canvas.height),
    ),
  ).toBeLessThanOrEqual(360);
  await page.getByRole("button", { name: "Open photo-20.jpg" }).click();
  const picture = page.locator('[data-slot="image-dialog-picture"]');
  await expect
    .poll(() => picture.evaluate((img: HTMLImageElement) => img.naturalWidth))
    .toBe(3_264);
  await page.keyboard.press("Escape");

  const numbers = { opened, nearDrawnMs, scroll, again };
  console.log(`sessions images: ${JSON.stringify(numbers)}`);
  testInfo.annotations.push({
    type: "numbers",
    description: JSON.stringify(numbers),
  });
  expect(opened.ms).toBeLessThan(1_000);
  if (checkFrames(testInfo)) {
    expect(scroll.dropped).toBeLessThanOrEqual(5);
    expect(again.dropped).toBeLessThanOrEqual(5);
  }
});

/**
 * What the page did in `seconds` while nobody touched it: the main thread's busy time from the
 * browser's own counters, style and layout passes, animation frames and timers that ran, and the
 * animations still running at the end.
 */
async function idleCost(page: Page, seconds: number) {
  const cdp = await page.context().newCDPSession(page);
  await cdp.send("Performance.enable");
  const metrics = async () => {
    const { metrics } = await cdp.send("Performance.getMetrics");
    return Object.fromEntries(metrics.map((m) => [m.name, m.value]));
  };
  await page.evaluate(() => {
    const w = window as unknown as { __idle: Record<string, number> };
    w.__idle = { frames: 0, timers: 0 };
  });
  const before = await metrics();
  await page.waitForTimeout(seconds * 1000);
  const after = await metrics();
  const counted = await page.evaluate(() => {
    const w = window as unknown as { __idle: Record<string, number> };
    return {
      frames: w.__idle.frames ?? 0,
      timers: w.__idle.timers ?? 0,
      intervals: (window as unknown as { __intervals?: string[] }).__intervals,
      animations: document
        .getAnimations()
        .filter((a) => a.playState === "running")
        .map((a) => {
          const target = (a.effect as KeyframeEffect | null)?.target;
          return target instanceof Element
            ? `${target.tagName.toLowerCase()}[data-slot=${target.getAttribute("data-slot") ?? ""}]`
            : "?";
        }),
    };
  });
  await cdp.detach();
  const delta = (name: string) => (after[name] ?? 0) - (before[name] ?? 0);
  return {
    seconds,
    cpuPercent: +((delta("TaskDuration") / seconds) * 100).toFixed(2),
    scriptMs: Math.round(delta("ScriptDuration") * 1000),
    styleRecalcs: delta("RecalcStyleCount"),
    layouts: delta("LayoutCount"),
    ...counted,
  };
}

test("sessions idle: with a session open and nothing running, the page draws no frame and runs no timer", async ({
  page,
}, testInfo) => {
  test.setTimeout(120_000);
  // Every animation frame and timer callback counted; real time, no fixed clock.
  await page.addInitScript(() => {
    const w = window as unknown as { __idle?: Record<string, number> };
    const count = (key: string) => {
      if (w.__idle) w.__idle[key] = (w.__idle[key] ?? 0) + 1;
    };
    const raf = window.requestAnimationFrame.bind(window);
    window.requestAnimationFrame = (callback) =>
      raf((at) => {
        count("frames");
        callback(at);
      });
    const timeout = window.setTimeout.bind(window);
    window.setTimeout = ((
      handler: TimerHandler,
      ms?: number,
      ...rest: unknown[]
    ) =>
      timeout(
        typeof handler === "function"
          ? (...args: unknown[]) => {
              count("timers");
              (handler as (...a: unknown[]) => void)(...args);
            }
          : handler,
        ms,
        ...rest,
      )) as typeof window.setTimeout;
    const interval = window.setInterval.bind(window);
    const named = window as unknown as { __intervals?: string[] };
    named.__intervals = [];
    window.setInterval = ((
      handler: TimerHandler,
      ms?: number,
      ...rest: unknown[]
    ) => (
      named.__intervals?.push(
        `${ms} ms: ${String(handler).replace(/\s+/g, " ").slice(0, 90)}`,
      ),
      interval(
        typeof handler === "function"
          ? (...args: unknown[]) => {
              count("timers");
              (handler as (...a: unknown[]) => void)(...args);
            }
          : handler,
        ms,
        ...rest,
      )
    )) as typeof window.setInterval;
  });
  await page.goto("/?demo=50&sessions=empty-thread#/oturumlar");
  const accept = page.locator('[data-slot="risk-accept"]');
  await expect(accept).toBeVisible({ timeout: 15_000 });
  await accept.click();
  await expect(
    page.getByRole("heading", { level: 1, name: "Sessions", exact: true }),
  ).toBeVisible();
  await page.getByRole("link", { name: /Sample/ }).click();
  await expect(page.locator('[data-slot="thread-empty"]')).toBeVisible();
  await page.mouse.move(0, 0);
  // Settled: the opening's own work is over.
  await page.waitForTimeout(5_000);
  const cost = await idleCost(page, 30);
  console.log(`sessions idle: ${JSON.stringify(cost)}`);
  testInfo.annotations.push({
    type: "numbers",
    description: JSON.stringify(cost),
  });
  expect(cost.animations).toEqual([]);
  expect(cost.frames).toBe(0);
});

// ---------------------------------------------------------------------------------------------
// Settings: its sections, one at a time beside their list. Those for sessions (B7) are Settings →
// Sessions, the Codex and Antigravity rows in Advanced → System, and the way there from the Sessions page.

/** Settings' sections: each one's name in the list, its address and the group it starts with. */
const SECTIONS = [
  ["General", "genel", "settings-general"],
  ["Sessions", "oturumlar", "settings-sessions"],
  ["Phone access", "telefon", "settings-phone"],
  ["Notifications", "bildirimler", "settings-notifications"],
  ["Keyboard shortcuts", "kisayollar", "settings-shortcuts"],
  ["Other tools", "araclar", "settings-meters"],
  ["Advanced", "gelismis", "settings-system"],
] as const;

for (const { width, colorScheme } of [
  { width: 1280, colorScheme: "light" },
  { width: 720, colorScheme: "dark" },
] as const)
  test.describe(`settings sections at ${width} px (${colorScheme})`, () => {
    test.use({ viewport: { width, height: 800 }, colorScheme });

    test(`settings sections: the list opens each on its own, by the pointer, the keys and its address, with nothing cut and nothing axe finds, at ${width} px`, async ({
      page,
    }) => {
      await open(page, "#/ayarlar/genel", "Settings", "&scenario=macos");
      const list = page.getByRole("tablist", { name: "Settings sections" });
      await expect(list.getByRole("tab")).toHaveText(
        SECTIONS.map(([name]) => name),
      );
      const panel = page.getByRole("tabpanel");
      for (const [name, tab, group] of SECTIONS) {
        await list.getByRole("tab", { name }).click();
        expect(new URL(page.url()).hash).toBe(`#/ayarlar/${tab}`);
        await expect(panel).toHaveCount(1);
        // At its top, wherever the one before was scrolled to.
        await expect
          .poll(() => page.locator("main").evaluate((el) => el.scrollTop))
          .toBe(0);
        await expect(
          panel.locator(`section[aria-labelledby="${group}"]`),
        ).toBeVisible();
        // The list stands beside the section, wherever that is scrolled to.
        const [names, rows] = [
          (await list.boundingBox())!,
          (await panel.boundingBox())!,
        ];
        expect(names.x + names.width).toBeLessThanOrEqual(rows.x);
        await page.locator("main").evaluate((el) => {
          el.scrollTop = el.scrollHeight;
        });
        await expect(list).toBeInViewport({ ratio: 1 });
        await expectNothingCut(panel, name);
        const serious = await seriousViolations(page);
        expect(serious, `${name}: ${JSON.stringify(serious)}`).toEqual([]);
        expect(
          await page
            .locator("main")
            .evaluate((el) => el.scrollWidth > el.clientWidth + 1),
        ).toBe(false);
      }
      // Up and Down go through the list, Enter opens; an address opens a section from anywhere.
      await page.keyboard.press("ArrowUp");
      await expect(
        list.getByRole("tab", { name: "Other tools" }),
      ).toBeFocused();
      await expect(list.getByRole("tab", { selected: true })).toHaveText(
        "Advanced",
      );
      await page.keyboard.press("Enter");
      const opened = list.getByRole("tab", { selected: true });
      await expect(opened).toHaveText("Other tools");
      await expect(opened).toBeFocused();
      expect(new URL(page.url()).hash).toBe("#/ayarlar/araclar");
      await page.evaluate(() => {
        location.hash = "#/ayarlar/bildirimler";
      });
      await expect(list.getByRole("tab", { selected: true })).toHaveText(
        "Notifications",
      );
      await page.goBack();
      await expect(list.getByRole("tab", { selected: true })).toHaveText(
        "Other tools",
      );
    });
  });

test("settings: what was typed into a field is saved when another section, or a page's key, takes the field away", async ({
  page,
}) => {
  await open(page, "#/ayarlar/telefon", "Settings");
  const section = (name: string) =>
    page.getByRole("tab", { name, exact: true }).click();
  const port = page.locator("#phone-port");
  const address = page.locator("#remote-notify-url");
  // The names are pressed with the focus still in the field.
  await port.fill("45999");
  await section("Notifications");
  await address.fill("https://ntfy.sh/relay-demo");
  await section("Phone access");
  await expect(port).toHaveValue("45999");
  await port.fill("46000");
  await page.keyboard.press("ControlOrMeta+3");
  await expect(
    page.getByRole("heading", { level: 1, name: "Accounts" }),
  ).toBeVisible();
  await page.keyboard.press("ControlOrMeta+,");
  await section("Notifications");
  await expect(address).toHaveValue("https://ntfy.sh/relay-demo");
  await section("Phone access");
  await expect(port).toHaveValue("46000");
});

/** Whether the page's own scroller (`<main>`) can be scrolled sideways. */
async function mainScrollsSideways(page: Page) {
  return page
    .locator("main")
    .evaluate((el) => el.scrollWidth > el.clientWidth + 1);
}

/**
 * How wide `target` would be at its narrowest (its min-content width) against how wide `<main>`
 * shows it: a group narrower than that can never make the page scroll sideways.
 */
async function narrowest(target: Locator) {
  return target.evaluate((el) => {
    const element = el as HTMLElement;
    const before = element.style.width;
    element.style.width = "min-content";
    const width = element.getBoundingClientRect().width;
    element.style.width = before;
    return { width, main: document.querySelector("main")!.clientWidth };
  });
}

for (const viewport of SIZES) {
  test(`settings sessions: the section fits with nothing cut, its select's list fits in the window, and axe finds nothing at ${viewport.width} px`, async ({
    page,
  }) => {
    await page.setViewportSize(viewport);
    // macOS, where keeping the Mac awake is offered.
    await open(page, "#/ayarlar/oturumlar", "Settings", "&scenario=macos");
    const window = { x: 0, y: 0, ...viewport };
    const group = page.locator('section[aria-labelledby="settings-sessions"]');
    await expect(group).toBeVisible();
    await expect(
      group.getByText("Keep this Mac awake while an agent works"),
    ).toBeVisible();
    // Which events notify is chosen with every other notification; one line here says which do.
    await expect(group.locator('[data-slot="sessions-notifying"]')).toHaveText(
      "Approvals, Questions and Failed turns",
    );
    await expectNothingCut(group, "sessions group");
    // The group never needs more width than the page has.
    const size = await narrowest(group);
    expect(size.width, JSON.stringify(size)).toBeLessThanOrEqual(size.main);
    const serious = await seriousViolations(page);
    expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);

    // The select's list: the four modes, never Full access, inside the window. The sample store
    // holds the default, Can edit.
    const select = page.locator("#sessions-default-access");
    await expect(select).toHaveText("Can edit");
    await select.click();
    const list = page.getByRole("listbox");
    await expect(list).toBeVisible();
    expect(inside(await settledBox(list), window)).toBe(true);
    await expect(list.getByRole("option")).toHaveText([
      "Read only",
      "Ask first",
      "Can edit",
      "Auto",
    ]);
    // The list itself. (While a Radix select is open it hides the rest of the page from screen
    // readers without taking its controls out of the Tab order, which axe calls
    // aria-hidden-focus: every select of the app does so, not this one alone.)
    const { violations } = await new AxeBuilder({ page })
      .include('[role="listbox"]')
      .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa"])
      .analyze();
    const listOpen = violations
      .filter((v) => v.impact === "serious" || v.impact === "critical")
      .map((v) => ({
        rule: v.id,
        targets: v.nodes.map((n) => n.target.join(" ")),
      }));
    expect(listOpen, JSON.stringify(listOpen, null, 2)).toEqual([]);
    // A choice is written, and the note under the select follows it.
    await list.getByRole("option", { name: "Ask first" }).click();
    await expect(select).toHaveText("Ask first");
    const notes = group.locator('[data-slot="default-access-notes"]');
    await expect(notes).toContainText(
      "Asks before every command and edit, reading included.",
    );
    const delegation = page.locator("#sessions-delegation");
    await expect(delegation).toHaveAttribute("aria-checked", "true");
    await delegation.click();
    await expect(delegation).toHaveAttribute("aria-checked", "false");
    // A switch keeps the choice made in the select, here and where the notifications are.
    await page.locator("#sessions-keep-awake").click();
    await expect(page.locator("#sessions-keep-awake")).toHaveAttribute(
      "aria-checked",
      "false",
    );
    await expect(select).toHaveText("Ask first");
    await expect(delegation).toHaveAttribute("aria-checked", "false");
    await group.getByRole("link", { name: "Notifications" }).click();
    expect(new URL(page.url()).hash).toBe("#/ayarlar/bildirimler");
    const events = page.locator(
      'section[aria-labelledby="settings-session-notifications"]',
    );
    // Titles in notifications: on by default, as notifications were before the setting.
    await expect(
      events.locator("#sessions-notification-titles"),
    ).toHaveAttribute("aria-checked", "true");
    await events.locator("#sessions-notify-finished").click();
    await expect(events.locator("#sessions-notify-finished")).toHaveAttribute(
      "aria-checked",
      "true",
    );
    await expectNothingCut(events, "the sessions' notifications");
    await page.getByRole("tab", { name: "Sessions" }).click();
    await expect(select).toHaveText("Ask first");
    await expect(group.locator('[data-slot="sessions-notifying"]')).toHaveText(
      "Approvals, Questions, Failed turns and Finished turns",
    );
    expect(await pageScrollsSideways(page)).toBe(false);
  });

  test(`settings sessions: the Codex and Antigravity rows keep their buttons in view with a long path, say a refusal and a change, and axe finds nothing at ${viewport.width} px`, async ({
    page,
  }) => {
    await page.setViewportSize(viewport);
    await open(page, "#/ayarlar/gelismis", "Settings");
    const system = page.locator('section[aria-labelledby="settings-system"]');
    const row = (agent: string) =>
      system.locator("div.border-t", {
        has: page.locator(`#sessions-cli-${agent}-label`),
      });
    // Read when the tab is shown; then Codex found at a long path, Antigravity not found.
    await expect(system.locator('[data-slot="cli-checking"]')).toHaveCount(0);
    await expect(row("codex")).toContainText("codex-cli 0.63.0");
    await expect(row("antigravity")).toContainText("Not found");
    const path = row("codex").locator('[data-slot="cli-path"]');
    await expect(path).toHaveAttribute(
      "title",
      "/Users/demo/.local/share/mise/installs/node/22.11.0/lib/node_modules/@openai/codex/bin/codex.js",
    );
    await expect(path).toContainText("…");
    // The path does not push the buttons out of view: the page does not scroll sideways, and
    // the buttons stay inside their row and the window.
    expect(await mainScrollsSideways(page)).toBe(false);
    const size = await narrowest(system);
    expect(size.width, JSON.stringify(size)).toBeLessThanOrEqual(size.main);
    for (const agent of ["codex", "antigravity"]) {
      await row(agent).scrollIntoViewIfNeeded();
      const rowBox = await row(agent).boundingBox();
      for (const slot of ["cli-check-again", "cli-choose"]) {
        const box = await row(agent)
          .locator(`[data-slot="${slot}"]`)
          .boundingBox();
        expect(rowBox !== null && inside(box, rowBox), `${agent} ${slot}`).toBe(
          true,
        );
        expect(
          box !== null && box.x + box.width <= viewport.width + 1,
          `${agent} ${slot}`,
        ).toBe(true);
      }
    }
    await expectNothingCut(system, "system group");
    const serious = await seriousViolations(page);
    expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);

    // Check again: the row checks, then shows what it read.
    await row("codex").locator('[data-slot="cli-check-again"]').click();
    await expect(row("codex").locator('[data-slot="cli-checking"]')).toHaveText(
      "Checking…",
    );
    await expect(
      row("codex").locator('[data-slot="cli-checking"]'),
    ).toHaveCount(0);
    await expect(row("codex")).toContainText("codex-cli 0.63.0");

    // The preview has no file dialog: Choose file asks for a path. A `.txt` is refused.
    page.once(
      "dialog",
      (dialog) => void dialog.accept("/Users/demo/notes.txt"),
    );
    await row("antigravity").locator('[data-slot="cli-choose"]').click();
    const refused = system.locator('[data-slot="cli-refused"]');
    await expect(refused).toHaveText(
      "That file cannot be run. Choose the CLI file itself.",
    );
    await expectNothingCut(system, "system group with a refusal");
    const withRefusal = await seriousViolations(page);
    expect(withRefusal, JSON.stringify(withRefusal, null, 2)).toEqual([]);

    // A good one is kept: the row says when it is used, and offers to go back.
    page.once("dialog", (dialog) => void dialog.accept("/Users/demo/bin/agy"));
    await row("antigravity").locator('[data-slot="cli-choose"]').click();
    await expect(refused).toHaveCount(0);
    await expect(row("antigravity")).toContainText(
      "Used from the next message on.",
    );
    await expect(row("antigravity")).toContainText("agy 1.4.2");
    const useFound = row("antigravity").locator('[data-slot="cli-use-found"]');
    await expect(useFound).toHaveText("Use the one Relay finds");
    await expectNothingCut(system, "system group with a chosen CLI");
    const withChosen = await seriousViolations(page);
    expect(withChosen, JSON.stringify(withChosen, null, 2)).toEqual([]);
    await useFound.click();
    await expect(useFound).toHaveCount(0);
    await expect(row("antigravity")).toContainText("Not found");
    expect(await pageScrollsSideways(page)).toBe(false);
    expect(await mainScrollsSideways(page)).toBe(false);
  });
}

/**
 * Every control of `surface` that Tab can reach, in the page's Tab order from `first`: each must
 * be reached, none skipped. Returns the controls it did not reach.
 */
async function tabMisses(page: Page, surface: Locator, first: Locator) {
  const ids = await surface.evaluate((root) => {
    const controls = [
      ...root.querySelectorAll<HTMLElement>(
        'button:not([disabled]), input:not([disabled]), [role="switch"]:not([disabled]), a[href]',
      ),
    ].filter((el) => el.tabIndex >= 0 && el.getClientRects().length > 0);
    controls.forEach((el, i) => el.setAttribute("data-tab-check", String(i)));
    return controls.map((_, i) => String(i));
  });
  await first.focus();
  const reached = new Set<string>();
  for (let i = 0; i < ids.length * 2 + 4 && reached.size < ids.length; i += 1) {
    const at = await page.evaluate(() =>
      document.activeElement?.getAttribute("data-tab-check"),
    );
    if (at) reached.add(at);
    await page.keyboard.press("Tab");
  }
  return ids.filter((id) => !reached.has(id));
}

/** The QR code's drawing: its modules and its size on screen. */
async function qrDrawn(qr: Locator) {
  const path = (await qr.locator("path").getAttribute("d")) ?? "";
  const box = await qr.boundingBox();
  return { runs: (path.match(/M/g) ?? []).length, width: box?.width ?? 0 };
}

for (const viewport of SIZES) {
  test(`settings phone: the Phone access section fits with nothing cut, its QR codes are drawn, every control is reached by Tab, and axe finds nothing at ${viewport.width} px`, async ({
    page,
  }) => {
    await page.setViewportSize(viewport);
    await open(page, "#/ayarlar/telefon", "Settings");
    const group = page.locator('section[aria-labelledby="settings-phone"]');
    await expect(group).toBeVisible();
    // Tailscale is read when the group is shown: checking, then the sample's ready name.
    await expect(group.locator('[data-slot="phone-checking"]')).toHaveCount(0);
    await expect(group.locator('[data-slot="phone-tailscale"]')).toHaveText(
      "Tailscale runs, and this Mac’s name is demo-mac.example-tailnet.ts.net.",
    );
    await expect(group.locator('[data-slot="phone-address"]')).toHaveText(
      "https://demo-mac.example-tailnet.ts.net/",
    );
    await expect(group.locator('[data-slot="phone-serve-command"]')).toHaveText(
      "tailscale serve --bg --https=443 http://127.0.0.1:8318",
    );
    await expect(group.locator('[data-slot="phone-device"]')).toHaveCount(2);
    await expect(
      group.locator('[data-slot="phone-project"]').first(),
    ).toBeVisible();
    // The address's QR code: drawn, and large enough to scan.
    const qr = group.locator('[data-slot="qr-code"]');
    await expect(qr).toHaveCount(1);
    await expect(qr).toHaveAttribute(
      "aria-label",
      "QR code of the address for your phone",
    );
    const drawn = await qrDrawn(qr);
    expect(drawn.runs, JSON.stringify(drawn)).toBeGreaterThan(50);
    expect(drawn.width, JSON.stringify(drawn)).toBeGreaterThanOrEqual(150);
    await expectNothingCut(group, "phone group");
    const size = await narrowest(group);
    expect(size.width, JSON.stringify(size)).toBeLessThanOrEqual(size.main);
    const serious = await seriousViolations(page);
    expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);

    // Pair a device: the code, the address with it, a countdown and a second QR code.
    await group.locator('[data-slot="phone-pair"]').click();
    const pairing = group.locator('[data-slot="phone-pairing"]');
    await expect(pairing).toBeVisible();
    await expect(pairing.locator('[data-slot="phone-code"]')).toHaveText(
      /^[A-Z2-9]{20}$/,
    );
    const code =
      (await pairing.locator('[data-slot="phone-code"]').textContent()) ?? "";
    await expect(
      pairing.locator('[data-slot="phone-pair-address"]'),
    ).toHaveText(`https://demo-mac.example-tailnet.ts.net/pair#${code}`);
    // The clock is held still: the countdown stays at its start.
    await expect(pairing.locator('[data-slot="phone-countdown"]')).toHaveText(
      "Ends in 5:00",
    );
    await expect(qr).toHaveCount(2);
    const pairQr = await qrDrawn(qr.nth(1));
    expect(pairQr.runs, JSON.stringify(pairQr)).toBeGreaterThan(50);
    expect(pairQr.width, JSON.stringify(pairQr)).toBeGreaterThanOrEqual(150);
    await expect(group.locator('[data-slot="phone-pair"]')).toHaveText(
      "New code",
    );
    await expectNothingCut(group, "phone group with a code");
    const withCode = await seriousViolations(page);
    expect(withCode, JSON.stringify(withCode, null, 2)).toEqual([]);

    // Every control of the group is reached by Tab.
    const missed = await tabMisses(page, group, page.locator("#phone-enabled"));
    expect(missed, "controls Tab did not reach").toEqual([]);

    // A work account asks first; Cancel leaves it closed, yes opens it.
    const work = group.locator('[data-slot="phone-account"]', {
      hasText: "Studio",
    });
    const workSwitch = work.locator('[role="switch"]');
    await expect(workSwitch).toHaveAttribute("aria-checked", "false");
    await workSwitch.click();
    const question = page.locator('[data-slot="phone-work-dialog"]');
    await expect(question).toBeVisible();
    await expect(question).toContainText(
      "This is a work account. Using it from a phone may need your organisation’s agreement.",
    );
    expect(
      inside(await settledBox(question), { x: 0, y: 0, ...viewport }),
    ).toBe(true);
    const inDialog = await seriousViolations(page);
    expect(inDialog, JSON.stringify(inDialog, null, 2)).toEqual([]);
    await question.getByRole("button", { name: "Cancel" }).click();
    await expect(question).toHaveCount(0);
    await expect(workSwitch).toHaveAttribute("aria-checked", "false");
    await workSwitch.click();
    await page.locator('[data-slot="phone-work-confirm"]').click();
    await expect(question).toHaveCount(0);
    await expect(workSwitch).toHaveAttribute("aria-checked", "true");

    // Remove asks first.
    await group.getByRole("button", { name: "Remove iPhone" }).click();
    const remove = page.locator('[data-slot="phone-remove-dialog"]');
    await expect(remove).toBeVisible();
    await expect(remove).toContainText("Remove iPhone?");
    await remove.getByRole("button", { name: "Cancel" }).click();
    await expect(remove).toHaveCount(0);
    await expect(group.locator('[data-slot="phone-device"]')).toHaveCount(2);
    // The group never needs more width than the page has.
    expect(await pageScrollsSideways(page)).toBe(false);
    const after = await narrowest(group);
    expect(after.width, JSON.stringify(after)).toBeLessThanOrEqual(after.main);
  });

  test(`settings notifications: the phone and webhook rows with the sessions' events and the title projects fit with nothing cut, and axe finds nothing at ${viewport.width} px`, async ({
    page,
  }) => {
    await page.setViewportSize(viewport);
    await open(page, "#/ayarlar/bildirimler", "Settings");
    const group = page.locator(
      'section[aria-labelledby="settings-remote-notify"]',
    );
    const sessions = group.locator('[data-slot="remote-notify-sessions"]');
    const titles = group.locator('[data-slot="remote-notify-titles"]');
    await sessions.scrollIntoViewIfNeeded();
    // Off and waiting for an address; the note about devices is there from the start.
    for (const key of [
      "sessionApproval",
      "sessionAnswer",
      "sessionFailure",
      "sessionFinished",
    ]) {
      await expect(group.locator(`#remote-notify-${key}`)).not.toBeChecked();
      await expect(group.locator(`#remote-notify-${key}`)).toBeDisabled();
    }
    await expect(
      sessions.locator('[data-slot="remote-notify-not-a-device"]'),
    ).toHaveText(
      "An ntfy topic or a webhook is not a paired device: removing a device does not stop these posts. Only turning them off here does.",
    );
    await expect(titles).toHaveCount(0);
    // The link to the phone page: off, and waiting for an address like the events.
    const phoneLink = group.locator("#remote-notify-phone-link");
    await expect(phoneLink).not.toBeChecked();
    await expect(phoneLink).toBeDisabled();
    await expect(
      sessions.locator('[data-slot="remote-notify-phone-link"]'),
    ).toContainText(
      "The link shows this Mac’s Tailscale name to the ntfy server or the webhook’s receiver.",
    );
    // An address saved (the preview's store keeps it), then one session event on.
    const url = group.locator("#remote-notify-url");
    await url.fill("https://ntfy.sh/relay-demo");
    await url.press("Enter");
    const approval = group.locator("#remote-notify-sessionApproval");
    await expect(approval).toBeEnabled();
    await approval.check();
    await expect(approval).toBeChecked();
    // The others stay as they were.
    await expect(
      group.locator("#remote-notify-sessionFinished"),
    ).not.toBeChecked();
    await expect(group.locator("#remote-notify-limit")).toBeChecked();
    await expect(phoneLink).toBeEnabled();
    await phoneLink.check();
    await expect(phoneLink).toBeChecked();
    // The engine's projects, each with its switch, all off.
    await expect(titles).toBeVisible();
    await expect(titles.getByRole("heading")).toHaveText(
      "Include the session’s title",
    );
    const project = titles.locator('[data-slot="remote-notify-title-project"]');
    await expect(project.first()).toBeVisible();
    const first = project.first().getByRole("switch");
    await expect(first).toHaveAttribute("aria-checked", "false");
    await first.click();
    await expect(first).toHaveAttribute("aria-checked", "true");
    await expectNothingCut(group, "notifications group");
    const size = await narrowest(group);
    expect(size.width, JSON.stringify(size)).toBeLessThanOrEqual(size.main);
    const serious = await seriousViolations(page);
    expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);
    // Every session event off again: the list goes.
    await approval.uncheck();
    await expect(titles).toHaveCount(0);
  });
}

test("sessions settings: Session settings… at the list's foot opens Settings → Sessions", async ({
  page,
}) => {
  await open(page, "#/oturumlar", "Sessions");
  await page.getByRole("button", { name: "Session settings…" }).click();
  await expect(
    page.getByRole("heading", { level: 1, name: "Settings", exact: true }),
  ).toBeVisible();
  expect(new URL(page.url()).hash).toBe("#/ayarlar/oturumlar");
  await expect(
    page.locator('section[aria-labelledby="settings-sessions"]'),
  ).toBeInViewport();
  await expect(page.getByRole("tab", { selected: true })).toHaveText(
    "Sessions",
  );
});

test("sessions settings: a new session starts in Can edit as before, and in the mode chosen in Settings once one is", async ({
  page,
}) => {
  await open(page, "#/oturumlar", "Sessions");
  const chip = page.locator('[data-slot="composer"] [data-slot="access-chip"]');
  // A project with no remembered choice, and the setting as a store from before it reads.
  await expect(chip).toHaveAttribute("data-access-mode", "edit");
  await expect(chip).toContainText("Can edit");
  await page.getByRole("button", { name: "Session settings…" }).click();
  const select = page.locator("#sessions-default-access");
  await expect(select).toHaveText("Can edit");
  await select.click();
  await page.getByRole("option", { name: "Ask first" }).click();
  await expect(select).toHaveText("Ask first");
  // Back to Sessions in the same page (a reload would start the preview's settings over).
  await page.evaluate(() => {
    window.location.hash = "#/oturumlar";
  });
  await expect(chip).toHaveAttribute("data-access-mode", "ask");
  await expect(chip).toContainText("Ask first");
});

test("sessions images: the paperclip follows an agent's capabilities when they change, with no reload", async ({
  page,
}) => {
  await open(page, "#/oturumlar", "Sessions");
  await openThread(page, /Review checkout layout/);
  const attach = page.locator('[data-slot="composer-attach"]');
  await expect(attach).not.toHaveAttribute("aria-disabled", "true");
  // The demo's `images` word changes what Codex takes and sends `agents-changed`.
  await sendMessage(page, "images codex off");
  await expect(attach).toHaveAttribute("aria-disabled", "true");
  await expect(attach).toHaveAccessibleDescription(
    "This agent does not take images.",
  );
  await sendMessage(page, "images codex on");
  await expect(attach).not.toHaveAttribute("aria-disabled", "true");
  await expect(page.locator('[data-slot="thread-header"]')).toContainText(
    "Review checkout layout",
  );
});

// --- The phone page (phone.html) -------------------------------------------------------------

const PHONE_SIZES = [
  { width: 390, height: 844 },
  { width: 430, height: 932 },
] as const;

/**
 * A screenshot of the phone page, kept with the test's results for the reviewer to look at; it is
 * compared with nothing (no baseline is recorded before a reviewer has seen it).
 */
async function shoot(page: Page, testInfo: TestInfo, name: string) {
  const path = testInfo.outputPath(name);
  await page.screenshot({ path });
  await testInfo.attach(name, { path, contentType: "image/png" });
}

/** A phone's touch screen in Chromium: coarse pointer, no hover. */
const PHONE_DEVICE = { isMobile: true, hasTouch: true, deviceScaleFactor: 1 };

/**
 * Watches the phone page for what its policy refuses (crates/relay-agents/src/http.rs
 * `PAGE_POLICY`): a `<style>` or `<script>` element added by anything but the dev server's own
 * styles (which the built page does not have), and any reported policy violation.
 */
async function watchPolicy(page: Page) {
  await page.addInitScript(() => {
    const found: string[] = [];
    (window as unknown as { __policy: string[] }).__policy = found;
    document.addEventListener("securitypolicyviolation", (event) =>
      found.push(`violation ${event.violatedDirective} ${event.blockedURI}`),
    );
    new MutationObserver((records) => {
      for (const record of records)
        for (const node of record.addedNodes) {
          if (!(node instanceof Element)) continue;
          const tag = node.tagName.toLowerCase();
          if (tag === "style" && !node.hasAttribute("data-vite-dev-id"))
            found.push(
              `style element: ${(node.textContent ?? "").slice(0, 80)}`,
            );
          if (tag === "script" && !(node as HTMLScriptElement).src)
            found.push(
              `inline script: ${(node.textContent ?? "").slice(0, 80)}`,
            );
        }
    }).observe(document, { childList: true, subtree: true });
  });
}

async function policyFindings(page: Page): Promise<string[]> {
  return page.evaluate(
    () => (window as unknown as { __policy: string[] }).__policy,
  );
}

/** Opens the phone page over the in-memory engine, as a paired phone sees it. */
async function openPhone(page: Page) {
  await watchPolicy(page);
  await page.clock.setFixedTime(NOW);
  await page.goto("/phone.html?demo");
  await expect(page.locator('[data-slot="sessions-layout"]')).toBeVisible({
    timeout: 15_000,
  });
  await page.waitForLoadState("networkidle");
  await page.evaluate(() => document.fonts.ready);
}

/**
 * Every control drawn in `surface` that is smaller than 44 × 44 px (links and rows: 44 px tall),
 * and every field whose text is below 16 px.
 */
async function touchProblems(surface: Locator): Promise<string[]> {
  return surface.evaluate((root) => {
    const problems: string[] = [];
    const shown = (el: Element) => {
      const rect = el.getBoundingClientRect();
      const style = getComputedStyle(el);
      return (
        rect.width > 1 &&
        rect.height > 1 &&
        style.visibility !== "hidden" &&
        !el.closest(".sr-only")
      );
    };
    const label = (el: Element) =>
      `${el.tagName.toLowerCase()}[${el.getAttribute("data-slot") ?? ""}] “${(el.getAttribute("aria-label") ?? el.textContent ?? "").trim().slice(0, 40)}”`;
    for (const el of root.querySelectorAll(
      'button, [role="button"], [role="menuitem"], [role="menuitemcheckbox"], [role="menuitemradio"], [role="option"], [role="tab"], [role="radio"], select, a[data-slot]',
    )) {
      if (!shown(el)) continue;
      const rect = el.getBoundingClientRect();
      const wide = el.matches('button, [role="button"]');
      if (rect.height < 43.5 || (wide && rect.width < 43.5))
        problems.push(
          `${label(el)} ${Math.round(rect.width)}×${Math.round(rect.height)}`,
        );
    }
    for (const el of root.querySelectorAll("input, textarea, select")) {
      if (!shown(el)) continue;
      const type = el.getAttribute("type");
      if (type === "checkbox" || type === "radio" || type === "file") continue;
      const size = parseFloat(getComputedStyle(el).fontSize);
      if (size < 16) problems.push(`${label(el)} text ${size}px`);
    }
    return problems;
  });
}

/** What the phone page must hold on every surface: nothing cut, axe clean, controls for a finger. */
async function expectPhoneSurface(page: Page, surface: Locator, what: string) {
  await expectNothingCut(surface, what);
  expect(await touchProblems(surface), what).toEqual([]);
  const serious = await seriousViolations(page);
  expect(serious, `${what}: ${JSON.stringify(serious, null, 2)}`).toEqual([]);
}

for (const size of PHONE_SIZES) {
  for (const colorScheme of ["light", "dark"] as const) {
    test.describe(`phone page ${size.width}×${size.height} ${colorScheme}`, () => {
      test.use({ viewport: size, colorScheme, ...PHONE_DEVICE });

      test("phone page: new session, list, thread and a picker show nothing cut, pass axe and fit a finger, under the page's policy", async ({
        page,
      }, testInfo) => {
        await openPhone(page);
        const root = page.locator('[data-slot="phone-root"]');
        // The page fills the screen and never scrolls sideways.
        expect(await pageScrollsSideways(page)).toBe(false);
        await shoot(
          page,
          testInfo,
          `phone-new-${size.width}-${colorScheme}.png`,
        );
        await expectPhoneSurface(page, root, "new session");

        // The list is a drawer.
        await page.getByRole("button", { name: "Open sessions list" }).click();
        const drawer = page.locator(
          '[data-slot="sheet-content"][data-side="left"]',
        );
        await expect(drawer).toBeVisible();
        await shoot(
          page,
          testInfo,
          `phone-list-${size.width}-${colorScheme}.png`,
        );
        await expectPhoneSurface(page, drawer, "list drawer");
        await drawer.getByRole("link").first().click();
        await expect(drawer).toHaveCount(0);
        await expect(page.locator('[data-slot="thread-header"]')).toBeVisible();
        await shoot(
          page,
          testInfo,
          `phone-thread-${size.width}-${colorScheme}.png`,
        );
        await expectPhoneSurface(page, root, "thread");

        // A picker is a bottom sheet.
        await page
          .locator('[data-slot="composer-chips"] button')
          .first()
          .click();
        const sheet = page.locator(
          '[data-slot="sheet-content"][data-side="bottom"]',
        );
        await expect(sheet).toBeVisible();
        await shoot(
          page,
          testInfo,
          `phone-picker-${size.width}-${colorScheme}.png`,
        );
        await expectPhoneSurface(page, sheet, "picker sheet");
        await page.keyboard.press("Escape");

        expect(await policyFindings(page)).toEqual([]);
      });
    });
  }
}

test.describe("phone page", () => {
  test.use({ viewport: PHONE_SIZES[0], ...PHONE_DEVICE });

  test("phone page: commands left running and a continuation at the renewal fit a finger, pass axe and are cut nowhere", async ({
    page,
  }) => {
    await openPhone(page);
    const root = page.locator('[data-slot="phone-root"]');
    const openSession = async (name: RegExp) => {
      await page.getByRole("button", { name: "Open sessions list" }).click();
      const drawer = page.locator(
        '[data-slot="sheet-content"][data-side="left"]',
      );
      await drawer.getByRole("link", { name }).click();
      await expect(drawer).toHaveCount(0);
    };

    await openSession(/Review checkout layout/);
    const commands = page.locator(
      '[data-slot="thread-header"] [data-slot="background-commands"]',
    );
    await expect(commands).toBeVisible();
    await expect(commands).toHaveAttribute("title", "2 commands still running");
    await expectPhoneSurface(page, root, "commands left running");
    await commands
      .getByRole("button", { name: "Stop the commands still running" })
      .click();
    await expect(commands).toHaveCount(0);

    await openSession(/Generate product copy/);
    const banner = page.locator('[data-slot="failure-banner"]');
    await banner
      .getByRole("button", { name: "Continue when it renews" })
      .click();
    await expect(banner.locator('[data-slot="continue-at"]')).toContainText(
      /^Continues at \d{2}:\d{2}/,
    );
    await expectPhoneSurface(page, root, "a scheduled continuation");
  });

  test("phone page: a session that gave work and its sub-session fit a finger, pass axe and are cut nowhere", async ({
    page,
  }, testInfo) => {
    await openPhone(page);
    const root = page.locator('[data-slot="phone-root"]');
    const drawer = page.locator(
      '[data-slot="sheet-content"][data-side="left"]',
    );
    await page.getByRole("button", { name: "Open sessions list" }).click();
    await drawer.getByRole("link", { name: /Simplify the cart page/ }).click();
    await expect(drawer).toHaveCount(0);
    const open = page.locator('[data-slot="delegation-open"]');
    await expect(open).toHaveCount(3);
    await shoot(page, testInfo, "phone-delegating.png");
    await expectPhoneSurface(page, root, "a session that gave work");
    await page.getByRole("button", { name: "Open sessions list" }).click();
    await expect(drawer.locator('[data-slot="sub-sessions"] a')).toHaveCount(2);
    await expectPhoneSurface(page, drawer, "the list with sub-sessions");
    await page.keyboard.press("Escape");
    await expect(drawer).toHaveCount(0);
    await open.last().click();
    await expect(
      page.getByRole("button", { name: /^Back to the session that gave/ }),
    ).toBeVisible();
    await shoot(page, testInfo, "phone-sub-session.png");
    await expectPhoneSurface(page, root, "a sub-session");
  });

  test("phone page: a session row's menu, opened with a long press, keeps the page's type and fits a finger", async ({
    page,
  }) => {
    await openPhone(page);
    await page.getByRole("button", { name: "Open sessions list" }).click();
    const drawer = page.locator(
      '[data-slot="sheet-content"][data-side="left"]',
    );
    // Chrome on a phone sends `contextmenu` for a long press.
    await drawer
      .locator('[data-slot="thread-row"]')
      .first()
      .dispatchEvent("contextmenu", { clientX: 120, clientY: 200 });
    const menu = page.locator('[data-slot="thread-row-menu"]');
    await expect(menu).toBeVisible();
    const { width, height } = PHONE_SIZES[0];
    expect(inside(await settledBox(menu), { x: 0, y: 0, width, height })).toBe(
      true,
    );
    await expectPhoneSurface(page, menu, "a row's menu");
    const type = await menu
      .getByRole("menuitem")
      .evaluateAll((items) => [
        ...new Set(items.map((item) => getComputedStyle(item).fontSize)),
      ]);
    expect(type).toEqual(["16px"]);
  });

  test("phone page: a phone gets no adding or removing of projects, no folder picker, no continuing a session started elsewhere and no settings", async ({
    page,
  }) => {
    await openPhone(page);
    await page.getByRole("button", { name: "Open sessions list" }).click();
    const drawer = page.locator(
      '[data-slot="sheet-content"][data-side="left"]',
    );
    await expect(
      drawer.locator('[data-slot="project-group"]').first(),
    ).toBeVisible();
    // No project menu at all: it would hold only Continue and Remove.
    await expect(drawer.getByRole("button", { name: / actions$/ })).toHaveCount(
      0,
    );
    await expect(drawer.getByText("Remove project")).toHaveCount(0);
    await expect(
      drawer.getByRole("button", { name: "Add project" }),
    ).toHaveCount(0);
    // The phone mark is the desktop's: every project a phone sees is open to it.
    await expect(
      drawer.locator('[data-slot="project-phone-mark"]'),
    ).toHaveCount(0);
    await expect(
      drawer.getByRole("button", { name: /Session settings/ }),
    ).toHaveCount(0);
    await drawer.getByRole("button", { name: "Filter sessions" }).click();
    await expect(
      page.getByRole("menuitemcheckbox", { name: "Show archived" }),
    ).toBeVisible();
  });
});

interface FakeEngine {
  /** How the device gate answers: paired, not paired (401). */
  paired: boolean;
  /** How the event stream answers while paired. */
  events: "open" | "down";
  /** The codes that pair. */
  goodCode: string;
  paired_name?: string;
}

/** A stand-in for the engine behind the phone page: the device gate, the calls and the stream. */
async function fakeEngine(page: Page, engine: FakeEngine) {
  const notPaired = {
    status: 401,
    contentType: "application/json",
    body: JSON.stringify({
      error: { code: "forbidden", message: "This device is not paired." },
    }),
  };
  await page.route("**/api/v2/**", async (route) => {
    const request = route.request();
    const path = new URL(request.url()).pathname;
    expect(request.headers()["x-relay-sessions"]).toBe("1");
    if (path === "/api/v2/pair") {
      const { code, name } = request.postDataJSON() as {
        code: string;
        name: string;
      };
      if (code !== engine.goodCode)
        return route.fulfill({
          status: 401,
          contentType: "application/json",
          body: JSON.stringify({
            error: {
              code: "forbidden",
              message: "That pairing code is not valid any more.",
            },
          }),
        });
      engine.paired = true;
      engine.paired_name = name;
      return route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({ result: { device: { id: "d1", name } } }),
      });
    }
    if (!engine.paired) return route.fulfill(notPaired);
    if (path === "/api/v2/events") {
      if (engine.events === "down") return route.fulfill({ status: 503 });
      return route.fulfill({
        status: 200,
        contentType: "text/event-stream",
        body: ": ping\n\n",
      });
    }
    const { method } = request.postDataJSON() as { method: string };
    const results: Record<string, unknown> = {
      "state.get": {
        projects: [],
        threads: [],
        cursor: { epoch: "e1", seq: 0 },
      },
      "agents.get": { agents: [] },
      "limits.get": { limits: [] },
    };
    if (method in results)
      return route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({ result: results[method] }),
      });
    return route.fulfill({
      status: 404,
      contentType: "application/json",
      body: JSON.stringify({
        error: { code: "not-found", message: "Not found." },
      }),
    });
  });
}

test.describe("phone pairing", () => {
  test.use({
    viewport: PHONE_SIZES[0],
    ...PHONE_DEVICE,
    userAgent:
      "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1",
  });

  test("phone pairing: a code in the fragment is filled in and cleared from the address, a refused code says how to get a new one, and pairing opens the page", async ({
    page,
  }, testInfo) => {
    const engine: FakeEngine = {
      paired: false,
      events: "open",
      goodCode: "c0ffee",
    };
    await fakeEngine(page, engine);
    await watchPolicy(page);
    await page.goto("/phone.html#0ld0c0de");
    const pair = page.locator('[data-slot="phone-pair"]');
    await expect(pair).toBeVisible();
    await expect(
      page.getByRole("heading", { name: "Pair this device" }),
    ).toBeVisible();
    expect(new URL(page.url()).hash).toBe("");
    await expect(page.locator('[data-slot="phone-pair-code"]')).toHaveValue(
      "0ld0c0de",
    );
    // The name is suggested from the browser.
    await expect(page.locator('[data-slot="phone-pair-name"]')).toHaveValue(
      "iPhone",
    );
    await shoot(page, testInfo, "phone-pair-390.png");
    await expectPhoneSurface(page, pair, "pairing screen");

    await page.locator('[data-slot="phone-pair-submit"]').click();
    const error = page.locator('[data-slot="phone-pair-error"]');
    await expect(error).toContainText(
      "That pairing code is not valid any more.",
    );
    await expect(error).toContainText(
      "To get a new code, open Settings → Phone access → Pair a device on your Mac.",
    );
    expect(engine.paired).toBe(false);
    await shoot(page, testInfo, "phone-pair-refused-390.png");
    await expectPhoneSurface(page, pair, "pairing screen with a refused code");

    await page.locator('[data-slot="phone-pair-code"]').fill(" C0FFEE ");
    await page.locator('[data-slot="phone-pair-name"]').fill("Ada’s iPhone");
    await page.locator('[data-slot="phone-pair-submit"]').click();
    await expect(page.locator('[data-slot="sessions-layout"]')).toBeVisible();
    expect(engine.paired_name).toBe("Ada’s iPhone");
    expect(await policyFindings(page)).toEqual([]);
  });

  test("phone pairing: a device removed on the Mac loses the page and what it kept, and is asked to pair again", async ({
    page,
  }) => {
    const engine: FakeEngine = {
      paired: true,
      events: "open",
      goodCode: "c0ffee",
    };
    await fakeEngine(page, engine);
    await page.goto("/phone.html");
    await expect(page.locator('[data-slot="sessions-layout"]')).toBeVisible();
    await page.evaluate(() =>
      localStorage.setItem("relay-sessions-test", "kept"),
    );
    // Removed on the Mac: the stream's next connection is refused as not paired.
    engine.paired = false;
    await expect(page.locator('[data-slot="phone-pair"]')).toBeVisible({
      timeout: 15_000,
    });
    await expect(page.locator('[data-slot="phone-gone"]')).toHaveText(
      "This device is not paired any more.",
    );
    await expect(page.locator('[data-slot="sessions-layout"]')).toHaveCount(0);
    expect(await page.evaluate(() => localStorage.length)).toBe(0);
  });

  test("phone page: while the stream reconnects a slim line says Reconnecting…, and it goes once the stream is back", async ({
    page,
  }) => {
    const engine: FakeEngine = {
      paired: true,
      events: "down",
      goodCode: "c0ffee",
    };
    await fakeEngine(page, engine);
    await page.goto("/phone.html");
    await expect(page.locator('[data-slot="sessions-layout"]')).toBeVisible();
    const line = page.locator('[data-slot="connection-line"]');
    await expect(line).toHaveText("Reconnecting…", { timeout: 10_000 });
    const box = await line.boundingBox();
    expect(box?.height).toBeLessThanOrEqual(32);
    // The stream answers again (here it ends at once and is opened again: the line stays away).
    engine.events = "open";
    await expect(line).toHaveCount(0, { timeout: 10_000 });
  });

  test("phone pairing: a browser that is not paired sees the pairing screen, not the page", async ({
    page,
  }) => {
    await fakeEngine(page, {
      paired: false,
      events: "open",
      goodCode: "c0ffee",
    });
    await page.goto("/phone.html");
    await expect(page.locator('[data-slot="phone-pair"]')).toBeVisible();
    await expect(page.locator('[data-slot="phone-pair-code"]')).toHaveValue("");
    await expect(
      page.locator('[data-slot="phone-pair-submit"]'),
    ).toBeDisabled();
    await expect(page.locator('[data-slot="sessions-layout"]')).toHaveCount(0);
  });
});

// The menu bar panel at its own 360 px width, with the demo engine's sessions: two wait for the
// owner, three failed, one finished unread, and some work.
for (const colorScheme of ["light", "dark"] as const) {
  test.describe(`panel sessions (${colorScheme})`, () => {
    test.use({ viewport: { width: 360, height: 900 }, colorScheme });

    test("the sessions summary shows above the accounts, axe finds nothing, and nothing is cut at 360 px", async ({
      page,
    }) => {
      await page.clock.setFixedTime(NOW);
      await page.goto("/panel.html");
      const section = page.locator('[data-slot="panel-sessions"]');
      await expect(section).toBeVisible({ timeout: 15_000 });
      await page.evaluate(() => document.fonts.ready);
      const counts = section.locator('[data-slot="panel-sessions-counts"]');
      await expect(counts).toContainText("2 need you");
      await expect(counts).toContainText("3 failed");
      await expect(counts).toContainText("1 unread");
      await expect(counts).toContainText("working");
      // The waiting sessions first, then the failed ones; each Open names its session.
      const rows = section.locator('[data-slot="panel-session-row"]');
      await expect(rows).toHaveCount(5);
      await expect(rows.first().locator("[data-state-mark]")).toHaveAttribute(
        "data-state-mark",
        /^waiting-/,
      );
      await expect(rows.last().locator("[data-state-mark]")).toHaveAttribute(
        "data-state-mark",
        "failed",
      );
      await expect(
        section.getByRole("button", { name: /^Open .+/ }),
      ).toHaveCount(5);
      // It comes before the providers and their accounts.
      const sectionBox = await settledBox(section);
      const providers = await page.getByRole("tablist").first().boundingBox();
      expect(providers).not.toBeNull();
      expect(
        (sectionBox?.y ?? 0) + (sectionBox?.height ?? 0),
      ).toBeLessThanOrEqual(providers?.y ?? 0);
      expect(
        inside(sectionBox, { x: 0, y: 0, width: 360, height: 10_000 }),
      ).toBe(true);
      await expectNothingCut(section, "panel sessions");
      // Every control in it is reached by the keyboard.
      await rows.first().getByRole("button").focus();
      await expect(rows.first().getByRole("button")).toBeFocused();
      // The scan covers this section: the account rows below have findings of their own.
      const { violations } = await new AxeBuilder({ page })
        .include('[data-slot="panel-sessions"]')
        .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa"])
        .analyze();
      const serious = violations
        .filter((v) => v.impact === "serious" || v.impact === "critical")
        .map((v) => ({ rule: v.id, targets: v.nodes.map((n) => n.target) }));
      expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);
    });
  });
}

// The Sessions page's command palette at desktop width, in both color schemes: ⌘K opens it over
// the page, a session opens from it, and Esc gives the focus back.
for (const colorScheme of ["light", "dark"] as const) {
  test.describe(`sessions command palette (${colorScheme})`, () => {
    test.use({ viewport: { width: 1280, height: 800 }, colorScheme });

    test("the palette opens on ⌘K inside the window, axe finds nothing, nothing is cut, a session opens from it, and Esc gives the focus back", async ({
      page,
    }, testInfo) => {
      await open(page, "#/oturumlar", "Sessions");
      await openThread(page, /Add sessions client and store/);
      const textarea = page.locator('[data-slot="composer"] textarea');
      await textarea.focus();
      await page.keyboard.press("ControlOrMeta+k");
      const palette = page.locator('[data-slot="command-palette"]');
      await expect(palette).toBeVisible();
      const input = page.locator('[data-slot="command-palette-input"]');
      await expect(input).toBeFocused();
      const items = palette.locator('[data-slot="command-palette-item"]');
      await expect(items.first()).toContainText("New session");
      await expect(
        palette.getByRole("option", { name: /Archive this session/ }),
      ).toBeVisible();
      expect(
        inside(await settledBox(palette), {
          x: 0,
          y: 0,
          width: 1280,
          height: 800,
        }),
      ).toBe(true);
      await expectNothingCut(palette, "command palette");
      const serious = await seriousViolations(page);
      expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);
      await page.screenshot({
        path: testInfo.outputPath(`command-palette-${colorScheme}.png`),
      });

      // Typed words find a session; Enter opens it.
      await input.fill("clean build");
      await expect(items.first()).toContainText("Clean build caches");
      await expect(items.last()).toContainText(
        "Search the sessions for “clean build”",
      );
      await page.keyboard.press("Enter");
      await expect(palette).toHaveCount(0);
      await expect(page.locator('[data-slot="thread-header"]')).toContainText(
        "Clean build caches",
      );

      // Esc closes it and gives the focus back to where it was.
      await textarea.focus();
      await page.keyboard.press("ControlOrMeta+k");
      await expect(palette).toBeVisible();
      await page.keyboard.press("Escape");
      await expect(palette).toHaveCount(0);
      await expect(textarea).toBeFocused();

      // ⌘F focuses the list's search.
      await page.keyboard.press("ControlOrMeta+f");
      await expect(page.locator('[data-slot="thread-search"]')).toBeFocused();
      expect(await pageScrollsSideways(page)).toBe(false);
    });
  });
}

// ---------------------------------------------------------------------------------------------
// A session in a working copy of its own (R4f): the place a new session works in, the header's
// chip, deleting the copy, and Settings → Sessions. The demo engine makes nothing on disk.

test("sessions working copy: under the composer the place is chosen, a copy says where it would start, nothing is cut, the subject is whole on focus, and axe finds nothing at 1280 px", async ({
  page,
}) => {
  await open(page, "#/oturumlar", "Sessions");
  const choice = page.locator('[data-slot="worktree-choice"]');
  const place = page.locator('[data-slot="where-chip"]');
  const inCopy = page.locator('[data-slot="where-option"][data-where="copy"]');
  // In the project's folder, with the branch it is on.
  await expect(place).toHaveText("In the project’s folder");
  await expect(choice.locator('[data-slot="project-branch"]')).toContainText(
    "main",
  );
  const composerBox = await page
    .locator('[data-slot="composer"]')
    .boundingBox();
  await place.click();
  await inCopy.click();
  await expect(place).toHaveText("In a separate working copy");
  const base = page.locator('[data-slot="worktree-base"]');
  await expect(base).toHaveAttribute("data-status", "ready");
  await expect(base.locator('[data-slot="worktree-commit"]')).toContainText(
    "main",
  );
  await expect(base.locator('[data-slot="worktree-short"]')).toHaveText(
    "4f9c2e1",
  );
  await expect(base.locator('[data-slot="worktree-made-in"]')).toHaveText(
    "Made in /Users/demo/Relay Worktrees/relay. Ignored files, such as .env, are not copied.",
  );
  await expectNothingCut(choice, "the working copy choice");
  // What it says takes no room from the message box above it.
  expect(await page.locator('[data-slot="composer"]').boundingBox()).toEqual(
    composerBox,
  );
  // The subject, focused: its whole text under the line, inside the window.
  const subject = base.locator('[data-slot="worktree-subject"]');
  await subject.focus();
  const full = base.locator('[data-slot="worktree-subject-full"]');
  await expect(full).toBeVisible();
  expect(
    inside(await full.boundingBox(), { x: 0, y: 0, width: 1280, height: 800 }),
  ).toBe(true);
  const serious = await seriousViolations(page);
  expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);
  expect(await pageScrollsSideways(page)).toBe(false);

  // Storefront has submodules: the engine's sentence, and Send waits.
  await page.locator('[data-slot="project-select"]').click();
  await page.getByRole("option", { name: "storefront" }).click();
  await expect(page.locator('[data-slot="new-session-heading"]')).toHaveText(
    "What should we do in storefront?",
  );
  await place.click();
  await inCopy.click();
  await expect(base).toHaveAttribute("data-status", "refused");
  await expect(base.locator('[data-slot="worktree-refused"]')).toHaveText(
    "Relay does not make working copies of a repository with submodules.",
  );
  await page.locator('[data-slot="composer"] textarea').fill("Fix the header");
  await expect(page.locator('[data-slot="composer-send"]')).toBeDisabled();
});

// The header's own room decides, not the window's: the smallest window (720 px) leaves it 307 px
// between the lists, and one of 880 px 467.
for (const [width, onOneLine] of [
  [1280, true],
  [960, true],
  [880, true],
  [720, false],
  [390, false],
] as const) {
  test(`sessions header: the title can be read, the project's name is whole and of two long names the branch gives way, at ${width} px`, async ({
    page,
  }) => {
    await page.setViewportSize({ width, height: 844 });
    await open(page, "#/oturumlar", "Sessions");
    const header = page.locator('[data-slot="thread-header"]');
    const place = header.locator('[data-slot="thread-place"]');
    /** The title, and each part of the place: what its words need, and what they have. */
    const measure = () =>
      header.evaluate((el) => {
        const part = (box: Element) => {
          const words = box.lastElementChild ?? box;
          const text = document.createRange();
          text.selectNodeContents(words);
          const needs = text.getBoundingClientRect().width;
          const { width } = words.getBoundingClientRect();
          return {
            // Less than a pixel short is already an ellipsis.
            cut: needs > width + 0.25,
            width: Math.round(box.getBoundingClientRect().width),
          };
        };
        const parts = el.querySelector('[data-slot="thread-place"]')!.children;
        return {
          title: part(el.querySelector("h2")!),
          parts: [...parts]
            .filter((box) => box.getAttribute("aria-hidden") !== "true")
            .map(part),
        };
      });
    const cuts = async () => {
      const { title, parts } = await measure();
      expect(!title.cut || title.width >= 120, JSON.stringify(title)).toBe(
        true,
      );
      return parts.map((part) => part.cut);
    };
    // A folder that is no repository: its name alone.
    await openThread(page, /Match the login page/);
    await expect(place).toHaveText("storefront");
    expect(await cuts()).toEqual([false]);
    // Its `HEAD` is on no branch.
    await openThread(page, /Add sessions client and store/);
    await page.clock.runFor(1000);
    await expect(header.locator('[data-slot="changes-count"]')).toBeVisible();
    await expect(place).toHaveText("relay");
    // With a branch.
    await openThread(page, /Clean build caches/);
    await page.clock.runFor(1000);
    await expect(place).toHaveText(/^relay·Branch main$/);
    expect(await cuts()).toEqual([false, false]);
    const [title, under] = await Promise.all(
      [header.getByRole("heading"), place].map((part) => part.boundingBox()),
    );
    expect(title!.y + title!.height > under!.y + 1, "on the title's line").toBe(
      onOneLine,
    );
    // A working copy's long branch.
    await openThread(page, /Refactor cart reducer/);
    expect((await cuts())[0], "the project's name").toBe(false);
    expect((await measure()).parts[1].width).toBeGreaterThanOrEqual(56);
    expect(await pageScrollsSideways(page)).toBe(false);
  });
}

for (const width of [1280, 720, 390]) {
  test(`sessions sub-sessions: the lines of work given to others fit, their session opens and leads back past a very long title, and axe finds nothing at ${width} px`, async ({
    page,
  }) => {
    await page.setViewportSize({ width, height: 844 });
    await open(page, "#/oturumlar", "Sessions");
    await openThread(page, /Simplify the cart page/);
    const column = page.locator('[data-slot="thread-column"]');
    const header = page.locator('[data-slot="thread-header"]');
    // The session is renamed to as long a title as fits none of these widths.
    await header.getByRole("button", { name: "Session actions" }).click();
    await page.getByRole("menuitem", { name: "Rename" }).click();
    const field = page.locator('[data-slot="rename-field"]');
    await field.fill(`Simplify the cart page ${"and the rest ".repeat(8)}`);
    await field.press("Enter");
    await expect(field).toHaveCount(0);

    const lines = page.locator('[data-slot="delegation"]');
    await expect(lines).toHaveCount(3);
    for (const line of await lines.all()) {
      const [title, facts, button] = await Promise.all(
        ["delegation-title", "delegation-facts", "delegation-open"].map(
          (slot) => settledBox(line.locator(`[data-slot="${slot}"]`)),
        ),
      );
      const middle = (box: { y: number; height: number }) =>
        box.y + box.height / 2;
      expect(Math.abs(middle(title!) - middle(button!))).toBeLessThan(2);
      if (width === 1280)
        expect(Math.abs(middle(title!) - middle(facts!))).toBeLessThan(2);
      else expect(facts!.y).toBeGreaterThanOrEqual(title!.y + title!.height);
    }
    await expectNothingCut(column, "a session that gave work");
    expect(await pageScrollsSideways(page)).toBe(false);
    const serious = await seriousViolations(page);
    expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);

    // By keyboard: the focus goes on to the message box with the session it opens.
    await lines.first().locator('[data-slot="delegation-open"]').focus();
    await page.keyboard.press("Enter");
    await expect(header.getByRole("heading")).toHaveText("Implementation");
    const textarea = page.locator('[data-slot="composer"] textarea');
    if (width >= 720) await expect(textarea).toBeFocused();
    const back = header.locator('[data-slot="thread-parent"]');
    const widths = await header
      .locator('[data-slot="thread-place"] > :not([aria-hidden])')
      .evaluateAll((parts) =>
        parts.map((part) => {
          const words = part.lastElementChild ?? part;
          return {
            width: part.clientWidth,
            cut: words.scrollWidth > words.clientWidth,
          };
        }),
      );
    expect(widths[0].cut, "the way back gives way first").toBe(true);
    expect(widths[0].width).toBeGreaterThanOrEqual(32);
    expect(widths[1].cut, "the project's name").toBe(false);
    await expectNothingCut(header, "a sub-session's header");
    await back.click();
    await expect(header.getByRole("heading")).toHaveText(/^Simplify the cart/);
  });
}

for (const viewport of SIZES) {
  test(`sessions working copy: the header's chip fits beside the title, and the delete dialog with changes fits, axe finds nothing, and the copy reads deleted after, at ${viewport.width} px`, async ({
    page,
  }) => {
    await page.setViewportSize(viewport);
    await open(page, "#/oturumlar", "Sessions");
    const window = { x: 0, y: 0, ...viewport };
    await openThread(page, /Refactor cart reducer/);
    const header = page.locator('[data-slot="thread-header"]');
    const chip = header.locator('[data-slot="worktree-chip"]');
    await expect(chip).toBeVisible();
    await expect(chip).toHaveAttribute(
      "aria-label",
      "Working copy on the branch relay/split-the-cart-reducer, in /Users/demo/Relay Worktrees/storefront/split-the-cart-reducer",
    );
    expect(inside(await chip.boundingBox(), window)).toBe(true);
    // The title keeps a place beside it, and nothing in the header overlaps.
    const title = header.getByRole("heading", {
      name: "Refactor cart reducer",
    });
    expect((await title.boundingBox())?.width ?? 0).toBeGreaterThan(24);
    await expectNothingCut(header, "the thread header with a working copy");
    let serious = await seriousViolations(page);
    expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);
    expect(await pageScrollsSideways(page)).toBe(false);

    await header.getByRole("button", { name: "Session actions" }).click();
    await page.getByRole("menuitem", { name: "Delete working copy…" }).click();
    const dialog = page.locator('[data-slot="delete-worktree-dialog"]');
    // The demo's seeded copy: a cut listing, ignored entries and commits on no branch.
    await expect(
      dialog.locator('[data-slot="delete-worktree-changes"]'),
    ).toContainText("3 or more uncommitted changes will be lost:");
    const ignored = dialog.locator('[data-slot="delete-worktree-ignored"]');
    await expect(ignored).toHaveText(
      "3 ignored files or folders, such as .env or node_modules, are deleted too.",
    );
    const lost = dialog.locator('[data-slot="delete-worktree-lost-commits"]');
    await expect(lost).toHaveText(
      "2 commits that are on no branch are lost with it.",
    );
    // A warning, in the dialog's destructive tone.
    await expect(lost).toHaveClass(/\btext-crit\b/);
    for (const line of [ignored, lost]) {
      expect(inside(await line.boundingBox(), window)).toBe(true);
    }
    await expect(
      dialog.locator('[data-slot="delete-worktree-branch-fate"]'),
    ).toHaveText(
      "The branch relay/split-the-cart-reducer stays, with its commits.",
    );
    expect(inside(await settledBox(dialog), window)).toBe(true);
    await expectNothingCut(dialog, "the delete dialog");
    serious = await seriousViolations(page);
    expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);

    await dialog.getByRole("button", { name: "Delete working copy" }).click();
    await expect(dialog).toHaveCount(0);
    await expect(chip).toHaveAttribute("data-removed", "true");
    await expect(
      page.locator('[data-slot="composer-worktree-deleted"]'),
    ).toHaveText("This session’s working copy was deleted.");
    await page.locator('[data-slot="composer"] textarea').fill("One more");
    await expect(page.locator('[data-slot="composer-send"]')).toBeDisabled();
    await expectNothingCut(header, "the header once the copy was deleted");
  });

  test(`settings sessions: the working copies' folder row fits, says a refusal and a chosen folder, and axe finds nothing at ${viewport.width} px`, async ({
    page,
  }) => {
    await page.setViewportSize(viewport);
    await open(page, "#/ayarlar/oturumlar", "Settings");
    const group = page.locator('section[aria-labelledby="settings-sessions"]');
    const choose = group.locator('[data-slot="worktree-folder-choose"]');
    await choose.scrollIntoViewIfNeeded();
    await expect(group).toContainText("Folder for working copies");
    await expect(
      group.locator('[data-slot="worktree-folder-path"]'),
    ).toHaveText("/Users/demo/Relay Worktrees");
    await expect(
      group.locator('[data-slot="worktree-folder-default"]'),
    ).toHaveCount(0);
    await expectNothingCut(group, "sessions group with the folder row");
    const size = await narrowest(group);
    expect(size.width, JSON.stringify(size)).toBeLessThanOrEqual(size.main);
    const serious = await seriousViolations(page);
    expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);

    // The preview has no folder dialog: it asks for the path instead.
    page.once("dialog", (prompt) => void prompt.accept("relative/path"));
    await choose.click();
    await expect(
      group.locator('[data-slot="worktree-folder-refused"]'),
    ).toHaveText("Choose a full path.");
    page.once("dialog", (prompt) => void prompt.accept("/Volumes/Work/copies"));
    await choose.click();
    await expect(
      group.locator('[data-slot="worktree-folder-refused"]'),
    ).toHaveCount(0);
    await expect(
      group.locator('[data-slot="worktree-folder-path"]'),
    ).toHaveText("/Volumes/Work/copies");
    const back = group.locator('[data-slot="worktree-folder-default"]');
    await expect(back).toHaveText("Use the default");
    await back.click();
    await expect(
      group.locator('[data-slot="worktree-folder-path"]'),
    ).toHaveText("/Users/demo/Relay Worktrees");
    // The group never needs more width than the page has.
    const after = await narrowest(group);
    expect(after.width, JSON.stringify(after)).toBeLessThanOrEqual(after.main);
  });
}

test("phone page: a phone is offered no working copy and no deleting of one", async ({
  page,
}) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await openPhone(page);
  await expect(page.locator('[data-slot="composer"]')).toBeVisible();
  await expect(page.locator('[data-slot="worktree-choice"]')).toHaveCount(0);
  await expect(page.locator('[data-slot="where-chip"]')).toHaveCount(0);
  await page.getByRole("button", { name: "Open sessions list" }).click();
  const row = page.locator('[data-slot="thread-row"]').first();
  await row.click();
  await page.getByRole("button", { name: "Session actions" }).click();
  await expect(page.getByRole("menuitem").first()).toBeVisible();
  await expect(
    page.getByRole("menuitem", { name: "Delete working copy…" }),
  ).toHaveCount(0);
});

// Stage 4g: undoing turns in a working copy, and the reverse patch of a turn in a project's own
// folder.

/** Chooses "Undo from here…" in the menu beside the user message of `turn` of the open thread. */
async function openUndoFrom(page: Page, turn: number) {
  const actions = page
    .locator('[data-slot="user-message"]')
    .nth(turn - 1)
    .getByRole("button", { name: "Turn actions" });
  await actions.scrollIntoViewIfNeeded();
  await actions.click();
  await page.getByRole("menuitem", { name: "Undo from here…" }).click();
  const dialog = page.locator('[data-slot="restore-dialog"]');
  await expect(dialog.locator('[data-slot="restore-look"]')).toBeVisible();
  return dialog;
}

test("sessions undo from here: the dialog lists what changes and fits, axe finds nothing, and the restore shows the notice whose Undo puts it back, at 1280 px", async ({
  page,
}) => {
  const viewport = { width: 1280, height: 800 };
  await page.setViewportSize(viewport);
  await open(page, "#/oturumlar", "Sessions");
  const window = { x: 0, y: 0, ...viewport };
  await openThread(page, /Refactor cart reducer/);
  await expect(page.getByRole("button", { name: "Turn actions" })).toHaveCount(
    3,
  );
  await expect(page.locator('[data-slot="restore-notice"]')).toHaveCount(0);

  const dialog = await openUndoFrom(page, 2);
  await expect(
    dialog.getByRole("heading", { name: "Undo from here?" }),
  ).toBeVisible();
  await expect(dialog).toContainText(
    "The working copy goes back to how it was before turn 2.",
  );
  await expect(dialog.locator('[data-slot="restore-path"]')).toHaveCount(5);
  await expect(dialog.locator('[data-slot="restore-outside"]')).toHaveText(
    "changed outside the session",
  );
  await expect(dialog.locator('[data-slot="restore-later"]')).toHaveText(
    "The changes of the later turn go too.",
  );
  expect(inside(await settledBox(dialog), window)).toBe(true);
  await expectNothingCut(dialog, "the restore dialog");
  let serious = await seriousViolations(page);
  expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);

  await dialog.getByRole("button", { name: "Undo from here" }).click();
  await expect(dialog).toHaveCount(0);
  const notice = page.locator('[data-slot="restore-notice"]');
  await expect(notice).toContainText(
    "The working copy is as it was before turn 2.",
  );
  await expectNothingCut(notice, "the restore notice");
  serious = await seriousViolations(page);
  expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);

  await notice.getByRole("button", { name: "Undo" }).click();
  const undo = page.locator('[data-slot="restore-dialog"]');
  await expect(undo).toHaveAttribute("data-form", "undo");
  await expect(
    undo.getByRole("heading", { name: "Undo the restore?" }),
  ).toBeVisible();
  await expect(undo.locator('[data-slot="restore-look"]')).toBeVisible();
  await expectNothingCut(undo, "the undo's dialog");
  serious = await seriousViolations(page);
  expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);
  await undo.getByRole("button", { name: "Undo the restore" }).click();
  await expect(undo).toHaveCount(0);
  await expect(notice).toHaveCount(0);
});

test("sessions undo from here: a restore that stops part way says so in the dialog, and its notice fits at 390 px with nothing cut, and axe finds nothing", async ({
  page,
}) => {
  const viewport = { width: 390, height: 844 };
  await page.setViewportSize(viewport);
  await open(page, "#/oturumlar", "Sessions");
  const window = { x: 0, y: 0, ...viewport };
  await openThread(page, /Refactor cart reducer/);
  const dialog = await openUndoFrom(page, 3);
  expect(inside(await settledBox(dialog), window)).toBe(true);
  await expectNothingCut(dialog, "the restore dialog at 390 px");
  // The demo's third turn stops part way (T7): the dialog says so and stays.
  await dialog.getByRole("button", { name: "Undo from here" }).click();
  await expect(dialog.locator('[data-slot="restore-error"]')).toHaveText(
    "Relay could not put everything back. Undo the restore to go back.",
  );
  await dialog.getByRole("button", { name: "Cancel" }).click();
  await expect(dialog).toHaveCount(0);
  const notice = page.locator('[data-slot="restore-notice"]');
  await expect(notice).toContainText(
    "Relay could not put the working copy all the way back to before turn 3.",
  );
  const undo = notice.getByRole("button", { name: "Undo" });
  await expect(undo).toBeVisible();
  expect(inside(await undo.boundingBox(), window)).toBe(true);
  expect(inside(await notice.boundingBox(), window)).toBe(true);
  await expectNothingCut(notice, "the restore notice at 390 px");
  await expectNothingCut(
    page.locator('[data-slot="thread-header"]'),
    "the header above the notice",
  );
  expect(await pageScrollsSideways(page)).toBe(false);
  const serious = await seriousViolations(page);
  expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);
});

for (const viewport of SIZES) {
  test(`sessions reverse patch: a turn's reverse patch opens in a dialog that fits, says what to check, copies it, and axe finds nothing at ${viewport.width} px`, async ({
    page,
    context,
  }) => {
    await context.grantPermissions(["clipboard-read", "clipboard-write"]);
    await page.setViewportSize(viewport);
    await open(page, "#/oturumlar", "Sessions");
    const window = { x: 0, y: 0, ...viewport };
    // A thread with a working copy offers Undo from here instead.
    await openThread(page, /Refactor cart reducer/);
    const actions = page.getByRole("button", { name: "Turn actions" });
    const rows = page.locator('[data-slot="turn-menu"]').getByRole("menuitem");
    await actions.first().click();
    await expect(rows).toHaveText(["Undo from here…"]);
    await page.keyboard.press("Escape");
    await expect(actions.first()).toBeFocused();

    await openThread(page, /Add sessions client and store/);
    const action = actions.first();
    await action.scrollIntoViewIfNeeded();
    expect(inside(await settledBox(action), window)).toBe(true);
    // By keyboard: the menu opens on its first row, and the dialog takes the focus from it.
    await action.press("Enter");
    await expect(rows).toHaveText(["Copy reverse patch…"]);
    await expect(rows.first()).toBeFocused();
    const menu = await settledBox(page.locator('[data-slot="turn-menu"]'));
    expect(inside(menu, window)).toBe(true);
    const inMenu = await seriousViolations(page);
    expect(inMenu, JSON.stringify(inMenu, null, 2)).toEqual([]);
    await page.keyboard.press("Enter");
    const dialog = page.locator('[data-slot="reverse-patch-dialog"]');
    await expect(
      dialog.getByRole("heading", { name: "Reverse patch" }),
    ).toBeVisible();
    const patch =
      "--- a/src/sessions/store/index.ts\n+++ b/src/sessions/store/index.ts\n@@ -1 +1 @@\n-new\n+old\n";
    await expect(
      dialog.locator('[data-slot="reverse-patch-text"]'),
    ).toBeVisible();
    expect(
      await dialog
        .locator('[data-slot="reverse-patch-text"]')
        .evaluate((el) => el.textContent),
    ).toBe(patch);
    await expect(dialog.locator('[data-slot="reverse-patch-note"]')).toHaveText(
      "Check it before you apply it: it reverses the edits as the agent reported them.",
    );
    expect(inside(await settledBox(dialog), window)).toBe(true);
    await expectNothingCut(dialog, "the reverse patch dialog");
    const serious = await seriousViolations(page);
    expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);
    await dialog.getByRole("button", { name: "Copy" }).click();
    await expect(dialog.getByRole("button", { name: "Copied" })).toBeVisible();
    expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(
      patch,
    );
    await dialog.getByRole("button", { name: "Close" }).first().click();
    await expect(dialog).toHaveCount(0);
    await expect(action).toBeFocused();
  });
}

test("sessions comments: at 960 px Escape cancels a comment box, then drops a pick, and the Changes sheet stays until the next Escape", async ({
  page,
}) => {
  await page.setViewportSize({ width: 960, height: 800 });
  await open(page, "#/oturumlar", "Sessions");
  await openThread(page, /Clean build caches/);
  await page.locator('[data-slot="changes-button"]').click();
  const panel = page.locator('[data-slot="changes-panel"]');
  const pick = panel.locator('[data-slot="line-pick"]').first();
  const bar = panel.locator('[data-slot="comment-pick-bar"]');
  await pick.click();
  await panel.getByRole("button", { name: "Comment", exact: true }).click();
  const box = panel.locator('[data-slot="comment-editor"] textarea');
  await expect(box).toBeFocused();
  await box.press("Escape");
  await expect(box).toHaveCount(0);
  await expect(panel).toBeVisible();

  await pick.click();
  await expect(bar).toBeVisible();
  await pick.press("Escape");
  await expect(bar).toHaveCount(0);
  await expect(panel).toBeVisible();

  await pick.press("Escape");
  await expect(panel).toHaveCount(0);
});

// Stage 4h: a local commit from the Changes panel.

test("sessions commit: Commit… in Changes stages a file with the focus kept on its box, refuses a message that is too long, commits with ⌘Enter, says what was committed and lists fewer changes, with nothing cut and axe clean, at 1280 px", async ({
  page,
}) => {
  const viewport = { width: 1280, height: 800 };
  await page.setViewportSize(viewport);
  await open(page, "#/oturumlar", "Sessions");
  const window = { x: 0, y: 0, ...viewport };
  await openThread(page, /Clean build caches/);
  await page.locator('[data-slot="changes-button"]').click();
  const panel = page.locator('[data-slot="changes-panel"]');
  const rows = panel.locator('[data-slot="changes-row"]');
  await expect(rows).toHaveCount(11);
  await panel.getByRole("button", { name: "Commit…" }).click();

  const dialog = page.locator('[data-slot="commit-dialog"]');
  await expect(dialog.locator('[data-slot="commit-look"]')).toBeVisible();
  await expect(
    dialog.getByRole("heading", { name: "Commit to main" }),
  ).toBeVisible();
  await expect(
    dialog.locator('[data-slot="commit-default-branch"]'),
  ).toHaveText("This commits straight to main, the repository’s main branch.");
  // `.env.local`, and `config/.env` on disk next to its staged deletion.
  await expect(dialog.locator('[data-slot="commit-secret"]')).toHaveText([
    "Relay does not commit this file: it looks like it holds a secret.",
    "Relay does not commit this file: it looks like it holds a secret.",
  ]);
  await expect(dialog.locator('[data-slot="commit-filtered"]')).toHaveText(
    "git filters this file (for example Git LFS): stage it with git.",
  );
  // Another repository inside this one: its box cannot change.
  const nested = dialog.locator(
    '[data-slot="commit-file"][data-path="vendor/plugin-kit/"]',
  );
  await expect(nested.locator('[data-slot="commit-nested"]')).toHaveText(
    "This is another git repository inside this one: Relay does not add it.",
  );
  await expect(nested.locator('[data-slot="commit-box"]')).toBeDisabled();
  // What goes in names the staged binary file and the rename that keeps its content.
  const named = dialog.locator('[data-slot="commit-named"]');
  await expect(named).toHaveCount(2);
  await expect(named.nth(0)).toHaveAttribute("data-path", "assets/badge.png");
  await expect(named.nth(0)).toContainText(
    "Binary file: its content is not shown.",
  );
  await expect(named.nth(1)).toHaveAttribute("data-path", "docs/setup.md");
  await expect(named.nth(1)).toContainText(
    "Renamed from docs/install.md, with the same content.",
  );
  // Something is staged: the message has the focus.
  await expect(dialog.locator('[data-slot="commit-message"]')).toBeFocused();
  expect(inside(await settledBox(dialog), window)).toBe(true);
  await expectNothingCut(dialog, "the commit dialog");
  let serious = await seriousViolations(page);
  expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);

  // Stage the file that is not in git yet.
  const untracked = dialog.locator(
    '[data-slot="commit-file"][data-path="notes/todo.txt"] [data-slot="commit-box"]',
  );
  await expect(untracked).toHaveAttribute("data-box", "empty");
  await untracked.focus();
  await page.keyboard.press("Space");
  // While it stages, the list is busy and the box keeps the focus.
  const list = dialog.locator('[data-slot="commit-list"]');
  await expect(list).toHaveAttribute("aria-busy", "true");
  await expect(untracked).toBeFocused();
  await expect(untracked).toBeEnabled();
  await expect(untracked).toHaveAttribute("data-box", "checked");
  await expect(list).not.toHaveAttribute("aria-busy", "true");
  await expect(untracked).toBeFocused();
  const confirm = dialog.locator('[data-slot="commit-confirm"]');
  await expect(confirm).toBeDisabled();
  const message = dialog.locator('[data-slot="commit-message"]');
  // Over 64 KB: Commit waits, and the message says why.
  await message.fill("x".repeat(64 * 1024));
  const long = dialog.locator('[data-slot="commit-message-long"]');
  await expect(long).toHaveText("The commit message is too long.");
  await expect(confirm).toBeDisabled();
  await expectNothingCut(dialog, "the commit dialog with a long message");
  await message.fill("Add the retry helper and the notes");
  await expect(long).toHaveCount(0);
  await expect(confirm).toBeEnabled();
  await message.press("ControlOrMeta+Enter");

  await expect(dialog).toHaveCount(0);
  const notice = panel.locator('[data-slot="commit-notice"]');
  await expect(notice).toContainText(/^Committed [0-9a-f]{7} to main\.$/);
  await expect(notice.getByRole("button", { name: "Dismiss" })).toBeFocused();
  // What was committed left Changes: the secrets, the filtered file, the unstaged part and the
  // repository inside this one stay.
  await expect(rows).toHaveCount(5);
  await expect(rows).toContainText([
    ".env.local",
    "assets/hero.png",
    "config/.env",
    "docs/security.md",
    "vendor/plugin-kit/",
  ]);
  await expectNothingCut(panel, "the Changes panel after a commit");
  serious = await seriousViolations(page);
  expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);
  await notice.getByRole("button", { name: "Dismiss" }).click();
  await expect(notice).toHaveCount(0);
  expect(await pageScrollsSideways(page)).toBe(false);
});

for (const viewport of [
  { width: 1280, height: 800 },
  { width: 800, height: 700 },
]) {
  test(`sessions commit: a refused look says why and offers Check again; refused again, the sentence and the focus stay, with nothing cut and axe clean, at ${viewport.width} px`, async ({
    page,
  }) => {
    await page.setViewportSize(viewport);
    await open(page, "#/oturumlar", "Sessions", "&commit=C18");
    await openThread(page, /Clean build caches/);
    await page.locator('[data-slot="changes-button"]').click();
    const panel = page.locator('[data-slot="changes-panel"]');
    await panel.getByRole("button", { name: "Commit…" }).click();
    const dialog = page.locator('[data-slot="commit-dialog"]');
    const refused = dialog.locator('[data-slot="commit-refused"]');
    await expect(refused).toHaveText(
      "Relay does not commit submodules or repositories inside this one. Commit them with git.",
    );
    const again = dialog.getByRole("button", { name: "Check again" });
    await expect(again).toBeVisible();
    expect(inside(await settledBox(dialog), { x: 0, y: 0, ...viewport })).toBe(
      true,
    );
    await expectNothingCut(dialog, "the refused commit look");
    const serious = await seriousViolations(page);
    expect(serious, JSON.stringify(serious, null, 2)).toEqual([]);
    // The demo refuses again at once: the sentence stays, and so does the focus.
    await again.focus();
    await page.keyboard.press("Enter");
    await expect(refused).toHaveText(
      "Relay does not commit submodules or repositories inside this one. Commit them with git.",
    );
    await expect(again).toBeFocused();
    await expect(dialog.locator('[data-slot="commit-confirm"]')).toBeDisabled();
    expect(await pageScrollsSideways(page)).toBe(false);
  });
}

test("phone page: Changes offers no Commit…", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await openPhone(page);
  await page.getByRole("button", { name: "Open sessions list" }).click();
  await page
    .locator('[data-slot="thread-row"]')
    .filter({ hasText: "Clean build caches" })
    .click();
  await page.locator('[data-slot="changes-button"]').click();
  const panel = page.locator('[data-slot="changes-panel"]');
  await expect(panel.locator('[data-slot="changes-list"]')).toBeVisible();
  await expect(panel.locator('[data-slot="changes-commit"]')).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Commit…" })).toHaveCount(0);
});
