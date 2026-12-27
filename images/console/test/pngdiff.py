#!/usr/bin/env python3
"""Test-only PNG region helpers for the console cursor checks (stdlib only).

Usage:
  pngdiff.py diff A.png B.png X Y R
      print the number of pixels in [X-R..X+R] x [Y-R..Y+R] whose RGB differ
  pngdiff.py solid A.png X Y R RR GG BB
      print the number of pixels in that box whose RGB differs from the color
  pngdiff.py whole A.png B.png
      print the number of differing RGB pixels in the whole image
"""
import struct
import sys
import zlib


def load(path):
    data = open(path, "rb").read()
    if data[:8] != b"\x89PNG\r\n\x1a\n":
        raise SystemExit(f"not a PNG: {path}")
    pos = 8
    idat = bytearray()
    w = h = bd = ct = interlace = None
    while pos < len(data):
        ln = struct.unpack(">I", data[pos:pos + 4])[0]
        typ = data[pos + 4:pos + 8]
        chunk = data[pos + 8:pos + 8 + ln]
        pos += 12 + ln
        if typ == b"IHDR":
            w, h, bd, ct, _, _, interlace = struct.unpack(">IIBBBBB", chunk)
        elif typ == b"IDAT":
            idat += chunk
        elif typ == b"IEND":
            break
    if bd != 8 or ct not in (2, 6) or interlace != 0:
        raise SystemExit(f"unsupported PNG ({path}: depth={bd} type={ct})")
    bpp = 4 if ct == 6 else 3
    raw = zlib.decompress(bytes(idat))
    stride = w * bpp
    rows = []
    prev = bytearray(stride)
    off = 0
    for _ in range(h):
        f = raw[off]
        off += 1
        line = bytearray(raw[off:off + stride])
        off += stride
        if f == 1:
            for x in range(bpp, stride):
                line[x] = (line[x] + line[x - bpp]) & 255
        elif f == 2:
            for x in range(stride):
                line[x] = (line[x] + prev[x]) & 255
        elif f == 3:
            for x in range(stride):
                a = line[x - bpp] if x >= bpp else 0
                line[x] = (line[x] + ((a + prev[x]) >> 1)) & 255
        elif f == 4:
            for x in range(stride):
                a = line[x - bpp] if x >= bpp else 0
                b = prev[x]
                c = prev[x - bpp] if x >= bpp else 0
                p = a + b - c
                pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
                pr = a if pa <= pb and pa <= pc else (b if pb <= pc else c)
                line[x] = (line[x] + pr) & 255
        elif f != 0:
            raise SystemExit(f"unsupported PNG filter {f}")
        rows.append(line)
        prev = line
    return w, h, bpp, rows


def box(im, x, y, r):
    w, h, bpp, rows = im
    x0 = max(0, x - r)
    x1 = min(w, x + r + 1)
    y0 = max(0, y - r)
    y1 = min(h, y + r + 1)
    if x0 >= x1 or y0 >= y1:
        raise SystemExit(f"empty region {x},{y} r={r} in {w}x{h}")
    return x0, x1, y0, y1


def rgb_at(rows, bpp, x, y):
    o = x * bpp
    return rows[y][o], rows[y][o + 1], rows[y][o + 2]


def main():
    if len(sys.argv) < 2:
        raise SystemExit(__doc__)
    mode = sys.argv[1]
    if mode == "diff" and len(sys.argv) == 7:
        a = load(sys.argv[2])
        b = load(sys.argv[3])
        if a[0] != b[0] or a[1] != b[1]:
            raise SystemExit("image sizes differ")
        x, y, r = int(sys.argv[4], 0), int(sys.argv[5], 0), int(sys.argv[6], 0)
        x0, x1, y0, y1 = box(a, x, y, r)
        n = 0
        for yy in range(y0, y1):
            for xx in range(x0, x1):
                if rgb_at(a[3], a[2], xx, yy) != rgb_at(b[3], b[2], xx, yy):
                    n += 1
        print(n)
    elif mode == "solid" and len(sys.argv) == 9:
        a = load(sys.argv[2])
        x, y, r = int(sys.argv[3], 0), int(sys.argv[4], 0), int(sys.argv[5], 0)
        want = (int(sys.argv[6], 0), int(sys.argv[7], 0), int(sys.argv[8], 0))
        x0, x1, y0, y1 = box(a, x, y, r)
        n = 0
        for yy in range(y0, y1):
            for xx in range(x0, x1):
                if rgb_at(a[3], a[2], xx, yy) != want:
                    n += 1
        print(n)
    elif mode == "whole" and len(sys.argv) == 4:
        a = load(sys.argv[2])
        b = load(sys.argv[3])
        if a[0] != b[0] or a[1] != b[1]:
            raise SystemExit("image sizes differ")
        n = 0
        w, h, bpp, rows = a
        bppb, rowsb = b[2], b[3]
        for y in range(h):
            ra, rb = rows[y], rowsb[y]
            if ra == rb:
                continue
            for x in range(w):
                if rgb_at(rows, bpp, x, y) != rgb_at(rowsb, bppb, x, y):
                    n += 1
        print(n)
    else:
        raise SystemExit(__doc__)


if __name__ == "__main__":
    main()
