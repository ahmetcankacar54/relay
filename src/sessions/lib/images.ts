// Images in a message, checked on the page before anything is sent. The engine checks every one
// again; these only spare the owner a round trip and say why in their own sentence.
//
// The type is read from the file's first bytes and the size from its own header, never from a
// name or a declared type, and nothing is decoded.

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

const u16be = (b: Uint8Array, at: number) => (b[at] << 8) | b[at + 1];
const u16le = (b: Uint8Array, at: number) => b[at] | (b[at + 1] << 8);
const u24le = (b: Uint8Array, at: number) =>
  b[at] | (b[at + 1] << 8) | (b[at + 2] << 16);
const u32be = (b: Uint8Array, at: number) =>
  b[at] * 0x1000000 + ((b[at + 1] << 16) | (b[at + 2] << 8) | b[at + 3]);

type Size = { width: number; height: number; animated: boolean };

function pngSize(b: Uint8Array): Size | undefined {
  // Signature, then the IHDR chunk: length, "IHDR", width, height.
  if (b.length < 24 || !startsWith(b, 12, "IHDR")) return undefined;
  return { width: u32be(b, 16), height: u32be(b, 20), animated: false };
}

function isFrameMarker(marker: number): boolean {
  // SOF0 to SOF15, except DHT (C4), JPG (C8) and DAC (CC).
  return (
    marker >= 0xc0 &&
    marker <= 0xcf &&
    marker !== 0xc4 &&
    marker !== 0xc8 &&
    marker !== 0xcc
  );
}

function jpegSize(b: Uint8Array): Size | undefined {
  let at = 2;
  while (at < b.length) {
    if (b[at] !== 0xff) return undefined;
    while (at < b.length && b[at] === 0xff) at += 1;
    if (at >= b.length) return undefined;
    const marker = b[at];
    at += 1;
    // Markers that stand alone, without a length.
    if (
      marker === 0xd8 ||
      marker === 0x01 ||
      (marker >= 0xd0 && marker <= 0xd7)
    )
      continue;
    // The end of the image, or its data, before any frame header.
    if (marker === 0xd9 || marker === 0xda) return undefined;
    if (at + 2 > b.length) return undefined;
    const length = u16be(b, at);
    if (length < 2) return undefined;
    if (isFrameMarker(marker)) {
      if (length < 7 || at + 7 > b.length) return undefined;
      return {
        height: u16be(b, at + 3),
        width: u16be(b, at + 5),
        animated: false,
      };
    }
    at += length;
  }
  return undefined;
}

/** Skips a chain of GIF data sub-blocks; the offset after its terminator, or undefined. */
function skipSubBlocks(b: Uint8Array, at: number): number | undefined {
  while (at < b.length) {
    const size = b[at];
    at += 1;
    if (size === 0) return at;
    at += size;
  }
  return undefined;
}

function gifSize(b: Uint8Array): Size | undefined {
  if (b.length < 13) return undefined;
  const width = u16le(b, 6);
  const height = u16le(b, 8);
  const flags = b[10];
  let at = 13;
  if (flags & 0x80) at += 3 * (1 << ((flags & 0x07) + 1));
  let frames = 0;
  while (at < b.length) {
    const block = b[at];
    if (block === 0x3b) break; // trailer
    if (block === 0x21) {
      // An extension: its label, then data sub-blocks.
      const next = skipSubBlocks(b, at + 2);
      if (next === undefined) break;
      at = next;
      continue;
    }
    if (block !== 0x2c) {
      if (frames === 0) return undefined;
      break;
    }
    // An image descriptor: 9 bytes, a local colour table, the LZW code size, data sub-blocks.
    if (at + 10 > b.length) break;
    frames += 1;
    if (frames > 1) break;
    const local = b[at + 9];
    at += 10;
    if (local & 0x80) at += 3 * (1 << ((local & 0x07) + 1));
    const next = skipSubBlocks(b, at + 1);
    if (next === undefined) break;
    at = next;
  }
  if (frames === 0) return undefined;
  return { width, height, animated: frames > 1 };
}

function webpSize(b: Uint8Array): Size | undefined {
  if (startsWith(b, 12, "VP8 ")) {
    // Frame tag (3 bytes), start code 9D 01 2A, then 14-bit width and height.
    if (b.length < 30 || b[23] !== 0x9d || b[24] !== 0x01 || b[25] !== 0x2a) {
      return undefined;
    }
    return {
      width: u16le(b, 26) & 0x3fff,
      height: u16le(b, 28) & 0x3fff,
      animated: false,
    };
  }
  if (startsWith(b, 12, "VP8L")) {
    if (b.length < 25 || b[20] !== 0x2f) return undefined;
    const bits = b[21] | (b[22] << 8) | (b[23] << 16) | (b[24] << 24);
    return {
      width: (bits & 0x3fff) + 1,
      height: ((bits >>> 14) & 0x3fff) + 1,
      animated: false,
    };
  }
  if (startsWith(b, 12, "VP8X")) {
    if (b.length < 30) return undefined;
    return {
      width: u24le(b, 24) + 1,
      height: u24le(b, 27) + 1,
      animated: (b[20] & 0x02) !== 0,
    };
  }
  return undefined;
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

/** The largest image an agent takes: 0 when it takes none, never above the engine's limit. */
export function agentImageLimit(
  capabilities: { images: boolean; imageMaxBytes?: number } | undefined,
): number {
  if (!capabilities?.images) return 0;
  const own = capabilities.imageMaxBytes;
  if (own === undefined || own <= 0) return IMAGE_MAX_BYTES;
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
