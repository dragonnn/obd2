#!/usr/bin/env python3
"""Check the packed Rockchip update before replacing the Lyra partition table."""
import hashlib
from pathlib import Path
import struct
import subprocess
import sys
import zlib

sys.dont_write_bytecode = True
from mkimage import RECORD


def require(ok, message):
    if not ok:
        raise SystemExit(f"Refusing to flash: {message}. Run ./lyra-build firmware.")


def check(project):
    fw = project / "sdk/output/firmware"
    unpack = project / "sdk/buildroot/output/rockchip_rk3506_luckfox/host/bin/unsquashfs"
    image = (fw / "update.img").read_bytes()
    # RKFW contains a loader followed by an RKAF archive. The packer can
    # deduplicate the app payload, but must retain both destination sectors.
    base, = struct.unpack_from("<I", image, 33)
    require(image[:4] == b"RKFW" and image[base:base+4] == b"RKAF", "unknown RKFW archive")
    count, = struct.unpack_from("<I", image, base + 136)
    entries = {}
    for i in range(count):
        name, offset, sector, _, size = struct.unpack_from("<32s64x4I", image, base + 140 + 112*i)
        entries[name.rstrip(b"\0").decode()] = (sector, image[base+offset:base+offset+size])
    parameter = (project / "device/rockchip/.chips/rk3506/parameter-lyra-spinand.txt").read_bytes()
    # This SDK's mtd_part_parse leaves a trailing comma when the final
    # partition stops short of the NAND end. Linux then rejects every entry.
    require(any(line.startswith(b"CMDLINE:") and line.endswith(b",-@0x00060000(reserve:grow)")
                for line in parameter.splitlines()), "missing trailing grow partition")
    require(parameter in entries.get("parameter", (0, b""))[1], "wrong partition table")
    root = fw / "rootfs.img"
    app = fw / "app.img"
    require(root.stat().st_size <= 96 * 1024**2, "oversize rootfs")
    for name, sector, source in [("boot", 0x4000, fw / "boot.img"), ("rootfs", 0x10000, root),
                                 ("app_a", 0x40000, app), ("app_b", 0x50000, app)]:
        require(entries.get(name) == (sector, source.read_bytes()), f"wrong or stale {name}")
    blob = app.read_bytes()
    magic, gen, length, digest, crc = struct.unpack_from("<8sQI32sI", blob, RECORD)
    require(magic == b"LYRAAPP1" and gen == 1 and 0 < length <= RECORD and length % 4096 == 0
            and crc == zlib.crc32(blob[RECORD:RECORD+52])
            and hashlib.sha256(blob[:length]).digest() == digest, "invalid factory slot")

    def extract(fs, path):
        return subprocess.check_output([unpack, "-cat", fs, path])

    script = "etc/init.d/S15obd2-dashboard"
    require(extract(root, script) == (project / "device/rootfs" / script).read_bytes(),
            "old dashboard launcher")
    paths = subprocess.check_output(
        [unpack, "-ls", root, "etc/init.d", "mnt/sdcard"], text=True
    ).splitlines()
    require("squashfs-root/mnt/sdcard" in paths, "missing SD mountpoint")
    require("squashfs-root/etc/init.d/S00sdcard" not in paths, "stale SD boot service")
    require(extract(root, "usr/sbin/obd2-slot").startswith(b"\x7fELF"), "missing slot helper")
    require(extract(app, "obd2").startswith(b"\x7fELF"), "missing dashboard")
    print("Verified packed firmware, launcher and both dashboard slots.")


if __name__ == "__main__":
    check(Path(sys.argv[1]).resolve())
