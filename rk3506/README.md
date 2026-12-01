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

For dashboard development, run `./lyra-build obd2` to rebuild the application
and deploy it over ADB. Repeated runs reuse Cargo's compiled dependencies in
`sdk/buildroot/output/rockchip_rk3506_luckfox/build/obd2-dashboard/target/`.
Source syncing detects changed contents and removed files while preserving
unchanged file timestamps. The first build compiles any missing dependencies;
`./lyra-build clean` and full image/rootfs builds invalidate this package cache.

`./lyra-build obd2-ssh` performs the same build and deploys it over SSH/SCP, so
no USB cable is required. It targets `root@192.168.89.107` using
`~/.ssh/id_ed25519_lyra`, whose public half is installed into the rootfs by
`device/rootfs/root/.ssh/authorized_keys`. Override the target with
`LYRA_SSH_HOST`, `LYRA_SSH_USER` or `LYRA_SSH_KEY`.

Both deploy actions address the board explicitly, so a second ADB transport (for
example a phone found by mDNS discovery) no longer breaks `./lyra-build obd2`.
Set `LYRA_ADB_SERIAL` if the board is not the only USB ADB device.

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

## SD card and fish

The board's removable SD partition is formatted as ext4 with the label
`LYRA_SD`. The firmware mounts it at `/mnt/sdcard` during boot and configures
fish to keep its mutable files under `/mnt/sdcard/fish`:

```text
/mnt/sdcard/fish/config.fish
/mnt/sdcard/fish/fish_history
/mnt/sdcard/fish/completions/
/mnt/sdcard/fish/functions/
/mnt/sdcard/fish/conf.d/
```

Fish 3.6.4 is included in the Buildroot image and ADB starts it by default.
The card must retain the `LYRA_SD` filesystem label for the boot mount hook.

## Rockchip multimedia stack

The image currently disables Rockchip's proprietary `RKADK`/`librockit.so`
stack. This removes its ALSA-linked multimedia runtime, which is unnecessary
on this board because it has no sound card. Basic Linux display support through
DRM/KMS or framebuffer interfaces is unaffected.

If the application later needs Rockchip-specific hardware video overlays,
scaling, rotation, camera-to-display pipelines, or related vendor multimedia
features, revisit this decision and re-enable RKADK/Rockit (and its required
dependencies) instead of relying only on standard Linux display interfaces.
