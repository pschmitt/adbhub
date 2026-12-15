// Minimal zero-dependency QR Code (Byte mode, ECC Level L, Versions 1–4) SVG generator.
// Handles payloads up to 78 bytes (Android ADB pairing payloads are ~46 bytes).

const VERSION_INFO = [
  // [size, dataCodewords, ecCodewords, alignmentCenter (0 = none)]
  [21, 19, 7, 0],  // v1 (max 17 bytes)
  [25, 34, 10, 18], // v2 (max 32 bytes)
  [29, 55, 15, 22], // v3 (max 53 bytes)
  [33, 80, 20, 26], // v4 (max 78 bytes)
] as const;

function gfMul(a: number, b: number): number {
  let res = 0;
  for (let i = 0; i < 8; i++) {
    if (b & 1) res ^= a;
    const hi = a & 0x80;
    a = (a << 1) & 0xff;
    if (hi) a ^= 0x1d;
    b >>= 1;
  }
  return res;
}

function rsGenerator(degree: number): number[] {
  let poly = [1];
  let root = 1;
  for (let i = 0; i < degree; i++) {
    const next = new Array<number>(poly.length + 1).fill(0);
    for (let j = 0; j < poly.length; j++) {
      next[j] ^= poly[j];
      next[j + 1] ^= gfMul(poly[j], root);
    }
    poly = next;
    root = gfMul(root, 2);
  }
  return poly.slice(1);
}

function rsRemainder(data: number[], ecLen: number): number[] {
  const gen = rsGenerator(ecLen);
  const rem = new Array<number>(ecLen).fill(0);
  for (const b of data) {
    const factor = b ^ rem.shift()!;
    rem.push(0);
    for (let i = 0; i < ecLen; i++) {
      rem[i] ^= gfMul(gen[i], factor);
    }
  }
  return rem;
}

export function renderQrSvg(text: string): string {
  const bytes = new TextEncoder().encode(text);
  const vIdx = VERSION_INFO.findIndex(([, dc]) => bytes.length + 2 <= dc);
  if (vIdx === -1) throw new Error("QR payload too long");
  const [size, dataCw, ecCw, alignPos] = VERSION_INFO[vIdx];

  // Encode byte-mode bit stream
  const bits: number[] = [];
  const pushBits = (val: number, len: number) => {
    for (let i = len - 1; i >= 0; i--) bits.push((val >> i) & 1);
  };
  pushBits(0b0100, 4); // Byte mode
  pushBits(bytes.length, 8);
  for (const b of bytes) pushBits(b, 8);
  pushBits(0, Math.min(4, dataCw * 8 - bits.length));
  while (bits.length % 8 !== 0) bits.push(0);

  const codewords: number[] = [];
  for (let i = 0; i < bits.length; i += 8) {
    let v = 0;
    for (let j = 0; j < 8; j++) v = (v << 1) | bits[i + j];
    codewords.push(v);
  }
  const padBytes = [0xec, 0x11];
  for (let i = 0; codewords.length < dataCw; i++) {
    codewords.push(padBytes[i & 1]);
  }
  const allCw = codewords.concat(rsRemainder(codewords, ecCw));

  const modules: number[][] = Array.from({ length: size }, () => new Array(size).fill(-1));
  const setFunc = (r: number, c: number, dark: boolean) => {
    if (r >= 0 && r < size && c >= 0 && c < size) modules[r][c] = dark ? 1 : 0;
  };

  // Finder patterns + separators
  const drawFinder = (r0: number, c0: number) => {
    for (let dr = -1; dr <= 7; dr++) {
      for (let dc = -1; dc <= 7; dc++) {
        const dist = Math.max(Math.abs(dr - 3), Math.abs(dc - 3));
        setFunc(r0 + dr, c0 + dc, dist !== 2 && dist !== 4);
      }
    }
  };
  drawFinder(0, 0);
  drawFinder(0, size - 7);
  drawFinder(size - 7, 0);

  // Timing patterns
  for (let i = 8; i < size - 8; i++) {
    setFunc(6, i, i % 2 === 0);
    setFunc(i, 6, i % 2 === 0);
  }

  // Alignment pattern (v2+)
  if (alignPos > 0) {
    for (let dr = -2; dr <= 2; dr++) {
      for (let dc = -2; dc <= 2; dc++) {
        setFunc(alignPos + dr, alignPos + dc, Math.max(Math.abs(dr), Math.abs(dc)) !== 1);
      }
    }
  }

  // Reserve format info & dark module
  for (let i = 0; i <= 8; i++) {
    if (modules[8][i] === -1) modules[8][i] = 0;
    if (modules[i][8] === -1) modules[i][8] = 0;
  }
  for (let i = 0; i < 8; i++) {
    modules[8][size - 1 - i] = 0;
    modules[size - 1 - i][8] = 0;
  }
  modules[size - 8][8] = 1;

  // Place data bits with mask 0 ((r + c) % 2 == 0)
  let bitIdx = 0;
  let upward = true;
  for (let col = size - 1; col >= 1; col -= 2) {
    if (col === 6) col--;
    for (let step = 0; step < size; step++) {
      const r = upward ? size - 1 - step : step;
      for (let dc = 0; dc < 2; dc++) {
        const c = col - dc;
        if (modules[r][c] !== -1) continue;
        const byteIdx = bitIdx >> 3;
        const bit = byteIdx < allCw.length ? (allCw[byteIdx] >> (7 - (bitIdx & 7))) & 1 : 0;
        bitIdx++;
        modules[r][c] = bit ^ ((r + c) % 2 === 0 ? 1 : 0);
      }
    }
    upward = !upward;
  }

  // Format bits for ECC Level L (01) + Mask 0 (000) -> 01000 -> BCH+mask = 0x77c4 (111011111000100)
  const fmt = 0x77c4;
  for (let i = 0; i < 6; i++) modules[8][i] = (fmt >> (14 - i)) & 1;
  modules[8][7] = (fmt >> 8) & 1;
  modules[8][8] = (fmt >> 7) & 1;
  modules[7][8] = (fmt >> 6) & 1;
  for (let i = 0; i < 6; i++) modules[5 - i][8] = (fmt >> (5 - i)) & 1;
  for (let i = 0; i < 7; i++) modules[size - 1 - i][8] = (fmt >> (14 - i)) & 1;
  for (let i = 0; i < 8; i++) modules[8][size - 8 + i] = (fmt >> (7 - i)) & 1;

  const quiet = 3;
  const total = size + quiet * 2;
  let path = "";
  for (let r = 0; r < size; r++) {
    for (let c = 0; c < size; c++) {
      if (modules[r][c] === 1) {
        path += `M${c + quiet},${r + quiet}h1v1h-1z`;
      }
    }
  }
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${total} ${total}" shape-rendering="crispEdges"><rect width="${total}" height="${total}" fill="#ffffff"/><path d="${path}" fill="#0f172a"/></svg>`;
}
