// Images in a message, checked on the page before anything is sent. The engine checks every one
// again; these only spare the owner a round trip and say why in their own sentence.
//
// The type is read from the file's first bytes and the size from its own header, never from a
// name or a declared type, and nothing is decoded. A file is taken only when its whole structure
// reads the way the engine walks it, so the page refuses exactly what the engine would.

export type ImageType = "png" | "jpeg" | "gif" | "webp";

export const IMAGE_MIME: Readonly<Record<ImageType, string>> = {
  png: "image/png",
  jpeg: "image/jpeg",
  gif: "image/gif",
  webp: "image/webp",
};

/** What the file chooser offers. */
export const IMAGE_ACCEPT = Object.values(IMAGE_MIME).join(",");

/** The largest image the engine takes, whatever the agent (10 MiB, as the engine's constant). */
export const IMAGE_MAX_BYTES = 10 * 1024 * 1024;
/** The most pixels on either side. */
export const IMAGE_MAX_SIDE = 8_192;
/** The most pixels in all. */
export const IMAGE_MAX_PIXELS = 40_000_000;
/** The most images one message carries. */
export const IMAGES_PER_MESSAGE = 5;

export interface ImageInfo {
  type: ImageType;
  mime: string;
  width: number;
  height: number;
  animated: boolean;
}

export type ImageRefusal =
  | { kind: "type" }
  | { kind: "header" }
  | { kind: "size"; limit: number }
  | { kind: "agent-size"; limit: number }
  | { kind: "side"; limit: number }
  | { kind: "pixels"; limit: number }
  | { kind: "animated" }
  | { kind: "count"; limit: number }
  | { kind: "no-images" };

export type ImageCheck =
  { ok: true; info: ImageInfo } | { ok: false; refusal: ImageRefusal };

function startsWith(bytes: Uint8Array, at: number, ascii: string): boolean {
  if (bytes.length < at + ascii.length) return false;
  for (let i = 0; i < ascii.length; i++) {
    if (bytes[at + i] !== ascii.charCodeAt(i)) return false;
  }
  return true;
}

const PNG_SIGNATURE = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];

/** The type by the file's first bytes: one of the four, or nothing. */
export function detectImageType(bytes: Uint8Array): ImageType | undefined {
  if (
    bytes.length >= PNG_SIGNATURE.length &&
    PNG_SIGNATURE.every((byte, i) => bytes[i] === byte)
  ) {
    return "png";
  }
  if (
    bytes.length >= 3 &&
    bytes[0] === 0xff &&
    bytes[1] === 0xd8 &&
    bytes[2] === 0xff
  ) {
    return "jpeg";
  }
  if (startsWith(bytes, 0, "GIF87a") || startsWith(bytes, 0, "GIF89a")) {
    return "gif";
  }
  if (startsWith(bytes, 0, "RIFF") && startsWith(bytes, 8, "WEBP")) {
    return "webp";
  }
  return undefined;
}

// Reads of a whole number at an offset: nothing when the file ends before it.
function u16be(b: Uint8Array, at: number): number | undefined {
  if (at < 0 || at + 2 > b.length) return undefined;
  return (b[at] << 8) | b[at + 1];
}
function u16le(b: Uint8Array, at: number): number | undefined {
  if (at < 0 || at + 2 > b.length) return undefined;
  return b[at] | (b[at + 1] << 8);
}
function u24le(b: Uint8Array, at: number): number | undefined {
  if (at < 0 || at + 3 > b.length) return undefined;
  return b[at] | (b[at + 1] << 8) | (b[at + 2] << 16);
}
function u32be(b: Uint8Array, at: number): number | undefined {
  if (at < 0 || at + 4 > b.length) return undefined;
  return b[at] * 0x1000000 + ((b[at + 1] << 16) | (b[at + 2] << 8) | b[at + 3]);
}
function u32le(b: Uint8Array, at: number): number | undefined {
  if (at < 0 || at + 4 > b.length) return undefined;
  return b[at + 3] * 0x1000000 + ((b[at + 2] << 16) | (b[at + 1] << 8) | b[at]);
}

type Size = { width: number; height: number; animated: boolean };

// Each reader walks the file's own structure (its chunks, segments or blocks, by their lengths,
// never decoding the picture) all the way to where every decoder stops, and answers nothing when
// that walk breaks, ends early or leaves something it cannot place: the same walk as the engine's
// (`crates/relay-agents/src/images.rs`), so the page takes exactly the files the engine takes.

const isAsciiLetter = (byte: number) =>
  (byte >= 0x41 && byte <= 0x5a) || (byte >= 0x61 && byte <= 0x7a);

/**
 * PNG: the signature, then a chain of chunks (length, type, data, CRC), each whole within the
 * file: IHDR first (13 bytes, the width and the height), at least one IDAT, and IEND last with
 * nothing after it. An `acTL` chunk anywhere makes it an animated PNG. CRCs are not checked.
 */
function pngSize(b: Uint8Array): Size | undefined {
  let at = PNG_SIGNATURE.length;
  let size: { width: number; height: number } | undefined;
  let animated = false;
  let dataChunks = 0;
  for (;;) {
    const length = u32be(b, at);
    if (length === undefined || length > 0x7fffffff) return undefined;
    if (at + 8 > b.length) return undefined;
    for (let i = at + 4; i < at + 8; i++) {
      if (!isAsciiLetter(b[i])) return undefined;
    }
    const end = at + 12 + length;
    if (end > b.length) return undefined;
    const first = at === PNG_SIGNATURE.length;
    if (startsWith(b, at + 4, "IHDR")) {
      if (!first || length !== 13) return undefined;
      const width = u32be(b, at + 8);
      const height = u32be(b, at + 12);
      if (width === undefined || height === undefined) return undefined;
      size = { width, height };
    } else if (first) {
      return undefined;
    } else if (startsWith(b, at + 4, "acTL")) {
      animated = true;
    } else if (startsWith(b, at + 4, "IDAT")) {
      dataChunks += 1;
    } else if (startsWith(b, at + 4, "IEND")) {
      if (length !== 0 || end !== b.length || dataChunks === 0 || !size) {
        return undefined;
      }
      return { ...size, animated };
    }
    at = end;
  }
}

/** SOF0 to SOF15, except DHT (C4), JPG (C8) and DAC (CC). */
function isFrameMarker(marker: number): boolean {
  return (
    marker >= 0xc0 &&
    marker <= 0xcf &&
    marker !== 0xc4 &&
    marker !== 0xc8 &&
    marker !== 0xcc
  );
}

/**
 * JPEG: from the start of image, every marker segment by its length, each whole within the file;
 * exactly one frame header (SOF, the width and the height); after each start of scan, its
 * entropy-coded data up to the next marker that is not a stuffed byte or a restart; at least one
 * scan; then the end of image. Bytes after the end of image are not read: every decoder stops
 * there, and phones append data of their own (a motion photo's video) after it.
 */
function jpegSize(b: Uint8Array): Size | undefined {
  let at = 2;
  let frame: { width: number; height: number } | undefined;
  let scans = 0;
  for (;;) {
    if (at >= b.length || b[at] !== 0xff) return undefined;
    while (at < b.length && b[at] === 0xff) at += 1;
    if (at >= b.length) return undefined;
    const marker = b[at];
    at += 1;
    // A second start of image.
    if (marker === 0xd8) return undefined;
    // Markers that stand alone, without a length.
    if (marker === 0x01 || (marker >= 0xd0 && marker <= 0xd7)) continue;
    if (marker === 0xd9) {
      if (!frame || scans === 0) return undefined;
      return { ...frame, animated: false };
    }
    const length = u16be(b, at);
    if (length === undefined || length < 2 || at + length > b.length) {
      return undefined;
    }
    if (isFrameMarker(marker)) {
      if (frame || length < 8) return undefined;
      const height = u16be(b, at + 3);
      const width = u16be(b, at + 5);
      if (width === undefined || height === undefined) return undefined;
      frame = { width, height };
    }
    at += length;
    if (marker === 0xda) {
      // A scan before the frame header.
      if (!frame) return undefined;
      scans += 1;
      for (;;) {
        const next = b.indexOf(0xff, at);
        if (next < 0 || next + 1 >= b.length) return undefined;
        const after = b[next + 1];
        if (after === 0x00 || (after >= 0xd0 && after <= 0xd7)) {
          // A stuffed byte or a restart marker belongs to the data.
          at = next + 2;
        } else if (after === 0xff) {
          // A fill byte before a marker.
          at = next + 1;
        } else {
          at = next;
          break;
        }
      }
    }
  }
}

/**
 * Skips a chain of GIF data sub-blocks; the offset after its terminator, or nothing when the
 * chain runs past the end of the file.
 */
function skipSubBlocks(b: Uint8Array, at: number): number | undefined {
  for (;;) {
    if (at >= b.length) return undefined;
    const size = b[at];
    at += 1;
    if (size === 0) return at;
    at += size;
  }
}

/**
 * GIF: the screen descriptor (the width and the height) and its colour table, then every block to
 * the trailer: extensions (a label, then sub-blocks) and pictures (a descriptor whose picture is
 * not empty and lies within the screen, a colour table, an LZW code size of at most 11, then
 * sub-blocks), each whole within the file: the engine's rules (crates/relay-agents/src/images.rs). Anything else
 * where a block should start, a file that ends before the trailer, or bytes after it, and it is
 * not read. Exactly one picture is a still image; more is an animation.
 */
function gifSize(b: Uint8Array): Size | undefined {
  // The signature (6 bytes) and the screen descriptor (7 bytes).
  if (b.length < 13) return undefined;
  const width = b[6] | (b[7] << 8);
  const height = b[8] | (b[9] << 8);
  const flags = b[10];
  let at = 13;
  if (flags & 0x80) at += 3 * (1 << ((flags & 0x07) + 1));
  let pictures = 0;
  for (;;) {
    if (at >= b.length) return undefined;
    const block = b[at];
    if (block === 0x3b) {
      if (at + 1 !== b.length) return undefined;
      break;
    }
    if (block === 0x21) {
      if (at + 1 >= b.length) return undefined;
      const next = skipSubBlocks(b, at + 2);
      if (next === undefined) return undefined;
      at = next;
    } else if (block === 0x2c) {
      if (at + 9 >= b.length) return undefined;
      // The picture lies within the screen, as the engine requires: its offset and its own
      // size, from the descriptor, never reach past the width and height read above.
      const left = b[at + 1] | (b[at + 2] << 8);
      const top = b[at + 3] | (b[at + 4] << 8);
      const ownWidth = b[at + 5] | (b[at + 6] << 8);
      const ownHeight = b[at + 7] | (b[at + 8] << 8);
      if (
        ownWidth === 0 ||
        ownHeight === 0 ||
        left + ownWidth > width ||
        top + ownHeight > height
      ) {
        return undefined;
      }
      const local = b[at + 9];
      at += 10;
      if (local & 0x80) at += 3 * (1 << ((local & 0x07) + 1));
      if (at >= b.length || b[at] > 11) return undefined;
      const next = skipSubBlocks(b, at + 1);
      if (next === undefined) return undefined;
      at = next;
      pictures += 1;
    } else {
      return undefined;
    }
  }
  if (pictures === 0) return undefined;
  return { width, height, animated: pictures > 1 };
}

/** A lossy `VP8 ` bitstream: a key frame, the start code 9D 01 2A, then 14-bit width and height. */
function vp8Size(b: Uint8Array, data: number, length: number) {
  if (length < 10) return undefined;
  if (b[data] & 0x01 || b[data + 3] !== 0x9d || b[data + 4] !== 0x01) {
    return undefined;
  }
  if (b[data + 5] !== 0x2a) return undefined;
  const width = u16le(b, data + 6);
  const height = u16le(b, data + 8);
  if (width === undefined || height === undefined) return undefined;
  return { width: width & 0x3fff, height: height & 0x3fff };
}

/** A lossless `VP8L` bitstream: the signature 2F, 14-bit width and height less one, version 0. */
function vp8lSize(b: Uint8Array, data: number, length: number) {
  if (length < 5 || b[data] !== 0x2f) return undefined;
  const bits = u32le(b, data + 1);
  if (bits === undefined || bits >>> 29 !== 0) return undefined;
  return { width: (bits & 0x3fff) + 1, height: ((bits >>> 14) & 0x3fff) + 1 };
}

/**
 * WebP: the RIFF size must cover the file exactly; then every chunk (type, length, data, a pad
 * byte when the length is odd), each whole within it. The first chunk is `VP8 `, `VP8L` or
 * `VP8X`; there is exactly one picture (`VP8 ` or `VP8L`, read as above), and with `VP8X` its
 * size must be the canvas's. The animation flag of `VP8X`, or an `ANIM` or `ANMF` chunk, makes it
 * an animation.
 */
function webpSize(b: Uint8Array): Size | undefined {
  const riff = u32le(b, 4);
  if (riff === undefined || riff < 4 || riff + 8 !== b.length) return undefined;
  let at = 12;
  let canvas: { width: number; height: number } | undefined;
  let picture: { width: number; height: number } | undefined;
  let animated = false;
  while (at < b.length) {
    const length = u32le(b, at + 4);
    if (length === undefined) return undefined;
    const data = at + 8;
    const end = data + length + (length & 1);
    if (end > b.length) return undefined;
    const first = at === 12;
    if (startsWith(b, at, "VP8X")) {
      if (!first || length < 10) return undefined;
      animated ||= (b[data] & 0x02) !== 0;
      const width = u24le(b, data + 4);
      const height = u24le(b, data + 7);
      if (width === undefined || height === undefined) return undefined;
      canvas = { width: width + 1, height: height + 1 };
    } else if (startsWith(b, at, "VP8 ") || startsWith(b, at, "VP8L")) {
      if (picture) return undefined;
      picture = startsWith(b, at, "VP8 ")
        ? vp8Size(b, data, length)
        : vp8lSize(b, data, length);
      if (!picture) return undefined;
    } else if (first) {
      return undefined;
    } else if (startsWith(b, at, "ANIM") || startsWith(b, at, "ANMF")) {
      animated = true;
    }
    at = end;
  }
  if (animated) {
    if (!canvas) return undefined;
    return { ...canvas, animated: true };
  }
  if (!picture) return undefined;
  if (
    canvas &&
    (canvas.width !== picture.width || canvas.height !== picture.height)
  ) {
    return undefined;
  }
  return { ...picture, animated: false };
}

/** The type, width and height from the file's own header; nothing when it cannot be read. */
export function readImageHeader(bytes: Uint8Array): ImageInfo | undefined {
  const type = detectImageType(bytes);
  if (!type) return undefined;
  const size =
    type === "png"
      ? pngSize(bytes)
      : type === "jpeg"
        ? jpegSize(bytes)
        : type === "gif"
          ? gifSize(bytes)
          : webpSize(bytes);
  if (!size || size.width < 1 || size.height < 1) return undefined;
  return { type, mime: IMAGE_MIME[type], ...size };
}

/**
 * The largest image an agent takes: 0 when it takes none, never above the engine's limit (an agent
 * that takes images with no figure of its own takes the engine's).
 */
export function agentImageLimit(
  capabilities: { images: boolean; imageMaxBytes: number } | undefined,
): number {
  if (!capabilities?.images) return 0;
  const own = capabilities.imageMaxBytes;
  if (own <= 0) return IMAGE_MAX_BYTES;
  return Math.min(own, IMAGE_MAX_BYTES);
}

/** Checks a size alone, before the file is read. */
export function checkImageSize(
  bytes: number,
  agentLimit: number,
): ImageRefusal | undefined {
  if (agentLimit <= 0) return { kind: "no-images" };
  if (bytes > IMAGE_MAX_BYTES) return { kind: "size", limit: IMAGE_MAX_BYTES };
  if (bytes > agentLimit) return { kind: "agent-size", limit: agentLimit };
  return undefined;
}

/** Every page-side check of one image, in the order the owner can act on them. */
export function checkImage(bytes: Uint8Array, agentLimit: number): ImageCheck {
  const sized = checkImageSize(bytes.length, agentLimit);
  if (sized) return { ok: false, refusal: sized };
  if (!detectImageType(bytes)) return { ok: false, refusal: { kind: "type" } };
  const info = readImageHeader(bytes);
  if (!info) return { ok: false, refusal: { kind: "header" } };
  if (info.animated) return { ok: false, refusal: { kind: "animated" } };
  if (info.width > IMAGE_MAX_SIDE || info.height > IMAGE_MAX_SIDE) {
    return { ok: false, refusal: { kind: "side", limit: IMAGE_MAX_SIDE } };
  }
  if (info.width * info.height > IMAGE_MAX_PIXELS) {
    return { ok: false, refusal: { kind: "pixels", limit: IMAGE_MAX_PIXELS } };
  }
  return { ok: true, info };
}

export function bytesToBase64(bytes: Uint8Array): string {
  let binary = "";
  const CHUNK = 0x8000;
  for (let at = 0; at < bytes.length; at += CHUNK) {
    binary += String.fromCharCode(...bytes.subarray(at, at + CHUNK));
  }
  return btoa(binary);
}

/** Bytes from base64; nothing when the text is not base64. */
export function base64ToBytes(data: string): Uint8Array | undefined {
  let binary: string;
  try {
    binary = atob(data);
  } catch {
    return undefined;
  }
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
  return bytes;
}

/**
 * The only address an image is drawn from: a `data:` address built here from bytes the page holds,
 * with the type its first bytes say. Nothing for anything that is not one of the four.
 */
export function imageDataUrl(bytes: Uint8Array): string | undefined {
  const type = detectImageType(bytes);
  if (!type) return undefined;
  return `data:${IMAGE_MIME[type]};base64,${bytesToBase64(bytes)}`;
}

// Control characters and the marks that turn text around, which could make one name read as another.
const UNSAFE_NAME_CHARS = new RegExp(
  "[\\u0000-\\u001f\\u007f-\\u009f\\u061c\\u200e\\u200f\\u202a-\\u202e\\u2066-\\u2069]",
  "g",
);
const MAX_NAME_CHARS = 120;

/** A file name as a label: its last path part, without control or direction marks, at most 120 characters. */
export function imageLabel(name: string, fallback = "image"): string {
  const last = name.split(/[\\/]/).pop() ?? "";
  const clean = [...last.replace(UNSAFE_NAME_CHARS, "").trim()]
    .slice(0, MAX_NAME_CHARS)
    .join("");
  return clean || fallback;
}

/** A byte count as megabytes for a sentence, at most one decimal ("10", "5", "2.5"). */
export function megabytes(bytes: number, language: string): string {
  const value = Math.round((bytes / (1024 * 1024)) * 10) / 10;
  try {
    return new Intl.NumberFormat(language, { maximumFractionDigits: 1 }).format(
      value,
    );
  } catch {
    return String(value);
  }
}

/** A whole number for a sentence ("8,192", "8.192"). */
export function wholeNumber(value: number, language: string): string {
  try {
    return new Intl.NumberFormat(language).format(value);
  } catch {
    return String(value);
  }
}
