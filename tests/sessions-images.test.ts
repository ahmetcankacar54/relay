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
  type ImageCheck,
} from "../src/sessions/lib/images";
import { createImageCache } from "../src/sessions/store/images";
import {
  PDF,
  SVG,
  TEXT,
  apng,
  gif,
  jpeg,
  png,
  pngOfLength,
  webp,
  webpLossless,
  webpLossy,
} from "./image-bytes";

const text = (s: string) => new TextEncoder().encode(s);
const NO_LIMIT = IMAGE_MAX_BYTES;
const MIB = 1024 * 1024;
const concat = (...parts: ArrayLike<number>[]) =>
  new Uint8Array(parts.flatMap((part) => Array.from(part)));

test("each of the four types is told by its first bytes and its size read from its own header", () => {
  const drawn = twoColourPng(30, 20, [0, 0, 0], [255, 255, 255], () => false);
  assert.deepEqual(readImageHeader(drawn), {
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
    [webp(300, 200, false), 300, 200],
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
  for (const bytes of [
    drawn,
    png(640, 480),
    jpeg(1, 1),
    gif(1, 1, 1),
    webpLossy(1, 1),
  ]) {
    assert.equal(checkImage(bytes, NO_LIMIT).ok, true);
  }
});

test("a PDF, an SVG and a text file named .png are refused by their bytes", () => {
  const svg = text(
    '<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><script>alert(1)</script></svg>',
  );
  for (const bytes of [PDF, SVG, TEXT, svg]) {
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
  assert.deepEqual(checkImage(pngOfLength(100, 100, 10 * MIB + 1), NO_LIMIT), {
    ok: false,
    refusal: { kind: "size", limit: IMAGE_MAX_BYTES },
  });
  const sixMb = pngOfLength(100, 100, 6 * MIB);
  const fiveMb = 5 * MIB;
  assert.deepEqual(checkImage(sixMb, fiveMb), {
    ok: false,
    refusal: { kind: "agent-size", limit: fiveMb },
  });
  assert.equal(checkImage(sixMb, NO_LIMIT).ok, true);
  assert.deepEqual(checkImage(png(9_000, 10), NO_LIMIT), {
    ok: false,
    refusal: { kind: "side", limit: 8_192 },
  });
  assert.deepEqual(checkImage(jpeg(10, 9_000), NO_LIMIT), {
    ok: false,
    refusal: { kind: "side", limit: 8_192 },
  });
  assert.deepEqual(checkImage(jpeg(7_000, 7_000), NO_LIMIT), {
    ok: false,
    refusal: { kind: "pixels", limit: 40_000_000 },
  });
  assert.equal(checkImage(png(8_192, 4_000), NO_LIMIT).ok, true);
  assert.deepEqual(checkImageSize(10, 0), { kind: "no-images" });

  assert.equal(agentImageLimit(undefined), 0);
  assert.equal(agentImageLimit({ images: false, imageMaxBytes: fiveMb }), 0);
  assert.equal(
    agentImageLimit({ images: true, imageMaxBytes: 0 }),
    IMAGE_MAX_BYTES,
  );
  assert.equal(
    agentImageLimit({ images: true, imageMaxBytes: fiveMb }),
    fiveMb,
  );
  assert.equal(
    agentImageLimit({ images: true, imageMaxBytes: 50 * MIB }),
    IMAGE_MAX_BYTES,
  );
});

test("animated GIF, PNG and WebP are refused; one frame of each is not", () => {
  const animated: ImageCheck = { ok: false, refusal: { kind: "animated" } };
  assert.equal(readImageHeader(gif(4, 4, 2))?.animated, true);
  assert.deepEqual(checkImage(gif(4, 4, 2), NO_LIMIT), animated);
  assert.deepEqual(checkImage(apng(4, 4), NO_LIMIT), animated);
  assert.deepEqual(checkImage(webp(4, 4, true), NO_LIMIT), animated);
  assert.equal(checkImage(gif(4, 4, 1), NO_LIMIT).ok, true);
  assert.equal(checkImage(png(4, 4), NO_LIMIT).ok, true);
  assert.equal(checkImage(webp(4, 4, false), NO_LIMIT).ok, true);
});

// The cases of the engine's own test (`an_image_is_taken_only_when_its_whole_structure_reads` in
// crates/relay-agents/tests/attachments.rs), with the same files: the page takes and refuses
// exactly what the engine does.
test("an image is taken only when its whole structure reads, as the engine reads it", () => {
  const unreadable: ImageCheck = { ok: false, refusal: { kind: "header" } };
  const animated: ImageCheck = { ok: false, refusal: { kind: "animated" } };
  const check = (bytes: Uint8Array) => checkImage(bytes, NO_LIMIT);
  const kind = (bytes: Uint8Array) => {
    const result = check(bytes);
    return result.ok
      ? [result.info.type, result.info.width, result.info.height]
      : result.refusal.kind;
  };

  // GIF: every block to the trailer, exactly one picture.
  const still = gif(30, 20, 1);
  assert.deepEqual(kind(still), ["gif", 30, 20]);
  const broken = concat(still.slice(0, -1), [0x99, 0x2c, 0x3b]);
  assert.deepEqual(
    check(broken),
    unreadable,
    "a chain that breaks after the picture",
  );
  assert.deepEqual(
    check(still.slice(0, -3)),
    unreadable,
    "cut off in the middle of its picture",
  );
  assert.deepEqual(
    check(still.slice(0, -1)),
    unreadable,
    "ends before the trailer",
  );
  assert.deepEqual(check(gif(30, 20, 0)), unreadable, "no picture");
  assert.deepEqual(
    check(concat(still, gif(30, 20, 1).slice(13))),
    unreadable,
    "bytes after the trailer",
  );
  assert.deepEqual(check(gif(30, 20, 2)), animated);
  const twoThenBroken = gif(30, 20, 2);
  twoThenBroken[twoThenBroken.length - 1] = 0x99;
  assert.deepEqual(check(twoThenBroken), unreadable);
  const badCodeSize = still.slice();
  // The LZW code size of the one picture: after the header (13), the extension (8) and the
  // descriptor (10).
  badCodeSize[13 + 8 + 10] = 12;
  assert.deepEqual(check(badCodeSize), unreadable);
  // The picture's descriptor, as the engine reads it: empty, or reaching off the screen, and the
  // file is refused here as there. Its left, top, width and height follow the 0x2c at 13 + 8.
  const descriptor = 13 + 8;
  const withPicture = (at: number, value: number) => {
    const bytes = still.slice();
    bytes[descriptor + at] = value & 0xff;
    bytes[descriptor + at + 1] = value >> 8;
    return bytes;
  };
  assert.deepEqual(check(withPicture(5, 0)), unreadable, "no width");
  assert.deepEqual(check(withPicture(7, 0)), unreadable, "no height");
  assert.deepEqual(
    check(withPicture(5, 31)),
    unreadable,
    "wider than the screen",
  );
  assert.deepEqual(
    check(withPicture(7, 21)),
    unreadable,
    "taller than the screen",
  );
  assert.deepEqual(
    check(withPicture(1, 1)),
    unreadable,
    "pushed off to the right",
  );
  assert.deepEqual(check(withPicture(3, 1)), unreadable, "pushed off below");
  const inside = withPicture(5, 10);
  inside.set([20, 0, 0, 0], descriptor + 1);
  assert.deepEqual(kind(inside), ["gif", 30, 20], "a smaller picture inside");

  // PNG: IHDR first, an IDAT, IEND last with nothing after it; acTL makes it animated.
  const picture = png(40, 10);
  assert.deepEqual(kind(picture), ["png", 40, 10]);
  assert.deepEqual(check(picture.slice(0, -12)), unreadable, "no IEND");
  assert.deepEqual(check(concat(picture, [0])), unreadable, "bytes after IEND");
  const longChunk = picture.slice();
  longChunk.set([0, 0, 0x03, 0xe8], 8 + 25);
  assert.deepEqual(
    check(longChunk),
    unreadable,
    "a chunk longer than the file",
  );
  assert.deepEqual(check(apng(40, 10)), animated);

  // JPEG: one frame header, a scan, the end of image; bytes after it are not read.
  const photo = jpeg(64, 48);
  assert.deepEqual(kind(photo), ["jpeg", 64, 48]);
  assert.deepEqual(check(photo.slice(0, -2)), unreadable, "no end of image");
  const motionPhoto = concat(photo, text("\0\0\0\x18ftypmp42 trailing video"));
  assert.deepEqual(kind(motionPhoto), ["jpeg", 64, 48]);
  const at = (bytes: Uint8Array, marker: number) =>
    bytes.findIndex((byte, i) => byte === 0xff && bytes[i + 1] === marker);
  const sofAt = at(photo, 0xc0);
  const twoFrames = concat(
    photo.slice(0, sofAt),
    photo.slice(sofAt, sofAt + 19),
    photo.slice(sofAt),
  );
  assert.deepEqual(check(twoFrames), unreadable, "two frame headers");
  const noScan = concat(photo.slice(0, at(photo, 0xda)), [0xff, 0xd9]);
  assert.deepEqual(check(noScan), unreadable, "no scan");

  // WebP: the RIFF size covers the file; exactly one picture, the canvas's size.
  assert.deepEqual(kind(webp(50, 60, false)), ["webp", 50, 60]);
  assert.deepEqual(kind(webpLossless(7, 9)), ["webp", 7, 9]);
  assert.deepEqual(kind(webpLossy(33, 44)), ["webp", 33, 44]);
  assert.deepEqual(check(webp(50, 60, true)), animated);
  assert.deepEqual(
    check(concat(webpLossless(7, 9), text("VP8L"))),
    unreadable,
    "bytes past the RIFF size",
  );
  const mismatch = webp(50, 60, false);
  mismatch[12 + 8 + 4] = 99;
  assert.deepEqual(
    check(mismatch),
    unreadable,
    "a picture that is not the canvas's size",
  );
  const loneVp8x = webp(50, 60, false).slice(0, 12 + 8 + 10);
  new DataView(loneVp8x.buffer).setUint32(4, loneVp8x.length - 8, true);
  assert.deepEqual(check(loneVp8x), unreadable, "no picture");

  // As the engine's refusals of a cut file: too short to hold a header.
  assert.deepEqual(check(png(10, 10).slice(0, 18)), unreadable);
  assert.deepEqual(
    check(new Uint8Array([0xff, 0xd8, 0xff, 0xe0, 0x00])),
    unreadable,
  );
});

test("a truncated file cannot be read and is refused as such", () => {
  const cuts = [
    png(10, 10).slice(0, 20),
    jpeg(10, 10).slice(0, 24),
    gif(10, 10, 1).slice(0, 12),
    webp(10, 10, false).slice(0, 26),
    webpLossy(10, 10).slice(0, 28),
    // A JPEG whose data starts before any frame header.
    new Uint8Array([0xff, 0xd8, 0xff, 0xda, 0, 2, 0xff, 0xd9]),
    // Zero pixels wide.
    png(0, 10),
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
    ready?.status === "ready" ? ready.picture() : "",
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

test("a tile's thumbnail is made once per image, within the load's turn; the full picture only when asked for, or where no thumbnail could be made", async () => {
  const png = twoColourPng(4, 4, [0, 0, 0], [9, 9, 9], () => true);
  const made: number[] = [];
  let finish: Array<() => void> = [];
  const cache = createImageCache({
    loadsAtOnce: 1,
    client: {
      async call(_method: string, params: unknown) {
        const { id } = params as { id: string };
        return {
          attachment: {
            id,
            threadId: "t1",
            name: `${id}.png`,
            mime: "image/png",
            bytes: png.length,
          },
          data: bytesToBase64(png),
        };
      },
      addAttachment: () => Promise.reject(new Error("unused")),
      subscribe: () => () => {},
    } as never,
    makeThumbnail: (bytes) => {
      made.push(bytes.length);
      const canvas = { width: 8, height: 8 } as HTMLCanvasElement;
      return new Promise((resolve) => {
        finish.push(() =>
          resolve(
            made.length === 2 ? undefined : { canvas, width: 4, height: 4 },
          ),
        );
      });
    },
  });
  const settle = () => new Promise((resolve) => setTimeout(resolve, 0));
  cache.hold("a");
  cache.hold("b");
  await settle();
  // One at a time: the second load waits until the first one's thumbnail is made.
  assert.deepEqual(made, [png.length]);
  assert.deepEqual(cache.get("a"), { status: "loading" });
  assert.equal(cache.loading(), 1);
  finish.shift()!();
  await settle();
  const a = cache.get("a");
  assert.equal(a?.status, "ready");
  assert.equal(a?.status === "ready" && a.thumbnail?.width, 4);
  // A thumbnail's pixels count towards the budget with the bytes.
  assert.equal(cache.heldBytes(), png.length + 8 * 8 * 4);
  const picture = a?.status === "ready" ? a.picture() : "";
  assert.match(picture, /^data:image\/png;base64,/);
  assert.equal(a?.status === "ready" && a.picture(), picture);
  // Where no thumbnail could be made, the tile draws the full picture as before.
  assert.deepEqual(made, [png.length, png.length]);
  finish.shift()!();
  await settle();
  const b = cache.get("b");
  assert.equal(b?.status, "ready");
  assert.equal(b?.status === "ready" && b.thumbnail, undefined);
  finish = [];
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
    const sixMb = pngOfLength(10, 10, 6 * MIB);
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
