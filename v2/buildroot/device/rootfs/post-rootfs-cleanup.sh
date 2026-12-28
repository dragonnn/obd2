#!/bin/bash

set -e

TARGET_DIR="$1"

# Remove stale files from the vendor post-rootfs target. The SDK can retain
# these even when Buildroot's urandom-scripts package is disabled.
rm -f \
    "$TARGET_DIR/etc/init.d/S01seedrng" \
    "$TARGET_DIR/usr/sbin/seedrng" \
    "$TARGET_DIR/usr/bin/seedrng" \
    "$TARGET_DIR/sbin/seedrng" \
    "$TARGET_DIR/usr/bin/mount-helper" \
    "$TARGET_DIR/usr/bin/disk-helper"

# The dashboard mounts the SD card in the background after launch. The
# vendor mount-all service also probes legacy NAND partitions, so remove any
# stale copy left by the SDK post-rootfs stages.
rm -f "$TARGET_DIR/etc/init.d/S00sdcard" "$TARGET_DIR/etc/init.d/S14can0"
find "$TARGET_DIR/etc/init.d" -maxdepth 1 -type f -name '*mountall*.sh' -delete 2>/dev/null || true

# The vendor overlay can replace Buildroot's inittab. Use the same startup
# sequence for clean and incremental images, without changing /bin/sh.
install -m 0644 /project/device/rootfs/etc/inittab "$TARGET_DIR/etc/inittab"
init="$TARGET_DIR/etc/init.d"
sed -i '1s|^#!/bin/sh$|#!/bin/ash|' "$init/S01syslogd" "$init/S02klogd"
install -m 0755 /project/device/rootfs/etc/init.d/{S00loopback,S10udev,S99udev-coldplug} "$init/"

# Slint draws directly to fb0 and never submits DRM plane commits.
rm -f "$init/S05async-commit.sh"

# Avoid the sysctl search and logger pipeline on images with no settings.
if ! compgen -G "$TARGET_DIR/etc/sysctl.d/*.conf" >/dev/null &&
   ! compgen -G "$TARGET_DIR/usr/local/lib/sysctl.d/*.conf" >/dev/null &&
   ! compgen -G "$TARGET_DIR/usr/lib/sysctl.d/*.conf" >/dev/null &&
   ! compgen -G "$TARGET_DIR/lib/sysctl.d/*.conf" >/dev/null &&
   [ ! -f "$TARGET_DIR/etc/sysctl.conf" ]; then
    rm -f "$init/S02sysctl"
fi

# Wi-Fi/BT modules remain available for the Rust application, but no vendor
# hardware initialization or legacy ifup/SSH service should run at boot.
rm -f \
    "$TARGET_DIR/etc/init.d/S36wifibt-init.sh" \
    "$TARGET_DIR/etc/init.d/S40network" \
    "$TARGET_DIR/usr/bin/wifibt-init.sh"

# Only the project-managed SD-card mountpoint is used. Remove legacy storage
# names created by the vendor directory setup while preserving /mnt/sdcard.
rm -rf \
    "$TARGET_DIR/mnt/udisk" \
    "$TARGET_DIR/mnt/usb_storage" \
    "$TARGET_DIR/mnt/external_sd"

# Root SSH access is authorized by the key in the rootfs overlay. sshd ignores
# authorized_keys when the file or any parent directory is group- or
# world-writable, and the overlay rsync normalizes modes to 0644/0755. Pin the
# expected modes on the target that is actually packed into the image;
# Buildroot's fakeroot stage rewrites ownership to root:root afterwards.
if [ -f "$TARGET_DIR/root/.ssh/authorized_keys" ]; then
    chmod 0700 "$TARGET_DIR/root" "$TARGET_DIR/root/.ssh"
    chmod 0600 "$TARGET_DIR/root/.ssh/authorized_keys"
fi
