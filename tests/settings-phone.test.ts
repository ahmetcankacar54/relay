import test, { mock } from "node:test";
import assert from "node:assert/strict";
import { act, createElement, type ReactElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { RelayContext, type Relay } from "../src/data/relay-context";
import { I18nContext } from "../src/data/i18n";
import {
  DEFAULT_SETTINGS,
  type Account,
  type PhoneAccountAnswer,
  type PhoneDevice,
  type PhonePairing,
  type PhoneStatus,
  type RelaySettings,
  type SettingsPatch,
  type Snapshot,
} from "../shared/types";
import type { Project } from "../shared/sessions";
import { textOf, type Fake } from "./fake-dom";
import { i18nValue, testT } from "./i18n";
import { attr, collect, importWithDocument, mountRadixDom } from "./radix-dom";

// Radix decides when it is imported whether its layout effects run: the views load with a
// document present, before anything else loads Radix in this process.
type Views = {
  Settings: typeof import("../src/pages/Settings").Settings;
  phone: typeof import("../src/pages/settings/PhoneSettings");
  TooltipProvider: typeof import("../src/components/ui/tooltip").TooltipProvider;
};
let viewsPromise: Promise<Views> | undefined;
function loadViews(): Promise<Views> {
  viewsPromise ??= importWithDocument(() =>
    Promise.all([
      import("../src/pages/Settings"),
      import("../src/pages/settings/PhoneSettings"),
      import("../src/components/ui/tooltip"),
    ]),
  ).then(([page, phone, tooltip]) => ({
    Settings: page.Settings,
    phone,
    TooltipProvider: tooltip.TooltipProvider,
  }));
  return viewsPromise;
}

const NAME = "demo-mac.example-tailnet.ts.net";
const READY: PhoneStatus = {
  enabled: true,
  listening: true,
  problem: null,
  port: 8318,
  localAddress: "http://127.0.0.1:8318/",
  address: `https://${NAME}/`,
  tailscale: { state: "ready", name: NAME },
  serve: {
    forwarding: false,
    funnel: false,
    command: "tailscale serve --bg --https=443 http://127.0.0.1:8318",
  },
};
const DEVICES: PhoneDevice[] = [
  {
    id: "d1a2b3c4e5f6a7b8c9d0e1f2",
    name: "iPhone",
    pairedAt: Date.UTC(2026, 10, 12, 9, 30),
    lastSeen: Date.UTC(2026, 10, 18, 9, 10),
    fullAccess: false,
  },
  {
    id: "a9b8c7d6e5f4a3b2c1d0e9f8",
    name: "iPad",
    pairedAt: Date.UTC(2026, 9, 18, 9, 30),
    lastSeen: null,
    fullAccess: true,
  },
];
const PROJECTS: Project[] = [
  {
    id: "p-open",
    path: "/Users/demo/code/relay",
    name: "relay",
    phone: true,
    createdAt: 1,
  },
  {
    id: "p-data",
    path: "/Users/demo/Library/Application Support",
    name: "Application Support",
    phone: false,
    createdAt: 2,
  },
];
const account = (
  id: string,
  name: string,
  kind: "personal" | "work",
  provider?: Account["provider"],
): Account => ({
  id,
  name,
  kind,
  group: kind,
  color: "terra",
  createdAt: "2026-11-01T00:00:00Z",
  ...(provider ? { provider } : {}),
});
const ACCOUNTS: Account[] = [
  account("acc-personal", "Personal · Max", "personal"),
  account("acc-work", "Studio", "work"),
  account("acc-codex", "Codex", "personal", "codex"),
];
const DATA_FOLDER_REFUSAL =
  "This project's folder is Relay's own data folder, holds it or lies inside it, so it cannot be opened to phones.";

/** The real timer, kept before a test mocks the timers: settling waits on it. */
const realSetTimeout = setTimeout;

/** A promise and the hand that settles it. */
function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((r) => (resolve = r));
  return { promise, resolve };
}

/** A Relay whose phone calls answer `answers` and are recorded in `calls`. */
function relayFor(
  options: {
    settings?: RelaySettings;
    status?: PhoneStatus;
    devices?: PhoneDevice[];
    projects?: Project[];
    pairings?: PhonePairing[];
    /** Holds every status read until the test settles it. */
    statusReads?: ReturnType<typeof deferred<PhoneStatus>>[];
  } = {},
) {
  const calls: unknown[][] = [];
  const settings = options.settings ?? {
    ...DEFAULT_SETTINGS,
    phone: { enabled: true },
  };
  const status = options.status ?? READY;
  let devices = structuredClone(options.devices ?? DEVICES);
  const pairings = [...(options.pairings ?? [])];
  const api = {
    phoneStatus: () => {
      calls.push(["status"]);
      if (options.statusReads) {
        const read = deferred<PhoneStatus>();
        options.statusReads.push(read);
        return read.promise;
      }
      return Promise.resolve(status);
    },
    phoneSetEnabled: async (on: boolean) => {
      calls.push(["setEnabled", on]);
      return { ...status, enabled: on, listening: on };
    },
    phonePair: async () => {
      calls.push(["pair"]);
      return pairings.shift()!;
    },
    phoneDevices: async () => {
      calls.push(["devices"]);
      return structuredClone(devices);
    },
    phoneRemoveDevice: async (id: string) => {
      calls.push(["removeDevice", id]);
      devices = devices.filter((d) => d.id !== id);
      return structuredClone(devices);
    },
    phoneSetDeviceFullAccess: async (id: string, on: boolean) => {
      calls.push(["fullAccess", id, on]);
      devices = devices.map((d) =>
        d.id === id ? { ...d, fullAccess: on } : d,
      );
      return structuredClone(devices);
    },
    phoneSetAccount: async (
      ...args: unknown[]
    ): Promise<PhoneAccountAnswer> => {
      calls.push(["setAccount", ...args]);
      const [id, open, confirmWork] = args as [
        string,
        boolean,
        boolean | undefined,
      ];
      if (open && id === "acc-work" && confirmWork !== true)
        return { saved: false, refused: "work-account" };
      return { saved: true, settings };
    },
    phoneSetCliLimits: async (on: boolean) => {
      calls.push(["cliLimits", on]);
      return settings;
    },
    updateSettings: async (patch: SettingsPatch) => {
      calls.push(["updateSettings", patch]);
      return settings;
    },
    sessionsCall: async (method: string, params: Record<string, unknown>) => {
      calls.push(["sessions", method, params]);
      if (method === "state.get")
        return {
          projects: structuredClone(options.projects ?? PROJECTS),
          threads: [],
          cursor: { seq: 0 },
        };
      if (method === "project.phone") {
        if (params.id === "p-data")
          throw new Error(
            `Error invoking remote method 'relay:sessions-call': Error: ${JSON.stringify({ code: "forbidden", message: DATA_FOLDER_REFUSAL })}`,
          );
        const project = (options.projects ?? PROJECTS).find(
          (p) => p.id === params.id,
        )!;
        return { project: { ...project, phone: params.on } };
      }
      throw new Error(`unexpected ${method}`);
    },
    onSessions: () => () => {},
    copyText: async (text: string) => {
      calls.push(["copy", text]);
    },
    claudeLaunch: async () => ({ quicOff: false }),
    menuBarTitle: async () => ({ items: ["five-hour"] }),
  } as unknown as Relay["api"];
  const relay = {
    api,
    settings,
    busy: "",
    desktop: {
      available: true,
      running: true,
      organizations: [],
      busy: false,
      recoveryRequired: false,
      errorRevision: 0,
    },
    data: {
      settings,
      usage: {},
      accounts: ACCOUNTS,
      authFlows: [],
      diagnostics: { platform: "darwin", version: "2.1.0" },
    } as unknown as Snapshot,
    accounts: ACCOUNTS,
    version: "0.4.2",
    setNotice() {},
    action: (async (_name: string, fn: () => Promise<unknown>) => (
      await fn(),
      true
    )) as Relay["action"],
  } as unknown as Relay;
  return { relay, calls };
}

const wrap = (
  { TooltipProvider }: Views,
  node: ReactElement,
  relay: Relay,
  language: "tr" | "en",
) =>
  createElement(
    TooltipProvider,
    null,
    createElement(
      I18nContext.Provider,
      { value: i18nValue(language) },
      createElement(RelayContext.Provider, { value: relay }, node),
    ),
  );

/** The group on a fake DOM, its calls recorded, every first read answered. */
async function mountGroup(
  options: Parameters<typeof relayFor>[0] = {},
  language: "en" | "tr" = "en",
) {
  const views = await loadViews();
  const env = mountRadixDom();
  const { relay, calls } = relayFor(options);
  const { createRoot } = await import("react-dom/client");
  const root = createRoot(env.rootEl as unknown as Element);
  const settle = () =>
    act(async () => {
      for (let i = 0; i < 3; i++)
        await new Promise((r) => realSetTimeout(r, 2));
    });
  await act(async () =>
    root.render(
      wrap(views, createElement(views.phone.PhoneGroup), relay, language),
    ),
  );
  await settle();
  const all = () => collect(env.body);
  const slot = (name: string) =>
    all().filter((n) => attr(n, "data-slot") === name);
  const byId = (id: string) => all().find((n) => attr(n, "id") === id);
  return {
    env,
    calls,
    slot,
    byId,
    text: () => textOf(env.body),
    settle,
    click: async (node: Fake | undefined) => {
      assert.ok(node, "the control is drawn");
      await act(async () => env.dispatch(node, "click", { detail: 1 }));
      await settle();
    },
    type: async (node: Fake | undefined, value: string) => {
      assert.ok(node, "the field is drawn");
      await act(async () => {
        Object.assign(node, { type: "text", value });
        env.dispatch(node, "input");
      });
    },
    blur: async (node: Fake | undefined) => {
      assert.ok(node);
      await act(async () => env.dispatch(node, "focusout"));
      await settle();
    },
    done: async () => {
      await act(async () => root.unmount());
      env.uninstall();
    },
  };
}

test("Settings has a Phone access section, closed by default", async () => {
  const views = await loadViews();
  const { relay } = relayFor({ settings: DEFAULT_SETTINGS });
  const html = renderToStaticMarkup(
    wrap(views, createElement(views.Settings, { tab: "telefon" }), relay, "en"),
  );
  const group = html.slice(html.indexOf('id="settings-phone"'));
  for (const re of [
    />Phone access</,
    /for="phone-enabled"[^>]*>Let paired phones use Sessions</,
    /When on, your paired phones can use Sessions from inside your tailnet only, and in a project you open to phones a phone can start agents, whose reach on this Mac is set by their access mode\./,
    />Paired devices</,
    />Projects</,
    />Claude accounts</,
    />Limits of the Codex and Antigravity CLIs</,
    /Shows phones the limits of the accounts the Codex and Antigravity CLIs are signed in with\./,
    /for="phone-port"[^>]*>Port</,
    /The tailscale serve command changes with it\./,
  ])
    assert.match(group, re);
  const checked = (id: string) =>
    new RegExp(
      `id="${id}"[^>]*aria-checked="(true|false)"|aria-checked="(true|false)"[^>]*id="${id}"`,
    )
      .exec(group)
      ?.slice(1)
      .find(Boolean);
  // Everything that opens something to a phone starts closed.
  assert.equal(checked("phone-enabled"), "false");
  assert.equal(checked("phone-account-acc-personal"), "false");
  assert.equal(checked("phone-account-acc-work"), "false");
  assert.equal(checked("phone-cli-limits"), "false");
  // Claude accounts only; the port at its default.
  assert.doesNotMatch(group, /phone-account-acc-codex/);
  assert.match(
    group,
    /id="phone-port"[^>]*value="8318"|value="8318"[^>]*id="phone-port"/,
  );
  // Off: no address, no pairing.
  assert.doesNotMatch(group, /data-slot="phone-pair"|data-slot="qr-code"/);
});

test("each Tailscale state says what is missing and the one thing to do next", async () => {
  const { phone } = await loadViews();
  const t = testT("en");
  const said = (
    state: PhoneStatus["tailscale"]["state"],
    funnel: boolean | null = false,
  ) =>
    phone.tailscaleText(
      {
        tailscale: {
          state,
          name: state === "ready" || state === "no-https" ? NAME : null,
        },
        serve: { forwarding: false, funnel, command: "" },
      },
      t,
    );
  assert.deepEqual(said("missing"), {
    ok: false,
    word: "Not installed",
    sentence:
      "Tailscale is not installed on this Mac. Install it on this Mac and on your phone, and sign in to the same tailnet on both.",
  });
  assert.deepEqual(said("not-running"), {
    ok: false,
    word: "Not running",
    sentence:
      "Tailscale is not running on this Mac. Open Tailscale and sign in.",
  });
  assert.deepEqual(said("no-name"), {
    ok: false,
    word: "No name",
    sentence:
      "Tailscale gives this Mac no name. Turn on MagicDNS in your tailnet’s admin settings.",
  });
  assert.deepEqual(said("no-https"), {
    ok: false,
    word: "No HTTPS",
    sentence: `This Mac’s name, ${NAME}, has no HTTPS certificate. Turn on HTTPS certificates in your tailnet’s admin settings.`,
  });
  assert.deepEqual(said("ready"), {
    ok: true,
    word: "Ready",
    sentence: `Tailscale runs, and this Mac’s name is ${NAME}.`,
  });
  // Funnel outranks the state: the address stays off until it is off.
  assert.deepEqual(said("ready", true), {
    ok: false,
    word: "Funnel is on",
    sentence: `Funnel is on for ${NAME}, which would put Relay on the internet. The phone address stays off until you turn Funnel off for this name.`,
  });
  // Turkish, by hand.
  const tr = testT("tr");
  assert.equal(
    phone.tailscaleText(
      {
        tailscale: { state: "not-running", name: null },
        serve: { forwarding: null, funnel: null, command: "" },
      },
      tr,
    ).sentence,
    "Bu Mac’te Tailscale çalışmıyor. Tailscale’i aç ve giriş yap.",
  );
});

test("each problem while on is said with its port and what to do", async () => {
  const { phone } = await loadViews();
  const t = testT("en");
  assert.equal(
    phone.phoneProblemText("port-in-use", 8318, t),
    "Another program uses port 8318, so phones cannot reach Relay. Choose another port below, or quit that program.",
  );
  assert.equal(
    phone.phoneProblemText("cannot-listen", 9000, t),
    "Relay could not listen on port 9000. Turn phone access off and on again, or choose another port.",
  );
  assert.equal(
    phone.phoneProblemText("no-sessions", 8318, t),
    "The sessions engine is not running in this Relay, so phones have nothing to reach. Quit Relay and open it again.",
  );
});

test("the countdown and the port field's rule", async () => {
  const { phone } = await loadViews();
  assert.equal(phone.countdownText(300_000), "5:00");
  assert.equal(phone.countdownText(65_001), "1:06");
  assert.equal(phone.countdownText(1), "0:01");
  assert.equal(phone.countdownText(-5), "0:00");
  assert.equal(phone.phonePort("8318"), 8318);
  assert.equal(phone.phonePort(" 1024 "), 1024);
  assert.equal(phone.phonePort("65535"), 65535);
  for (const bad of ["1023", "65536", "80", "", "8318.5", "-1", "1e4", "abc"])
    assert.equal(phone.phonePort(bad), undefined, bad);
});

test("shown: Tailscale is read once, then the address with Copy and a QR code, and the serve command not in place", async () => {
  const reads: ReturnType<typeof deferred<PhoneStatus>>[] = [];
  const g = await mountGroup({ statusReads: reads });
  try {
    // One read when shown, checking meanwhile, with the word for screen readers.
    assert.deepEqual(
      g.calls.filter(([c]) => c === "status"),
      [["status"]],
    );
    const [checking] = g.slot("phone-checking");
    assert.equal(attr(checking, "role"), "status");
    assert.equal(textOf(checking).trim(), "Checking…");
    assert.equal(attr(g.slot("phone-check-again")[0], "disabled"), "");
    await act(async () => reads[0].resolve(READY));
    await g.settle();
    assert.equal(g.slot("phone-checking").length, 0);
    assert.match(
      g.text(),
      new RegExp(
        `Tailscale runs, and this Mac’s name is ${NAME.replace(/\./g, "\\.")}\\.`,
      ),
    );
    assert.equal(textOf(g.slot("phone-address")[0]), READY.address);
    assert.match(
      g.text(),
      /Tailscale serve does not forward this address to Relay yet\. Run this command once in Terminal on this Mac:/,
    );
    assert.equal(textOf(g.slot("phone-serve-command")[0]), READY.serve.command);
    // The address's QR code is drawn, and named for screen readers.
    const [qr] = g.slot("qr-code");
    assert.equal(attr(qr, "role"), "img");
    assert.equal(
      attr(qr, "aria-label"),
      "QR code of the address for your phone",
    );
    assert.match(
      attr(
        collect(qr).find((n) => n.tagName === "path"),
        "d",
      ) ?? "",
      /^M\d/,
    );
    // Copy hands the exact text to the app.
    await g.click(g.slot("phone-copy-serve-command")[0]);
    assert.deepEqual(g.calls.at(-1), ["copy", READY.serve.command]);
    // Check again reads once more.
    await g.click(g.slot("phone-check-again")[0]);
    assert.equal(g.calls.filter(([c]) => c === "status").length, 2);
    await act(async () =>
      reads[1].resolve({
        ...READY,
        serve: { ...READY.serve, forwarding: true },
      }),
    );
    await g.settle();
    assert.match(g.text(), /Tailscale serve forwards this address to Relay\./);
    assert.equal(g.slot("phone-serve-command").length, 0);
  } finally {
    await g.done();
  }
});

test("without a usable name the group says it answers only on this Mac, with the local address", async () => {
  const g = await mountGroup({
    status: {
      ...READY,
      address: null,
      tailscale: { state: "missing", name: null },
      serve: {
        forwarding: null,
        funnel: null,
        command: "tailscale serve --bg --https=443 http://127.0.0.1:8318",
      },
    },
  });
  try {
    assert.match(g.text(), /Phone access answers only on this Mac itself\./);
    assert.equal(
      textOf(g.slot("phone-local-address")[0]),
      "http://127.0.0.1:8318/",
    );
    assert.equal(g.slot("qr-code").length, 0);
    assert.equal(g.slot("phone-serve-command").length, 0);
  } finally {
    await g.done();
  }
  // Funnel on: no address and no command, the reason said.
  const funnel = await mountGroup({
    status: {
      ...READY,
      address: null,
      serve: { ...READY.serve, funnel: true },
    },
  });
  try {
    assert.match(
      funnel.text(),
      /Funnel is on for .*, which would put Relay on the internet\./,
    );
    assert.equal(funnel.slot("qr-code").length, 0);
    assert.equal(funnel.slot("phone-serve-command").length, 0);
  } finally {
    await funnel.done();
  }
});

test("a port in use is said under the switch", async () => {
  const g = await mountGroup({
    status: { ...READY, listening: false, problem: "port-in-use" },
  });
  try {
    const [problem] = g.slot("phone-problem");
    assert.equal(attr(problem, "role"), "alert");
    assert.equal(
      textOf(problem),
      "Another program uses port 8318, so phones cannot reach Relay. Choose another port below, or quit that program.",
    );
    // Not listening: nothing to pair with.
    assert.equal(g.slot("phone-pair").length, 0);
  } finally {
    await g.done();
  }
});

test("the switch turns phone access on and off through its own call", async () => {
  const off = await mountGroup({
    settings: DEFAULT_SETTINGS,
    status: { ...READY, enabled: false, listening: false },
  });
  try {
    await off.click(off.byId("phone-enabled"));
    assert.deepEqual(
      off.calls.filter(([c]) => c === "setEnabled"),
      [["setEnabled", true]],
    );
  } finally {
    await off.done();
  }
  const on = await mountGroup();
  try {
    await on.click(on.byId("phone-enabled"));
    assert.deepEqual(
      on.calls.filter(([c]) => c === "setEnabled"),
      [["setEnabled", false]],
    );
  } finally {
    await on.done();
  }
});

test("Pair a device shows the code and its address with a countdown; a second click replaces the code; it is dropped when it ends", async () => {
  mock.timers.enable({
    apis: ["setInterval", "Date"],
    now: Date.UTC(2026, 10, 18, 9, 30),
  });
  try {
    const start = Date.now();
    const first: PhonePairing = {
      code: "ABCDEFGHJKLMNPQRSTUV",
      address: `https://${NAME}/pair#ABCDEFGHJKLMNPQRSTUV`,
      expiresAt: start + 300_000,
    };
    const second: PhonePairing = {
      code: "WXYZ23456789ABCDEFGH",
      address: `https://${NAME}/pair#WXYZ23456789ABCDEFGH`,
      expiresAt: start + 61_000 + 300_000,
    };
    const g = await mountGroup({ pairings: [first, second] });
    try {
      const [button] = g.slot("phone-pair");
      assert.equal(textOf(button).trim(), "Pair a device");
      await g.click(button);
      assert.deepEqual(
        g.calls.filter(([c]) => c === "pair"),
        [["pair"]],
      );
      assert.equal(textOf(g.slot("phone-code")[0]), first.code);
      assert.equal(textOf(g.slot("phone-pair-address")[0]), first.address);
      assert.equal(textOf(g.slot("phone-countdown")[0]), "Ends in 5:00");
      // Two QR codes: the address and the pairing address.
      const qrs = g.slot("qr-code");
      assert.deepEqual(
        qrs.map((n) => attr(n, "aria-label")),
        [
          "QR code of the address for your phone",
          "QR code of the pairing address",
        ],
      );
      await act(async () => void mock.timers.tick(61_000));
      assert.equal(textOf(g.slot("phone-countdown")[0]), "Ends in 3:59");
      // A second click asks for a new code, which replaces the first.
      assert.equal(textOf(g.slot("phone-pair")[0]).trim(), "New code");
      await g.click(g.slot("phone-pair")[0]);
      assert.deepEqual(
        g.calls.filter(([c]) => c === "pair"),
        [["pair"], ["pair"]],
      );
      assert.equal(textOf(g.slot("phone-code")[0]), second.code);
      assert.doesNotMatch(g.text(), new RegExp(first.code));
      assert.equal(textOf(g.slot("phone-countdown")[0]), "Ends in 5:00");
      // When it ends the code is gone from the page, and it says so.
      await act(async () => void mock.timers.tick(300_000));
      assert.equal(g.slot("phone-code").length, 0);
      assert.equal(g.slot("phone-pairing").length, 0);
      assert.doesNotMatch(g.text(), new RegExp(`${first.code}|${second.code}`));
      const [expired] = g.slot("phone-expired");
      assert.equal(attr(expired, "role"), "status");
      assert.equal(
        textOf(expired),
        "The code has ended. Make a new one to pair a device.",
      );
      assert.equal(textOf(g.slot("phone-pair")[0]).trim(), "Pair a device");
    } finally {
      await g.done();
    }
  } finally {
    mock.timers.reset();
  }
});

test("Tailscale is never read on a timer", async () => {
  mock.timers.enable({
    apis: ["setInterval", "setTimeout", "Date"],
    now: Date.UTC(2026, 10, 18, 9, 30),
  });
  try {
    const g = await mountGroup({
      pairings: [
        {
          code: "ABCDEFGHJKLMNPQRSTUV",
          address: `https://${NAME}/pair#ABCDEFGHJKLMNPQRSTUV`,
          expiresAt: Date.now() + 300_000,
        },
      ],
    });
    try {
      // Also while a code counts down.
      await g.click(g.slot("phone-pair")[0]);
      await act(async () => void mock.timers.tick(60 * 60_000));
      await g.settle();
      assert.equal(g.calls.filter(([c]) => c === "status").length, 1);
    } finally {
      await g.done();
    }
  } finally {
    mock.timers.reset();
  }
});

test("devices: name, paired, last seen; Full access per device; Remove asks first and removes only on yes", async () => {
  const g = await mountGroup();
  try {
    const rows = g.slot("phone-device");
    assert.equal(rows.length, 2);
    assert.match(textOf(rows[0]), /iPhone.*Paired .*2026.* · Last seen .*2026/);
    assert.match(
      textOf(rows[1]),
      /iPad.*Paired .*2026.* · Last seen: not since Relay started/,
    );
    // What Full access lets a phone do is said once for every device, and is each switch's description.
    const [full, second] = g.slot("phone-full-access");
    assert.match(textOf(rows[0]), /May use Full access/);
    assert.equal(g.text().match(/With Full access a phone can/g)?.length, 1);
    for (const control of [full, second])
      assert.equal(
        textOf(g.byId(attr(control, "aria-describedby")!)),
        "With Full access a phone can send a message where the agent acts on this Mac without asking.",
      );
    assert.equal(attr(full, "aria-checked"), "false");
    await g.click(full);
    assert.deepEqual(g.calls.at(-1), ["fullAccess", DEVICES[0].id, true]);

    // Remove: a question first, nothing removed by Cancel.
    const [remove] = g.slot("phone-remove");
    assert.equal(attr(remove, "aria-label"), "Remove iPhone");
    await g.click(remove);
    const [dialog] = g.slot("phone-remove-dialog");
    assert.ok(dialog, "the question is shown");
    assert.match(
      textOf(dialog),
      /Remove iPhone\?.*The phone loses access at once and its open pages stop updating\. To use it again, pair it again\./,
    );
    assert.equal(g.calls.filter(([c]) => c === "removeDevice").length, 0);
    const cancel = collect(dialog).find(
      (n) => n.tagName === "button" && textOf(n).trim() === "Cancel",
    );
    await g.click(cancel);
    assert.equal(g.slot("phone-remove-dialog").length, 0);
    assert.equal(g.calls.filter(([c]) => c === "removeDevice").length, 0);
    // Yes removes it.
    await g.click(g.slot("phone-remove")[0]);
    await g.click(g.slot("phone-remove-confirm")[0]);
    assert.deepEqual(
      g.calls.filter(([c]) => c === "removeDevice"),
      [["removeDevice", DEVICES[0].id]],
    );
    assert.equal(g.slot("phone-device").length, 1);
    assert.equal(g.slot("phone-remove-dialog").length, 0);
  } finally {
    await g.done();
  }
});

test("no paired device is said, and nothing of what one could do", async () => {
  const g = await mountGroup({ devices: [] });
  try {
    assert.match(g.text(), /No device is paired\./);
    assert.doesNotMatch(g.text(), /Full access/);
  } finally {
    await g.done();
  }
});

test("projects open to phones through the sessions engine, and a refusal is said in the owner's language", async () => {
  const g = await mountGroup({}, "tr");
  try {
    assert.deepEqual(
      g.calls.find(([c, m]) => c === "sessions" && m === "state.get"),
      ["sessions", "state.get", {}],
    );
    const open = (id: string) => g.byId(`phone-project-${id}`);
    assert.equal(attr(open("p-open"), "aria-checked"), "true");
    assert.equal(attr(open("p-data"), "aria-checked"), "false");
    assert.equal(
      attr(open("p-open"), "aria-labelledby"),
      "phone-project-p-open-open phone-project-p-open-name",
    );
    await g.click(open("p-open"));
    assert.deepEqual(g.calls.at(-1), [
      "sessions",
      "project.phone",
      { id: "p-open", on: false },
    ]);
    assert.equal(attr(open("p-open"), "aria-checked"), "false");
    await g.click(open("p-data"));
    assert.deepEqual(g.calls.at(-1), [
      "sessions",
      "project.phone",
      { id: "p-data", on: true },
    ]);
    const [refused] = g.slot("phone-project-refused");
    assert.equal(attr(refused, "role"), "alert");
    assert.equal(
      textOf(refused),
      testT("tr")("sessions.engine.phoneDataFolder"),
    );
    assert.equal(attr(open("p-data"), "aria-checked"), "false");
  } finally {
    await g.done();
  }
});

test("Claude accounts: a personal account opens with one call; a work account asks first and sends confirmWork only on yes", async () => {
  const g = await mountGroup();
  try {
    // Claude accounts only.
    assert.equal(g.byId("phone-account-acc-codex"), undefined);
    await g.click(g.byId("phone-account-acc-personal"));
    assert.deepEqual(g.calls.at(-1), ["setAccount", "acc-personal", true]);
    assert.equal(g.slot("phone-work-dialog").length, 0);

    // The work account: the app refuses, the page asks, and Cancel sends nothing more.
    await g.click(g.byId("phone-account-acc-work"));
    assert.deepEqual(g.calls.at(-1), ["setAccount", "acc-work", true]);
    const [dialog] = g.slot("phone-work-dialog");
    assert.ok(dialog, "the question is shown");
    assert.match(
      textOf(dialog),
      /Open Studio to phones\?.*This is a work account\. Using it from a phone may need your organisation’s agreement\./,
    );
    const cancel = collect(dialog).find(
      (n) => n.tagName === "button" && textOf(n).trim() === "Cancel",
    );
    await g.click(cancel);
    assert.equal(g.slot("phone-work-dialog").length, 0);
    const sent = () => g.calls.filter(([c]) => c === "setAccount");
    assert.deepEqual(sent(), [
      ["setAccount", "acc-personal", true],
      ["setAccount", "acc-work", true],
    ]);
    assert.ok(
      sent().every((call) => call.length === 3),
      "no call carries confirmWork without a yes",
    );

    // Yes: one more call, with confirmWork.
    await g.click(g.byId("phone-account-acc-work"));
    await g.click(g.slot("phone-work-confirm")[0]);
    assert.deepEqual(sent().slice(2), [
      ["setAccount", "acc-work", true],
      ["setAccount", "acc-work", true, true],
    ]);
    assert.equal(g.slot("phone-work-dialog").length, 0);
  } finally {
    await g.done();
  }
});

test("CLI limits on phones and the port go through their own calls", async () => {
  const g = await mountGroup();
  try {
    await g.click(g.byId("phone-cli-limits"));
    assert.deepEqual(g.calls.at(-1), ["cliLimits", true]);

    const port = g.byId("phone-port");
    // Out of range: said, and nothing saved.
    await g.type(port, "80");
    await g.blur(port);
    const invalid = g.byId("phone-port-invalid");
    assert.equal(attr(invalid, "role"), "alert");
    assert.equal(textOf(invalid), "Choose a port from 1024 to 65535.");
    assert.equal(attr(port, "aria-invalid"), "true");
    assert.equal(g.calls.filter(([c]) => c === "updateSettings").length, 0);
    // A good port is saved as the port alone, then Tailscale and the serve command are read again.
    const reads = g.calls.filter(([c]) => c === "status").length;
    await g.type(port, "9000");
    await g.blur(port);
    assert.deepEqual(
      g.calls.filter(([c]) => c === "updateSettings"),
      [["updateSettings", { phone: { port: 9000 } }]],
    );
    assert.equal(g.calls.filter(([c]) => c === "status").length, reads + 1);
    assert.equal(g.byId("phone-port-invalid"), undefined);
  } finally {
    await g.done();
  }
});

test("what Relay did about the old phone server is said in the group when the app says it, one sentence each", async () => {
  const { phone } = await loadViews();
  const en = testT("en");
  assert.deepEqual(
    phone.oldServerText(
      { launchAgentRemoved: true, imported: 1, skipped: 2 },
      en,
    ),
    [
      "Relay stopped the old phone server that started at login, and removed its login item.",
      "1 session from the old phone page is now on the Sessions page. It stays off phones until you open it to phones.",
      "2 sessions from the old phone page could not be read and were left out. The old file stays in Relay’s data folder, under remote.",
    ],
  );
  assert.deepEqual(
    phone.oldServerText(
      { launchAgentRemoved: false, imported: 3, skipped: 0 },
      testT("tr"),
    ),
    [
      "Eski telefon sayfasındaki 3 oturum artık Oturumlar sayfasında. Her birini telefonlara açana kadar telefonlara kapalı kalırlar.",
    ],
  );
  assert.deepEqual(
    phone.oldServerText(
      { launchAgentRemoved: false, imported: 0, skipped: 0 },
      en,
    ),
    [],
  );

  const g = await mountGroup({
    status: {
      ...READY,
      oldServer: { launchAgentRemoved: true, imported: 2, skipped: 0 },
    },
  });
  try {
    const [note] = g.slot("phone-old-server");
    assert.equal(attr(note, "role"), "status");
    assert.equal(
      textOf(note),
      "Relay stopped the old phone server that started at login, and removed its login item.2 sessions from the old phone page are now on the Sessions page. They stay off phones until you open each one to phones.",
    );
  } finally {
    await g.done();
  }
  // The old server still answered: its sessions come in at a later start, said once.
  assert.deepEqual(
    phone.oldServerText(
      {
        launchAgentRemoved: false,
        imported: 0,
        skipped: 0,
        stillRunning: true,
      },
      en,
    ),
    [
      "The old phone server still answers on this Mac, so its sessions were not brought in yet. Stop it (quit relay remote start where it runs); Relay tries again at its next start.",
    ],
  );
  // Nothing to say, or an app that does not say it: no note.
  for (const oldServer of [null, undefined]) {
    const quiet = await mountGroup({ status: { ...READY, oldServer } });
    try {
      assert.equal(quiet.slot("phone-old-server").length, 0);
    } finally {
      await quiet.done();
    }
  }
});

test("an import says how many Claude accounts it closed to phones, and nothing when it closed none", async () => {
  const { importedText } = await importWithDocument(
    () => import("../src/pages/settings/DataSettings"),
  );
  const result = {
    mode: "replace" as const,
    added: 2,
    skipped: 0,
    signIns: 2,
    signInsFailed: 0,
    phoneAccountsClosed: 1,
  };
  assert.equal(
    importedText(result, testT("en")),
    "Imported: 2 accounts added, 0 skipped, 2 sign-ins put back. 1 Claude account is no longer open to phones: open it again in Settings → Phone access if you want.",
  );
  assert.match(
    importedText({ ...result, phoneAccountsClosed: 3 }, testT("tr")),
    /3 Claude hesabı artık telefonlara kapalı/,
  );
  assert.doesNotMatch(
    importedText({ ...result, phoneAccountsClosed: 0 }, testT("en")),
    /phones/,
  );
});
