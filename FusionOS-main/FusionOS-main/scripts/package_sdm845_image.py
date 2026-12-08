#!/usr/bin/env python3
"""Package a raw SDM845 kernel+DTB payload as an Android header-v1 image.

Only the standard-library struct and hashlib modules are required. The layout
matches AOSP mkbootimg for this intentionally empty-ramdisk configuration.
"""

from __future__ import annotations

import argparse
import hashlib
from pathlib import Path
import struct


BASE = 0x80000000
KERNEL_OFFSET = 0x00080000
KERNEL_ADDR = BASE + KERNEL_OFFSET
TAGS_ADDR = BASE + 0x00000100
PAGE_SIZE = 4096
BOARD = b"fusionOS-SDM845"
BOOT_HEADER_V1 = struct.Struct("<8s10I16s512s8I1024sIQI")


def page_pad(data: bytes) -> bytes:
    """Append zero bytes through the next page boundary, if not aligned."""
    return data + bytes((-len(data)) % PAGE_SIZE)


def image_id(kernel: bytes) -> bytes:
    """Reproduce AOSP's SHA-1/size identifier and zero the remaining 12 bytes."""
    digest = hashlib.sha1()
    # Empty ramdisk, second-stage, and header-v1 recovery-DTBO payloads still
    # contribute their zero sizes to AOSP's identifier.
    for payload in (kernel, b"", b"", b""):
        digest.update(payload)
        digest.update(struct.pack("<I", len(payload)))
    return digest.digest() + bytes(12)


def package(kernel: bytes) -> bytes:
    if not kernel:
        raise ValueError("raw SDM845 kernel+DTB payload is empty")
    if len(BOARD) >= 16:
        raise ValueError("Android board name must fit with a NUL terminator")
    if BOOT_HEADER_V1.size != 1648:
        raise ValueError("internal Android header-v1 size assertion failed")

    header = BOOT_HEADER_V1.pack(
        b"ANDROID!",
        len(kernel),
        KERNEL_ADDR,
        0,  # ramdisk_size
        0,  # ramdisk_addr: AOSP uses zero when no ramdisk is present
        0,  # second_size
        0,  # second_addr: AOSP uses zero when no second image is present
        TAGS_ADDR,
        PAGE_SIZE,
        1,  # header_version
        0,  # os_version: no Android release/security patch claim
        BOARD,
        b"",  # cmdline
        *struct.unpack("<8I", image_id(kernel)),
        b"",  # extra_cmdline
        0,  # recovery_dtbo_size
        0,  # recovery_dtbo_offset
        BOOT_HEADER_V1.size,
    )
    return page_pad(header) + page_pad(kernel)


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--kernel", type=Path, required=True, help="raw kernel with DTB already appended")
    parser.add_argument("--output", type=Path, required=True, help="Android boot image to create")
    return parser.parse_args()


def main() -> int:
    args = parse_args()
    kernel = args.kernel.read_bytes()
    try:
        image = package(kernel)
        args.output.write_bytes(image)
    except (OSError, ValueError) as error:
        print(f"SDM845 image packaging failed: {error}")
        return 1
    print(
        f"[info] SDM845 Android image packaged: header_version=1 pagesize={PAGE_SIZE} "
        f"kernel_addr=0x{KERNEL_ADDR:08x} bytes={len(image)}"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
