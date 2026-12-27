import assert from "node:assert/strict";
import test from "node:test";
import { act, createElement } from "react";
import type { Item, ItemKind } from "../shared/sessions";
import type { Locale } from "../shared/i18n/locales";
import { I18nContext } from "../src/data/i18n";
import { createDemoClient } from "../src/sessions/client/demo";
import { PROJECT_DEFAULTS_STORAGE_KEY } from "../src/sessions/lib/pickers";
import { groupTimelineItems } from "../src/sessions/lib/timeline";
import { textOf, type Fake } from "./fake-dom";
import { i18nValue } from "./i18n";
import {
  attr,
  collect,
  importWithDocument,
  makeStorage,
  mountRadixDom,
} from "./radix-dom";

const GIVER = "Simplify the cart page";
const GIVER_ID = "demo-thread-delegating";

/** The Sessions page over the demo engine, with its seeded session that gave work to two others. */
async function page(language: Locale = "en") {
  const { SessionsPage } = await importWithDocument(
    () => import("../src/sessions/view/SessionsPage"),
  );
  const client = createDemoClient({ stepMs: 1 });
  const storage = makeStorage();
  const env = mountRadixDom({ storage });
  const { createRoot } = await import("react-dom/client");
  const root = createRoot(env.rootEl as unknown as Element);
  const settle = (ms = 40) =>
    act(async () => {
      await new Promise((resolve) => setTimeout(resolve, ms));
    });
  await act(async () => {
    root.render(
      createElement(
        I18nContext.Provider,
        { value: i18nValue(language) },
        createElement(SessionsPage, { client }),
      ),
    );
  });
  await settle();
  const all = (name: string, within: Fake = env.body) =>
    collect(within).filter((n) => attr(n, "data-slot") === name);
  const click = async (node: Fake) => {
    await act(async () => env.dispatch(node, "click", { detail: 1 }));
    await settle();
  };
  const key = async (node: Fake, init: Record<string, unknown>) => {
    await act(async () => env.dispatch(node, "keydown", init));
    await settle();
  };
  const row = (title: string) =>
    all("thread-row").find((n) => textOf(n).includes(title))!;
  const menuItems = () =>
    collect(env.body).filter((n) => attr(n, "role") === "menuitem");
  return {
    client,
    storage,
    env,
    settle,
    all,
    click,
    key,
    row,
    title: () =>
      textOf(collect(all("thread-header")[0]).find((n) => n.tagName === "h2")!),
    rows: () => all("thread-row-title").map((n) => textOf(n)),
    menu: () => menuItems().map((n) => textOf(n).trim()),
    choose: (label: string) =>
      click(menuItems().find((n) => textOf(n).trim() === label)!),
    /** The lines of work in the open conversation: the title, the facts and the words of each. */
    works: () =>
      all("delegation").map((n) =>
        ["delegation-title", "delegation-facts", "delegation-words"].map(
          (slot) => textOf(all(slot, n)[0]),
        ),
      ),
    send: (id: string, text: string) =>
      act(async () => {
        await client.call("thread.send", {
          id,
          clientMsgId: `m-${text}`,
          text,
        });
      }),
    async until(done: () => boolean, what: string) {
      for (let i = 0; i < 100 && !done(); i++) await settle(10);
      assert.ok(done(), what);
    },
    async unmount() {
      await act(async () => root.unmount());
      env.uninstall();
      client.shutdown();
    },
  };
}

test("work given to another agent stands on its own between the steps of its turn, as a message does", () => {
  const step: ItemKind = {
    type: "tool-call",
    tool: "command",
    title: "npm test",
    truncated: false,
    diffs: [],
  };
  const work: ItemKind = {
    type: "delegation",
    childId: "c",
    agent: "codex",
    title: "Totals",
    task: "Add them up.",
    continued: false,
    truncated: false,
  };
  const items = [step, step, work, step].map((kind, n): Item => ({
    id: `i${n}`,
    threadId: "t",
    seq: n,
    turn: 1,
    status: "completed",
    createdAt: n,
    updatedAt: n,
    ...kind,
  }));
  assert.deepEqual(
    groupTimelineItems(items, { state: "running", turn: 1 }).map((entry) =>
      entry.kind === "work-group"
        ? entry.items.map((i) => i.id)
        : entry.item.type,
    ),
    [["i0", "i1"], "delegation", ["i3"]],
  );
});

test("a session's work given to others: each piece is a line in its conversation, whose session opens from it and leads back", async () => {
  const p = await page();
  try {
    assert.ok(!p.rows().includes("Implementation"), "the row stands alone");
    await p.click(p.row(GIVER));
    const under = p.all("sub-sessions");
    assert.equal(under.length, 1);
    assert.equal(attr(under[0], "aria-label"), `Sub-sessions: ${GIVER}`);
    assert.deepEqual(
      p.all("thread-row-title", under[0]).map((n) => textOf(n)),
      ["Implementation", "Drawings"],
    );

    assert.deepEqual(p.works(), [
      [
        "Implementation",
        "GPT-6.3 Astra · High · 3 m 12 s · done",
        "Done. CartSummary.tsx holds the one summary box now, and CouponField.tsx opens on request. All 12 cart tests pass.",
      ],
      // Its effort is part of its model's id.
      ["Drawings", "Gemini 4 Neon High · 48 s · done", "Added empty-cart.svg."],
      [
        "Implementation",
        "same session · GPT-6.3 Astra · High · 42 s · done",
        "The coupon field starts open below 480 px. The tests pass.",
      ],
    ]);

    const [open] = p.all("delegation-open");
    assert.equal(open.tagName, "button");
    assert.equal(attr(open, "aria-label"), "Open session: Implementation");
    await p.click(open);
    assert.equal(p.title(), "Implementation");
    assert.deepEqual(
      p.rows().filter((r) => ["Implementation", "Drawings"].includes(r)),
      ["Implementation", "Drawings"],
      "its siblings stay in the list",
    );
    const back = p.all("thread-parent")[0];
    assert.equal(
      attr(back, "aria-label"),
      `Back to the session that gave this work: ${GIVER}`,
    );
    assert.match(textOf(p.all("thread-place")[0]), /^‹Simplify the cart page·/);
    await p.click(back);
    assert.equal(p.title(), GIVER);
    assert.equal(p.all("thread-parent").length, 0);
  } finally {
    await p.unmount();
  }
});

test("the arrows walk sub-sessions where they stand, and Left goes to their session, then to the project", async () => {
  const p = await page();
  try {
    await p.click(p.row(GIVER));
    const focused = () => textOf(p.env.activeElement());
    await act(async () => (p.row(GIVER) as unknown as HTMLElement).focus());
    for (const next of [/^Implementation/, /^Drawings/, /^Generate product/]) {
      await p.key(p.env.activeElement()!, { key: "ArrowDown" });
      assert.match(focused(), next);
    }
    await p.key(p.env.activeElement()!, { key: "ArrowUp" });
    assert.match(focused(), /^Drawings/);
    await p.key(p.env.activeElement()!, { key: "ArrowLeft" });
    assert.match(focused(), /^Simplify the cart page/);
    await p.key(p.env.activeElement()!, { key: "ArrowLeft" });
    assert.match(focused(), /^storefront/);

    // Work that ends while another session is open takes its row away: the focus it had goes to the
    // session it stood under.
    await p.click(p.row("Generate product copy"));
    assert.equal(p.all("sub-sessions").length, 0);
    await p.send(GIVER_ID, "delegate the totals\npause 200");
    await p.until(() => p.all("sub-sessions").length === 1, "it is at work");
    await act(async () =>
      (p.row("Implementation") as unknown as HTMLElement).focus(),
    );
    await p.until(() => p.all("sub-sessions").length === 0, "it ended");
    assert.match(focused(), /^Simplify the cart page/);
  } finally {
    await p.unmount();
  }
});

test("a sub-session goes with its session: neither its row's menu nor its header's pins or archives it", async () => {
  const p = await page();
  try {
    await p.click(p.row(GIVER));
    await p.key(p.row("Drawings"), { key: "F10", shiftKey: true });
    assert.deepEqual(p.menu(), ["Rename", "Mark as unread", "Remove"]);
    await act(async () => p.env.pressKey("Escape"));
    await p.settle();
    await p.click(p.row("Drawings"));
    const actions = collect(p.all("thread-header")[0]).find(
      (n) => attr(n, "aria-label") === "Session actions",
    )!;
    await p.key(actions, { key: "Enter" });
    assert.deepEqual(p.menu(), ["Rename", "Mark as unread", "Remove"]);
    await act(async () => p.env.pressKey("Escape"));
    await p.settle();
    await p.click(p.row(GIVER));
    await p.key(p.row(GIVER), { key: "F10", shiftKey: true });
    assert.deepEqual(p.menu(), [
      "Rename",
      "Pin",
      "Mark as unread",
      "Archive",
      "Remove",
    ]);

    // Archived with its session, the page moves on past both.
    await p.choose("Archive");
    assert.ok(!["Implementation", "Drawings", GIVER].includes(p.title()));
    assert.ok(!p.rows().includes(GIVER));
  } finally {
    await p.unmount();
  }
});

test("removing a session says how many sub-sessions go too; one that is gone leaves its line without a way to it", async () => {
  const p = await page();
  try {
    await p.click(p.row(GIVER));
    const remove = async (title: string) => {
      await p.key(p.row(title), { key: "F10", shiftKey: true });
      await p.choose("Remove");
      const dialog = p.all("remove-thread-dialog")[0];
      const said = p.all("remove-subs", dialog).map((n) => textOf(n));
      const confirm = collect(dialog).find(
        (n) => n.tagName === "button" && textOf(n).trim() === "Remove",
      )!;
      return { said, confirm: () => p.click(confirm) };
    };
    const drawings = await remove("Drawings");
    assert.deepEqual(drawings.said, []);
    await drawings.confirm();
    assert.deepEqual(
      p.all("delegation").map((n) => p.all("delegation-open", n).length),
      [1, 0, 1],
    );
    const giver = await remove(GIVER);
    assert.deepEqual(giver.said, ["Its sub-session is removed too."]);
    await giver.confirm();
    const { threads } = await p.client.call("state.get", {});
    assert.ok(threads.every((t) => t.parentId !== GIVER_ID));
  } finally {
    await p.unmount();
  }
});

test("work going on: its line follows the sub-session's state, which stands with those that wait while it does, and ends as it ends", async () => {
  const p = await page();
  try {
    await p.click(p.row(GIVER));
    await p.send(
      GIVER_ID,
      "delegate the **empty** cart\nask Bash\nsay It is `there`.",
    );
    const state = () => p.all("delegation-state").at(-1)!;
    await p.until(() => textOf(state()) === "needs approval", "it waits");
    assert.equal(attr(state(), "class"), "text-warn-foreground");
    assert.deepEqual(p.works().at(-1)!.slice(1), [
      "same session · GPT-6.3 Astra · High · needs approval",
      "The empty cart",
    ]);
    const waiting = p.all("waiting-section")[0];
    const titles = p.all("thread-row-title", waiting);
    const own = titles.find((n) => textOf(n) === "Implementation")!;
    assert.equal(attr(own, "title"), `Implementation · ${GIVER} · storefront`);
    assert.equal(
      p.rows().filter((r) => r === "Implementation").length,
      1,
      "listed once",
    );

    const { items } = await p.client.call("thread.open", {
      id: "demo-thread-sub-build",
    });
    const approval = items.findIndex(
      (i) => i.type === "approval" && i.status === "in-progress",
    );
    await act(async () => {
      await p.client.call("approval.answer", {
        threadId: "demo-thread-sub-build",
        itemId: items[approval].id,
        choice: "allow-once",
      });
    });
    await p.until(() => textOf(state()) === "done", "it ended");
    assert.equal(p.works().at(-1)![2], "It is there.");

    await p.send(GIVER_ID, "delegate the totals\nfail provider");
    await p.until(() => textOf(state()) === "failed", "it failed");
    assert.equal(attr(state(), "class"), "text-crit");
    assert.equal(p.works().at(-1)![2], "Provider error");
  } finally {
    await p.unmount();
  }
});

test("the time of work going on is told once a second, and by nothing while the page is hidden", async () => {
  const { DelegationRow } = await importWithDocument(
    () => import("../src/sessions/view/DelegationRow"),
  );
  const { SessionsProvider, createSessionsStore } =
    await import("../src/sessions/store");
  const client = createDemoClient({ stepMs: 0 });
  const store = createSessionsStore(client);
  await store.start();
  const env = mountRadixDom();
  const { createRoot } = await import("react-dom/client");
  const root = createRoot(env.rootEl as unknown as Element);
  const { setInterval: realSet, clearInterval: realClear } = globalThis;
  const { now: realNow } = Date;
  let now = 1_000_000;
  const ticks = new Map<number, () => void>();
  try {
    Date.now = () => now;
    globalThis.setInterval = ((run: () => void, ms: number) => {
      assert.equal(ms, 1000);
      ticks.set(ticks.size + 1, run);
      return ticks.size;
    }) as unknown as typeof setInterval;
    globalThis.clearInterval = ((id?: number) => {
      if (id !== undefined) ticks.delete(id);
    }) as typeof clearInterval;
    const item: Extract<Item, { type: "delegation" }> = {
      id: "i1",
      threadId: "t1",
      seq: 1,
      turn: 1,
      status: "in-progress",
      createdAt: now - 59_000,
      updatedAt: now - 59_000,
      type: "delegation",
      childId: "gone",
      agent: "codex",
      title: "Totals",
      task: "Add them up.",
      continued: false,
      truncated: false,
    };
    await act(async () => {
      root.render(
        createElement(
          I18nContext.Provider,
          { value: i18nValue("tr") },
          createElement(
            SessionsProvider,
            { store },
            createElement(DelegationRow, { item, onOpen() {} }),
          ),
        ),
      );
    });
    const facts = () =>
      textOf(
        collect(env.body).find(
          (n) => attr(n, "data-slot") === "delegation-facts",
        ),
      );
    assert.equal(facts(), "59 sn · çalışıyor");
    assert.equal(ticks.size, 1);
    now += 1000;
    await act(async () => [...ticks.values()][0]());
    assert.equal(facts(), "1 dk · çalışıyor");
    const show = (visibilityState: string) =>
      act(async () => {
        Object.assign(document, { visibilityState });
        document.dispatchEvent(new Event("visibilitychange"));
      });
    await show("hidden");
    assert.equal(ticks.size, 0);
    now += 5000;
    await show("visible");
    assert.equal(ticks.size, 1);
    assert.equal(facts(), "1 dk 5 sn · çalışıyor");
    await act(async () => root.unmount());
    assert.equal(ticks.size, 0);
  } finally {
    Date.now = realNow;
    globalThis.setInterval = realSet;
    globalThis.clearInterval = realClear;
    env.uninstall();
    store.dispose();
    client.shutdown();
  }
});

test("what a project's new session starts with is not learnt from its sub-sessions", async () => {
  const p = await page();
  try {
    await p.click(p.row(GIVER));
    await p.click(p.all("delegation-open")[0]);
    await p.send("demo-thread-sub-build", "say Thanks.");
    await p.settle();
    assert.equal(p.storage.getItem(PROJECT_DEFAULTS_STORAGE_KEY), null);
  } finally {
    await p.unmount();
  }
});
