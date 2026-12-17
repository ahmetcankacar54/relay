import assert from "node:assert/strict";
import test from "node:test";
import { encodeQr, qrToSvgPath, type QrCode } from "../src/lib/qr";

function rows(code: QrCode): string[] {
  return code.modules.map((row) =>
    row.map((dark) => (dark ? "#" : ".")).join(""),
  );
}

// Expected matrices from an independent encoder, libqrencode 4.1.1:
//   qrencode -l M -8 -m 0 -t ASCII -o - '<text>'
// Each "##" pair of its output is "#" here and each pair of spaces is ".".
const KNOWN: [string, string[]][] = [
  [
    "Relay",
    [
      "#######..##.#.#######",
      "#.....#..#..#.#.....#",
      "#.###.#.##.#..#.###.#",
      "#.###.#.#..#..#.###.#",
      "#.###.#.###.#.#.###.#",
      "#.....#.####..#.....#",
      "#######.#.#.#.#######",
      "........###..........",
      "#.#####....#..#####..",
      "#..###.##.#####..##.#",
      ".###..#.....#.##.###.",
      ".###.......####..##.#",
      "##..###..#..#..#.....",
      "........###.#..#.#.#.",
      "#######....#.#..#.##.",
      "#.....#.###....#####.",
      "#.###.#.#..#.#..#..#.",
      "#.###.#.##.#####..#..",
      "#.###.#.#.#.#.##.##..",
      "#.....#....####..##..",
      "#######.#.#.#..###.#.",
    ],
  ],
  [
    "Grüße aus Köln — 東京 🙂",
    [
      "#######.##..#..##.###.#######",
      "#.....#.##.#..##..###.#.....#",
      "#.###.#......###.#.#..#.###.#",
      "#.###.#.#.###...#.#...#.###.#",
      "#.###.#..##.##....###.#.###.#",
      "#.....#...###.#...##..#.....#",
      "#######.#.#.#.#.#.#.#.#######",
      "........#######...#..........",
      "#.##.###...#.##.##.##.#..#.##",
      "..####.###.##..##....#.####.#",
      "#.#..###.##.#.##.#.##.##..#.#",
      "...#......#.####.###.#....##.",
      "#.#..######......#....#....#.",
      "...#.#.#.#####...#..#..#..#..",
      "....#.##..#.#.#.#.#...###.##.",
      "..#.##..###..#...###..#.#.###",
      ".##.####....#.......#.#.###..",
      "...#.........#..###.##.#..##.",
      "#.##..#....##...####...####..",
      "....##....##........#.#..####",
      ".#....#..#####.#.#.##########",
      "........#..#####.##.#...##.#.",
      "#######.##..##.######.#.####.",
      "#.....#.###....#...##...##.##",
      "#.###.#...#...#.###.#####.##.",
      "#.###.#.##.#..#..#...#..#.#.#",
      "#.###.#.#.#.#####...#..#.#..#",
      "#.....#.....####.##.#.####.#.",
      "#######.#####.#.#.###..#...#.",
    ],
  ],
  [
    "The quick brown fox jumps over the lazy dog, then reads a QR code of version seven at error correction level M.",
    [
      "#######....#.##..###.#.#.#...####...#.#######",
      "#.....#..#...#.###.#..###.#....#...#..#.....#",
      "#.###.#.####.#..##...#..###.#.#.##.#..#.###.#",
      "#.###.#.##...######.###.#.#...##...##.#.###.#",
      "#.###.#.#.#.###..#.#########.##.#.###.#.###.#",
      "#.....#.##..#.#...#.#...#..#.#.#.#....#.....#",
      "#######.#.#.#.#.#.#.#.#.#.#.#.#.#.#.#.#######",
      "........##.#..#..##.#...#..###..####.........",
      "#.#####...###.#...#######..#...#..#...#####..",
      "..###...#.####...###.#..##.#..####.###...##.#",
      ".##.###.#..#..#..##..#.#..###..####..###..##.",
      "..##.#.#.#.##.#.#####......#.##.##.########..",
      ".#..####.#..#..#.##.####..##.##..#.........#.",
      "#####.....#..#####.###...#.####.....##...#..#",
      "#.#.###...##....#.#.#...#.#.#..######.#..#.#.",
      "##......#...#####..#.#..######.##....########",
      "###..##..#.######.#.#..##.#....#.....##......",
      "###.##..##..###......#.#...##.###..###.#.#..#",
      "#..##.###.#..#..#.##..###.#....##.##..##.#.#.",
      "..#.##..#...###.#..#.#..#..######.#.#..######",
      "###########...###.#.######.#..##.##.######...",
      "...##...#.#.#.#.....#...#..#####.#.##...#..##",
      "##..#.#.##.#.###.#..#.#.##..#..#.####.#.#.##.",
      "....#...####....#...#...#.#.#.#.##..#...###..",
      ".#..#####.###....#.######.#...##.#.######....",
      "###..#.##..#####..########..####....###....#.",
      ".#..###.#........#..##.#.##.##..####.#.#..##.",
      "####.#.###....#.##.###.###.###..#..#.###.####",
      ".#..####..###.####.##..###.#..#..#..##..#..##",
      "#...##...###.###..#..###.#....###...##...##.#",
      "......########...#..#..##.#.#..#.##..#.#..##.",
      "..#..#.##..##.###.......#...#.#.##.#..##.##..",
      "#.##..#..##.##..#.#.#..##.....##.##.#..##....",
      "....#...#..####.#..##.#.##...##.#..###....#.#",
      "....#.#.#######.###...##..#.......####.##..#.",
      ".####....###....#.##.########...##.#.###.##..",
      "#..##.####.#.#.####.#####.#...##.#..######...",
      "........#..#.#......#...###..##....##...###.#",
      "#######..##.......###.#.#......####.#.#.###..",
      "#.....#.##.##.#..#..#...##.##.#.##..#...#.#.#",
      "#.###.#.##.#.#.##...######...#.#.########....",
      "#.###.#.##...##.#..#..####.######....#.####.#",
      "#.###.#.###...###....#..#.#.......###.##.###.",
      "#.....#...#.#..##.#.##.....#..#.#.#.#.....#..",
      "#######.##..##.#.#.#.#.###....##..###.#....#.",
    ],
  ],
  [
    "Relay pairs a phone with this computer: open the address below on the phone, sign in, and the sessions page shows the same threads, the same projects and the same agents as the window on this desk.",
    [
      "#######..##.####....######..#####..#....###...##..#######",
      "#.....#..#.###..#.##.#....##......##..##.....#.#..#.....#",
      "#.###.#.#....#.#...#..#.###.##...#......##.#####..#.###.#",
      "#.###.#.#.##..##.##.##...#.....###.##....#.#...#..#.###.#",
      "#.###.#.#.#.###...#..####.#####.#...##.#.##....#..#.###.#",
      "#.....#.#.###......#..#####...###.#..##......##...#.....#",
      "#######.#.#.#.#.#.#.#.#.#.#.#.#.#.#.#.#.#.#.#.#.#.#######",
      "........#..#.##.##..###..##...#.#.##...##.#.####.........",
      "#.#####.....#..#....#.#...######.####......#......#####..",
      "####....#...#.#.#.##.#.##....#####..##...####..###.#..#.#",
      "#..##.########.##.####..##.......#..#.##...##.##..#...##.",
      "#..#.#.#.#.....######...##.#.##.#....#.###.##...##..####.",
      "..#...#.#...###..#..##.##.#.####.#..####...#.#.#.#.....#.",
      "###....#..###.#.#####...#..##.#....#.#..#.#....##..#.###.",
      "####.##..##....#..#....###..#...###...#.......#.#.##..##.",
      "#..###...##.........##..#..##.#.#......##.#.##..#.######.",
      ".##...##.##...####.#.###.#...###....####..##..#..#...#.#.",
      "##.....#..######..#...####.#.#####..#....###...##..#..###",
      "#.###.#######.#...##.#..#..#...######.#.....###.#.####.#.",
      "##...#....##..#.##..######.##.#.#.......#.#.##.###..#.##.",
      "#.....######...#..#....#..#..###..###............#.......",
      ".#.........#.##..#.###.##.#...#.....##...####..##.....#.#",
      "####.##..#..#####.##..#.##.#.##...#...###....####.##...#.",
      "#.#.##...###....#........#..##.#.....#..##..#...##.#####.",
      "##....#..###..##...###....#..#...#.####......#...........",
      "#...#...#.##.......###.###.#.###....##..####...###.#.#..#",
      ".#.#######.##.....##.#..#.#####..####.##.#...########....",
      "...##...#.#..#.#.#.####.###...###.#..#####..##..#...#.#..",
      ".##.#.#.#..#.####.#.#.#...#.#.##.##.###..#.#.##.#.#.#..##",
      "#####...#.#...#####.....#.#...#...#.##.#.##....##...#.#.#",
      "##..#####.##..####...#...######..#....##......##########.",
      "#.##....#...##..##.#.......#....###..#..#.####.#..#####..",
      "#.###.#.#..##....#.#.#..###.####.#.###....##.##.#.#.#....",
      "##..#...###.#..#.#####.#..#..##....#....###.....#.....#..",
      "..#...##...#...#...##....###..##.##.#.#.##...##.##.#.#.##",
      "#....#..#.#.#..#..###.##.#.#....##.....##...#..##.##..#..",
      "...##.#.##..#####.#..#.#.##...##.#.##.....##.......##....",
      "##..#..##.##.###..#.######.#..#......#.######......#..#.#",
      "..#####..##..#####..#.....#..##.#.##..#.#.....#.##.#..##.",
      "#.##.#.#..###...########...#.#..##...#.######.##.##..##..",
      "#..#.##.###..##.#.#..#....####....###....###.......###...",
      ".####...##.##.####.....##.##.#####.#.#.#.####...#....##.#",
      "#.#.#.##.###.##..####...###..##..##.#.###....##.##.#.###.",
      ".#.##..#.####.##.##.##.##.#......###..###.#.#.##.##..###.",
      "###..####...#####..#.....#####.###.###...#.#..#.#..##..#.",
      "######.####...#.#.....#.#.#.....#...##....#.....#.....#.#",
      "#.#..##..#.......#..##...##.##.####.###.......#.##.#..#..",
      "#####..#..##....#....#.#...#..#.##...##.#...##.#..#.###.#",
      "......#.##...####..##.##..#####....##.#.......#.######.##",
      "........##.##..##.#####.#.#...##.#..#..#.#####.##...##.##",
      "#######...##..##.#.####...#.#.##...##.##...#.####.#.#..#.",
      "#.....#.#.###.#######.#.#.#...######...####.#..##...#####",
      "#.###.#.##....#.#.##..##########...##.....#.....#####..##",
      "#.###.#.####...#...#.#..######.....###.#.###......####...",
      "#.###.#.##..#..#.#.#..####.#.##...#####.#..#..#.#.....#..",
      "#.....#...#...#######...##.#.##.##.....###.###.###.#..#..",
      "#######.#....#.....#.....#..##.#.#.###...#.#..###.#....#.",
    ],
  ],
];

test("known answers match an independent encoder", () => {
  assert.deepEqual(
    KNOWN.map(([text]) => new TextEncoder().encode(text).length),
    [5, 33, 111, 197],
  );
  for (const [text, expected] of KNOWN) {
    const code = encodeQr(text);
    assert.equal(code.size, expected.length, text);
    assert.deepEqual(rows(code), expected, text);
  }
});

// ---------------------------------------------------------------------------------------------
// A small reader for versions 1 to 10 at level M, written from the standard on its own, so the
// boundary tests check the codewords and not only the size.

const TOTAL_CODEWORDS = [26, 44, 70, 100, 134, 172, 196, 242, 292, 346];
const DATA_BLOCKS = [
  [16],
  [28],
  [44],
  [32, 32],
  [43, 43],
  [27, 27, 27, 27],
  [31, 31, 31, 31],
  [38, 38, 39, 39],
  [36, 36, 36, 37, 37],
  [43, 43, 43, 43, 44],
];
const ALIGNMENT = [
  [],
  [6, 18],
  [6, 22],
  [6, 26],
  [6, 30],
  [6, 34],
  [6, 22, 38],
  [6, 24, 42],
  [6, 26, 46],
  [6, 28, 50],
];

function gfMultiply(a: number, b: number): number {
  let product = 0;
  for (let bit = 7; bit >= 0; bit--) {
    product <<= 1;
    if (product & 0x100) product ^= 0x11d;
    if ((b >> bit) & 1) product ^= a;
  }
  return product;
}

/** The value of the codeword polynomial at x; zero at every root of the generator when intact. */
function evaluate(codewords: number[], x: number): number {
  let value = 0;
  for (const codeword of codewords) value = gfMultiply(value, x) ^ codeword;
  return value;
}

/** The remainder of a binary polynomial division; zero for a valid BCH code word. */
function polyRemainder(value: number, poly: number): number {
  let rem = value;
  const top = 31 - Math.clz32(poly);
  for (let bit = 31 - Math.clz32(rem); bit >= top; bit--)
    if ((rem >> bit) & 1) rem ^= poly << (bit - top);
  return rem;
}

function isFunctionModule(version: number, x: number, y: number): boolean {
  const size = 17 + 4 * version;
  const inFinder = (fx: number, fy: number) =>
    x >= fx && x < fx + 8 && y >= fy && y < fy + 8;
  if (inFinder(0, 0) || inFinder(size - 8, 0) || inFinder(0, size - 8))
    return true;
  if (x === 6 || y === 6) return true;
  if (
    (x === 8 && (y <= 8 || y >= size - 8)) ||
    (y === 8 && (x <= 8 || x >= size - 8))
  )
    return true;
  if (
    version >= 7 &&
    ((x >= size - 11 && x < size - 8 && y < 6) ||
      (y >= size - 11 && y < size - 8 && x < 6))
  )
    return true;
  const centres = ALIGNMENT[version - 1];
  for (const cy of centres) {
    for (const cx of centres) {
      if (cx === 6 && (cy === 6 || cy === size - 7)) continue;
      if (cy === 6 && cx === size - 7) continue;
      if (Math.abs(x - cx) <= 2 && Math.abs(y - cy) <= 2) return true;
    }
  }
  return false;
}

function maskAt(mask: number, x: number, y: number): boolean {
  const i = y;
  const j = x;
  return [
    (i + j) % 2 === 0,
    i % 2 === 0,
    j % 3 === 0,
    (i + j) % 3 === 0,
    (Math.floor(i / 2) + Math.floor(j / 3)) % 2 === 0,
    ((i * j) % 2) + ((i * j) % 3) === 0,
    (((i * j) % 2) + ((i * j) % 3)) % 2 === 0,
    (((i + j) % 2) + ((i * j) % 3)) % 2 === 0,
  ][mask];
}

/** Checks the fixed patterns and reads the payload bytes back. */
function decode(code: QrCode): Uint8Array {
  const size = code.size;
  const version = (size - 17) / 4;
  assert.ok(Number.isInteger(version) && version >= 1 && version <= 10);
  const at = (x: number, y: number) => code.modules[y][x];

  // Finder patterns and timing.
  for (const [fx, fy] of [
    [0, 0],
    [size - 7, 0],
    [0, size - 7],
  ]) {
    for (let dy = 0; dy < 7; dy++)
      for (let dx = 0; dx < 7; dx++) {
        const ring = Math.max(Math.abs(dx - 3), Math.abs(dy - 3));
        assert.equal(at(fx + dx, fy + dy), ring !== 2, "finder");
      }
  }
  for (let i = 8; i < size - 8; i++) {
    assert.equal(at(i, 6), i % 2 === 0, "timing row");
    assert.equal(at(6, i), i % 2 === 0, "timing column");
  }
  assert.equal(at(8, size - 8), true, "dark module");

  // Format information: both copies equal, a valid BCH(15,5) word, level M.
  let first = 0;
  const firstCoords: [number, number][] = [
    [8, 0],
    [8, 1],
    [8, 2],
    [8, 3],
    [8, 4],
    [8, 5],
    [8, 7],
    [8, 8],
    [7, 8],
    [5, 8],
    [4, 8],
    [3, 8],
    [2, 8],
    [1, 8],
    [0, 8],
  ];
  firstCoords.forEach(([x, y], i) => {
    if (at(x, y)) first |= 1 << i;
  });
  let second = 0;
  for (let i = 0; i < 8; i++) if (at(size - 1 - i, 8)) second |= 1 << i;
  for (let i = 8; i < 15; i++) if (at(8, size - 15 + i)) second |= 1 << i;
  assert.equal(first, second, "format copies");
  const format = first ^ 0x5412;
  assert.equal(polyRemainder(format, 0x537), 0, "format BCH");
  assert.equal(format >> 13, 0b00, "level M");
  const mask = (format >> 10) & 7;

  // Version information for 7 and up: both copies, a valid BCH(18,6) word naming the version.
  if (version >= 7) {
    let below = 0;
    let right = 0;
    for (let i = 0; i < 18; i++) {
      const a = size - 11 + (i % 3);
      const b = Math.floor(i / 3);
      if (at(b, a)) below |= 1 << i;
      if (at(a, b)) right |= 1 << i;
    }
    assert.equal(below, right, "version copies");
    assert.equal(below >> 12, version, "version number");
    assert.equal(polyRemainder(below, 0x1f25), 0, "version BCH");
  }

  // Read the codewords in placement order.
  const bits: number[] = [];
  let upward = true;
  for (let right = size - 1; right > 0; right -= 2) {
    if (right === 6) right--;
    for (let step = 0; step < size; step++) {
      const y = upward ? size - 1 - step : step;
      for (const x of [right, right - 1]) {
        if (isFunctionModule(version, x, y)) continue;
        bits.push(at(x, y) !== maskAt(mask, x, y) ? 1 : 0);
      }
    }
    upward = !upward;
  }
  const total = TOTAL_CODEWORDS[version - 1];
  assert.ok(bits.length >= total * 8 && bits.length < total * 8 + 8);
  const stream: number[] = [];
  for (let i = 0; i < total; i++)
    stream.push(bits.slice(i * 8, i * 8 + 8).reduce((v, b) => (v << 1) | b, 0));

  // Undo the interleaving; every block must be a Reed-Solomon codeword.
  const blocks = DATA_BLOCKS[version - 1];
  const ecLength = (total - blocks.reduce((a, b) => a + b, 0)) / blocks.length;
  const data: number[][] = blocks.map(() => []);
  const ec: number[][] = blocks.map(() => []);
  let index = 0;
  for (let i = 0; i < Math.max(...blocks); i++)
    blocks.forEach((length, b) => {
      if (i < length) data[b].push(stream[index++]);
    });
  for (let i = 0; i < ecLength; i++)
    blocks.forEach((_, b) => ec[b].push(stream[index++]));
  let root = 1;
  for (let i = 0; i < ecLength; i++) {
    blocks.forEach((_, b) => {
      assert.equal(evaluate([...data[b], ...ec[b]], root), 0, "syndrome");
    });
    root = gfMultiply(root, 2);
  }

  // Byte mode segment, then the terminator and the pad codewords.
  const dataBits = data
    .flat()
    .flatMap((byte) => [7, 6, 5, 4, 3, 2, 1, 0].map((s) => (byte >> s) & 1));
  const read = (from: number, length: number) =>
    dataBits.slice(from, from + length).reduce((v, b) => (v << 1) | b, 0);
  assert.equal(read(0, 4), 0b0100, "byte mode");
  const countLength = version <= 9 ? 8 : 16;
  const count = read(4, countLength);
  const out = new Uint8Array(count);
  for (let i = 0; i < count; i++) out[i] = read(4 + countLength + i * 8, 8);
  const end = 4 + countLength + count * 8;
  const padStart = Math.ceil((end + Math.min(4, dataBits.length - end)) / 8);
  data
    .flat()
    .slice(padStart)
    .forEach((byte, i) => assert.equal(byte, i % 2 === 0 ? 0xec : 0x11, "pad"));
  return out;
}

test("the reader agrees with the known answers", () => {
  for (const [text] of KNOWN) {
    assert.equal(new TextDecoder().decode(decode(encodeQr(text))), text);
  }
});

test("each version boundary: the longest text for version n and the shortest for n + 1", () => {
  const capacity = [14, 26, 42, 62, 84, 106, 122, 152, 180, 213];
  for (let n = 1; n <= 9; n++) {
    const longest = "a".repeat(capacity[n - 1]);
    const shortest = `${longest}b`;
    const fits = encodeQr(longest);
    const next = encodeQr(shortest);
    assert.equal(fits.size, 17 + 4 * n, `version ${n}`);
    assert.equal(next.size, 17 + 4 * (n + 1), `version ${n + 1}`);
    assert.deepEqual(decode(fits), new TextEncoder().encode(longest));
    assert.deepEqual(decode(next), new TextEncoder().encode(shortest));
  }
  assert.equal(encodeQr("a".repeat(213)).size, 57);
  // Capacity counts UTF-8 bytes, not characters.
  assert.equal(encodeQr("é".repeat(7)).size, 21);
  assert.equal(encodeQr("é".repeat(7) + "a").size, 25);
});

test("text longer than 213 bytes throws a RangeError", () => {
  assert.throws(() => encodeQr("a".repeat(214)), RangeError);
  assert.throws(() => encodeQr("é".repeat(107)), RangeError);
  assert.equal(encodeQr(`${"é".repeat(106)}a`).size, 57);
});

test("empty text still makes a version 1 symbol", () => {
  const code = encodeQr("");
  assert.equal(code.size, 21);
  assert.equal(decode(code).length, 0);
});

test("qrToSvgPath covers exactly the dark modules and holds no text from the input", () => {
  for (const [text, quiet] of [
    ['<script>alert("x")</script> & "quotes"', 4],
    ["https://example.test/pair", 0],
    ["z".repeat(150), 2],
  ] as const) {
    const code = encodeQr(text);
    const { path, viewBox } = qrToSvgPath(code, quiet);
    assert.match(path, /^[Mhvz0-9 -]*$/);
    const extent = code.size + 2 * quiet;
    assert.equal(viewBox, `0 0 ${extent} ${extent}`);

    const canvas = Array.from({ length: extent }, () =>
      new Array<number>(extent).fill(0),
    );
    const segment = /M(\d+) (\d+)h(\d+)v1h-(\d+)z/g;
    let consumed = 0;
    for (const match of path.matchAll(segment)) {
      assert.equal(match.index, consumed, "segments are contiguous");
      consumed += match[0].length;
      const [x, y, run, back] = match.slice(1).map(Number);
      assert.equal(run, back);
      for (let i = 0; i < run; i++) canvas[y][x + i]++;
    }
    assert.equal(consumed, path.length);
    for (let y = 0; y < extent; y++) {
      for (let x = 0; x < extent; x++) {
        const inside =
          x >= quiet &&
          y >= quiet &&
          x < quiet + code.size &&
          y < quiet + code.size;
        const dark = inside && code.modules[y - quiet][x - quiet];
        assert.equal(canvas[y][x], dark ? 1 : 0, `module ${x},${y}`);
      }
    }
  }
  assert.equal(qrToSvgPath(encodeQr("a")).viewBox, "0 0 29 29");
});
