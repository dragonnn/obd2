#!/usr/bin/env python3
"""Build a compact deployment image or a factory slot for the RK3506."""
import argparse
import hashlib
import os
from pathlib import Path
import struct
import subprocess
import tempfile
import zlib

SLOT = 32 * 1024 * 1024
ERASE = 128 * 1024
RECORD = SLOT - ERASE
HEADER = struct.Struct("<8sQQI32s")


def factory_record(size, digest, flashed_at):
    header = HEADER.pack(b"LYRAAPP2", 1, flashed_at, size, digest)
    return header + struct.pack("<I", zlib.crc32(header))


def build(binary, output, factory):
    if binary.name != "obd2" or not binary.is_file() or not os.access(binary, os.X_OK):
        raise SystemExit("Expected an executable named obd2")
    with tempfile.TemporaryDirectory(dir=output.parent) as tmp:
        image = Path(tmp) / "app.sqfs"
        subprocess.run(["mksquashfs", binary, image, "-comp", "lz4", "-Xhc",
                        "-b", "128K", "-noappend", "-no-progress", "-all-root",
                        "-all-time", "0", "-mkfs-time", "0"],
                       env={k: v for k, v in os.environ.items() if k != "SOURCE_DATE_EPOCH"},
                       check=True)
        size = image.stat().st_size
        if not 0 < size <= RECORD or size % 4096:
            raise SystemExit(f"Invalid app image size {size}, maximum {RECORD}")
        if factory:
            # One identical image for both slots. Equal generations select A.
            digest = hashlib.sha256(image.read_bytes()).digest()
            # Zero until lyra-build flash stages a timestamped copy.
            header = factory_record(size, digest, 0)
            with image.open("ab") as f:
                f.write(b"\xff" * (RECORD - size))
                f.write(header.ljust(2048, b"\xff"))
        image.replace(output)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--factory", action="store_true")
    parser.add_argument("binary", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    build(args.binary, args.output, args.factory)
