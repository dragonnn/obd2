#!/usr/bin/env bash
# Host regression test. The wrapped helper sees only two temporary files.
set -euo pipefail
project=$(cd "$(dirname "$0")/.." && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
cd "$tmp"
cc -Wall -Wextra -Werror -Wno-unused-parameter -O2 \
    "$project/device/obd2/obd2-slot.c" "$project/tests/obd2-mtd-mock.c" -lz \
    -Wl,--wrap={open,fopen,stat,fstat,ioctl,mount,umount,mkdir,lstat} -o sim
pack="$project/device/obd2/mkimage.py"
cp /bin/true obd2
python3 "$pack" --factory obd2 factory >/dev/null
# Exercise at least two eraseblocks, including a partial final one.
dd if=/dev/urandom of=obd2 bs=1024 count=181 status=none
python3 "$pack" obd2 app.sqfs >/dev/null
# Keep the launcher's read-ahead tuning paired with the tested SquashFS
# block size, both for factory flashes and app-only updates.
python3 - <<'PY'
import struct
for image in ("factory", "app.sqfs"):
    with open(image, "rb") as f:
        magic, block_size, compression = struct.unpack("<4s8xI4xH", f.read(22))
    assert (magic, block_size, compression) == (b"hsqs", 65536, 5), image
PY
digest=$(sha256sum app.sqfs | cut -c1-64)
cp factory A
cp factory B

./sim status | grep 'app_a=1 app_b=1 selected=app_a'
./sim mount | grep mtdblock3
for stamp in 0 invalid -1 123x 18446744073709551616; do
    if ./sim install app.sqfs "$digest" "$stamp"; then exit 1; fi
    cmp B factory
done
for fail in BAD BUSY ECC; do
    if env "$fail=1" ./sim install app.sqfs "$digest" 1800000001; then exit 1; fi
    cmp A factory
    cmp B factory
done
for fail in FLIP FAILMOUNT POWER; do
    if env "$fail=1" ./sim install app.sqfs "$digest" 1800000001; then exit 1; fi
    cmp A factory
    ./sim status | grep 'app_a=1 app_b=0 selected=app_a'
    cp factory B
done

./sim install app.sqfs "$digest" 1800000001
./sim status | grep 'app_a=1 app_b=2 selected=app_b'
./sim mount | grep mtdblock4
RUNNING=4 ./sim status | grep 'running=app_b flashed_at=1800000001'
RUNNING=3 ./sim status | grep 'selected=app_b running=app_a flashed_at=0'
cmp A factory
cmp -n "$(stat -c %s app.sqfs)" app.sqfs B
cp B committed
./sim install app.sqfs "$digest" 1800000001
./sim status | grep 'app_a=3 app_b=2 selected=app_a'
cmp B committed

# Corrupt A's flash timestamp without updating its CRC.
printf '\x00' | dd of=A bs=1 seek=$((33554432-131072+16)) conv=notrunc status=none
./sim status | grep 'app_a=0 app_b=2 selected=app_b'
echo 'All slot tests passed'
