#!/usr/bin/env python3
"""Verify fusionOS's experimental SDM845 Android boot-image structure.

This is deliberately a structural check, not a hardware boot test. It proves
that the SDM845 ELF, raw kernel, appended DTB, and Android header-v1 payload
agree on addresses and bytes; it cannot prove firmware handoff or UART output.
"""

from __future__ import annotations

import argparse
import hashlib
from pathlib import Path
import struct
import sys


EXPECTED_ENTRY = 0x80080000
EXPECTED_BASE = 0x80000000
EXPECTED_PAGE_SIZE = 4096
EXPECTED_TAGS_ADDR = EXPECTED_BASE + 0x00000100
EXPECTED_BOARD = b"fusionOS-SDM845"

ELF_HEADER = struct.Struct("<16sHHIQQQIHHHHHH")
ELF_PROGRAM_HEADER = struct.Struct("<IIQQQQQQ")
# v0 (1632 bytes) plus recovery_dtbo_size, recovery_dtbo_offset, header_size.
BOOT_HEADER_V1 = struct.Struct("<8s10I16s512s8I1024sIQI")


class VerificationError(RuntimeError):
    """A precise structural mismatch suitable for a concise CI failure."""


def require(condition: bool, message: str) -> None:
    if not condition:
        raise VerificationError(message)


def page_align(value: int, page_size: int) -> int:
    return (value + page_size - 1) & ~(page_size - 1)


def nul_terminated(value: bytes) -> bytes:
    return value.split(b"\0", 1)[0]


def verify_elf(data: bytes) -> None:
    require(len(data) >= ELF_HEADER.size, "SDM845 ELF header is truncated")
    header = ELF_HEADER.unpack_from(data)
    ident = header[0]
    require(ident[:4] == b"\x7fELF", "SDM845 kernel is not an ELF file")
    require(ident[4] == 2 and ident[5] == 1, "SDM845 ELF must be 64-bit little-endian")
    require(header[1] == 2, "SDM845 ELF is not an executable image")
    require(header[2] == 183, "SDM845 ELF machine is not AArch64")
    require(header[4] == EXPECTED_ENTRY, f"ELF entry is 0x{header[4]:x}, expected 0x{EXPECTED_ENTRY:x}")

    program_offset = header[5]
    program_size = header[9]
    program_count = header[10]
    require(program_size == ELF_PROGRAM_HEADER.size, "unexpected AArch64 program-header size")
    require(
        program_offset + program_size * program_count <= len(data),
        "SDM845 ELF program-header table is truncated",
    )

    load_addresses = []
    for index in range(program_count):
        offset = program_offset + index * program_size
        program = ELF_PROGRAM_HEADER.unpack_from(data, offset)
        if program[0] == 1 and program[5] != 0:  # PT_LOAD with file contents
            load_addresses.append(program[4])
    require(load_addresses, "SDM845 ELF has no file-backed PT_LOAD segment")
    require(
        min(load_addresses) == EXPECTED_ENTRY,
        f"first ELF load address is 0x{min(load_addresses):x}, expected 0x{EXPECTED_ENTRY:x}",
    )


def verify_dtb(data: bytes) -> None:
    require(len(data) >= 40, "appended DTB is shorter than its fixed header")
    magic, total_size = struct.unpack_from(">II", data)
    require(magic == 0xD00DFEED, "appended DTB has an invalid magic value")
    require(total_size == len(data), f"DTB totalsize {total_size} does not equal file size {len(data)}")


def verify_image(image: bytes, kernel: bytes, dtb: bytes) -> None:
    require(len(image) >= EXPECTED_PAGE_SIZE, "Android boot image is shorter than one page")
    require(BOOT_HEADER_V1.size == 1648, "internal header-v1 layout assertion failed")
    fields = BOOT_HEADER_V1.unpack_from(image)
    names = (
        "magic",
        "kernel_size",
        "kernel_addr",
        "ramdisk_size",
        "ramdisk_addr",
        "second_size",
        "second_addr",
        "tags_addr",
        "page_size",
        "header_version",
        "os_version",
        "name",
        "cmdline",
        "id0",
        "id1",
        "id2",
        "id3",
        "id4",
        "id5",
        "id6",
        "id7",
        "extra_cmdline",
        "recovery_dtbo_size",
        "recovery_dtbo_offset",
        "header_size",
    )
    header = dict(zip(names, fields, strict=True))
    expected_scalars = {
        "magic": b"ANDROID!",
        "kernel_size": len(kernel) + len(dtb),
        "kernel_addr": EXPECTED_ENTRY,
        # AOSP mkbootimg zeroes load addresses for absent ramdisk/second data.
        "ramdisk_size": 0,
        "ramdisk_addr": 0,
        "second_size": 0,
        "second_addr": 0,
        "tags_addr": EXPECTED_TAGS_ADDR,
        "page_size": EXPECTED_PAGE_SIZE,
        "header_version": 1,
        "os_version": 0,
        "recovery_dtbo_size": 0,
        "recovery_dtbo_offset": 0,
        "header_size": BOOT_HEADER_V1.size,
    }
    for name, expected in expected_scalars.items():
        actual = header[name]
        require(actual == expected, f"boot header {name} is {actual!r}, expected {expected!r}")

    require(nul_terminated(header["name"]) == EXPECTED_BOARD, "unexpected Android board name")
    require(nul_terminated(header["cmdline"]) == b"", "boot command line must be empty")
    require(nul_terminated(header["extra_cmdline"]) == b"", "extra command line must be empty")
    require(
        not any(image[BOOT_HEADER_V1.size : EXPECTED_PAGE_SIZE]),
        "nonzero data in Android header-page padding",
    )

    payload = kernel + dtb
    payload_end = EXPECTED_PAGE_SIZE + len(payload)
    require(
        image[EXPECTED_PAGE_SIZE:payload_end] == payload,
        "Android kernel region is not the exact raw kernel followed by the DTB",
    )
    require(
        image[payload_end - len(dtb) : payload_end] == dtb,
        "appended DTB bytes were not preserved",
    )

    expected_image_size = EXPECTED_PAGE_SIZE + page_align(len(payload), EXPECTED_PAGE_SIZE)
    require(
        len(image) == expected_image_size,
        f"image size {len(image)} does not match header plus one padded kernel payload ({expected_image_size})",
    )
    require(not any(image[payload_end:]), "nonzero data in final kernel-page padding")


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--image", type=Path, required=True, help="Android boot image to inspect")
    parser.add_argument("--elf", type=Path, required=True, help="linked SDM845 AArch64 ELF")
    parser.add_argument("--kernel", type=Path, required=True, help="objcopy-produced raw kernel")
    parser.add_argument("--dtb", type=Path, required=True, help="DTB appended to the raw kernel")
    return parser.parse_args()


def main() -> int:
    args = parse_args()
    try:
        elf = args.elf.read_bytes()
        kernel = args.kernel.read_bytes()
        dtb = args.dtb.read_bytes()
        image = args.image.read_bytes()
        require(kernel, "raw SDM845 kernel is empty")
        verify_elf(elf)
        verify_dtb(dtb)
        verify_image(image, kernel, dtb)
    except (OSError, struct.error, VerificationError) as error:
        print(f"SDM845 image verification failed: {error}", file=sys.stderr)
        return 1

    payload_size = len(kernel) + len(dtb)
    print(f"[ ok ] SDM845 ELF: AArch64 entry/load address 0x{EXPECTED_ENTRY:08x}")
    print(
        "[ ok ] Android boot image: "
        f"header_version=1 page_size={EXPECTED_PAGE_SIZE} kernel_addr=0x{EXPECTED_ENTRY:08x}"
    )
    print(
        f"[ ok ] SDM845 payload: kernel={len(kernel)} bytes dtb={len(dtb)} bytes "
        f"kernel_region={payload_size} bytes"
    )
    print("[ ok ] SDM845 image: exact kernel+DTB bytes, empty ramdisk, no second image")
    print(f"[info] SDM845 image SHA-256: {hashlib.sha256(image).hexdigest()}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
