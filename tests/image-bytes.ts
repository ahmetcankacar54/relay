// Small images built byte by byte for tests, the same files the engine's tests build
// (`crates/relay-agents/tests/support/images.rs`): their structure is whole (every chunk, segment
// or block where it belongs) as the engine walks it; the picture data itself is filler, as
// neither the engine nor the page ever decodes it.

const ascii = (text: string) => [...text].map((c) => c.charCodeAt(0));
const u16le = (n: number) => [n & 0xff, (n >> 8) & 0xff];
const u16be = (n: number) => [(n >> 8) & 0xff, n & 0xff];
const u32le = (n: number) => [...u16le(n & 0xffff), ...u16le(n >>> 16)];
const u32be = (n: number) => [...u16be(n >>> 16), ...u16be(n & 0xffff)];

function pngChunk(kind: string, data: ArrayLike<number>): number[] {
  // The CRC is not checked.
  return [
    ...u32be(data.length),
    ...ascii(kind),
    ...Array.from(data),
    0,
    0,
    0,
    0,
  ];
}

function pngWith(width: number, height: number, idat: number): Uint8Array {
  const signature = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];
  const ihdr = [...u32be(width), ...u32be(height), 8, 6, 0, 0, 0];
  const header = [...signature, ...pngChunk("IHDR", ihdr)];
  const end = pngChunk("IEND", []);
  const bytes = new Uint8Array(header.length + 12 + idat + end.length);
  bytes.set(header);
  let at = header.length;
  bytes.set([...u32be(idat), ...ascii("IDAT")], at);
  at += 8;
  bytes.fill(0x78, at, at + idat);
  at += idat + 4;
  bytes.set(end, at);
  return bytes;
}

/** A PNG of `width` × `height`. */
export function png(width: number, height: number): Uint8Array {
  return pngWith(width, height, 8);
}

/** A PNG of `width` × `height` that is exactly `length` bytes long (its IDAT holds the rest). */
export function pngOfLength(
  width: number,
  height: number,
  length: number,
): Uint8Array {
  const base = pngWith(width, height, 0).length;
  return pngWith(width, height, length - base);
}

/** An animated PNG: an `acTL` chunk before its data. */
export function apng(width: number, height: number): Uint8Array {
  const bytes = [...png(width, height)];
  // After IHDR: the signature (8) and IHDR (12 + 13).
  bytes.splice(8 + 25, 0, ...pngChunk("acTL", [0, 0, 0, 2, 0, 0, 0, 0]));
  return new Uint8Array(bytes);
}

export function jpeg(width: number, height: number): Uint8Array {
  return new Uint8Array([
    0xff,
    0xd8,
    // APP0 (JFIF), skipped by its length.
    ...[0xff, 0xe0, 0x00, 0x10],
    ...ascii("JFIF\0"),
    ...[1, 1, 0, 0, 1, 0, 1, 0, 0],
    // SOF0: length 17, precision 8, height, width, 3 components.
    ...[0xff, 0xc0, 0x00, 0x11, 0x08],
    ...u16be(height),
    ...u16be(width),
    ...[3, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1],
    // SOS: length 12, 3 components, then entropy-coded data with a stuffed byte and a restart.
    ...[0xff, 0xda, 0x00, 0x0c, 3, 1, 0, 2, 0x11, 3, 0x11, 0, 0x3f, 0],
    ...[0x12, 0x34, 0xff, 0x00, 0x56, 0xff, 0xd0, 0x78],
    0xff,
    0xd9,
  ]);
}

/** A GIF with `frames` pictures. */
export function gif(width: number, height: number, frames: number): Uint8Array {
  const bytes = [
    ...ascii("GIF89a"),
    ...u16le(width),
    ...u16le(height),
    // No global colour table.
    ...[0x00, 0, 0],
    // A graphic control extension, as an animation has.
    ...[0x21, 0xf9, 0x04, 0x00, 0x0a, 0x00, 0x00, 0x00],
  ];
  for (let n = 0; n < frames; n++) {
    bytes.push(0x2c, 0, 0, 0, 0, ...u16le(width), ...u16le(height));
    // No local colour table; the LZW minimum code size; one data sub-block, then the end.
    bytes.push(0x00, 0x02, 0x02, 0x4c, 0x01, 0x00);
  }
  bytes.push(0x3b);
  return new Uint8Array(bytes);
}

function riff(chunks: Array<[string, number[]]>): Uint8Array {
  const body = ascii("WEBP");
  for (const [kind, data] of chunks) {
    body.push(...ascii(kind), ...u32le(data.length), ...data);
    if (data.length % 2 === 1) body.push(0);
  }
  return new Uint8Array([...ascii("RIFF"), ...u32le(body.length), ...body]);
}

function vp8l(width: number, height: number): number[] {
  const bits = (width - 1) | ((height - 1) << 14);
  return [0x2f, ...u32le(bits >>> 0), 0, 0];
}

function vp8x(width: number, height: number, animated: boolean): number[] {
  return [
    animated ? 0x02 : 0x00,
    0,
    0,
    0,
    ...u32le(width - 1).slice(0, 3),
    ...u32le(height - 1).slice(0, 3),
  ];
}

/**
 * A WebP with an extended header (`VP8X`): a still one holds one lossless picture; an animated
 * one holds `ANIM` and two `ANMF` frames.
 */
export function webp(
  width: number,
  height: number,
  animated: boolean,
): Uint8Array {
  return animated
    ? riff([
        ["VP8X", vp8x(width, height, true)],
        ["ANIM", new Array<number>(6).fill(0)],
        ["ANMF", new Array<number>(16).fill(0)],
        ["ANMF", new Array<number>(16).fill(0)],
      ])
    : riff([
        ["VP8X", vp8x(width, height, false)],
        ["VP8L", vp8l(width, height)],
      ]);
}

/** A simple lossless WebP (`VP8L` alone). */
export function webpLossless(width: number, height: number): Uint8Array {
  return riff([["VP8L", vp8l(width, height)]]);
}

/** A simple lossy WebP (`VP8 ` alone): a key frame tag, the start code, width and height. */
export function webpLossy(width: number, height: number): Uint8Array {
  return riff([
    [
      "VP8 ",
      [
        0x10,
        0x02,
        0x00,
        0x9d,
        0x01,
        0x2a,
        ...u16le(width),
        ...u16le(height),
        0,
        0,
        0,
      ],
    ],
  ]);
}

const encode = (text: string) => new TextEncoder().encode(text);

export const PDF = encode("%PDF-1.7\n1 0 obj\n<<>>\nendobj\n");
export const SVG = encode(
  '<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"/>',
);
export const TEXT = encode("just some text, named like a picture\n");
