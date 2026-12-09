import assert from "node:assert/strict";
import test from "node:test";
import { createDemoClient } from "../src/sessions/client/demo";
import { twoColourPng } from "../src/sessions/client/demo-images";
import { SessionsError } from "../src/sessions/client/types";
import {
  IMAGE_MAX_BYTES,
  agentImageLimit,
  base64ToBytes,
  bytesToBase64,
  checkImage,
  checkImageSize,
  detectImageType,
  imageDataUrl,
  imageLabel,
  readImageHeader,
} from "../src/sessions/lib/images";
import { createImageCache } from "../src/sessions/store/images";

const ascii = (text: string) => [...text].map((c) => c.charCodeAt(0));
const u16le = (n: number) => [n & 0xff, (n >> 8) & 0xff];
const u16be = (n: number) => [(n >> 8) & 0xff, n & 0xff];
const u24le = (n: number) => [n & 0xff, (n >> 8) & 0xff, (n >> 16) & 0xff];
const u32le = (n: number) => [...u16le(n & 0xffff), ...u16le(n >>> 16)];
const u32be = (n: number) => [...u16be(n >>> 16), ...u16be(n & 0xffff)];

/** A PNG's signature and IHDR chunk only: enough for its header, nothing to decode. */
function pngHeader(width: number, height: number): Uint8Array {
  return new Uint8Array([
    0x89,
    0x50,
    0x4e,
    0x47,
    0x0d,
    0x0a,
    0x1a,
    0x0a,
    ...u32be(13),
    ...ascii("IHDR"),
    ...u32be(width),
    ...u32be(height),
    8,
    2,
    0,
    0,
    0,
    0,
    0,
    0,
    0,
  ]);
}

/** A JPEG: SOI, an APP0 segment, then a baseline frame header. */
function jpeg(width: number, height: number): Uint8Array {
  return new Uint8Array([
    0xff,
    0xd8,
    0xff,
    0xe0,
    ...u16be(16),
    ...ascii("JFIF"),
    0,
    1,
    1,
    0,
    0,
    1,
    0,
    1,
    0,
    0,
    0xff,
    0xc0,
    ...u16be(17),
    8,
    ...u16be(height),
    ...u16be(width),
    3,
    1,
    0x22,
    0,
    2,
    0x11,
    1,
    3,
    0x11,
    1,
    0xff,
    0xd9,
  ]);
}

/** A GIF with `frames` 1×1-coded frames on a `width` × `height` screen. */
function gif(width: number, height: number, frames: number): Uint8Array {
  const frame = [
    0x21,
    0xf9,
    4,
    0,
    10,
    0,
    0,
    0,
    0x2c,
    0,
    0,
    0,
    0,
    ...u16le(1),
    ...u16le(1),
    0,
    2,
    2,
    0x44,
    0x01,
    0,
  ];
  return new Uint8Array([
    ...ascii("GIF89a"),
    ...u16le(width),
    ...u16le(height),
    0x80,
    0,
    0,
    0,
    0,
    0,
    255,
    255,
    255,
    ...Array.from({ length: frames }, () => frame).flat(),
    0x3b,
  ]);
}

function riff(chunk: string, data: number[]): Uint8Array {
  const body = [
    ...ascii("WEBP"),
    ...ascii(chunk),
    ...u32le(data.length),
    ...data,
  ];
  return new Uint8Array([...ascii("RIFF"), ...u32le(body.length), ...body]);
}

function webpExtended(width: number, height: number, animated: boolean) {
  return riff("VP8X", [
    animated ? 0x02 : 0,
    0,
    0,
    0,
    ...u24le(width - 1),
    ...u24le(height - 1),
  ]);
}

function webpLossless(width: number, height: number) {
  const bits = (width - 1) | ((height - 1) << 14);
  return riff("VP8L", [0x2f, ...u32le(bits >>> 0), 0, 0, 0]);
}

function webpLossy(width: number, height: number) {
  return riff("VP8 ", [
    0,
    0,
    0,
    0x9d,
    0x01,
    0x2a,
    ...u16le(width),
    ...u16le(height),
    0,
    0,
  ]);
}

const text = (s: string) => new TextEncoder().encode(s);
const NO_LIMIT = IMAGE_MAX_BYTES;

test("each of the four types is told by its first bytes and its size read from its own header", () => {
  const png = twoColourPng(30, 20, [0, 0, 0], [255, 255, 255], () => false);
  assert.deepEqual(readImageHeader(png), {
    type: "png",
    mime: "image/png",
    width: 30,
    height: 20,
    animated: false,
  });
  assert.deepEqual(readImageHeader(jpeg(640, 480)), {
    type: "jpeg",
    mime: "image/jpeg",
    width: 640,
    height: 480,
    animated: false,
  });
  assert.deepEqual(readImageHeader(gif(12, 7, 1)), {
    type: "gif",
    mime: "image/gif",
    width: 12,
    height: 7,
    animated: false,
  });
  for (const [bytes, width, height] of [
    [webpExtended(300, 200, false), 300, 200],
    [webpLossless(77, 33), 77, 33],
    [webpLossy(120, 90), 120, 90],
  ] as const) {
    assert.deepEqual(readImageHeader(bytes), {
      type: "webp",
      mime: "image/webp",
      width,
      height,
      animated: false,
    });
  }
  for (const bytes of [png, jpeg(1, 1), gif(1, 1, 1), webpLossy(1, 1)]) {
    assert.equal(checkImage(bytes, NO_LIMIT).ok, true);
  }
});

test("a PDF, an SVG and a text file named .png are refused by their bytes", () => {
  const pdf = text("%PDF-1.7\n%âãÏÓ\n1 0 obj\n<< /Type /Catalog >>\nendobj\n");
  const svg = text(
    '<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><script>alert(1)</script></svg>',
  );
  const notes = text("not a picture, whatever the name says");
  for (const bytes of [pdf, svg, notes]) {
    assert.equal(detectImageType(bytes), undefined);
    assert.deepEqual(checkImage(bytes, NO_LIMIT), {
      ok: false,
      refusal: { kind: "type" },
    });
    // And never becomes an address an image could be drawn from.
    assert.equal(imageDataUrl(bytes), undefined);
  }
});

test("over each limit: 10 MB, the agent's own, a side, all pixels, and an agent without images", () => {
  const big = new Uint8Array(IMAGE_MAX_BYTES + 1);
  big.set(pngHeader(10, 10));
  assert.deepEqual(checkImage(big, NO_LIMIT), {
    ok: false,
    refusal: { kind: "size", limit: IMAGE_MAX_BYTES },
  });
  const sixMb = new Uint8Array(6 * 1024 * 1024);
  sixMb.set(pngHeader(10, 10));
  const fiveMb = 5 * 1024 * 1024;
  assert.deepEqual(checkImage(sixMb, fiveMb), {
    ok: false,
    refusal: { kind: "agent-size", limit: fiveMb },
  });
  assert.equal(checkImage(sixMb, NO_LIMIT).ok, true);
  assert.deepEqual(checkImage(pngHeader(9_000, 10), NO_LIMIT), {
    ok: false,
    refusal: { kind: "side", limit: 8_192 },
  });
  assert.deepEqual(checkImage(jpeg(10, 9_000), NO_LIMIT), {
    ok: false,
    refusal: { kind: "side", limit: 8_192 },
  });
  assert.deepEqual(checkImage(pngHeader(7_000, 7_000), NO_LIMIT), {
    ok: false,
    refusal: { kind: "pixels", limit: 40_000_000 },
  });
  assert.equal(checkImage(pngHeader(8_192, 4_000), NO_LIMIT).ok, true);
  assert.deepEqual(checkImageSize(10, 0), { kind: "no-images" });

  assert.equal(agentImageLimit(undefined), 0);
  assert.equal(agentImageLimit({ images: false, imageMaxBytes: fiveMb }), 0);
  assert.equal(agentImageLimit({ images: true }), IMAGE_MAX_BYTES);
  assert.equal(
    agentImageLimit({ images: true, imageMaxBytes: fiveMb }),
    fiveMb,
  );
  assert.equal(
    agentImageLimit({ images: true, imageMaxBytes: 50 * 1024 * 1024 }),
    IMAGE_MAX_BYTES,
  );
});

test("animated GIF and WebP are refused; one frame of each is not", () => {
  assert.equal(readImageHeader(gif(4, 4, 2))?.animated, true);
  assert.deepEqual(checkImage(gif(4, 4, 2), NO_LIMIT), {
    ok: false,
    refusal: { kind: "animated" },
  });
  assert.deepEqual(checkImage(webpExtended(4, 4, true), NO_LIMIT), {
    ok: false,
    refusal: { kind: "animated" },
  });
  assert.equal(checkImage(gif(4, 4, 1), NO_LIMIT).ok, true);
  assert.equal(checkImage(webpExtended(4, 4, false), NO_LIMIT).ok, true);
});

test("a truncated header cannot be read and is refused as such", () => {
  const cuts = [
    pngHeader(10, 10).slice(0, 20),
    jpeg(10, 10).slice(0, 24),
    gif(10, 10, 1).slice(0, 12),
    webpExtended(10, 10, false).slice(0, 26),
    webpLossy(10, 10).slice(0, 28),
    // A JPEG whose data starts before any frame header.
    new Uint8Array([0xff, 0xd8, 0xff, 0xda, 0, 2, 0xff, 0xd9]),
    // Zero pixels wide.
    pngHeader(0, 10),
  ];
  for (const bytes of cuts) {
    assert.notEqual(detectImageType(bytes), undefined);
    assert.equal(readImageHeader(bytes), undefined);
    assert.deepEqual(checkImage(bytes, NO_LIMIT), {
      ok: false,
      refusal: { kind: "header" },
    });
  }
});

test("bytes go to base64 and back, and a name is only a label", () => {
  const bytes = new Uint8Array(70_000).map((_, i) => (i * 31) % 256);
  assert.deepEqual(base64ToBytes(bytesToBase64(bytes)), bytes);
  assert.equal(base64ToBytes("not base64!"), undefined);

  assert.equal(imageLabel("/Users/me/Desktop/shot.png"), "shot.png");
  assert.equal(imageLabel("C:\\temp\\a.jpg"), "a.jpg");
  assert.equal(imageLabel("evil\u202egnp.exe\nline"), "evilgnp.exeline");
  assert.equal(imageLabel("\u200f\u0007", "image"), "image");
  assert.equal([...imageLabel("x".repeat(300))].length, 120);

  const png = twoColourPng(2, 2, [1, 2, 3], [4, 5, 6], () => true);
  assert.match(imageDataUrl(png) ?? "", /^data:image\/png;base64,/);
  assert.match(imageDataUrl(jpeg(1, 1)) ?? "", /^data:image\/jpeg;base64,/);
});

test("an attachment whose bytes are not one of the four types never gets an address to draw from", async () => {
  const svg = text('<svg xmlns="http://www.w3.org/2000/svg"></svg>');
  const png = twoColourPng(3, 3, [0, 0, 0], [9, 9, 9], () => true);
  const answers: Record<
    string,
    { name: string; mime: string; bytes: Uint8Array }
  > = {
    svg: { name: "logo.png", mime: "image/png", bytes: svg },
    png: { name: "real.png", mime: "image/svg+xml", bytes: png },
  };
  const cache = createImageCache({
    client: {
      async call(method: string, params: unknown) {
        assert.equal(method, "attachment.get");
        const { id } = params as { id: string };
        const answer = answers[id];
        return {
          attachment: {
            id,
            threadId: "t1",
            name: answer.name,
            mime: answer.mime,
            bytes: answer.bytes.length,
          },
          data: bytesToBase64(answer.bytes),
        };
      },
      addAttachment: () => Promise.reject(new Error("unused")),
      subscribe: () => () => {},
    } as never,
  });
  cache.hold("svg");
  cache.hold("png");
  await new Promise((resolve) => setTimeout(resolve, 0));
  // The name the engine gave says PNG, the bytes say otherwise: nothing to draw.
  assert.deepEqual(cache.get("svg"), { status: "failed", name: "logo.png" });
  // The type comes from the bytes, never from the declared one.
  const ready = cache.get("png");
  assert.equal(ready?.status, "ready");
  assert.match(
    ready?.status === "ready" ? ready.url : "",
    /^data:image\/png;base64,/,
  );
});

test("an image whose load failed is tried once more when it is held again after nobody held it, never while it stays held", async () => {
  const png = twoColourPng(3, 3, [0, 0, 0], [9, 9, 9], () => true);
  let calls = 0;
  let fail = true;
  const cache = createImageCache({
    client: {
      async call(method: string, params: unknown) {
        assert.equal(method, "attachment.get");
        calls += 1;
        if (fail) throw new Error("not readable now");
        const { id } = params as { id: string };
        return {
          attachment: {
            id,
            threadId: "t1",
            name: "shot.png",
            mime: "image/png",
            bytes: png.length,
          },
          data: bytesToBase64(png),
        };
      },
      addAttachment: () => Promise.reject(new Error("unused")),
      subscribe: () => () => {},
    } as never,
  });
  const settle = () => new Promise((resolve) => setTimeout(resolve, 0));

  // The tile near the view holds it; the load fails.
  const tile = cache.hold("a");
  await settle();
  assert.deepEqual(cache.get("a"), { status: "failed" });
  assert.equal(calls, 1);
  // Held a second time (the larger view) while the tile still holds it: no new try.
  const other = cache.hold("a");
  await settle();
  other();
  assert.equal(calls, 1);
  assert.equal(cache.get("a")?.status, "failed");

  // The tile went out of view and comes near again: one more try, which works now.
  tile();
  fail = false;
  const again = cache.hold("a");
  assert.deepEqual(cache.get("a"), { status: "loading" });
  await settle();
  assert.equal(calls, 2);
  assert.equal(cache.get("a")?.status, "ready");
  again();

  // Ready, it is not asked for again when it comes back.
  const back = cache.hold("a");
  await settle();
  assert.equal(calls, 2);
  back();
});

test("the demo client applies the engine's refusals and ownership rules", async () => {
  const client = createDemoClient({ stepMs: 0, seed: false });
  try {
    const { project } = await client.call("project.add", { path: "/tmp/img" });
    const make = async (agent: "claude" | "codex" | "antigravity") =>
      (
        await client.call("thread.create", {
          projectId: project.id,
          agent,
          access: "read",
        })
      ).thread;
    const claude = await make("claude");
    const codex = await make("codex");
    const antigravity = await make("antigravity");
    const { agents } = await client.call("agents.get", {});
    assert.deepEqual(
      agents.map((a) => [
        a.agent,
        a.capabilities.images,
        a.capabilities.imageMaxBytes,
      ]),
      [
        ["claude", true, 5 * 1024 * 1024],
        ["codex", true, 10 * 1024 * 1024],
        ["antigravity", false, 0],
      ],
    );

    const refusal = async (promise: Promise<unknown>) => {
      try {
        await promise;
      } catch (error) {
        assert.ok(error instanceof SessionsError);
        return `${error.code}: ${error.message}`;
      }
      assert.fail("expected a refusal");
    };
    const png = () =>
      twoColourPng(8, 8, [0, 0, 0], [255, 255, 255], (x) => x > 3);

    assert.equal(
      await refusal(
        client.addAttachment(antigravity.id, { name: "a.png", bytes: png() }),
      ),
      "invalid: This agent does not take images.",
    );
    assert.equal(
      await refusal(
        client.addAttachment(claude.id, {
          name: "notes.png",
          bytes: text("hello"),
        }),
      ),
      "invalid: Only PNG, JPEG, GIF and WebP images can be added.",
    );
    const sixMb = new Uint8Array(6 * 1024 * 1024);
    sixMb.set(pngHeader(10, 10));
    assert.equal(
      await refusal(
        client.addAttachment(claude.id, { name: "big.png", bytes: sixMb }),
      ),
      "invalid: This agent takes images of at most 5 MB.",
    );
    assert.equal(
      await refusal(
        client.addAttachment(codex.id, {
          name: "anim.gif",
          bytes: gif(2, 2, 2),
        }),
      ),
      "invalid: Animated images cannot be added.",
    );
    assert.equal(
      (await client.addAttachment(codex.id, { name: "big.png", bytes: sixMb }))
        .mime,
      "image/png",
    );

    // The IPC way in decodes base64 and keeps the detected type and a clean name.
    const { attachment } = await client.call("attachment.add", {
      threadId: claude.id,
      name: "/tmp/shots/\u202eshot.png",
      data: bytesToBase64(jpeg(4, 4)),
    });
    assert.equal(attachment.name, "shot.png");
    assert.equal(attachment.mime, "image/jpeg");
    const got = await client.call("attachment.get", { id: attachment.id });
    assert.deepEqual(base64ToBytes(got.data), jpeg(4, 4));

    // Five per message; another session's image.
    const six = await Promise.all(
      Array.from({ length: 6 }, (_, i) =>
        client.addAttachment(claude.id, { name: `${i}.png`, bytes: png() }),
      ),
    );
    assert.equal(
      await refusal(
        client.call("thread.send", {
          id: claude.id,
          clientMsgId: "m-six",
          text: "six",
          attachments: six.map((a) => a.id),
        }),
      ),
      "invalid: A message can carry at most 5 images.",
    );
    const other = await client.addAttachment(codex.id, {
      name: "o.png",
      bytes: png(),
    });
    assert.match(
      await refusal(
        client.call("thread.send", {
          id: claude.id,
          clientMsgId: "m-other",
          text: "other",
          attachments: [other.id],
        }),
      ),
      /^invalid: An image belongs to another session/,
    );
    await client.call("thread.send", {
      id: claude.id,
      clientMsgId: "m-ok",
      text: "(image)",
      attachments: [six[0].id, six[1].id],
    });
    // A message of the same thread may carry them again (Try again).
    const again = await client.call("thread.send", {
      id: claude.id,
      clientMsgId: "m-again",
      text: "again",
      attachments: [six[0].id, six[1].id],
    });
    assert.deepEqual(again.message.attachments, [six[0].id, six[1].id]);
    assert.match(
      await refusal(client.call("attachment.remove", { id: six[1].id })),
      /^invalid: /,
    );
    await client.call("attachment.remove", { id: six[2].id });
    assert.equal(
      await refusal(client.call("attachment.get", { id: six[2].id })),
      "not-found: Not found.",
    );

    // Removing the session removes its images.
    await client.call("thread.remove", { id: claude.id });
    assert.equal(
      await refusal(client.call("attachment.get", { id: six[3].id })),
      "not-found: Not found.",
    );
  } finally {
    client.shutdown();
  }
});
