// A small PNG reader and writer, so the runtime can crop and shrink a rendered schematic before the
// model sees it (#313) without an image library. It reads every non-interlaced PNG (all colour
// types and bit depths) into 8-bit RGBA, and writes 8-bit RGBA.
import { deflateSync, inflateSync } from "node:zlib";

const SIGNATURE = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
/** Refuse to decode more than this many pixels (about 256 MB of RGBA). */
export const MAX_DECODED_PIXELS = 64 * 1024 * 1024;

export interface RgbaImage {
  width: number;
  height: number;
  /** width * height * 4 bytes, rows top to bottom. */
  data: Uint8Array;
}

export class PngError extends Error {}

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
  for (const b of bytes) c = (CRC_TABLE[(c ^ b) & 0xff] as number) ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}

const CHANNELS: Record<number, number> = { 0: 1, 2: 3, 3: 1, 4: 2, 6: 4 };
const DEPTHS: Record<number, number[]> = {
  0: [1, 2, 4, 8, 16],
  2: [8, 16],
  3: [1, 2, 4, 8],
  4: [8, 16],
  6: [8, 16],
};

export function isPng(bytes: Uint8Array): boolean {
  return bytes.length >= 8 && SIGNATURE.equals(Buffer.from(bytes.subarray(0, 8)));
}

/** Width and height from the header, without decoding the pixels. */
export function pngSize(bytes: Uint8Array): { width: number; height: number } {
  if (!isPng(bytes) || bytes.length < 24) throw new PngError("not a PNG file");
  const view = Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  return { width: view.readUInt32BE(16), height: view.readUInt32BE(20) };
}

export function decodePng(bytes: Uint8Array): RgbaImage {
  if (!isPng(bytes)) throw new PngError("not a PNG file");
  const buf = Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  let pos = 8;
  let width = 0;
  let height = 0;
  let depth = 0;
  let colorType = -1;
  let palette: Uint8Array | undefined;
  let paletteAlpha: Uint8Array | undefined;
  let transparentKey: number[] | undefined;
  const idat: Buffer[] = [];
  let ended = false;
  while (pos + 8 <= buf.length && !ended) {
    const length = buf.readUInt32BE(pos);
    const type = buf.toString("latin1", pos + 4, pos + 8);
    const start = pos + 8;
    const end = start + length;
    if (end + 4 > buf.length) throw new PngError(`chunk ${type} runs past the end of the file`);
    if (crc32(buf.subarray(pos + 4, end)) !== buf.readUInt32BE(end))
      throw new PngError(`chunk ${type} fails its CRC`);
    const body = buf.subarray(start, end);
    switch (type) {
      case "IHDR": {
        width = body.readUInt32BE(0);
        height = body.readUInt32BE(4);
        depth = body[8] as number;
        colorType = body[9] as number;
        if (body[12] !== 0) throw new PngError("interlaced PNG is not supported");
        if (!DEPTHS[colorType]?.includes(depth))
          throw new PngError(`bad colour type ${colorType} / depth ${depth}`);
        if (width === 0 || height === 0) throw new PngError("empty image");
        if (width * height > MAX_DECODED_PIXELS)
          throw new PngError(`${width}x${height} is too large to decode`);
        break;
      }
      case "PLTE":
        palette = new Uint8Array(body);
        break;
      case "tRNS":
        if (colorType === 3) paletteAlpha = new Uint8Array(body);
        else if (colorType === 0) transparentKey = [body.readUInt16BE(0)];
        else if (colorType === 2)
          transparentKey = [body.readUInt16BE(0), body.readUInt16BE(2), body.readUInt16BE(4)];
        break;
      case "IDAT":
        idat.push(body);
        break;
      case "IEND":
        ended = true;
        break;
    }
    pos = end + 4;
  }
  if (colorType < 0) throw new PngError("missing IHDR");
  if (colorType === 3 && !palette) throw new PngError("palette image without PLTE");
  const channels = CHANNELS[colorType] as number;
  const bitsPerPixel = channels * depth;
  const stride = Math.ceil((width * bitsPerPixel) / 8);
  const bpp = Math.max(1, bitsPerPixel >> 3);
  const expected = (stride + 1) * height;
  let raw: Buffer;
  try {
    // Never inflate more than the header needs: a few KiB of image data can inflate to gigabytes.
    raw = inflateSync(Buffer.concat(idat), { maxOutputLength: expected });
  } catch (err) {
    throw new PngError(
      `image data does not inflate to the ${expected} bytes the header needs: ${(err as Error).message}`,
    );
  }
  if (raw.length < expected) throw new PngError("image data is shorter than the header says");

  const out = new Uint8Array(width * height * 4);
  let prev = new Uint8Array(stride);
  let row = new Uint8Array(stride);
  const maxSample = (1 << depth) - 1;
  for (let y = 0; y < height; y++) {
    const filter = raw[y * (stride + 1)] as number;
    const src = raw.subarray(y * (stride + 1) + 1, (y + 1) * (stride + 1));
    for (let i = 0; i < stride; i++) {
      const a = i >= bpp ? (row[i - bpp] as number) : 0;
      const b = prev[i] as number;
      const c = i >= bpp ? (prev[i - bpp] as number) : 0;
      const x = src[i] as number;
      let v: number;
      switch (filter) {
        case 0:
          v = x;
          break;
        case 1:
          v = x + a;
          break;
        case 2:
          v = x + b;
          break;
        case 3:
          v = x + ((a + b) >> 1);
          break;
        case 4: {
          const p = a + b - c;
          const pa = Math.abs(p - a);
          const pb = Math.abs(p - b);
          const pc = Math.abs(p - c);
          v = x + (pa <= pb && pa <= pc ? a : pb <= pc ? b : c);
          break;
        }
        default:
          throw new PngError(`unknown filter ${filter} on row ${y}`);
      }
      row[i] = v & 0xff;
    }
    const sample = (index: number): number => {
      if (depth === 8) return row[index] as number;
      if (depth === 16) return ((row[index * 2] as number) << 8) | (row[index * 2 + 1] as number);
      const bit = index * depth;
      return ((row[bit >> 3] as number) >> (8 - depth - (bit & 7))) & maxSample;
    };
    const to8 = (v: number): number =>
      depth === 16 ? v >> 8 : depth === 8 ? v : Math.round((v * 255) / maxSample);
    for (let x = 0; x < width; x++) {
      const o = (y * width + x) * 4;
      if (colorType === 3) {
        const idx = sample(x);
        const p = palette as Uint8Array;
        if (idx * 3 + 2 >= p.length) throw new PngError(`palette index ${idx} out of range`);
        out[o] = p[idx * 3] as number;
        out[o + 1] = p[idx * 3 + 1] as number;
        out[o + 2] = p[idx * 3 + 2] as number;
        out[o + 3] = paletteAlpha && idx < paletteAlpha.length ? (paletteAlpha[idx] as number) : 255;
      } else if (colorType === 0 || colorType === 4) {
        const g = sample(x * channels);
        const v = to8(g);
        out[o] = v;
        out[o + 1] = v;
        out[o + 2] = v;
        out[o + 3] = colorType === 4 ? to8(sample(x * channels + 1)) : transparentKey?.[0] === g ? 0 : 255;
      } else {
        const r = sample(x * channels);
        const g = sample(x * channels + 1);
        const b = sample(x * channels + 2);
        out[o] = to8(r);
        out[o + 1] = to8(g);
        out[o + 2] = to8(b);
        out[o + 3] =
          colorType === 6
            ? to8(sample(x * channels + 3))
            : transparentKey && transparentKey[0] === r && transparentKey[1] === g && transparentKey[2] === b
              ? 0
              : 255;
      }
    }
    [prev, row] = [row, prev];
  }
  return { width, height, data: out };
}

function chunk(type: string, body: Uint8Array): Buffer {
  const head = Buffer.alloc(8);
  head.writeUInt32BE(body.length, 0);
  head.write(type, 4, "latin1");
  const crc = Buffer.alloc(4);
  crc.writeUInt32BE(crc32(Buffer.concat([head.subarray(4), body])), 0);
  return Buffer.concat([head, body, crc]);
}

/** 8-bit RGBA PNG; each row uses whichever of the five filters gives the smallest sum. */
export function encodePng(image: RgbaImage): Buffer {
  const { width, height, data } = image;
  const stride = width * 4;
  const raw = Buffer.alloc((stride + 1) * height);
  const candidate = new Uint8Array(stride);
  const best = new Uint8Array(stride);
  for (let y = 0; y < height; y++) {
    const row = data.subarray(y * stride, (y + 1) * stride);
    const prev = y > 0 ? data.subarray((y - 1) * stride, y * stride) : new Uint8Array(stride);
    let bestFilter = 0;
    let bestScore = Number.POSITIVE_INFINITY;
    for (let f = 0; f <= 4; f++) {
      let score = 0;
      for (let i = 0; i < stride; i++) {
        const x = row[i] as number;
        const a = i >= 4 ? (row[i - 4] as number) : 0;
        const b = prev[i] as number;
        const c = i >= 4 ? (prev[i - 4] as number) : 0;
        let pred = 0;
        if (f === 1) pred = a;
        else if (f === 2) pred = b;
        else if (f === 3) pred = (a + b) >> 1;
        else if (f === 4) {
          const p = a + b - c;
          const pa = Math.abs(p - a);
          const pb = Math.abs(p - b);
          const pc = Math.abs(p - c);
          pred = pa <= pb && pa <= pc ? a : pb <= pc ? b : c;
        }
        const v = (x - pred) & 0xff;
        candidate[i] = v;
        score += v < 128 ? v : 256 - v;
      }
      if (score < bestScore) {
        bestScore = score;
        bestFilter = f;
        best.set(candidate);
      }
    }
    raw[y * (stride + 1)] = bestFilter;
    raw.set(best, y * (stride + 1) + 1);
  }
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(width, 0);
  ihdr.writeUInt32BE(height, 4);
  ihdr[8] = 8;
  ihdr[9] = 6;
  return Buffer.concat([
    SIGNATURE,
    chunk("IHDR", ihdr),
    chunk("IDAT", deflateSync(raw, { level: 9 })),
    chunk("IEND", new Uint8Array(0)),
  ]);
}

export interface PixelRegion {
  x: number;
  y: number;
  width: number;
  height: number;
}

/** The part of `image` inside `region`, clamped to the image. Throws when nothing is left. */
export function cropRgba(image: RgbaImage, region: PixelRegion): RgbaImage {
  const x0 = Math.max(0, Math.floor(region.x));
  const y0 = Math.max(0, Math.floor(region.y));
  const x1 = Math.min(image.width, Math.floor(region.x + region.width));
  const y1 = Math.min(image.height, Math.floor(region.y + region.height));
  if (x1 <= x0 || y1 <= y0) {
    throw new PngError(`region lies outside the ${image.width}x${image.height} image`);
  }
  const width = x1 - x0;
  const height = y1 - y0;
  const data = new Uint8Array(width * height * 4);
  for (let y = 0; y < height; y++) {
    const from = ((y0 + y) * image.width + x0) * 4;
    data.set(image.data.subarray(from, from + width * 4), y * width * 4);
  }
  return { width, height, data };
}

/** Shrinks so that the longer side is at most `maxSide`, averaging the source pixels under each output pixel. */
export function shrinkRgba(image: RgbaImage, maxSide: number): RgbaImage {
  const longer = Math.max(image.width, image.height);
  if (longer <= maxSide) return image;
  const scale = maxSide / longer;
  const width = Math.max(1, Math.round(image.width * scale));
  const height = Math.max(1, Math.round(image.height * scale));
  const data = new Uint8Array(width * height * 4);
  const xs = Array.from({ length: width + 1 }, (_, i) => Math.round((i * image.width) / width));
  const ys = Array.from({ length: height + 1 }, (_, i) => Math.round((i * image.height) / height));
  const sums = new Float64Array(width * 4);
  for (let ty = 0; ty < height; ty++) {
    sums.fill(0);
    const sy0 = ys[ty] as number;
    const sy1 = ys[ty + 1] as number;
    for (let sy = sy0; sy < sy1; sy++) {
      const rowStart = sy * image.width * 4;
      for (let tx = 0; tx < width; tx++) {
        const sx0 = xs[tx] as number;
        const sx1 = xs[tx + 1] as number;
        for (let sx = sx0; sx < sx1; sx++) {
          const s = rowStart + sx * 4;
          sums[tx * 4] = (sums[tx * 4] as number) + (image.data[s] as number);
          sums[tx * 4 + 1] = (sums[tx * 4 + 1] as number) + (image.data[s + 1] as number);
          sums[tx * 4 + 2] = (sums[tx * 4 + 2] as number) + (image.data[s + 2] as number);
          sums[tx * 4 + 3] = (sums[tx * 4 + 3] as number) + (image.data[s + 3] as number);
        }
      }
    }
    for (let tx = 0; tx < width; tx++) {
      const count = ((xs[tx + 1] as number) - (xs[tx] as number)) * (sy1 - sy0);
      for (let c = 0; c < 4; c++)
        data[(ty * width + tx) * 4 + c] = Math.round((sums[tx * 4 + c] as number) / count);
    }
  }
  return { width, height, data };
}
