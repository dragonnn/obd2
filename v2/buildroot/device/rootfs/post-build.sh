#!/bin/sh

# Remove generic audio support artifacts from packages that are otherwise
# useful on this image. The board has no sound card and no audio application.
rm -f \
    "$TARGET_DIR/usr/lib/udev/rules.d/60-persistent-alsa.rules" \
    "$TARGET_DIR/usr/lib/pm-utils/power.d/intel-audio-powersave" \
    "$TARGET_DIR/usr/share/fish/completions/alsactl.fish" \
    "$TARGET_DIR/usr/share/fish/completions/amixer.fish" \
    "$TARGET_DIR/usr/share/fish/completions/alsamixer.fish" \
    "$TARGET_DIR/usr/share/fish/completions/ffmpeg.fish" \
    "$TARGET_DIR/usr/share/fish/completions/ffplay.fish" \
    "$TARGET_DIR/usr/share/fish/completions/ffprobe.fish" \
    "$TARGET_DIR/usr/share/vim/vim91/syntax/alsaconf.vim" \
    "$TARGET_DIR/usr/share/vim/vim91/ftplugin/alsaconf.vim"

# The SDK may leave files from its default urandom-scripts package in an
# incremental target directory even when Buildroot disables that package.
# Remove the init script and applet link explicitly; this image does not use
# persistent random-seed handling.
rm -f \
    "$TARGET_DIR/etc/init.d/S01seedrng" \
    "$TARGET_DIR/usr/sbin/seedrng" \
    "$TARGET_DIR/usr/bin/seedrng" \
    "$TARGET_DIR/sbin/seedrng"

# Slint's software renderer needs at least one usable font. Keep the board
# image independent of a desktop font installation by shipping Slint's bundled
# Inter font from the vendored dependency tree.
for SLINT_FONT in /project/dashboard/vendor/i-slint-common*/sharedfontique/Inter-VariableFont.ttf; do
    if [ -f "$SLINT_FONT" ]; then
        install -d "$TARGET_DIR/usr/share/fonts/slint"
        install -m 0644 "$SLINT_FONT" "$TARGET_DIR/usr/share/fonts/slint/Inter-VariableFont.ttf"
        break
    fi
done

# Overlay copying does not preserve executable bits for these services.
chmod 0755 \
    "$TARGET_DIR/etc/init.d/S00loopback" \
    "$TARGET_DIR/etc/init.d/S15obd2-dashboard"

# Root SSH access uses the key shipped in the rootfs overlay. sshd ignores
# authorized_keys when any path component is group- or world-writable, and the
# overlay rsync normalizes modes to 0644/0755, so pin the expected modes here.
# Buildroot's image stage rewrites ownership to root:root for the whole target.
if [ -f "$TARGET_DIR/root/.ssh/authorized_keys" ]; then
    chmod 0700 "$TARGET_DIR/root" "$TARGET_DIR/root/.ssh"
    chmod 0600 "$TARGET_DIR/root/.ssh/authorized_keys"
fi

# Install the direct framebuffer color diagnostic.  It writes pixels according
# to fb0's reported bitfields, so this test is independent of fbcon/vt.color.
FB_TEST_CC="${TARGET_CC:-}"
if [ -z "$FB_TEST_CC" ] && [ -n "${HOST_DIR:-}" ] && \
   [ -x "$HOST_DIR/bin/arm-buildroot-linux-gnueabihf-gcc" ]; then
    FB_TEST_CC="$HOST_DIR/bin/arm-buildroot-linux-gnueabihf-gcc"
fi
if [ -z "$FB_TEST_CC" ] && \
   [ -x /sdk/buildroot/output/rockchip_rk3506_luckfox/host/bin/arm-buildroot-linux-gnueabihf-gcc ]; then
    FB_TEST_CC=/sdk/buildroot/output/rockchip_rk3506_luckfox/host/bin/arm-buildroot-linux-gnueabihf-gcc
fi
if [ -n "$FB_TEST_CC" ]; then
    SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
    FB_TEST_SOURCE=/project/device/rootfs/fb-color-test.c
    [ -f "$FB_TEST_SOURCE" ] || FB_TEST_SOURCE="$SCRIPT_DIR/fb-color-test.c"
    install -d "$TARGET_DIR/usr/bin"
    "$FB_TEST_CC" ${TARGET_CFLAGS:-} ${TARGET_LDFLAGS:-} \
        "$FB_TEST_SOURCE" -o "$TARGET_DIR/usr/bin/fb-color-test"
    chmod 0755 "$TARGET_DIR/usr/bin/fb-color-test"

    TOUCH_TEST_SOURCE=/project/device/rootfs/touch-test.c
    [ -f "$TOUCH_TEST_SOURCE" ] || TOUCH_TEST_SOURCE="$SCRIPT_DIR/touch-test.c"
    "$FB_TEST_CC" ${TARGET_CFLAGS:-} ${TARGET_LDFLAGS:-} \
        "$TOUCH_TEST_SOURCE" -o "$TARGET_DIR/usr/bin/touch-test"
    chmod 0755 "$TARGET_DIR/usr/bin/touch-test"

    FB_RESET_SOURCE=/project/device/rootfs/fb-reset.c
    [ -f "$FB_RESET_SOURCE" ] || FB_RESET_SOURCE="$SCRIPT_DIR/fb-reset.c"
    "$FB_TEST_CC" ${TARGET_CFLAGS:-} ${TARGET_LDFLAGS:-} \
        "$FB_RESET_SOURCE" -o "$TARGET_DIR/usr/bin/fb-reset"
    chmod 0755 "$TARGET_DIR/usr/bin/fb-reset"

    # Install the PNG/JPEG framebuffer image test. It copies source pixels
    # 1:1 in the visible (rotated) display orientation and clips only when an
    # image is larger than the framebuffer.
    FB_IMAGE_SOURCE=/project/device/rootfs/fb-image.c
    [ -f "$FB_IMAGE_SOURCE" ] || FB_IMAGE_SOURCE="$SCRIPT_DIR/fb-image.c"
    "$FB_TEST_CC" ${TARGET_CFLAGS:-} ${TARGET_LDFLAGS:-} \
        "$FB_IMAGE_SOURCE" -o "$TARGET_DIR/usr/bin/fb-image" -lpng -ljpeg
    chmod 0755 "$TARGET_DIR/usr/bin/fb-image"
fi

# Rockchip snapshots the target before this hook. Update the tree which
# fs/common.mk actually packs, including on incremental builds.
(
    set -eu
    root="$TARGET_DIR"
    if grep -q '^BR2_PACK_EXTRA_TARGET=y$' "${BR2_CONFIG:-$TARGET_DIR/../.config}"; then
        root=/sdk/output/buildroot/target
    fi
    install -m 0755 /project/device/rootfs/etc/init.d/S15obd2-dashboard \
        "$root/etc/init.d/S15obd2-dashboard"
    "${FB_TEST_CC:?missing Buildroot compiler}" ${TARGET_CFLAGS:-} ${TARGET_LDFLAGS:-} \
        -Os -Wall -Wextra /project/device/obd2/obd2-slot.c -o "$root/usr/sbin/obd2-slot" -lz
    if grep -q '^BR2_PACKAGE_PROBE_RS=y$' "${BR2_CONFIG:-$TARGET_DIR/../.config}"; then
        "$FB_TEST_CC" ${TARGET_CFLAGS:-} ${TARGET_LDFLAGS:-} \
            -Os -Wall -Wextra /project/device/nrf-probe.c -o "$root/usr/bin/nrf-probe"
    fi

    # The SDK packer maps both app_a and app_b to the same factory image.
    PATH="$HOST_DIR/bin:$PATH" python3 /project/device/obd2/mkimage.py --factory \
        "$TARGET_DIR/usr/bin/obd2" "$BINARIES_DIR/app.img"
    mkdir -p /sdk/output/firmware
    ln -rsf "$BINARIES_DIR/app.img" /sdk/output/firmware/app.img
    # Keep the mountpoint on the read-only rootfs, even on a clean build.
    mkdir -p "$root/mnt/sdcard"
    # Older incremental builds may still contain the former CAN service.
    rm -f "$root/usr/bin/obd2" "$root/etc/init.d/S00sdcard" "$root/etc/init.d/S14can0"
    # adbd inherits the USB service's open log for its entire lifetime.
    # Keep that descriptor off the removable card so it can be unmounted.
    sed -i 's|/var/log/usbdevice.log|/run/usbdevice.log|g' \
        "$root/usr/bin/usbdevice" "$root/etc/init.d/S50usbdevice.sh"
)
