#!/usr/bin/env python3
"""Extract SPRINGCSV sections from an rv64 console log into <outdir>/<tag>.csv."""
import pathlib
import re
import sys

SECTION = re.compile(rb"^SPRINGCSV_BEGIN (\S+)\n(.*?)^SPRINGCSV_END \1\n", re.M | re.S)

log = pathlib.Path(sys.argv[1]).read_bytes()
outdir = pathlib.Path(sys.argv[2])
outdir.mkdir(parents=True, exist_ok=True)
sections = SECTION.findall(log)
if not sections:
    sys.exit("no SPRINGCSV section in log")
for tag, body in sections:
    path = outdir / (tag.decode() + ".csv")
    path.write_bytes(body)
    print(f"wrote {path} ({body.count(b'\n') - 1} samples)")