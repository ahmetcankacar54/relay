// Small two-colour PNG pictures made in code, for the demo client's sample images and the browser
// checks: the repository holds no image files for them. Stored (uncompressed) deflate blocks keep
// the encoder short; a 1-bit palette keeps the pictures a few kilobytes.

const CRC_TABLE = (() => {
  const table = new Uint32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    table[n] = c >>> 0;
  }
  return table;
})();

function crc32(bytes: Uint8Array): number {
  let c = 0xffffffff;
  for (const byte of bytes) c = CRC_TABLE[(c ^ byte) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}

function adler32(bytes: Uint8Array): number {
  let a = 1;
  let b = 0;
  for (const byte of bytes) {
    a = (a + byte) % 65521;
    b = (b + a) % 65521;
  }
  return ((b << 16) | a) >>> 0;
}

function putU32(out: Uint8Array, at: number, value: number): void {
  out[at] = (value >>> 24) & 0xff;
  out[at + 1] = (value >>> 16) & 0xff;
  out[at + 2] = (value >>> 8) & 0xff;
  out[at + 3] = value & 0xff;
}

/** A zlib stream of stored deflate blocks. */
function zlibStored(raw: Uint8Array): Uint8Array {
  const MAX_BLOCK = 0xffff;
  const blocks = Math.max(1, Math.ceil(raw.length / MAX_BLOCK));
  const out = new Uint8Array(2 + blocks * 5 + raw.length + 4);
  out[0] = 0x78;
  out[1] = 0x01;
  let at = 2;
  for (let block = 0; block < blocks; block++) {
    const start = block * MAX_BLOCK;
    const length = Math.min(MAX_BLOCK, raw.length - start);
    out[at] = block === blocks - 1 ? 1 : 0;
    out[at + 1] = length & 0xff;
    out[at + 2] = length >>> 8;
    out[at + 3] = ~length & 0xff;
    out[at + 4] = (~length >>> 8) & 0xff;
    at += 5;
    out.set(raw.subarray(start, start + length), at);
    at += length;
  }
  putU32(out, at, adler32(raw));
  return out;
}

function pngChunk(type: string, data: Uint8Array): Uint8Array {
  const out = new Uint8Array(12 + data.length);
  putU32(out, 0, data.length);
  for (let i = 0; i < 4; i++) out[4 + i] = type.charCodeAt(i);
  out.set(data, 8);
  putU32(out, 8 + data.length, crc32(out.subarray(4, 8 + data.length)));
  return out;
}

export type Rgb = readonly [number, number, number];

/**
 * A PNG of `width` × `height` pixels in two colours: `ink(x, y)` says which pixels take the second.
 */
export function twoColourPng(
  width: number,
  height: number,
  paper: Rgb,
  inkColour: Rgb,
  ink: (x: number, y: number) => boolean,
): Uint8Array {
  const rowBytes = Math.ceil(width / 8);
  const raw = new Uint8Array(height * (rowBytes + 1));
  for (let y = 0; y < height; y++) {
    const row = y * (rowBytes + 1);
    for (let x = 0; x < width; x++) {
      if (ink(x, y)) raw[row + 1 + (x >> 3)] |= 0x80 >> (x & 7);
    }
  }
  const header = new Uint8Array(13);
  putU32(header, 0, width);
  putU32(header, 4, height);
  header[8] = 1; // bit depth
  header[9] = 3; // indexed colour
  const palette = new Uint8Array([...paper, ...inkColour]);
  const parts = [
    new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    pngChunk("IHDR", header),
    pngChunk("PLTE", palette),
    pngChunk("IDAT", zlibStored(raw)),
    pngChunk("IEND", new Uint8Array(0)),
  ];
  const out = new Uint8Array(parts.reduce((sum, part) => sum + part.length, 0));
  let at = 0;
  for (const part of parts) {
    out.set(part, at);
    at += part.length;
  }
  return out;
}

/** A sketch of a wide page: a frame, a heading bar and three text lines. */
export function demoWidePicture(width = 1600, height = 320): Uint8Array {
  return twoColourPng(
    width,
    height,
    [236, 233, 226],
    [58, 56, 52],
    (x, y) =>
      x < 6 ||
      y < 6 ||
      x >= width - 6 ||
      y >= height - 6 ||
      (y >= 40 && y < 72 && x >= 40 && x < width * 0.45) ||
      ((y - 110) % 50 < 14 && y >= 110 && y < 260 && x >= 40 && x < width - 40),
  );
}

/** A sketch of a tall phone screen: a frame, a status bar and a button. */
export function demoTallPicture(width = 260, height = 1100): Uint8Array {
  return twoColourPng(
    width,
    height,
    [221, 230, 240],
    [31, 64, 104],
    (x, y) =>
      x < 4 ||
      y < 4 ||
      x >= width - 4 ||
      y >= height - 4 ||
      y < 36 ||
      (y >= height - 140 && y < height - 90 && x >= 30 && x < width - 30),
  );
}

/** A small square with a diagonal, in one of a few colours. */
export function demoSwatch(index: number, size = 64): Uint8Array {
  const inks: Rgb[] = [
    [196, 84, 40],
    [40, 120, 90],
    [60, 90, 170],
    [150, 60, 140],
    [170, 140, 30],
  ];
  return twoColourPng(
    size,
    size,
    [245, 244, 242],
    inks[index % inks.length],
    (x, y) => Math.abs(x - y) < 6 || x < 3 || y < 3,
  );
}
