#!/usr/bin/env python3
"""Check the packed Rockchip update before replacing the Lyra partition table."""
import argparse
import hashlib
from pathlib import Path
import struct
import subprocess
import sys
import time

sys.dont_write_bytecode = True
from mkimage import HEADER, RECORD, factory_record


def require(ok, message):
    if not ok:
        raise SystemExit(f"Refusing to flash: {message}. Run ./lyra-build firmware.")


def check(project, fw, timestamp=0):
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
    _, _, _, length, digest = HEADER.unpack_from(blob, RECORD)
    record = factory_record(length, digest, timestamp)
    require(blob[RECORD:RECORD+len(record)] == record
            and 0 < length <= RECORD and length % 4096 == 0
            and hashlib.sha256(blob[:length]).digest() == digest, "invalid factory slot")

    def extract(fs, path):
        return subprocess.check_output([unpack, "-cat", fs, path])

    for script in ("etc/inittab", "etc/init.d/S00loopback", "etc/init.d/S10udev",
                   "etc/init.d/S15obd2-dashboard", "etc/init.d/S99udev-coldplug"):
        require(extract(root, script) == (project / "device/rootfs" / script).read_bytes(),
                f"stale {script}")
    paths = subprocess.check_output(
        [unpack, "-ls", root, "etc/init.d", "mnt/sdcard", "usr/sbin/mkfs.ext4"], text=True
    ).splitlines()
    require("squashfs-root/mnt/sdcard" in paths, "missing SD mountpoint")
    require("squashfs-root/etc/init.d/S00sdcard" not in paths, "stale SD boot service")
    require("squashfs-root/etc/init.d/S14can0" not in paths, "stale CAN boot service")
    require("squashfs-root/usr/sbin/mkfs.ext4" in paths, "missing SD formatter")
    require(b"LOG_FILE=/run/usbdevice.log" in extract(root, "usr/bin/usbdevice"),
            "USB logging would prevent SD unmount")
    require(extract(root, "usr/sbin/obd2-slot").startswith(b"\x7fELF"), "missing slot helper")
    require(extract(app, "obd2").startswith(b"\x7fELF"), "missing dashboard")
    print("Verified packed firmware, launcher and both dashboard slots.")
    return entries


def stage_flash(project, target):
    """Stamp the actual deployment, even when reusing an older firmware build."""
    fw = project / "sdk/output/firmware"
    original = check(project, fw)
    tools = project / "sdk/tools/linux/Linux_Pack_Firmware/rockdev"
    for name in ("MiniLoaderAll.bin", "parameter.txt", "uboot.img", "boot.img", "rootfs.img"):
        (target / name).symlink_to(fw / name)
    (target / "package-file").symlink_to(project / "sdk/output/update/package-file")
    blob = bytearray((fw / "app.img").read_bytes())
    _, _, _, length, digest = HEADER.unpack_from(blob, RECORD)
    timestamp = int(time.time())
    record = factory_record(length, digest, timestamp)
    blob[RECORD:RECORD+len(record)] = record
    (target / "app.img").write_bytes(blob)
    # Match the SDK's mk-updateimg.sh, including the loader-specific chip tag.
    tag = (target / "MiniLoaderAll.bin").read_bytes()[21:25][::-1].decode("ascii")
    subprocess.run([tools / "afptool", "-pack", "./", "update.raw.img"], cwd=target, check=True)
    subprocess.run([tools / "rkImageMaker", "-RK" + tag, "MiniLoaderAll.bin",
                    "update.raw.img", "update.img", "-os_type:androidos"], cwd=target, check=True)
    staged = check(project, target, timestamp)
    require(original.keys() == staged.keys() and all(
        original[k] == staged[k] for k in original if k not in ("app_a", "app_b")
    ), "non-app firmware contents changed during staging")
    print(f"Host flash timestamp: {timestamp}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("project", type=Path)
    parser.add_argument("--stage", type=Path)
    args = parser.parse_args()
    project = args.project.resolve()
    if args.stage:
        stage_flash(project, args.stage.resolve())
    else:
        check(project, project / "sdk/output/firmware")
