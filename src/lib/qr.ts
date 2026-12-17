// A QR code encoder written from ISO/IEC 18004: byte mode, error correction level M, versions 1
// to 10. Enough for an address a phone opens; no dependency.

export interface QrCode {
  size: number;
  /** modules[y][x]; true is dark. */
  modules: boolean[][];
}

interface VersionInfo {
  /** Error correction codewords per block. */
  ecPerBlock: number;
  /** Data codewords of each block, shorter blocks first. */
  blocks: number[];
  /** Centre coordinates of the alignment patterns, on both axes. */
  alignment: number[];
}

// Level M block structure (ISO/IEC 18004 table 9) and alignment positions (annex E).
const VERSIONS: readonly VersionInfo[] = [
  { ecPerBlock: 10, blocks: [16], alignment: [] },
  { ecPerBlock: 16, blocks: [28], alignment: [6, 18] },
  { ecPerBlock: 26, blocks: [44], alignment: [6, 22] },
  { ecPerBlock: 18, blocks: [32, 32], alignment: [6, 26] },
  { ecPerBlock: 24, blocks: [43, 43], alignment: [6, 30] },
  { ecPerBlock: 16, blocks: [27, 27, 27, 27], alignment: [6, 34] },
  { ecPerBlock: 18, blocks: [31, 31, 31, 31], alignment: [6, 22, 38] },
  { ecPerBlock: 22, blocks: [38, 38, 39, 39], alignment: [6, 24, 42] },
  { ecPerBlock: 22, blocks: [36, 36, 36, 37, 37], alignment: [6, 26, 46] },
  { ecPerBlock: 26, blocks: [43, 43, 43, 43, 44], alignment: [6, 28, 50] },
];

const MAX_VERSION = VERSIONS.length;

/** Level M is 00 in the format information. */
const EC_LEVEL_BITS = 0b00;

function versionInfo(version: number): VersionInfo {
  return VERSIONS[version - 1];
}

function dataCodewords(version: number): number {
  return versionInfo(version).blocks.reduce((sum, count) => sum + count, 0);
}

function countBits(version: number): number {
  return version <= 9 ? 8 : 16;
}

/** The most bytes a version holds in byte mode at level M. */
function byteCapacity(version: number): number {
  return Math.floor((dataCodewords(version) * 8 - 4 - countBits(version)) / 8);
}

// ---------------------------------------------------------------------------------------------
// Reed-Solomon over GF(256) with the field polynomial x^8 + x^4 + x^3 + x^2 + 1.

const EXP = new Uint8Array(512);
const LOG = new Uint8Array(256);
{
  let value = 1;
  for (let i = 0; i < 255; i++) {
    EXP[i] = value;
    LOG[value] = i;
    value <<= 1;
    if (value & 0x100) value ^= 0x11d;
  }
  for (let i = 255; i < 512; i++) EXP[i] = EXP[i - 255];
}

function gfMul(a: number, b: number): number {
  return a === 0 || b === 0 ? 0 : EXP[LOG[a] + LOG[b]];
}

/** Coefficients of (x - a^0)(x - a^1)...(x - a^(degree-1)), highest power first, leading 1 omitted. */
function generator(degree: number): number[] {
  let poly = [1];
  for (let i = 0; i < degree; i++) {
    const next = new Array<number>(poly.length + 1).fill(0);
    for (let j = 0; j < poly.length; j++) {
      next[j] ^= poly[j];
      next[j + 1] ^= gfMul(poly[j], EXP[i]);
    }
    poly = next;
  }
  return poly.slice(1);
}

/** The remainder of data * x^degree divided by the generator: the error correction codewords. */
function errorCorrection(data: readonly number[], degree: number): number[] {
  const gen = generator(degree);
  const remainder = new Array<number>(degree).fill(0);
  for (const byte of data) {
    const factor = byte ^ (remainder.shift() ?? 0);
    remainder.push(0);
    for (let i = 0; i < degree; i++) remainder[i] ^= gfMul(gen[i], factor);
  }
  return remainder;
}

// ---------------------------------------------------------------------------------------------
// Codewords

function dataStream(bytes: Uint8Array, version: number): number[] {
  const capacityBits = dataCodewords(version) * 8;
  const bits: number[] = [];
  const put = (value: number, length: number): void => {
    for (let i = length - 1; i >= 0; i--) bits.push((value >>> i) & 1);
  };
  put(0b0100, 4);
  put(bytes.length, countBits(version));
  for (const byte of bytes) put(byte, 8);
  put(0, Math.min(4, capacityBits - bits.length));
  put(0, (8 - (bits.length % 8)) % 8);

  const codewords: number[] = [];
  for (let i = 0; i < bits.length; i += 8) {
    let value = 0;
    for (let j = 0; j < 8; j++) value = (value << 1) | bits[i + j];
    codewords.push(value);
  }
  for (let pad = 0xec; codewords.length < capacityBits / 8; pad ^= 0xec ^ 0x11)
    codewords.push(pad);
  return codewords;
}

function interleave(data: number[], version: number): number[] {
  const { ecPerBlock, blocks } = versionInfo(version);
  const dataBlocks: number[][] = [];
  let offset = 0;
  for (const length of blocks) {
    dataBlocks.push(data.slice(offset, offset + length));
    offset += length;
  }
  const ecBlocks = dataBlocks.map((block) =>
    errorCorrection(block, ecPerBlock),
  );
  const longest = blocks[blocks.length - 1];
  const out: number[] = [];
  for (let i = 0; i < longest; i++)
    for (const block of dataBlocks) if (i < block.length) out.push(block[i]);
  for (let i = 0; i < ecPerBlock; i++)
    for (const block of ecBlocks) out.push(block[i]);
  return out;
}

// ---------------------------------------------------------------------------------------------
// Matrix

class Grid {
  readonly size: number;
  readonly dark: boolean[][];
  readonly reserved: boolean[][];

  constructor(size: number) {
    this.size = size;
    this.dark = Array.from({ length: size }, () =>
      new Array<boolean>(size).fill(false),
    );
    this.reserved = Array.from({ length: size }, () =>
      new Array<boolean>(size).fill(false),
    );
  }

  set(x: number, y: number, dark: boolean): void {
    this.dark[y][x] = dark;
    this.reserved[y][x] = true;
  }
}

function drawFinder(grid: Grid, cx: number, cy: number): void {
  // The 7x7 pattern and its one-module light separator.
  for (let dy = -4; dy <= 4; dy++) {
    for (let dx = -4; dx <= 4; dx++) {
      const x = cx + dx;
      const y = cy + dy;
      if (x < 0 || y < 0 || x >= grid.size || y >= grid.size) continue;
      const ring = Math.max(Math.abs(dx), Math.abs(dy));
      grid.set(x, y, ring !== 2 && ring !== 4);
    }
  }
}

function drawAlignment(grid: Grid, cx: number, cy: number): void {
  for (let dy = -2; dy <= 2; dy++)
    for (let dx = -2; dx <= 2; dx++)
      grid.set(cx + dx, cy + dy, Math.max(Math.abs(dx), Math.abs(dy)) !== 1);
}

/** BCH remainder of `value << degree` by `poly` (whose top bit is at `degree`). */
function bchRemainder(value: number, poly: number, degree: number): number {
  let rem = value << degree;
  for (let bit = 30; bit >= degree; bit--)
    if ((rem >>> bit) & 1) rem ^= poly << (bit - degree);
  return rem;
}

function formatBits(mask: number): number {
  const data = (EC_LEVEL_BITS << 3) | mask;
  return ((data << 10) | bchRemainder(data, 0x537, 10)) ^ 0x5412;
}

function drawFormat(grid: Grid, mask: number): void {
  const bits = formatBits(mask);
  const bit = (i: number): boolean => ((bits >>> i) & 1) === 1;
  const last = grid.size - 1;
  // Around the top-left finder: down column 8, then left along row 8, skipping the timing pattern.
  for (let i = 0; i <= 5; i++) grid.set(8, i, bit(i));
  grid.set(8, 7, bit(6));
  grid.set(8, 8, bit(7));
  grid.set(7, 8, bit(8));
  for (let i = 9; i <= 14; i++) grid.set(14 - i, 8, bit(i));
  // The second copy: along row 8 under the top-right finder, then down column 8 by the bottom-left.
  for (let i = 0; i <= 7; i++) grid.set(last - i, 8, bit(i));
  for (let i = 8; i <= 14; i++) grid.set(8, grid.size - 15 + i, bit(i));
  grid.set(8, grid.size - 8, true);
}

function drawVersion(grid: Grid, version: number): void {
  if (version < 7) return;
  const bits = (version << 12) | bchRemainder(version, 0x1f25, 12);
  for (let i = 0; i < 18; i++) {
    const dark = ((bits >>> i) & 1) === 1;
    const a = grid.size - 11 + (i % 3);
    const b = Math.floor(i / 3);
    grid.set(a, b, dark);
    grid.set(b, a, dark);
  }
}

function drawFunctionPatterns(grid: Grid, version: number): void {
  const last = grid.size - 1;
  for (let i = 0; i < grid.size; i++) {
    grid.set(6, i, i % 2 === 0);
    grid.set(i, 6, i % 2 === 0);
  }
  drawFinder(grid, 3, 3);
  drawFinder(grid, last - 3, 3);
  drawFinder(grid, 3, last - 3);
  const centres = versionInfo(version).alignment;
  for (const cy of centres) {
    for (const cx of centres) {
      const nearFinder =
        (cx === 6 && cy === 6) ||
        (cx === 6 && cy === last - 6) ||
        (cx === last - 6 && cy === 6);
      if (!nearFinder) drawAlignment(grid, cx, cy);
    }
  }
  // Reserve the format areas now; the bits are drawn once the mask is known.
  drawFormat(grid, 0);
  drawVersion(grid, version);
}

function placeCodewords(grid: Grid, codewords: readonly number[]): void {
  const total = codewords.length * 8;
  let index = 0;
  // Pairs of columns from the right, zigzagging up and down; column 6 is the timing pattern.
  for (let right = grid.size - 1; right >= 1; right -= 2) {
    if (right === 6) right = 5;
    const upward = ((right + 1) & 2) === 0;
    for (let step = 0; step < grid.size; step++) {
      const y = upward ? grid.size - 1 - step : step;
      for (let dx = 0; dx < 2; dx++) {
        const x = right - dx;
        if (grid.reserved[y][x]) continue;
        // Remainder bits after the last codeword are light.
        if (index < total)
          grid.dark[y][x] =
            ((codewords[index >>> 3] >>> (7 - (index & 7))) & 1) === 1;
        index++;
      }
    }
  }
}

function maskHit(mask: number, x: number, y: number): boolean {
  switch (mask) {
    case 0:
      return (x + y) % 2 === 0;
    case 1:
      return y % 2 === 0;
    case 2:
      return x % 3 === 0;
    case 3:
      return (x + y) % 3 === 0;
    case 4:
      return (Math.floor(y / 2) + Math.floor(x / 3)) % 2 === 0;
    case 5:
      return ((x * y) % 2) + ((x * y) % 3) === 0;
    case 6:
      return (((x * y) % 2) + ((x * y) % 3)) % 2 === 0;
    default:
      return (((x + y) % 2) + ((x * y) % 3)) % 2 === 0;
  }
}

function applyMask(grid: Grid, mask: number): boolean[][] {
  return grid.dark.map((row, y) =>
    row.map((dark, x) =>
      grid.reserved[y][x] ? dark : dark !== maskHit(mask, x, y),
    ),
  );
}

// ---------------------------------------------------------------------------------------------
// Penalty (ISO/IEC 18004 7.8.3): N1 = 3, N2 = 3, N3 = 40, N4 = 10.

/** Rules 1 and 3 on one row or column. The area outside the symbol counts as light. */
function linePenalty(line: readonly boolean[]): number {
  // Run lengths, starting with a light run (of length 0 when the line starts dark).
  const runs: number[] = [];
  let colour = false;
  let length = 0;
  for (const dark of line) {
    if (dark === colour) {
      length++;
    } else {
      runs.push(length);
      colour = dark;
      length = 1;
    }
  }
  runs.push(length);
  if (colour) runs.push(0);

  let penalty = 0;
  for (const run of runs) if (run >= 5) penalty += 3 + (run - 5);

  // Dark runs sit at odd indices. A 1:1:3:1:1 dark-light-dark-light-dark run with a light run of
  // four times the unit on either side; a light run at the edge reaches into the quiet zone.
  for (let i = 3; i + 2 < runs.length; i += 2) {
    const unit = runs[i] / 3;
    if (!Number.isInteger(unit) || unit === 0) continue;
    if (
      runs[i - 2] !== unit ||
      runs[i - 1] !== unit ||
      runs[i + 1] !== unit ||
      runs[i + 2] !== unit
    )
      continue;
    const before = i - 3 === 0 ? Infinity : runs[i - 3];
    const after = i + 3 >= runs.length - 1 ? Infinity : runs[i + 3];
    if (before >= 4 * unit || after >= 4 * unit) penalty += 40;
  }
  return penalty;
}

function penalty(modules: boolean[][]): number {
  const size = modules.length;
  let total = 0;
  for (let y = 0; y < size; y++) total += linePenalty(modules[y]);
  for (let x = 0; x < size; x++)
    total += linePenalty(modules.map((row) => row[x]));

  let dark = 0;
  for (let y = 0; y < size; y++) {
    for (let x = 0; x < size; x++) {
      if (modules[y][x]) dark++;
      if (
        x > 0 &&
        y > 0 &&
        modules[y][x] === modules[y][x - 1] &&
        modules[y][x] === modules[y - 1][x] &&
        modules[y][x] === modules[y - 1][x - 1]
      )
        total += 3;
    }
  }
  // Rule 4: 10 points for each full 5% step away from half dark.
  const cells = size * size;
  total += 10 * Math.floor(Math.abs(dark * 100 - cells * 50) / (cells * 5));
  return total;
}

// ---------------------------------------------------------------------------------------------

/** Encodes the text (as UTF-8) at level M in the smallest version that fits, 1 to 10. */
export function encodeQr(text: string): QrCode {
  const bytes = new TextEncoder().encode(text);
  let version = 1;
  while (version <= MAX_VERSION && bytes.length > byteCapacity(version))
    version++;
  if (version > MAX_VERSION)
    throw new RangeError(
      `Text of ${bytes.length} bytes does not fit a QR code of version ${MAX_VERSION} at level M (at most ${byteCapacity(MAX_VERSION)} bytes).`,
    );

  const size = 17 + 4 * version;
  const grid = new Grid(size);
  drawFunctionPatterns(grid, version);
  placeCodewords(grid, interleave(dataStream(bytes, version), version));

  let best: boolean[][] = [];
  let bestPenalty = Infinity;
  for (let mask = 0; mask < 8; mask++) {
    drawFormat(grid, mask);
    const modules = applyMask(grid, mask);
    const score = penalty(modules);
    if (score < bestPenalty) {
      best = modules;
      bestPenalty = score;
    }
  }
  return { size, modules: best };
}

/**
 * One SVG path of the dark modules, merged into horizontal runs, and a viewBox that includes the
 * quiet zone. The path holds only digits, spaces, minus signs and the letters M, h, v and z.
 */
export function qrToSvgPath(
  code: QrCode,
  quietZone = 4,
): { path: string; viewBox: string } {
  const quiet =
    Number.isFinite(quietZone) && quietZone > 0 ? Math.floor(quietZone) : 0;
  const size = Math.max(0, Math.floor(code.size));
  const parts: string[] = [];
  for (let y = 0; y < size; y++) {
    const row = code.modules[y] ?? [];
    let x = 0;
    while (x < size) {
      if (row[x] !== true) {
        x++;
        continue;
      }
      const start = x;
      while (x < size && row[x] === true) x++;
      const run = x - start;
      parts.push(`M${start + quiet} ${y + quiet}h${run}v1h-${run}z`);
    }
  }
  const extent = size + 2 * quiet;
  return { path: parts.join(""), viewBox: `0 0 ${extent} ${extent}` };
}
