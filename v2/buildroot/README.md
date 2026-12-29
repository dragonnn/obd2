# Luckfox Lyra Zero W Buildroot environment

This directory provides the Ubuntu 22.04 x86_64 environment required by the
Luckfox Lyra SDK. The SDK itself is not redistributed here.

## Setup

1. Build the container, download the SDK, and materialize its local repositories:

   ```sh
   ./lyra-build image
   ./lyra-build download
   ./lyra-build prepare
   ```

   The download is resumable and currently pins the official
   `Luckfox_Lyra_SDK_250815.tar.gz` archive. To use a newer archive from the
   [Luckfox Drive folder](https://drive.google.com/drive/folders/1OHgViTQN34K7PTiB7fiToUk_arG-vtcP?usp=sharing),
   override both values:

   ```sh
   LYRA_SDK_URL='https://drive.google.com/uc?id=FILE_ID' \
   LYRA_SDK_ARCHIVE='Luckfox_Lyra_SDK_NEW.tar.gz' ./lyra-build download
   ```
2. If `sources.buildroot.net` is inaccessible, install Luckfox's official
   offline Buildroot package cache before building:

   ```sh
   ./lyra-build download-cache
   ```
   The custom CO6300 DTSI/DTS and Buildroot configuration are tracked outside
   the disposable SDK and copied into it automatically before each build.
3. Select the target configuration:

   ```sh
   ./lyra-build lunch
   ```

   Select `4` (**RK3506B_Luckfox_Lyra_Zero_W**), then `0` for SD card or `1`
   for SPI NAND, and finally `0` for Buildroot.
4. Build the complete image:

   ```sh
   ./lyra-build build
   ```

Generated images appear in `sdk/rockdev/` (normally a symlink to
`sdk/output/firmware/`). To configure packages interactively, use
`./lyra-build buildroot-config`; partial targets include `rootfs`, `kernel`,
`uboot`, and `firmware`.

## Dashboard updates on SPI NAND

The first migration requires a full firmware flash over USB-C. With the Lyra
connected and the SDK configured for SPI NAND, run

```sh
./lyra-build firmware  # use ./lyra-build build on a fresh SDK
adb reboot loader
./lyra-build flash
```

A full flash resets both app slots to the bundled dashboard at generation 1.
The timestamped slot format (`LYRAAPP2`) requires this full flash when moving
from the original A/B firmware.
For subsequent dashboard changes, run **one** of these commands

```sh
./lyra-build obd2-ssh  # Wi-Fi, SSH/SCP
./lyra-build obd2      # USB-C, ADB
```

Both commands cross-compile the application and package `sdk/obd2.sqfs` as
LZ4-HC SquashFS with 64 KiB blocks. They upload to RAM under `/tmp`. The
device checks SHA-256, clears the inactive slot's generation record, programs
the required NAND eraseblocks and compares every byte on readback. Once a
test mount succeeds, it writes the next generation record and restarts the
dashboard. No reboot is needed. The SD card still holds Wi-Fi settings,
logs and fish state. Any old `/mnt/sdcard/obd2` file is ignored.

| Partition | Offset | Size | Purpose |
| --- | ---: | ---: | --- |
| mtd2 | 32 MiB | 96 MiB | Read-only root filesystem |
| mtd3 | 128 MiB | 32 MiB | app_a |
| mtd4 | 160 MiB | 32 MiB | app_b |
| mtd5 | 192 MiB | Remaining | Reserved, unmounted |

Keep `reserve:grow` last. The vendor U-Boot can generate an invalid
`mtdparts` string when the last partition ends short of the NAND limit.
Each slot reserves its final 128 KiB eraseblock for a record containing a
magic value, generation, host Unix flash time, length, SHA-256 and CRC32.
For USB firmware flashes, `lyra-build flash` timestamps a temporary copy of
the factory record and repacks and verifies the update before programming.
App-only updates pass the host time after uploading the image. The time
marks the start of deployment. Zero means no deployment time was recorded.
The dashboard's Storage page uses the slot actually mounted at `/run/obd2`,
which can differ from the highest generation after a fallback.

The board build uses the dashboard's release settings for link-time
optimization and code generation. This takes longer to link but reduces
the code fetched from NAND. The application registers its fonts directly.
Fontique loads Fontconfig only if system font discovery is requested.

The launcher limits kernel read-ahead to 8 KiB on the two app partitions.
SquashFS already brings a whole compressed block into the page cache on
a fault. This avoids fetching many adjacent blocks when execution jumps
between functions. Root filesystem and SD card read-ahead are unchanged.

Startup reads one page per slot, checks record CRCs and mounts the highest generation at
`/run/obd2`. Ties select A. If that mount or executable check fails, the
launcher tries the other valid slot. It does not hash the entire image at
boot or detect crashes after launch. A required bad block stops an update
because raw mtdblock cannot remap it.

On the board, inspect the records and actual mount with

```sh
obd2-slot status
grep ' /run/obd2 ' /proc/mounts
```

If the dashboard cannot start Wi-Fi, use USB ADB. A full factory flash
restores both slots. If Linux cannot start ADB, enter hardware loader mode
before running `./lyra-build flash`.

SSH defaults to `root@192.168.90.115` using `~/.ssh/id_ed25519_lyra`.
Override with `LYRA_SSH_HOST`, `LYRA_SSH_USER` or `LYRA_SSH_KEY`.
Use `LYRA_ADB_SERIAL` if multiple USB devices are connected.
Both app commands reuse Cargo's compiled dependencies under
`sdk/buildroot/output/rockchip_rk3506_luckfox/build/obd2-dashboard/target/`.
Full rootfs builds and `./lyra-build clean` invalidate this cache.

## Board peripherals

The CO6300 board configuration includes an interrupt-driven CST3530 touchscreen
driver. See [CST3530 wiring and validation](cst3530.md) before connecting it.
It also enables CAN0 and CAN1 as 500 kbit/s SocketCAN interfaces. See
[the used 40-pin connector assignments](pins.md) and
[CAN and OBD-II wiring](can.md) before connecting it to a vehicle.

After building, put the board in Rockchip loader mode and flash the generated
image with:

```sh
./lyra-build flash
```

The selected image enables the USB OTG peripheral as an ADB gadget. The ACM
serial function and RNDIS are disabled; ADB starts fish as its shell.

The `RK_LUCKFOX_LYRA` SDK overlay is intentionally disabled. This keeps the
Luckfox-specific module auto-loader and Wi-Fi/Bluetooth power-on service out
of the image; the Rust application will initialize Wi-Fi/Bluetooth at runtime.
The overlay also controls the Wi-Fi/Bluetooth power GPIO through
`S35wifibt-poweron.sh` and installs the `iomux` GPIO/pin-multiplexer utility.
It also prevents the overlay's board-specific USB and console setup from being
installed. Audio initialization and the legacy network service are separately
removed by the tracked patches.

The SDK tree is bind-mounted into the container, so builds persist on the host
and files are created with the current user's UID/GID. Expect the SDK and build
outputs to consume substantial disk space.

## Boot display

U-Boot and Linux share the Kia bitmap in `device/u-boot/logo-co6300.bmp`.
The CO6300 driver adopts the running panel. Linux uses `console=ttynull`
with the framebuffer console disabled, and BusyBox starts no login prompt.
Use `adb shell` and `dmesg` for boot diagnostics.

Rockchip keeps displaying the logo while Slint draws into `/dev/fb0`.
After the first frame the dashboard writes `0,0` to
`/sys/class/graphics/fb0/pan` to select that framebuffer. An older app
that only writes pixels to fb0 can leave the logo on screen. If the logo
persists, check `pidof obd2` and `/sys/kernel/debug/dri/0/summary` over ADB.

## Early userspace

BusyBox init uses `device/rootfs/etc/inittab`. The kernel mounts the root
filesystem and devtmpfs. Init mounts proc, then runs one BusyBox mount
command restricted to the virtual filesystem types in `/etc/fstab`. Keep
sysfs ahead of configfs, debugfs and pstore in that file. The SD card and
app slots have separate mount paths.

The startup scripts through the dashboard use BusyBox ash. Interactive
shells and the system-wide `/bin/sh` keep their existing configuration.
The image skips the sysctl service when there are no settings and omits
the Rockchip DRM plane setup because Slint writes directly to fb0.

`S10udev` starts eudevd and triggers input devices in parallel with CAN
setup. Slint uses libinput and needs udev's input properties. The launcher
and dashboard open the kernel's device nodes directly, so they can start
without waiting for a full udev scan. Services that need persistent links
such as `/dev/block/by-name` must wait for those links individually.

`S99udev-coldplug` triggers the remaining boot events after the dashboard,
SSH and USB startup scripts. It skips input and the USB device controller
because `S50usbdevice.sh` already starts the gadget. Hotplug events go to
eudevd throughout startup.

To compare early startup across boots, subtract the kernel timestamp of
`Run /sbin/init` from the first `udevd` message (`starting version`).
Use the kernel timestamps in `/var/log/messages` if the ring buffer has
already wrapped. This interval ends before device enumeration.

## SD card and fish

The board's removable SD partition is formatted as ext4 with the label
`LYRA_SD`. The dashboard mounts `/dev/mmcblk0p1` at `/mnt/sdcard` in the
background. The UI starts independently. Wi-Fi loads its profiles after
the mount attempt finishes. Without a card, logs and Wi-Fi settings use
RAM until reboot.

On a successful mount, the dashboard binds `/mnt/sdcard/log` over
`/var/log` and preserves early boot messages. Fish keeps its mutable files
under `/mnt/sdcard/fish`.

```text
/mnt/sdcard/fish/config.fish
/mnt/sdcard/fish/fish_history
/mnt/sdcard/fish/completions/
/mnt/sdcard/fish/functions/
/mnt/sdcard/fish/conf.d/
```

Fish 3.6.4 is included in the Buildroot image and ADB starts it by default.
The dashboard selects the partition by device path. The label is optional.

**Settings → Storage** shows SD usage and offers an ext4 format after
confirmation. Formatting erases files on the first SD partition, including
saved Wi-Fi profiles. Close any shell or files using the card before
formatting. The dashboard stops syslog, unmounts the log bind and the
partition, checks the disk identity again, and restores mounts and logging
afterwards. The USB service logs to `/run/usbdevice.log` so ADB can stay
connected during this operation.

## Rockchip multimedia stack

The image currently disables Rockchip's proprietary `RKADK`/`librockit.so`
stack. This removes its ALSA-linked multimedia runtime, which is unnecessary
on this board because it has no sound card. Basic Linux display support through
DRM/KMS or framebuffer interfaces is unaffected.

If the application later needs Rockchip-specific hardware video overlays,
scaling, rotation, camera-to-display pipelines, or related vendor multimedia
features, revisit this decision and re-enable RKADK/Rockit (and its required
dependencies) instead of relying only on standard Linux display interfaces.
