import assert from "node:assert/strict";
import http from "node:http";
import type { AddressInfo } from "node:net";
import { readFileSync } from "node:fs";
import test from "node:test";
import type { Envelope, Project } from "../shared/sessions";
import {
  CALL_WAIT_MS,
  INITIAL_RECONNECT_MS,
  MAX_RECONNECT_MS,
  STREAM_IDLE_TIMEOUT_MS,
  VISIBLE_STALE_MS,
  createHttpClient,
  createSseParser,
  nextReconnectDelay,
  pairDevice,
} from "../src/sessions/client/http";
import { SessionsError, type Batch } from "../src/sessions/client/types";
import { createSessionsStore } from "../src/sessions/store";
import { sessionsDevProxy } from "../vite.config";

interface RecordedRequest {
  method: string;
  url: string;
  headers: http.IncomingHttpHeaders;
  body: string;
}

interface TestServer {
  base: string;
  port: number;
  requests: RecordedRequest[];
  close(): Promise<void>;
}

async function startServer(
  handler: (
    req: http.IncomingMessage,
    res: http.ServerResponse,
    body: string,
    index: number,
  ) => void | Promise<void>,
): Promise<TestServer> {
  const requests: RecordedRequest[] = [];
  const sockets = new Set<import("node:net").Socket>();

  const server = http.createServer((req, res) => {
    const chunks: Buffer[] = [];
    req.on("data", (chunk: Buffer) => chunks.push(chunk));
    req.on("end", () => {
      const body = Buffer.concat(chunks).toString("utf8");
      const index = requests.length;
      requests.push({
        method: req.method ?? "",
        url: req.url ?? "",
        headers: req.headers,
        body,
      });
      void Promise.resolve(handler(req, res, body, index)).catch((err) => {
        if (!res.headersSent) {
          res.writeHead(500);
        }
        res.end(String(err));
      });
    });
  });

  server.on("connection", (socket) => {
    sockets.add(socket);
    socket.on("close", () => sockets.delete(socket));
  });

  await new Promise<void>((resolve) => {
    server.listen(0, "127.0.0.1", () => resolve());
  });
  const port = (server.address() as AddressInfo).port;

  return {
    base: `http://127.0.0.1:${port}/api/v2`,
    port,
    requests,
    async close() {
      for (const socket of sockets) socket.destroy();
      await new Promise<void>((resolve) => server.close(() => resolve()));
    },
  };
}

function makeProject(id: string, name = "relay"): Project {
  return {
    id,
    path: `/tmp/${name}`,
    name,
    phone: false,
    createdAt: 1_700_000_000_000,
  };
}

function makeEnvelope(
  epoch: string,
  seq: number,
  prev: number,
  projectId: string,
  name = "relay",
): Envelope {
  return {
    epoch,
    seq,
    prev,
    op: "project-upsert",
    project: makeProject(projectId, name),
  };
}

async function waitFor(
  predicate: () => boolean,
  timeoutMs = 2_000,
  label = "condition",
): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (!predicate()) {
    if (Date.now() >= deadline) {
      throw new Error(`Timed out waiting for ${label}`);
    }
    await new Promise((resolve) => setTimeout(resolve, 10));
  }
}

test("call posts method and params with marker header and returns result", async () => {
  const project = makeProject("p1");
  const server = await startServer((req, res, body) => {
    assert.equal(req.method, "POST");
    assert.equal(req.url, "/api/v2/call");
    assert.equal(req.headers["x-relay-sessions"], "1");
    assert.deepEqual(JSON.parse(body), {
      method: "state.get",
      params: { archived: false },
    });
    res.writeHead(200, { "content-type": "application/json" });
    res.end(
      JSON.stringify({
        result: {
          projects: [project],
          threads: [],
          cursor: { epoch: "e1", seq: 4 },
        },
      }),
    );
  });

  try {
    const client = createHttpClient({ base: server.base });
    const answer = await client.call("state.get", { archived: false });
    assert.deepEqual(answer, {
      projects: [project],
      threads: [],
      cursor: { epoch: "e1", seq: 4 },
    });
    assert.equal(server.requests.length, 1);
    assert.equal(server.requests[0].headers["x-relay-sessions"], "1");
  } finally {
    await server.close();
  }
});

test("call turns error answers into SessionsError with the server error code", async () => {
  const cases: Array<{
    status: number;
    code: SessionsError["code"];
    message: string;
  }> = [
    { status: 400, code: "invalid", message: "Bad params." },
    { status: 403, code: "forbidden", message: "Desktop only." },
    { status: 404, code: "not-found", message: "Thread missing." },
    { status: 503, code: "busy", message: "Store busy." },
    { status: 500, code: "internal", message: "Unexpected failure." },
  ];

  let idx = 0;
  const server = await startServer((_req, res) => {
    const current = cases[idx++];
    res.writeHead(current.status, { "content-type": "application/json" });
    res.end(
      JSON.stringify({
        error: { code: current.code, message: current.message },
      }),
    );
  });

  try {
    const client = createHttpClient({ base: server.base });
    for (const expected of cases) {
      await assert.rejects(
        () => client.call("thread.open", { id: "missing" }),
        (err: unknown) => {
          assert.ok(err instanceof SessionsError);
          assert.equal(err.code, expected.code);
          assert.equal(err.message, expected.message);
          return true;
        },
      );
    }
    assert.ok(
      server.requests.every((r) => r.headers["x-relay-sessions"] === "1"),
    );
  } finally {
    await server.close();
  }
});

test("call turns network failures into a SessionsError with code busy", async () => {
  // Bind and immediately close a loopback port so connecting fails immediately.
  const probe = http.createServer();
  await new Promise<void>((resolve) => probe.listen(0, "127.0.0.1", resolve));
  const deadPort = (probe.address() as AddressInfo).port;
  await new Promise<void>((resolve) => probe.close(() => resolve()));

  const client = createHttpClient({
    base: `http://127.0.0.1:${deadPort}/api/v2`,
  });
  await assert.rejects(
    () => client.call("state.get", {}),
    (err: unknown) => {
      assert.ok(err instanceof SessionsError);
      assert.equal(err.code, "busy");
      return true;
    },
  );
});

test("subscribe parses SSE batches split across chunks, ignores comments, and sends marker header", async () => {
  const env1 = makeEnvelope("e1", 1, 0, "p1", "alpha 🚀");
  const env2 = makeEnvelope("e1", 2, 1, "p2", "beta");

  const server = await startServer((req, res) => {
    assert.equal(req.method, "GET");
    assert.equal(req.url, "/api/v2/events");
    assert.equal(req.headers["x-relay-sessions"], "1");
    res.writeHead(200, {
      "content-type": "text/event-stream",
      "cache-control": "no-store",
    });

    const payload1 = Buffer.from(`data: ${JSON.stringify([env1])}\r\n\r\n`);
    // Split mid-UTF-8 emoji and mid-CRLF to exercise incremental decoding.
    const emojiOffset = payload1.indexOf(Buffer.from("🚀"));
    assert.ok(emojiOffset > 0);
    const crlfOffset = payload1.indexOf(Buffer.from("\r\n\r\n"));
    assert.ok(crlfOffset > emojiOffset);

    res.write(": ping\n\n");
    res.write(payload1.subarray(0, emojiOffset + 2));
    setTimeout(() => {
      res.write(payload1.subarray(emojiOffset + 2, crlfOffset + 1));
    }, 15);
    setTimeout(() => {
      res.write(payload1.subarray(crlfOffset + 1));
      res.write(": keepalive\n");
      res.write("data: [\n");
      res.write(`data: ${JSON.stringify(env2)}\n`);
      res.write("data: ]\n\n");
    }, 35);
  });

  const received: Batch[] = [];
  const client = createHttpClient({ base: server.base });
  const off = client.subscribe((batch) => received.push(batch));

  try {
    await waitFor(
      () => received.length === 3,
      2_000,
      "initial resync and two SSE batches",
    );
    assert.deepEqual(received, [{ resync: true }, [env1], [env2]]);
    assert.equal(server.requests.length, 1);
    assert.equal(server.requests[0].headers["x-relay-sessions"], "1");
  } finally {
    off();
    await server.close();
  }
});

test("subscribe reconnects with the last cursor after the server ends the stream", async () => {
  const env1 = makeEnvelope("epoch-42", 7, 0, "p1");
  const env2 = makeEnvelope("epoch-42", 8, 7, "p2");

  const server = await startServer((_req, res, _body, index) => {
    res.writeHead(200, {
      "content-type": "text/event-stream",
      "cache-control": "no-store",
    });
    if (index === 0) {
      res.write(`data: ${JSON.stringify([env1])}\n\n`);
      res.end();
      return;
    }
    res.write(`data: ${JSON.stringify([env2])}\n\n`);
  });

  const received: Batch[] = [];
  const client = createHttpClient({ base: server.base });
  const off = client.subscribe((batch) => received.push(batch));

  try {
    await waitFor(
      () => received.length === 3,
      2_500,
      "initial resync and reconnected batch",
    );
    // First connection delivers one { resync: true }; reconnect with a cursor delivers none.
    assert.deepEqual(received, [{ resync: true }, [env1], [env2]]);
    assert.equal(server.requests.length, 2);
    assert.equal(server.requests[0].url, "/api/v2/events");
    assert.equal(server.requests[1].url, "/api/v2/events?epoch=epoch-42&seq=7");
    assert.ok(
      server.requests.every((r) => r.headers["x-relay-sessions"] === "1"),
    );
  } finally {
    off();
    await server.close();
  }
});

test("a stream told to forget its cursor reconnects from a fresh snapshot, never past what the page dropped", async () => {
  const env1 = makeEnvelope("epoch-42", 7, 0, "p1");
  const server = await startServer((_req, res, _body, index) => {
    res.writeHead(200, {
      "content-type": "text/event-stream",
      "cache-control": "no-store",
    });
    if (index === 0) {
      res.write(`data: ${JSON.stringify([env1])}\n\n`);
      res.end();
      return;
    }
    res.write(": ping\n\n");
  });
  const received: Batch[] = [];
  const client = createHttpClient({ base: server.base });
  const off = client.subscribe((batch) => {
    received.push(batch);
    // The page could not apply what came (its resync failed, say).
    if (Array.isArray(batch)) client.forgetCursor?.();
  });
  try {
    await waitFor(
      () => received.length === 3,
      2_500,
      "the reconnect's own resync",
    );
    assert.deepEqual(received, [{ resync: true }, [env1], { resync: true }]);
    assert.equal(server.requests[1].url, "/api/v2/events");
  } finally {
    off();
    await server.close();
  }
});

test("subscribe hands on resync events and resyncs on reconnect with no cursor", async () => {
  const server = await startServer((_req, res, _body, index) => {
    res.writeHead(200, {
      "content-type": "text/event-stream",
      "cache-control": "no-store",
    });
    if (index === 0) {
      // End immediately without sending any envelope (no cursor recorded).
      res.end();
      return;
    }
    if (index === 1) {
      // Also send an explicit resync event with no data line, then one with empty data.
      res.write("event: resync\n\n");
      res.write("event: resync\ndata: \n\n");
    }
  });

  const received: Batch[] = [];
  const client = createHttpClient({ base: server.base });
  const off = client.subscribe((batch) => received.push(batch));

  try {
    // 1st from initial open without cursor, 2nd from cursorless reconnect, 3rd & 4th from explicit resync events.
    await waitFor(() => received.length === 4, 2_500, "four resync batches");
    assert.deepEqual(received, [
      { resync: true },
      { resync: true },
      { resync: true },
      { resync: true },
    ]);
    assert.equal(server.requests[0].url, "/api/v2/events");
    assert.equal(server.requests[1].url, "/api/v2/events");
    assert.ok(
      server.requests.every((r) => r.headers["x-relay-sessions"] === "1"),
    );
  } finally {
    off();
    await server.close();
  }
});

test("unsubscribe during a reconnect delay stops timers and prevents any further requests or callbacks", async () => {
  const env1 = makeEnvelope("e1", 1, 0, "p1");

  const server = await startServer((_req, res) => {
    res.writeHead(200, { "content-type": "text/event-stream" });
    res.write(`data: ${JSON.stringify([env1])}\n\n`);
    res.end();
  });

  const received: Batch[] = [];
  const client = createHttpClient({ base: server.base });
  const off = client.subscribe((batch) => received.push(batch));

  try {
    await waitFor(
      () => received.length === 2,
      1_000,
      "initial resync and batch",
    );
    // Let the response close so the 250 ms reconnect timer is scheduled, then unsubscribe before it fires.
    await new Promise((resolve) => setTimeout(resolve, 40));
    off();
    await new Promise((resolve) => setTimeout(resolve, 450));
    assert.equal(server.requests.length, 1);
    assert.equal(received.length, 2);
  } finally {
    off();
    await server.close();
  }
});

test("unsubscribe inside listener stops delivering subsequent events from the same chunk", async () => {
  const env1 = makeEnvelope("e1", 1, 0, "p1");
  const env2 = makeEnvelope("e1", 2, 1, "p2");

  const server = await startServer((_req, res) => {
    res.writeHead(200, { "content-type": "text/event-stream" });
    res.write(
      `data: ${JSON.stringify([env1])}\n\ndata: ${JSON.stringify([env2])}\n\n`,
    );
  });

  const received: Batch[] = [];
  const client = createHttpClient({ base: server.base });
  let off: () => void = () => {};
  off = client.subscribe((batch) => {
    received.push(batch);
    if (Array.isArray(batch)) {
      off();
    }
  });

  try {
    await waitFor(() => received.length === 2, 1_000, "first envelope batch");
    await new Promise((resolve) => setTimeout(resolve, 100));
    assert.deepEqual(received, [{ resync: true }, [env1]]);
  } finally {
    off();
    await server.close();
  }
});

test("subscribe reconnects immediately on online, visibilitychange to visible, and pageshow", async () => {
  const win = new EventTarget();
  const doc = new EventTarget() as EventTarget & { visibilityState: string };
  doc.visibilityState = "hidden";

  const prevWindow = (globalThis as Record<string, unknown>).window;
  const prevDocument = (globalThis as Record<string, unknown>).document;
  (globalThis as Record<string, unknown>).window = win;
  (globalThis as Record<string, unknown>).document = doc;

  const server = await startServer((_req, res, _body, index) => {
    if (index < 4) {
      // Fail quickly so backoff grows (250 -> 500 -> 1000 -> 2000 ms).
      res.writeHead(503);
      res.end();
      return;
    }
    res.writeHead(200, { "content-type": "text/event-stream" });
    res.write(": ping\n\n");
  });

  const client = createHttpClient({ base: server.base });
  const off = client.subscribe(() => {});

  try {
    // Request 0 fails -> 250ms timer; dispatch `online` immediately -> request 1.
    await waitFor(() => server.requests.length === 1, 1_000, "req 1");
    await new Promise((resolve) => setTimeout(resolve, 20));
    const t0 = Date.now();
    win.dispatchEvent(new Event("online"));
    await waitFor(() => server.requests.length === 2, 1_000, "req 2 on online");
    assert.ok(Date.now() - t0 < 200, "online should reconnect immediately");

    // Request 1 fails -> backoff; hidden visibilitychange must NOT trigger early reconnect.
    await new Promise((resolve) => setTimeout(resolve, 20));
    doc.visibilityState = "hidden";
    doc.dispatchEvent(new Event("visibilitychange"));
    await new Promise((resolve) => setTimeout(resolve, 30));
    assert.equal(server.requests.length, 2);

    // Switching visibilityState to visible reconnects immediately -> request 2.
    const t1 = Date.now();
    doc.visibilityState = "visible";
    doc.dispatchEvent(new Event("visibilitychange"));
    await waitFor(
      () => server.requests.length === 3,
      1_000,
      "req 3 on visibilitychange",
    );
    assert.ok(
      Date.now() - t1 < 200,
      "visibilitychange to visible should reconnect immediately",
    );

    // Request 2 fails -> backoff; pageshow reconnects immediately -> request 3.
    await new Promise((resolve) => setTimeout(resolve, 20));
    const t2 = Date.now();
    win.dispatchEvent(new Event("pageshow"));
    await waitFor(
      () => server.requests.length === 4,
      1_000,
      "req 4 on pageshow",
    );
    assert.ok(Date.now() - t2 < 200, "pageshow should reconnect immediately");
  } finally {
    off();
    if (prevWindow === undefined) {
      delete (globalThis as Record<string, unknown>).window;
    } else {
      (globalThis as Record<string, unknown>).window = prevWindow;
    }
    if (prevDocument === undefined) {
      delete (globalThis as Record<string, unknown>).document;
    } else {
      (globalThis as Record<string, unknown>).document = prevDocument;
    }
    await server.close();
  }
});

test("HTTP client exposes openExternal with noopener and omits pickFolder and openPage", () => {
  const opened: Array<[string, string, string]> = [];
  const prevWindow = (globalThis as Record<string, unknown>).window;
  (globalThis as Record<string, unknown>).window = {
    open(url: string, target: string, features: string) {
      opened.push([url, target, features]);
      return null;
    },
  };

  try {
    const client = createHttpClient({ base: "/api/v2" });
    assert.equal(client.pickFolder, undefined);
    assert.equal(client.openPage, undefined);
    assert.equal(typeof client.openExternal, "function");

    client.openExternal?.("https://example.com/docs");
    client.openExternal?.("javascript:alert(1)");
    client.openExternal?.("https://user:pass@example.com/secret");

    assert.deepEqual(opened, [
      ["https://example.com/docs", "_blank", "noopener"],
    ]);
  } finally {
    if (prevWindow === undefined) {
      delete (globalThis as Record<string, unknown>).window;
    } else {
      (globalThis as Record<string, unknown>).window = prevWindow;
    }
  }
});

test("vite sessions dev proxy activates only in serve mode when both env vars are set", () => {
  assert.equal(sessionsDevProxy("serve", {}), undefined);
  assert.equal(
    sessionsDevProxy("serve", {
      RELAY_SESSIONS_DEV_URL: "http://127.0.0.1:8321",
    }),
    undefined,
  );
  assert.equal(
    sessionsDevProxy("serve", { RELAY_SESSIONS_DEV_TOKEN: "secret" }),
    undefined,
  );
  assert.equal(
    sessionsDevProxy("build", {
      RELAY_SESSIONS_DEV_URL: "http://127.0.0.1:8321",
      RELAY_SESSIONS_DEV_TOKEN: "secret",
    }),
    undefined,
  );

  const proxy = sessionsDevProxy("serve", {
    RELAY_SESSIONS_DEV_URL: "http://127.0.0.1:8321",
    RELAY_SESSIONS_DEV_TOKEN: "tok-123",
  });
  assert.ok(proxy && "/api/v2" in proxy);
  const entry = proxy["/api/v2"];
  assert.equal(typeof entry, "object");
  assert.equal(entry.target, "http://127.0.0.1:8321");
  assert.equal(entry.changeOrigin, true);
  assert.deepEqual(entry.headers, {
    host: "127.0.0.1:8321",
    authorization: "Bearer tok-123",
  });
});

test("vite sessions dev proxy refuses foreign origins and OPTIONS with 403 and allows own origins or no origin", async () => {
  const proxy = sessionsDevProxy("serve", {
    RELAY_SESSIONS_DEV_URL: "http://127.0.0.1:8321",
    RELAY_SESSIONS_DEV_TOKEN: "tok-123",
  });
  assert.ok(proxy && "/api/v2" in proxy);
  const entry = proxy["/api/v2"];
  assert.equal(typeof entry, "object");
  assert.equal(typeof entry.bypass, "function");

  const runBypass = async (reqInit: {
    method: string;
    url?: string;
    origin?: string;
  }) => {
    const req = {
      method: reqInit.method,
      url: reqInit.url ?? "/api/v2/call",
      headers: reqInit.origin !== undefined ? { origin: reqInit.origin } : {},
    } as unknown as http.IncomingMessage;

    let statusCode = 0;
    let writableEnded = false;
    let body = "";
    const resHeaders: Record<string, string> = {};
    const res = {
      get statusCode() {
        return statusCode;
      },
      set statusCode(code: number) {
        statusCode = code;
      },
      get writableEnded() {
        return writableEnded;
      },
      setHeader(name: string, value: string) {
        resHeaders[name.toLowerCase()] = String(value);
        return this;
      },
      writeHead(code: number, headers?: Record<string, string>) {
        statusCode = code;
        if (headers) {
          for (const [k, v] of Object.entries(headers)) {
            resHeaders[k.toLowerCase()] = String(v);
          }
        }
        return this;
      },
      end(chunk?: string) {
        if (chunk !== undefined) body += String(chunk);
        writableEnded = true;
        return this;
      },
    } as unknown as http.ServerResponse;

    const result = await entry.bypass!(req, res, entry);
    return { result, statusCode, writableEnded, body, resHeaders };
  };

  const refusedCases = [
    {
      label: "foreign localhost port",
      method: "POST",
      origin: "http://localhost:3000",
    },
    {
      label: "foreign loopback port",
      method: "GET",
      origin: "http://127.0.0.1:9999",
    },
    {
      label: "prefix spoof origin",
      method: "POST",
      origin: "http://127.0.0.1:5173.evil.example",
    },
    { label: "null origin", method: "POST", origin: "null" },
    { label: "empty origin", method: "POST", origin: "" },
    { label: "wrong scheme", method: "POST", origin: "https://127.0.0.1:5173" },
    { label: "OPTIONS without origin", method: "OPTIONS" },
    {
      label: "OPTIONS with own origin",
      method: "OPTIONS",
      origin: "http://127.0.0.1:5173",
    },
    {
      label: "OPTIONS with foreign origin",
      method: "OPTIONS",
      origin: "http://localhost:3000",
    },
  ];

  for (const tc of refusedCases) {
    const out = await runBypass(tc);
    assert.equal(out.statusCode, 403, `${tc.label} should return 403`);
    assert.equal(
      out.writableEnded,
      true,
      `${tc.label} should end the response`,
    );
    assert.equal(
      typeof out.result,
      "string",
      `${tc.label} should stop Vite before forwarding to the engine`,
    );
  }

  const allowedCases = [
    {
      label: "own loopback origin",
      method: "POST",
      origin: "http://127.0.0.1:5173",
    },
    {
      label: "own localhost origin",
      method: "POST",
      origin: "http://localhost:5173",
    },
    { label: "GET with no origin", method: "GET" },
    { label: "POST with no origin", method: "POST" },
  ];

  for (const tc of allowedCases) {
    const out = await runBypass(tc);
    assert.equal(out.result, undefined, `${tc.label} should pass to proxy`);
    assert.equal(
      out.writableEnded,
      false,
      `${tc.label} should leave response open`,
    );
    assert.equal(
      out.statusCode,
      0,
      `${tc.label} should not set an error status`,
    );
  }

  // Upgrade path (`res` undefined) still refuses foreign origins and passes own/no origin.
  assert.equal(
    await entry.bypass!(
      {
        method: "GET",
        url: "/api/v2/events",
        headers: { origin: "http://localhost:3000" },
      } as unknown as http.IncomingMessage,
      undefined,
      entry,
    ),
    false,
  );
  assert.equal(
    await entry.bypass!(
      {
        method: "GET",
        url: "/api/v2/events",
        headers: { origin: "http://127.0.0.1:5173" },
      } as unknown as http.IncomingMessage,
      undefined,
      entry,
    ),
    undefined,
  );
});

test("Sessions page guards the HTTP dev switch behind import.meta.env.DEV", () => {
  const source = readFileSync(
    new URL("../src/pages/Sessions.tsx", import.meta.url),
    "utf8",
  );
  assert.match(source, /import\.meta\.env\.DEV/);
  assert.match(
    source,
    /createHttpClient\(\{\s*base:\s*"\/api\/v2",\s*desktop:\s*true\s*\}\)/,
  );
  assert.match(source, /inTauri\(\)/);
});

test("an HTTP client says it is the desktop only when told (a phone is a device)", () => {
  assert.equal(createHttpClient({ base: "/api/v2" }).desktop, undefined);
  assert.equal(
    createHttpClient({ base: "/api/v2", desktop: true }).desktop,
    true,
  );
});

test("reconnect delay starts at 250 ms and doubles to at most 5 s", () => {
  const seq: number[] = [];
  let current = INITIAL_RECONNECT_MS;
  for (let i = 0; i < 7; i++) {
    seq.push(current);
    current = nextReconnectDelay(current);
  }
  assert.deepEqual(seq, [250, 500, 1000, 2000, 4000, 5000, 5000]);
  assert.equal(INITIAL_RECONNECT_MS, 250);
  assert.equal(MAX_RECONNECT_MS, 5_000);
});

test("call maps non-JSON HTTP refusals and handles trailing slashes in base", async () => {
  const responses = [
    { status: 401, body: "Unauthorized", code: "forbidden" },
    { status: 403, body: "Wrong host", code: "forbidden" },
    { status: 413, body: "Too large", code: "invalid" },
    { status: 502, body: "Bad gateway", code: "busy" },
    { status: 500, body: "", code: "internal" },
  ] as const;
  let idx = 0;
  const server = await startServer((req, res) => {
    assert.equal(req.url, "/api/v2/call");
    assert.equal(req.headers["x-relay-sessions"], "1");
    const entry = responses[idx++];
    res.writeHead(entry.status, { "content-type": "text/plain" });
    res.end(entry.body);
  });

  try {
    const client = createHttpClient({ base: `${server.base}/` });
    for (const expected of responses) {
      await assert.rejects(
        () => client.call("state.get", {}),
        (err: unknown) => {
          assert.ok(err instanceof SessionsError);
          assert.equal(err.code, expected.code);
          return true;
        },
      );
    }
  } finally {
    await server.close();
  }
});

test("resync clears a stale cursor before the next reconnect and bad JSON frames do not break the stream", async () => {
  const env1 = makeEnvelope("old-epoch", 9, 0, "p1");
  const env2 = makeEnvelope("new-epoch", 1, 0, "p2");

  const server = await startServer((_req, res, _body, index) => {
    res.writeHead(200, { "content-type": "text/event-stream" });
    if (index === 0) {
      res.write(`data: not-json\n\n`);
      res.write(`data: ${JSON.stringify([env1])}\n\n`);
      res.write(`event: resync\ndata: \n\n`);
      res.end();
      return;
    }
    res.write(`data: ${JSON.stringify([env2])}\n\n`);
  });

  const received: Batch[] = [];
  const client = createHttpClient({ base: server.base });
  const off = client.subscribe((batch) => received.push(batch));

  try {
    await waitFor(() => received.length === 5, 2_500, "resync and recovery");
    assert.deepEqual(received, [
      { resync: true },
      [env1],
      { resync: true },
      { resync: true },
      [env2],
    ]);
    assert.equal(server.requests[1].url, "/api/v2/events");
  } finally {
    off();
    await server.close();
  }
});

test("pageshow ignores non-persisted events on an open stream and reconnects immediately when persisted", async () => {
  const env1 = makeEnvelope("e1", 1, 0, "p1");
  const env2 = makeEnvelope("e1", 2, 1, "p2");
  const win = new EventTarget();
  const prevWindow = (globalThis as Record<string, unknown>).window;
  (globalThis as Record<string, unknown>).window = win;

  const server = await startServer((_req, res, _body, index) => {
    res.writeHead(200, { "content-type": "text/event-stream" });
    if (index === 0) {
      res.write(`data: ${JSON.stringify([env1])}\n\n`);
      return;
    }
    res.write(`data: ${JSON.stringify([env2])}\n\n`);
  });

  const received: Batch[] = [];
  const client = createHttpClient({ base: server.base });
  const off = client.subscribe((batch) => received.push(batch));

  try {
    await waitFor(() => received.length === 2, 1_000, "first envelope");
    // Initial non-persisted pageshow must not disturb an already open stream.
    const initialPageShow = new Event("pageshow") as Event & {
      persisted: boolean;
    };
    initialPageShow.persisted = false;
    win.dispatchEvent(initialPageShow);
    await new Promise((resolve) => setTimeout(resolve, 60));
    assert.equal(server.requests.length, 1);

    // Persisted bfcache restore aborts and reconnects immediately with the cursor.
    const persistedPageShow = new Event("pageshow") as Event & {
      persisted: boolean;
    };
    persistedPageShow.persisted = true;
    win.dispatchEvent(persistedPageShow);
    await waitFor(
      () => received.length === 3,
      1_000,
      "persisted pageshow reconnect",
    );
    assert.deepEqual(received, [{ resync: true }, [env1], [env2]]);
    assert.equal(server.requests.length, 2);
    assert.equal(server.requests[1].url, "/api/v2/events?epoch=e1&seq=1");
  } finally {
    off();
    if (prevWindow === undefined) {
      delete (globalThis as Record<string, unknown>).window;
    } else {
      (globalThis as Record<string, unknown>).window = prevWindow;
    }
    await server.close();
  }
});

test("store resyncs when the first stream opens after the initial snapshot and misses operations with prev: 0", async () => {
  const p1 = makeProject("p1", "one");
  const p2 = makeProject("p2", "two");
  const p3 = makeProject("p3", "three");
  const env8 = makeEnvelope("e1", 8, 0, "p3", "three");

  let stateCalls = 0;
  let releaseEvents!: () => void;
  const eventsGate = new Promise<void>((resolve) => {
    releaseEvents = resolve;
  });

  const server = await startServer(async (req, res, body) => {
    if (req.url === "/api/v2/call") {
      const parsed = JSON.parse(body) as { method: string };
      res.writeHead(200, { "content-type": "application/json" });
      if (parsed.method === "state.get") {
        stateCalls += 1;
        if (stateCalls === 1) {
          res.end(
            JSON.stringify({
              result: {
                projects: [p1],
                threads: [],
                cursor: { epoch: "e1", seq: 5 },
              },
            }),
          );
        } else {
          res.end(
            JSON.stringify({
              result: {
                projects: [p1, p2, p3],
                threads: [],
                cursor: { epoch: "e1", seq: 8 },
              },
            }),
          );
        }
        return;
      }
      if (parsed.method === "agents.get") {
        res.end(JSON.stringify({ result: { agents: [] } }));
        return;
      }
      res.end(JSON.stringify({ result: {} }));
      return;
    }

    if (req.url === "/api/v2/events") {
      await eventsGate;
      res.writeHead(200, {
        "content-type": "text/event-stream",
        "cache-control": "no-store",
      });
      res.write(`data: ${JSON.stringify([env8])}\n\n`);
    }
  });

  const client = createHttpClient({ base: server.base });
  const store = createSessionsStore(client);

  try {
    await store.start();
    assert.equal(stateCalls, 1);
    assert.deepEqual(store.getSnapshot().cursor, { epoch: "e1", seq: 5 });
    assert.deepEqual(
      store.getSnapshot().projects.map((p) => p.id),
      ["p1"],
    );

    releaseEvents();

    await waitFor(
      () =>
        stateCalls >= 2 &&
        store.getSnapshot().cursor?.seq === 8 &&
        store.getSnapshot().projects.length === 3,
      2_000,
      "store resync to newer snapshot",
    );
    assert.deepEqual(
      store.getSnapshot().projects.map((p) => p.id),
      ["p1", "p2", "p3"],
    );
  } finally {
    store.dispose();
    await server.close();
  }
});

test("stream watchdog constants default to 40 s idle and 20 s visible stale", () => {
  assert.equal(STREAM_IDLE_TIMEOUT_MS, 40_000);
  assert.equal(VISIBLE_STALE_MS, 20_000);
});

test("a silent open stream is aborted and reconnected with the last cursor after the idle limit", async () => {
  const env1 = makeEnvelope("e1", 3, 0, "p1");
  const env2 = makeEnvelope("e1", 4, 3, "p2");

  const server = await startServer((_req, res, _body, index) => {
    res.writeHead(200, { "content-type": "text/event-stream" });
    if (index === 0) {
      // Send one envelope then stay silent without ending the response.
      res.write(`data: ${JSON.stringify([env1])}\n\n`);
      return;
    }
    res.write(`data: ${JSON.stringify([env2])}\n\n`);
  });

  const received: Batch[] = [];
  const client = createHttpClient({
    base: server.base,
    timings: { idleTimeoutMs: 80, visibleStaleMs: 40 },
  });
  const off = client.subscribe((batch) => received.push(batch));

  try {
    await waitFor(
      () => received.length === 3,
      1_500,
      "watchdog reconnect batch",
    );
    assert.deepEqual(received, [{ resync: true }, [env1], [env2]]);
    assert.equal(server.requests.length, 2);
    assert.equal(server.requests[0].url, "/api/v2/events");
    assert.equal(server.requests[1].url, "/api/v2/events?epoch=e1&seq=3");
  } finally {
    off();
    await server.close();
  }
});

test("a stream that keeps sending comment pings is not reconnected by the watchdog", async () => {
  const pingTimers: Array<ReturnType<typeof setInterval>> = [];
  let pingsSent = 0;

  const server = await startServer((_req, res) => {
    res.writeHead(200, { "content-type": "text/event-stream" });
    res.write(": ping\n\n");
    pingsSent += 1;
    const interval = setInterval(() => {
      if (!res.writableEnded) {
        res.write(": ping\n\n");
        pingsSent += 1;
      }
    }, 25);
    pingTimers.push(interval);
    res.on("close", () => clearInterval(interval));
  });

  const received: Batch[] = [];
  const client = createHttpClient({
    base: server.base,
    timings: { idleTimeoutMs: 90, visibleStaleMs: 45 },
  });
  const off = client.subscribe((batch) => received.push(batch));

  try {
    await waitFor(() => received.length === 1, 1_000, "initial resync");
    await new Promise((resolve) => setTimeout(resolve, 260));
    assert.ok(pingsSent >= 5, `expected pings to be sent, got ${pingsSent}`);
    assert.equal(server.requests.length, 1);
    assert.deepEqual(received, [{ resync: true }]);
  } finally {
    off();
    for (const interval of pingTimers) clearInterval(interval);
    await server.close();
  }
});

test("becoming visible after stream silence past visibleStaleMs reconnects at once with the last cursor", async () => {
  const env1 = makeEnvelope("e1", 4, 0, "p1");
  const env2 = makeEnvelope("e1", 5, 4, "p2");

  const doc = new EventTarget() as EventTarget & { visibilityState: string };
  doc.visibilityState = "hidden";
  const prevDocument = (globalThis as Record<string, unknown>).document;
  (globalThis as Record<string, unknown>).document = doc;

  const server = await startServer((_req, res, _body, index) => {
    res.writeHead(200, { "content-type": "text/event-stream" });
    if (index === 0) {
      res.write(`data: ${JSON.stringify([env1])}\n\n`);
      return;
    }
    res.write(`data: ${JSON.stringify([env2])}\n\n`);
  });

  const received: Batch[] = [];
  const client = createHttpClient({
    base: server.base,
    timings: { idleTimeoutMs: 5_000, visibleStaleMs: 60 },
  });
  const off = client.subscribe((batch) => received.push(batch));

  try {
    await waitFor(() => received.length === 2, 1_000, "first envelope");

    // Becoming visible immediately while bytes are still fresh leaves the stream open.
    doc.visibilityState = "visible";
    doc.dispatchEvent(new Event("visibilitychange"));
    await new Promise((resolve) => setTimeout(resolve, 20));
    assert.equal(server.requests.length, 1);

    // After exceeding visibleStaleMs (still far below idleTimeoutMs), becoming visible reconnects at once.
    doc.visibilityState = "hidden";
    await new Promise((resolve) => setTimeout(resolve, 65));
    const t0 = Date.now();
    doc.visibilityState = "visible";
    doc.dispatchEvent(new Event("visibilitychange"));

    await waitFor(
      () => received.length === 3,
      1_000,
      "immediate visible stale reconnect",
    );
    assert.ok(
      Date.now() - t0 < 200,
      "visibilitychange after silence should reconnect immediately",
    );
    assert.deepEqual(received, [{ resync: true }, [env1], [env2]]);
    assert.equal(server.requests.length, 2);
    assert.equal(server.requests[1].url, "/api/v2/events?epoch=e1&seq=4");
  } finally {
    off();
    if (prevDocument === undefined) {
      delete (globalThis as Record<string, unknown>).document;
    } else {
      (globalThis as Record<string, unknown>).document = prevDocument;
    }
    await server.close();
  }
});

test("unsubscribing stops the stream watchdog with no further requests or listener calls", async () => {
  const server = await startServer((_req, res) => {
    res.writeHead(200, { "content-type": "text/event-stream" });
    res.write(": ping\n\n");
  });

  const activeTimers = new Set<ReturnType<typeof setTimeout>>();
  const realSetTimeout = globalThis.setTimeout;
  const realClearTimeout = globalThis.clearTimeout;
  globalThis.setTimeout = ((
    fn: (...args: unknown[]) => void,
    ms?: number,
    ...args: unknown[]
  ) => {
    const id = realSetTimeout(
      (...cbArgs: unknown[]) => {
        activeTimers.delete(id);
        fn(...cbArgs);
      },
      ms,
      ...args,
    );
    activeTimers.add(id);
    return id;
  }) as typeof setTimeout;
  globalThis.clearTimeout = ((id?: ReturnType<typeof setTimeout>) => {
    if (id !== undefined) activeTimers.delete(id);
    realClearTimeout(id);
  }) as typeof clearTimeout;

  const received: Batch[] = [];
  const client = createHttpClient({
    base: server.base,
    timings: { idleTimeoutMs: 60, visibleStaleMs: 30 },
  });
  const off = client.subscribe((batch) => received.push(batch));

  try {
    await waitFor(() => received.length === 1, 1_000, "initial resync");
    assert.ok(activeTimers.size > 0, "watchdog timer should be active");
    off();
    assert.equal(activeTimers.size, 0, "unsubscribe should clear all timers");
    globalThis.setTimeout = realSetTimeout;
    globalThis.clearTimeout = realClearTimeout;
    await new Promise((resolve) => setTimeout(resolve, 200));
    assert.equal(server.requests.length, 1);
    assert.equal(received.length, 1);
  } finally {
    globalThis.setTimeout = realSetTimeout;
    globalThis.clearTimeout = realClearTimeout;
    off();
    await server.close();
  }
});

test("fallbackMessage rejects HTML, multiline, and overlong bodies while keeping short plain text and engine errors", async () => {
  const longEngineMessage = `<engine>\n${"a".repeat(220)}`;
  const cases = [
    {
      status: 502,
      statusMessage: "Bad Gateway",
      contentType: "text/html",
      body: "<!DOCTYPE html><html><body><h1>502 Bad Gateway</h1></body></html>",
      expectedCode: "busy" as const,
      expectedMessage: "HTTP 502 Bad Gateway",
    },
    {
      status: 403,
      statusMessage: "Forbidden",
      contentType: "text/html",
      body: "<p>Forbidden</p>",
      expectedCode: "forbidden" as const,
      expectedMessage: "HTTP 403 Forbidden",
    },
    {
      status: 500,
      statusMessage: "Internal Server Error",
      contentType: "text/plain",
      body: "Line one\nLine two",
      expectedCode: "internal" as const,
      expectedMessage: "HTTP 500 Internal Server Error",
    },
    {
      status: 500,
      statusMessage: "Internal Server Error",
      contentType: "text/plain",
      body: "x".repeat(201),
      expectedCode: "internal" as const,
      expectedMessage: "HTTP 500 Internal Server Error",
    },
    {
      status: 403,
      statusMessage: "Forbidden",
      contentType: "text/plain",
      body: "Wrong host\n",
      expectedCode: "forbidden" as const,
      expectedMessage: "Wrong host",
    },
    {
      status: 400,
      statusMessage: "Bad Request",
      contentType: "application/json",
      body: JSON.stringify({
        error: { code: "invalid", message: longEngineMessage },
      }),
      expectedCode: "invalid" as const,
      expectedMessage: longEngineMessage,
    },
  ];

  let idx = 0;
  const server = await startServer((_req, res) => {
    const entry = cases[idx++];
    res.writeHead(entry.status, entry.statusMessage, {
      "content-type": entry.contentType,
    });
    res.end(entry.body);
  });

  try {
    const client = createHttpClient({ base: server.base });
    for (const expected of cases) {
      await assert.rejects(
        () => client.call("state.get", {}),
        (err: unknown) => {
          assert.ok(err instanceof SessionsError);
          assert.equal(err.code, expected.expectedCode);
          assert.equal(err.message, expected.expectedMessage);
          return true;
        },
      );
    }
  } finally {
    await server.close();
  }
});

test("addAttachment posts the image itself with the marker header and reads answers and refusals as call does", async () => {
  const seen: Array<{
    url: string;
    marker: string | undefined;
    type: string | undefined;
    thread: string | undefined;
    name: string | undefined;
    body: Buffer;
  }> = [];
  const server = http.createServer((req, res) => {
    const chunks: Buffer[] = [];
    req.on("data", (chunk: Buffer) => chunks.push(chunk));
    req.on("end", () => {
      seen.push({
        url: req.url ?? "",
        marker: req.headers["x-relay-sessions"] as string | undefined,
        type: req.headers["content-type"],
        thread: req.headers["x-relay-thread"] as string | undefined,
        name: req.headers["x-relay-name"] as string | undefined,
        body: Buffer.concat(chunks),
      });
      if (seen.length === 1) {
        res.writeHead(200, { "content-type": "application/json" });
        res.end(
          JSON.stringify({
            result: {
              attachment: {
                id: "a1",
                threadId: "t 1",
                name: "shot.png",
                mime: "image/png",
                bytes: 6,
              },
            },
          }),
        );
        return;
      }
      if (seen.length === 2) {
        res.writeHead(400, { "content-type": "application/json" });
        res.end(
          JSON.stringify({
            error: {
              code: "invalid",
              message: "Only PNG, JPEG, GIF and WebP images can be added.",
            },
          }),
        );
        return;
      }
      res.writeHead(413, "Payload Too Large");
      res.end();
    });
  });
  await new Promise<void>((resolve) =>
    server.listen(0, "127.0.0.1", () => resolve()),
  );
  const port = (server.address() as AddressInfo).port;
  try {
    const client = createHttpClient({
      base: `http://127.0.0.1:${port}/api/v2/`,
    });
    const bytes = new Uint8Array([0x89, 0x50, 0x00, 0xff, 0x0a, 0x1a]);
    const attachment = await client.addAttachment("t 1", {
      name: "Ekran görüntüsü & co?.png",
      bytes,
    });
    assert.equal(attachment.id, "a1");
    // No query string: the thread and the name travel in headers.
    assert.equal(seen[0].url, "/api/v2/attachments");
    assert.equal(seen[0].thread, "t 1");
    assert.equal(
      seen[0].name,
      "Ekran%20g%C3%B6r%C3%BCnt%C3%BCs%C3%BC%20%26%20co%3F.png",
    );
    assert.equal(
      decodeURIComponent(seen[0].name ?? ""),
      "Ekran görüntüsü & co?.png",
    );
    assert.equal(seen[0].marker, "1");
    assert.equal(seen[0].type, "application/octet-stream");
    // The bytes themselves, not base64 and not JSON.
    assert.deepEqual([...seen[0].body], [...bytes]);

    await assert.rejects(
      () => client.addAttachment("t1", { name: "a.pdf", bytes }),
      (err: unknown) => {
        assert.ok(err instanceof SessionsError);
        assert.equal(err.code, "invalid");
        assert.equal(
          err.message,
          "Only PNG, JPEG, GIF and WebP images can be added.",
        );
        return true;
      },
    );
    await assert.rejects(
      () => client.addAttachment("t1", { name: "big.png", bytes }),
      (err: unknown) => {
        assert.ok(err instanceof SessionsError);
        assert.equal(err.code, "invalid");
        assert.equal(err.message, "HTTP 413 Payload Too Large");
        return true;
      },
    );
  } finally {
    await new Promise<void>((resolve) => server.close(() => resolve()));
  }
});

// --- Phone page (C2): the stream's state, calls while it reconnects, pairing ------------------

const NOT_PAIRED_BODY = JSON.stringify({
  error: { code: "forbidden", message: "This device is not paired." },
});

test("a 401 on the stream marks the client unpaired, and it stops asking", async () => {
  const server = await startServer((_req, res) => {
    res.writeHead(401, { "content-type": "application/json" });
    res.end(NOT_PAIRED_BODY);
  });
  const client = createHttpClient({ base: server.base });
  const heard: string[] = [];
  const stopListening = client.connection!.subscribe((next) =>
    heard.push(next),
  );
  assert.equal(client.connection!.get(), "connecting");
  const unsubscribe = client.subscribe(() => {});
  try {
    await waitFor(() => heard.includes("unpaired"), 2_000, "unpaired");
    // Well past the first reconnect delay: no second request.
    await new Promise((resolve) =>
      setTimeout(resolve, INITIAL_RECONNECT_MS * 3),
    );
    assert.equal(
      server.requests.filter((r) => r.url.startsWith("/api/v2/events")).length,
      1,
    );
    assert.equal(client.connection!.get(), "unpaired");
    assert.deepEqual(heard, ["unpaired"]);
  } finally {
    stopListening();
    unsubscribe();
    await server.close();
  }
});

test("a call answered 401 marks the client unpaired; other refusals do not", async () => {
  const server = await startServer((_req, res, body) => {
    const { method } = JSON.parse(body) as { method: string };
    if (method === "agents.get") {
      res.writeHead(403, { "content-type": "application/json" });
      res.end(
        JSON.stringify({
          error: {
            code: "forbidden",
            message: "Full access is not allowed from this device.",
          },
        }),
      );
      return;
    }
    res.writeHead(401, { "content-type": "application/json" });
    res.end(NOT_PAIRED_BODY);
  });
  const client = createHttpClient({ base: server.base });
  try {
    await assert.rejects(client.call("agents.get", {}), SessionsError);
    assert.equal(client.connection!.get(), "connecting");
    await assert.rejects(
      client.call("state.get", {}),
      (error: unknown) =>
        error instanceof SessionsError &&
        error.code === "forbidden" &&
        error.message === "This device is not paired.",
    );
    assert.equal(client.connection!.get(), "unpaired");
  } finally {
    await server.close();
  }
});

test("a call made while the stream reconnects waits for it and goes once it is open again", async () => {
  let eventsAsked = 0;
  const server = await startServer((req, res) => {
    if (req.url?.startsWith("/api/v2/events")) {
      eventsAsked += 1;
      if (eventsAsked === 1) {
        // The phone came back from sleep: the first try fails.
        res.writeHead(503);
        res.end();
        return;
      }
      res.writeHead(200, {
        "content-type": "text/event-stream",
        "cache-control": "no-store",
      });
      res.write(": ping\n\n");
      return;
    }
    res.writeHead(200, { "content-type": "application/json" });
    res.end(JSON.stringify({ result: { agents: [] } }));
  });
  const client = createHttpClient({ base: server.base });
  const unsubscribe = client.subscribe(() => {});
  try {
    await waitFor(
      () => client.connection!.get() === "reconnecting",
      2_000,
      "reconnecting",
    );
    const asked = Date.now();
    await client.call("agents.get", {});
    const callAt = server.requests.findIndex((r) => r.url === "/api/v2/call");
    const reopenedAt = server.requests.findIndex(
      (r, index) => index > 0 && r.url.startsWith("/api/v2/events"),
    );
    assert.ok(
      reopenedAt >= 0 && callAt > reopenedAt,
      "the call went after the stream opened",
    );
    assert.equal(client.connection!.get(), "open");
    assert.ok(
      Date.now() - asked < CALL_WAIT_MS,
      "it did not wait the whole limit",
    );
  } finally {
    unsubscribe();
    await server.close();
  }
});

test("a call waits for a reconnecting stream at most the limit, then goes anyway; the first calls never wait", async () => {
  const server = await startServer((req, res) => {
    if (req.url?.startsWith("/api/v2/events")) {
      res.writeHead(503);
      res.end();
      return;
    }
    res.writeHead(200, { "content-type": "application/json" });
    res.end(JSON.stringify({ result: { agents: [] } }));
  });
  const client = createHttpClient({
    base: server.base,
    timings: { callWaitMs: 300 },
  });
  try {
    // No stream wanted yet: a call goes at once.
    let started = Date.now();
    await client.call("agents.get", {});
    assert.ok(Date.now() - started < 250);
    const unsubscribe = client.subscribe(() => {});
    try {
      await waitFor(
        () => client.connection!.get() === "reconnecting",
        2_000,
        "reconnecting",
      );
      started = Date.now();
      await client.call("agents.get", {});
      assert.ok(Date.now() - started >= 280, "it waited for the stream");
      assert.equal(
        server.requests.filter((r) => r.url === "/api/v2/call").length,
        2,
      );
    } finally {
      unsubscribe();
    }
  } finally {
    await server.close();
  }
});

test("pairing posts the code and the name in the body with the marker, and a refused code throws the engine's sentence", async () => {
  const server = await startServer((req, res, body) => {
    assert.equal(req.method, "POST");
    assert.equal(req.url, "/api/v2/pair");
    assert.equal(req.headers["x-relay-sessions"], "1");
    assert.equal(req.headers["content-type"], "application/json");
    const { code, name } = JSON.parse(body) as { code: string; name: string };
    if (code !== "c0ffee") {
      res.writeHead(401, { "content-type": "application/json" });
      res.end(
        JSON.stringify({
          error: {
            code: "forbidden",
            message: "That pairing code is not valid any more.",
          },
        }),
      );
      return;
    }
    res.writeHead(200, {
      "content-type": "application/json",
      "set-cookie": "relay_device=d1.s; HttpOnly; SameSite=Strict; Path=/",
    });
    res.end(JSON.stringify({ result: { device: { id: "d1", name } } }));
  });
  try {
    assert.deepEqual(await pairDevice(`${server.base}/`, "c0ffee", "iPhone"), {
      id: "d1",
      name: "iPhone",
    });
    await assert.rejects(
      pairDevice(server.base, "0ld", "iPhone"),
      (error: unknown) =>
        error instanceof SessionsError &&
        error.code === "forbidden" &&
        error.message === "That pairing code is not valid any more.",
    );
    // The code is never in the address.
    assert.ok(server.requests.every((r) => r.url === "/api/v2/pair"));
  } finally {
    await server.close();
  }
});

test("the stream parser reads a multi-megabyte data line in small chunks in bounded time", () => {
  const events: Array<[string, string]> = [];
  const parser = createSseParser({
    onEvent: (type, data) => events.push([type, data]),
    onComment: () => {},
  });
  const data = "x".repeat(4 * 1024 * 1024);
  const text = `event: batch\ndata: ${data}\n\n`;
  const started = performance.now();
  for (let at = 0; at < text.length; at += 1024) {
    parser.push(text.slice(at, at + 1024), false);
  }
  const took = performance.now() - started;
  assert.equal(events.length, 1);
  assert.equal(events[0][0], "batch");
  assert.equal(events[0][1].length, data.length);
  // Scanning the whole buffered line again for each chunk takes far longer than this.
  assert.ok(took < 2_000, `${took} ms`);
});

test("the stream parser takes line ends split across chunks, CRLF included", () => {
  const events: Array<[string, string]> = [];
  let comments = 0;
  const parser = createSseParser({
    onEvent: (type, data) => events.push([type, data]),
    onComment: () => {
      comments += 1;
    },
  });
  // "\r" ends one chunk and "\n" starts the next (an empty chunk between): one line end.
  for (const chunk of [
    "data: a\r",
    "\ndata: b\r",
    "",
    "\n\r",
    "\n",
    ": ping\r\n",
    "\r\n",
  ]) {
    parser.push(chunk, false);
  }
  assert.deepEqual(events, [["", "a\nb"]]);
  assert.equal(comments, 1);
  // A lone "\r" ends a line too, and a line split anywhere is joined once.
  parser.push("da", false);
  parser.push("ta: c", false);
  parser.push("\r\r", false);
  assert.deepEqual(events, [
    ["", "a\nb"],
    ["", "c"],
  ]);
  // A line the stream ended in the middle of is dropped.
  parser.push("data: d", true);
  parser.push("\n\n", false);
  assert.equal(events.length, 2);
});
