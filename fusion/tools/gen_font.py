#!/usr/bin/env python3
"""Regenerate from the repo root: python3 tools/gen_font.py [DejaVuSans.ttf]."""
import shutil
import struct
import subprocess
import sys
from pathlib import Path

WIDTH, HEIGHT = 16, 32
EM, BASELINE = 16, 21
UNIT, SAMPLES = 64, 8                 # Outline units and samples per pixel axis.
OUTPUT = Path(__file__).resolve().parents[1] / "src/platform/font_data.rs"


def font_path():
    if len(sys.argv) > 2:
        sys.exit(__doc__)
    if len(sys.argv) == 2:
        path = Path(sys.argv[1])
        if not path.is_file():
            sys.exit(f"Font file not found: {path}")
        return path
    if shutil.which("fc-match"):
        match = subprocess.run(
            ["fc-match", "-f", "%{file}", "DejaVu Sans:style=Book"],
            capture_output=True, text=True,
        )
        path = Path(match.stdout.strip())
        if path.name == "DejaVuSans.ttf" and path.is_file():
            return path
    for directory in (
        "/usr/share/fonts/truetype/dejavu", "/usr/share/fonts/dejavu",
        "/usr/share/fonts/TTF", "/usr/local/share/fonts",
        "~/.local/share/fonts", "~/.fonts", "~/Library/Fonts",
        "/Library/Fonts", "C:/Windows/Fonts",
    ):
        path = Path(directory).expanduser() / "DejaVuSans.ttf"
        if path.is_file():
            return path
    sys.exit("DejaVuSans.ttf not found; pass its path to tools/gen_font.py.")


def u16(data, at):
    return struct.unpack_from(">H", data, at)[0]


def i16(data, at):
    return struct.unpack_from(">h", data, at)[0]


def u32(data, at):
    return struct.unpack_from(">I", data, at)[0]


def tables(data):
    result = {}
    for i in range(u16(data, 4)):
        name, _, start, size = struct.unpack_from(">4sIII", data, 12 + 16 * i)
        result[name] = data[start:start + size]
    return result


def unicode_map(data):
    candidates = []
    for i in range(u16(data, 2)):
        platform, encoding, start = struct.unpack_from(">HHI", data, 4 + 8 * i)
        if platform != 0 and not (platform == 3 and encoding in (1, 10)):
            continue
        kind = u16(data, start)
        if kind in (4, 12):
            candidates.append((kind, start))
    if not candidates:
        raise ValueError("No format 4 or 12 Unicode cmap")
    kind, start = max(candidates)
    cmap = data[start:]
    result = {}
    if kind == 12:
        for i in range(u32(cmap, 12)):
            lo, hi, first = struct.unpack_from(">III", cmap, 16 + 12 * i)
            for c in range(max(32, lo), min(126, hi) + 1):
                result[c] = first + c - lo
    else:
        n = u16(cmap, 6) // 2
        for i in range(n):
            hi = u16(cmap, 14 + 2 * i)
            lo = u16(cmap, 16 + 2 * n + 2 * i)
            delta = i16(cmap, 16 + 4 * n + 2 * i)
            pos = 16 + 6 * n + 2 * i
            offset = u16(cmap, pos)
            for c in range(max(32, lo), min(126, hi) + 1):
                g = u16(cmap, pos + offset + 2 * (c - lo)) if offset else c
                result[c] = (g + delta) & 65535 if g else 0
    return result


def simple_contours(data, n):
    if not n:
        return []
    ends = struct.unpack_from(f">{n}H", data, 10)
    pos = 10 + 2 * n
    pos += 2 + u16(data, pos)          # Skip hint instructions.
    flags = []
    while len(flags) <= ends[-1]:
        flag = data[pos]
        pos += 1
        repeat = 1
        if flag & 8:
            repeat += data[pos]
            pos += 1
        flags.extend([flag] * repeat)

    axes = []
    for short, same in ((2, 16), (4, 32)):
        axis = []
        coord = 0
        for flag in flags:
            if flag & short:
                coord += data[pos] if flag & same else -data[pos]
                pos += 1
            elif not flag & same:
                coord += i16(data, pos)
                pos += 2
            axis.append(coord)
        axes.append(axis)
    points = list(zip(*axes, (f & 1 for f in flags)))
    contours = []
    start = 0
    for end in ends:
        contours.append(points[start:end + 1])
        start = end + 1
    return contours


def outlines(glyf, offsets, glyph):
    data = glyf[offsets[glyph]:offsets[glyph + 1]]
    if not data:
        return []
    n = i16(data, 0)
    if n >= 0:
        return simple_contours(data, n)

    contours = []
    pos = 10
    while True:
        flags, index = struct.unpack_from(">HH", data, pos)
        pos += 4
        fmt = "h" if flags & 1 else "b"
        if not flags & 2:
            fmt = fmt.upper()
        a, b = struct.unpack_from(">" + fmt * 2, data, pos)
        pos += struct.calcsize(">" + fmt * 2)
        xx, xy, yx, yy = 16384, 0, 0, 16384
        if flags & 8:
            xx = yy = i16(data, pos)
            pos += 2
        elif flags & 64:
            xx, yy = struct.unpack_from(">hh", data, pos)
            pos += 4
        elif flags & 128:
            xx, yx, xy, yy = struct.unpack_from(">hhhh", data, pos)
            pos += 8

        def transform(x, y):
            return ((xx * x + xy * y + 8192) // 16384,
                    (yx * x + yy * y + 8192) // 16384)

        child = [[(*transform(x, y), on) for x, y, on in contour]
                 for contour in outlines(glyf, offsets, index)]
        if flags & 2:
            dx, dy = transform(a, b) if flags & 2048 else (a, b)
        else:
            px, py, _ = [p for contour in contours for p in contour][a]
            cx, cy, _ = [p for contour in child for p in contour][b]
            dx, dy = px - cx, py - cy
        contours.extend([[(x + dx, y + dy, on) for x, y, on in contour]
                         for contour in child])
        if not flags & 32:
            return contours


def mid(a, b):
    return ((a[0] + b[0]) // 2, (a[1] + b[1]) // 2)


def flatten(a, b, c, points):
    if max(abs(a[i] - 2 * b[i] + c[i]) for i in (0, 1)) <= UNIT // 8:
        points.append(c)
        return
    ab, bc = mid(a, b), mid(b, c)
    m = mid(ab, bc)
    flatten(a, ab, m, points)
    flatten(m, bc, c, points)


def raster(contours, units):
    def scale(v):
        return (v * EM * UNIT + units // 2) // units

    edges = []
    left = min((x for contour in contours for x, _, _ in contour), default=0)
    # Keep a negative left bearing (notably 'j') inside its storage cell.
    shift = max(0, -scale(left))
    for contour in contours:
        c = [(scale(x) + shift, BASELINE * UNIT - scale(y), on)
             for x, y, on in contour]
        if c[0][2]:
            start, c = c[0][:2], c[1:]
        elif c[-1][2]:
            start, c = c[-1][:2], c[:-1]
        else:
            start = mid(c[-1], c[0])
        points = [start]
        control = None
        for x, y, on in c + [(*start, 1)]:
            p = (x, y)
            if control is not None:
                flatten(points[-1], control, p if on else mid(control, p), points)
            elif on:
                points.append(p)
            control = None if on else p
        for (x0, y0), (x1, y1) in zip(points, points[1:]):
            if y0 < y1:
                edges.append((x0, y0, x1, y1, 1))
            elif y1 < y0:
                edges.append((x1, y1, x0, y0, -1))

    pixels = bytearray(WIDTH * HEIGHT)
    step = UNIT // SAMPLES
    for sy in range(HEIGHT * SAMPLES):
        y = sy * step + step // 2
        delta = [0] * (WIDTH * SAMPLES + 1)
        for x0, y0, x1, y1, direction in edges:
            if y0 <= y < y1:
                dy = y1 - y0
                num = (x0 - step // 2) * dy + (x1 - x0) * (y - y0)
                col = -((-num) // (dy * step))
                delta[min(max(0, col), WIDTH * SAMPLES)] += direction
        winding = 0
        row = sy // SAMPLES * WIDTH
        for sx in range(WIDTH * SAMPLES):
            winding += delta[sx]
            if winding:
                pixels[row + sx // SAMPLES] += 1
    count = SAMPLES * SAMPLES
    return bytes((p * 255 + count // 2) // count for p in pixels)


def generate(path):
    t = tables(path.read_bytes())
    units = u16(t[b"head"], 18)
    count = u16(t[b"maxp"], 4)
    long_offsets = i16(t[b"head"], 50)
    offsets = [u32(t[b"loca"], 4 * i) if long_offsets else 2 * u16(t[b"loca"], 2 * i)
               for i in range(count + 1)]
    cmap = unicode_map(t[b"cmap"])
    metrics = u16(t[b"hhea"], 34)
    source = [
        "// Generated by tools/gen_font.py; do not edit by hand.",
        "// Regenerate: python3 tools/gen_font.py [DejaVuSans.ttf]",
        "",
        "const fn nibble(c: u8) -> u8 {",
        "    if c <= b'9' { c - b'0' } else { c - b'a' + 10 }",
        "}",
        "",
        "const fn bitmap(start: usize, hex: &[u8]) -> [u8; 512] {",
        "    let mut data = [0; 512];",
        "    let mut i = 0;",
        "    while i < hex.len() {",
        "        data[start + i / 2] = nibble(hex[i]) << 4 | nibble(hex[i + 1]);",
        "        i += 2;",
        "    }",
        "    data",
        "}",
        "",
        "const GLYPHS: [Glyph; 95] = [",
    ]
    for code in range(32, 127):
        g = cmap.get(code, 0)
        if not g:
            raise ValueError(f"Font has no glyph for U+{code:04X}")
        width = u16(t[b"hmtx"], 4 * min(g, metrics - 1))
        advance = (width * EM + units // 2) // units
        pixels = raster(outlines(t[b"glyf"], offsets, g), units)
        start = len(pixels) - len(pixels.lstrip(b"\0"))
        hex_data = pixels[start:].rstrip(b"\0").hex()
        source.append(f"    Glyph {{ codepoint: {code}, advance: {advance}, "
                      f'coverage: bitmap({start}, b"{hex_data}") }},')
    source.append("];\n")
    OUTPUT.write_bytes("\n".join(source).encode("ascii"))
    print(f"Wrote {OUTPUT} (95 glyphs from {path})")


if __name__ == "__main__":
    try:
        generate(font_path())
    except (OSError, KeyError, ValueError, IndexError, struct.error) as error:
        sys.exit(f"Could not generate font: {error}")