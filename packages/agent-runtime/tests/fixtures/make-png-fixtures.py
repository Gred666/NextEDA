#!/usr/bin/env python3
"""Writes small PNGs of every colour type / depth with every row filter, plus the RGBA each must decode to.

Regenerate: python3 -I tests/fixtures/make-png-fixtures.py > tests/fixtures/png-fixtures.ts && pnpm exec biome check --write tests/fixtures

Independent of the TypeScript reader: struct + zlib only. Prints a TypeScript object literal.
"""
import base64, json, struct, zlib

W, H = 5, 5


def chunk(t, body):
    return struct.pack(">I", len(body)) + t + body + struct.pack(">I", zlib.crc32(t + body) & 0xFFFFFFFF)


def paeth(a, b, c):
    p = a + b - c
    pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
    return a if pa <= pb and pa <= pc else (b if pb <= pc else c)


def filtered(rows, bpp):
    out = b""
    prev = bytes(len(rows[0]))
    for y, row in enumerate(rows):
        f = y % 5
        enc = bytearray()
        for i, x in enumerate(row):
            a = row[i - bpp] if i >= bpp else 0
            b = prev[i]
            c = prev[i - bpp] if i >= bpp else 0
            pred = [0, a, b, (a + b) // 2, paeth(a, b, c)][f]
            enc.append((x - pred) & 0xFF)
        out += bytes([f]) + bytes(enc)
        prev = row
    return out


def pack_bits(samples, depth):
    out = bytearray()
    acc, n = 0, 0
    for s in samples:
        acc = (acc << depth) | s
        n += depth
        if n == 8:
            out.append(acc)
            acc, n = 0, 0
    if n:
        out.append(acc << (8 - n))
    return bytes(out)


def png(color_type, depth, samples_by_row, extra=b""):
    channels = {0: 1, 2: 3, 3: 1, 4: 2, 6: 4}[color_type]
    rows = []
    for samples in samples_by_row:
        if depth == 16:
            rows.append(b"".join(struct.pack(">H", s) for s in samples))
        elif depth == 8:
            rows.append(bytes(samples))
        else:
            rows.append(pack_bits(samples, depth))
    bpp = max(1, channels * depth // 8)
    ihdr = struct.pack(">IIBBBBB", W, H, depth, color_type, 0, 0, 0)
    raw = filtered(rows, bpp)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + extra + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b"")


cases = {}


def add(name, color_type, depth, samples_by_row, rgba_by_row, extra=b""):
    data = png(color_type, depth, samples_by_row, extra)
    rgba = bytes(v for row in rgba_by_row for px in row for v in px)
    cases[name] = {"png": base64.b64encode(data).decode(), "rgba": base64.b64encode(rgba).decode()}


def to8(v, depth):
    return v >> 8 if depth == 16 else (v if depth == 8 else round(v * 255 / ((1 << depth) - 1)))


# Gray 1, 2, 4, 8 bit.
for depth in (1, 2, 4, 8):
    m = (1 << depth) - 1
    g = [[(x * 3 + y * 7) % (m + 1) for x in range(W)] for y in range(H)]
    add(f"gray{depth}", 0, depth, g, [[(to8(v, depth),) * 3 + (255,) for v in r] for r in g])
# Gray 16 with a transparent key.
g16 = [[(x * 9001 + y * 4111) % 65536 for x in range(W)] for y in range(H)]
key = g16[2][3]
add("gray16-trns", 0, 16, g16, [[(v >> 8,) * 3 + (0 if v == key else 255,) for v in r] for r in g16],
    chunk(b"tRNS", struct.pack(">H", key)))
# RGB 8 and 16 (16 with a transparent key).
rgb = [[((x * 50 + y) % 256, (y * 60 + x * 3) % 256, (x * y * 17) % 256) for x in range(W)] for y in range(H)]
add("rgb8", 2, 8, [[c for px in r for c in px] for r in rgb], [[px + (255,) for px in r] for r in rgb])
rgb16 = [[((x * 12345 + y) % 65536, (y * 23456) % 65536, (x * y * 999) % 65536) for x in range(W)] for y in range(H)]
k = rgb16[1][1]
add("rgb16-trns", 2, 16, [[c for px in r for c in px] for r in rgb16],
    [[tuple(c >> 8 for c in px) + (0 if px == k else 255,) for px in r] for r in rgb16],
    chunk(b"tRNS", struct.pack(">HHH", *k)))
# Palette 2 bit and 8 bit, with partial tRNS.
pal = [(255, 0, 0), (0, 255, 0), (0, 0, 255), (10, 20, 30)]
alpha = [128, 0]  # entries 2 and 3 stay opaque
idx = [[(x + y) % 4 for x in range(W)] for y in range(H)]
plte = chunk(b"PLTE", bytes(c for p in pal for c in p)) + chunk(b"tRNS", bytes(alpha))
exp = [[pal[i] + (alpha[i] if i < len(alpha) else 255,) for i in r] for r in idx]
add("palette2", 3, 2, idx, exp, plte)
add("palette8", 3, 8, idx, exp, plte)
# Gray + alpha 8 and 16.
ga = [[((x * 40) % 256, (y * 50 + 5) % 256) for x in range(W)] for y in range(H)]
add("grayalpha8", 4, 8, [[c for px in r for c in px] for r in ga], [[(px[0],) * 3 + (px[1],) for px in r] for r in ga])
ga16 = [[((x * 11111) % 65536, (y * 22222 + 7) % 65536) for x in range(W)] for y in range(H)]
add("grayalpha16", 4, 16, [[c for px in r for c in px] for r in ga16],
    [[(px[0] >> 8,) * 3 + (px[1] >> 8,) for px in r] for r in ga16])
# RGBA 8 and 16.
rgba = [[((x * 61) % 256, (y * 37) % 256, (x + y) * 11 % 256, (x * y * 23 + 1) % 256) for x in range(W)] for y in range(H)]
add("rgba8", 6, 8, [[c for px in r for c in px] for r in rgba], rgba)
rgba16 = [[((x * 3001) % 65536, (y * 7001) % 65536, ((x + y) * 501) % 65536, (x * y * 333 + 9) % 65536) for x in range(W)] for y in range(H)]
add("rgba16", 6, 16, [[c for px in r for c in px] for r in rgba16], [[tuple(c >> 8 for c in px) for px in r] for r in rgba16])

print("// Generated by an independent Python writer (struct + zlib); every row filter 0-4 is used.")
print(f"export const PNG_FIXTURES: Record<string, {{ png: string; rgba: string }}> = {json.dumps(cases, indent=2)};")
