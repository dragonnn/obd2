#!/usr/bin/env python3
"""Link the XIAO firmware and package the same image for its UF2 bootloader."""

from pathlib import Path
import os
import shutil
import struct
import subprocess
import sys
import tempfile

# Application flash region in memory.x (factory S140 bootloader).
FLASH_START = 0x27000
FLASH_END = 0xED000
FAMILY_NRF52840 = 0xADA52840
BLOCK_SIZE = 256


def package(elf, output):
    objcopy = shutil.which("llvm-objcopy") or shutil.which("arm-none-eabi-objcopy")
    if not objcopy:
        sys.exit("UF2 generation requires llvm-objcopy or arm-none-eabi-objcopy")

    with tempfile.TemporaryDirectory(dir=output.parent) as tmp:
        binary = Path(tmp) / "firmware.bin"
        subprocess.run([objcopy, "-O", "binary", elf, binary], check=True)
        data = binary.read_bytes()
        count = (len(data) + BLOCK_SIZE - 1) // BLOCK_SIZE
        _, reset = struct.unpack_from("<II", data)
        if not (FLASH_START <= reset < FLASH_START + len(data) <= FLASH_END):
            sys.exit("Invalid XIAO application image or flash range")

        image = Path(tmp) / "firmware.uf2"
        with image.open("wb") as stream:
            for index in range(count):
                offset = index * BLOCK_SIZE
                stream.write(struct.pack(
                    "<8I476sI", 0x0A324655, 0x9E5D5157, 0x2000,
                    FLASH_START + offset, BLOCK_SIZE, index, count, FAMILY_NRF52840,
                    data[offset:offset + BLOCK_SIZE], 0x0AB16F30,
                ))
        # Cargo watches the UF2. Preserve its timestamp on identical builds.
        if not output.exists() or output.read_bytes() != image.read_bytes():
            image.replace(output)


def main():
    args = []
    output = None
    for arg in sys.argv[1:]:
        if arg.startswith("--uf2-output="):
            output = Path(arg.split("=", 1)[1])
        else:
            args.append(arg)
    os.environ.pop("CARGO_MAKEFLAGS", None)
    rustc = os.environ.get("RUSTC", "rustc")
    libdir = subprocess.check_output([rustc, "--print", "target-libdir"], text=True).strip()
    linker = Path(libdir).parent / "bin" / "rust-lld"
    result = subprocess.run([linker, *args])
    if result.returncode:
        sys.exit(result.returncode)
    if output:
        package(Path(args[args.index("-o") + 1]), output)


if __name__ == "__main__":
    main()
