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
rm -f "$TARGET_DIR/etc/init.d/S00sdcard"
find "$TARGET_DIR/etc/init.d" -maxdepth 1 -type f -name '*mountall*.sh' -delete 2>/dev/null || true

# Do not run the vendor-wide mount scan during sysinit. It probes legacy NAND
# mtdblock devices; mount only the pseudo-filesystems needed by this image.
INITTAB="$TARGET_DIR/etc/inittab"
if [ -f "$INITTAB" ] && grep -q '^::sysinit:/bin/mount -a$' "$INITTAB"; then
    awk '
        $0 == "::sysinit:/bin/mount -a" {
            print "::sysinit:/bin/mount -t devpts devpts /dev/pts"
            print "::sysinit:/bin/mount -t tmpfs tmpfs /dev/shm"
            print "::sysinit:/bin/mount -t sysfs sysfs /sys"
            print "::sysinit:/bin/mount -t configfs configfs /sys/kernel/config"
            print "::sysinit:/bin/mount -t debugfs debugfs /sys/kernel/debug"
            print "::sysinit:/bin/mount -t pstore pstore /sys/fs/pstore"
            print "::sysinit:/bin/mount -t tmpfs tmpfs /tmp"
            print "::sysinit:/bin/mount -t tmpfs tmpfs /run"
            print "::sysinit:/bin/mount -t tmpfs tmpfs /var/log"
            next
        }
        { print }
    ' "$INITTAB" > "$INITTAB.tmp"
    mv "$INITTAB.tmp" "$INITTAB"
fi

# Keep the kernel console available for boot and runtime logs, but do not
# respawn an interactive login prompt on the console device.
if [ -f "$INITTAB" ]; then
    sed -i 's#^console::respawn:/sbin/getty -L console 0 vt100 #\#console::respawn:/sbin/getty -L console 0 vt100 #' "$INITTAB"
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
