#!/usr/bin/env python3
"""Fusion F3 framebuffer dump -> PNG. Standard library only, deterministic.

Raw input:    little-endian 0xAARRGGBB pixels, byte stride 4320 by default
              (1080x2340), frames concatenated back to back.
Framed input: the rv64 console log written by src/arch/riscv64/proof.rs, i.e.
              "FBDUMP <tag> width=.. height=.. stride=.. x=.. y=.." then one
              hex line per pixel row then "FBDUMP_END <tag>".
"""
import argparse
import binascii
import re
import struct
import sys
import zlib

FRAME = re.compile(
    rb"^FBDUMP (\S+) width=(\d+) height=(\d+) stride=(\d+) x=(\d+) y=(\d+)\n"
    rb"((?:[0-9a-f]+\n)+)"
    rb"FBDUMP_END \1\n",
    re.M,
)


def chunk(kind, data):
    body = kind + data
    return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body) & 0xFFFFFFFF)


def argb_to_rgba(pixels, opaque):
    out = bytearray(pixels)
    out[0::4] = pixels[2::4]
    out[1::4] = pixels[1::4]
    out[2::4] = pixels[0::4]
    out[3::4] = b"\xff" * (len(pixels) // 4) if opaque else pixels[3::4]
    return bytes(out)


def write_png(path, width, height, rgba):
    row = width * 4
    raw = bytearray()
    for y in range(height):
        raw.append(0)
        raw += rgba[y * row:(y + 1) * row]
    with open(path, "wb") as fh:
        fh.write(b"\x89PNG\r\n\x1a\n")
        fh.write(chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)))
        fh.write(chunk(b"IDAT", zlib.compress(bytes(raw), 9)))
        fh.write(chunk(b"IEND", b""))


def framed_frames(data):
    frames = []
    for tag, width, height, stride, _x, _y, hexrows in FRAME.findall(data):
        pixels = binascii.unhexlify(hexrows.replace(b"\n", b""))
        frames.append((tag.decode(), int(width), int(height), int(stride), pixels))
    return frames


def raw_frames(data, width, height, stride):
    if stride < width * 4 or stride % 4:
        sys.exit(f"stride {stride} is not a byte stride for width {width}")
    size = stride * height
    if len(data) % size:
        sys.exit(f"input is {len(data)} bytes, not a multiple of {size}")
    frames = []
    for start in range(0, len(data), size):
        pixels = b"".join(
            data[start + y * stride:start + y * stride + width * 4] for y in range(height)
        )
        frames.append((None, width, height, stride, pixels))
    return frames


def numbered(path, index):
    stem, dot, ext = path.rpartition(".")
    if not dot:
        stem, ext = path, "png"
    return f"{stem}_{index:04d}.{ext}"


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("input")
    ap.add_argument("output")
    ap.add_argument("--frame", type=int, action="append")
    ap.add_argument("--tag", action="append")
    ap.add_argument("--tag-prefix")
    ap.add_argument("--width", type=int, default=1080)
    ap.add_argument("--height", type=int, default=2340)
    ap.add_argument("--stride", type=int, default=4320)
    ap.add_argument("--opaque", action="store_true", help="force alpha 255 in the PNG")
    args = ap.parse_args()

    with open(args.input, "rb") as fh:
        data = fh.read()
    if FRAME.search(data):
        selected = framed_frames(data)
    else:
        selected = raw_frames(data, args.width, args.height, args.stride)
    if args.tag:
        selected = [f for f in selected if f[0] in args.tag]
    if args.tag_prefix:
        selected = [f for f in selected if f[0] is not None and f[0].startswith(args.tag_prefix)]
    if args.frame:
        for index in args.frame:
            if not 0 <= index < len(selected):
                sys.exit(f"frame {index} out of range (0..{len(selected) - 1})")
        selected = [selected[i] for i in args.frame]
    if not selected:
        sys.exit("no frames selected")

    for index, (tag, width, height, _stride, pixels) in enumerate(selected):
        if len(pixels) != width * height * 4:
            sys.exit(f"frame {index} ({tag}) has {len(pixels)} bytes, expected {width * height * 4}")
        path = args.output if len(selected) == 1 else numbered(args.output, index)
        write_png(path, width, height, argb_to_rgba(pixels, args.opaque))
        print(f"wrote {path} {width}x{height} tag={tag}")


if __name__ == "__main__":
    main()