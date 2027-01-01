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

## Flash the nRF52840 manager from the Lyra

The rootfs includes [probe-rs 0.32.0](https://github.com/probe-rs/probe-rs/releases/tag/v0.32.0).
Its Linux driver uses [SPI1 for SWD](pins.md#spi1-and-nrf52840-programming).
Disconnect any external probe from J3 before using the Lyra as a probe.

### GPIO-controlled carrier

With power off, connect Lyra pin 26 to SW1 pad 2. Keep R11 installed.
**Leave SW1 unpopulated and remove any solder bridge across its pads.**
The switch or a bridge could short the GPIO output to 3.3 V or ground.

To build, flash and follow the manager's live logs over Wi-Fi, run

```sh
./lyra-build nrf-ssh
```

This uses the same `LYRA_SSH_HOST`, `LYRA_SSH_USER` and `LYRA_SSH_KEY`
settings as `obd2-ssh`. The host needs Rust with the toolchain pinned in
`../manager/rust-toolchain.toml`. The Lyra needs a mounted SD card and
`nrf-probe`. The command builds the release ELF, uploads it to a temporary
file on `/sdcard` and checks its SHA-256. It then uses `nrf-probe run --verify`
to program, verify and start the nRF52840, streaming decoded defmt logs
over RTT. If the RTT buffer fills, the manager skips messages so it can
continue running.

Once logs appear, press **Ctrl+C** to detach. SWD stays enabled throughout
the session. On a clean exit, the wrapper disables SWD and the script saves
the ELF as `/sdcard/manager.elf`. The Lyra dashboard slots are unchanged.

In a terminal, `nrf-ssh` shows live erase, programming and verification
progress. It requests **8000 kHz**, the [nRF52840 SWDCLK maximum](https://devzone.nordicsemi.com/cfs-file/__key/communityserver-discussions-components-files/4/nRF52840_5F00_PS_5F00_v1.8.pdf#page=56).
With the Lyra's 187.5 MHz SPI1 clock, the Rockchip driver rounds the
divisor up to 24 for an effective 7.8125 MHz. For a slower connection,
set `LYRA_NRF_SPEED_KHZ` to an integer from 125 through 8000.

```sh
LYRA_NRF_SPEED_KHZ=4000 ./lyra-build nrf-ssh
```

### Manual GPIO-controlled flashing

Run `nrf-probe info` on the Lyra as root. Look for `Detected chip: nRF52840_xxAA`.
For a slower diagnostic run, use `nrf-probe info --verbose --speed 500`.
`nrf-probe list` lists probes without changing the GPIO.

Copy the manager ELF from `../manager/target/thumbv7em-none-eabi/release/manager`
to `/tmp/manager` on the Lyra. To program, verify and restart the manager, run

```sh
nrf-probe download --verify --reset /tmp/manager
```

`nrf-probe` holds GPIO0_B1 high while probe-rs uses SPI1 at 1000 kHz by
default. It forwards interrupts and drives the line low when probe-rs exits,
including on failure. Use Ctrl+C to stop it. Killing the wrapper with
`SIGKILL` can leave the line high.

### Carrier with a physical switch

On an unmodified board, set SW1 to connect pins 1 and 2 and use probe-rs
directly. Leave the switch in that position through verification.

```sh
probe-rs list
probe-rs info --probe 0:0:/dev/spidev1.1 --protocol swd --speed 1000
probe-rs download --probe 0:0:/dev/spidev1.1 --protocol swd --speed 1000 \
    --chip nRF52840_xxAA --verify --reset /tmp/manager
```

`list` shows the local SPI port via the `/dev/spidev_swd_nrf` udev link
even when SW1 is off. Check that `info` can reach the nRF before running
`download`. Switch back to pins 2 and 3 when finished.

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

## CPU frequency scaling

The [Zero W device tree](kernel/arch/arm/boot/dts/rk3506b-luckfox-lyra-zero-w-co6300.dts)
uses one shared CPUFreq policy for all three Cortex-A7 cores. The default
`ondemand` governor selects 589.824, 750, 1008 or 1200 MHz. The two lower
rates match the board's V0PLL and GPLL divided by two. The Rockchip thermal
monitor is configured to cap the CPU at 1008 MHz above 85 °C and 589.824 MHz
above 100 °C.

The SDK declares a fixed CPU supply with conflicting voltage limits and
lists the supply as its own input. Linux rejects it and CPUFreq fails to
start. The board override uses the nominal 0.90 V CPU_DVDD value from
[RK3506B Table 3-2](https://files.luckfox.com/wiki/Luckfox/RK3506/PDF/Rockchip%20RK3506B%20Datasheet%20V1.0-20240816.pdf#page=45)
for every operating point. This is a software description of a fixed
supply. It neither measures nor changes the rail voltage. The override
omits the SDK's 1608 MHz voltage calibration and caps the clock at the
original boot rate.

To check the governor and clock rates over SSH, run the following commands.
CPUFreq reports frequencies in kHz.

```sh
cd /sys/devices/system/cpu/cpufreq/policy0
cat scaling_governor scaling_available_frequencies cpuinfo_cur_freq
```

SSH activity can wake the CPU. To sample the idle clock, wait on the
board before reading it. The debug clock reports Hz.

```sh
sleep 2
cat /sys/kernel/debug/clk/armclk/clk_rate
```

With the dashboard and Wi-Fi running, brightness set to 83 and the Lyra USB
cable disconnected, the Korad measured 909 mW at a fixed 1200 MHz and
904 mW with `ondemand` at the 14 V input. Four paired idle tests showed
savings of 2.6–7.9 mW, averaging 4.3 mW (about 0.5%). These figures cover
the whole setup and vary with background activity.

## Per-core idle

The Zero W uses the PSCI idle driver with two states per CPU. WFI waits
for an interrupt. `cpu-sleep` requests CPU-level power down through the
RK3506 firmware. Linux uses a broadcast timer while the local timer stops.
The 120 µs entry and 250 µs exit estimates come from the SDK's RK3562
example. Actual RK3506 entry and exit latencies have not been characterized.

Before the USB host change below, CPU0 handled about 8000 USB interrupts
per second. With the menu governor and a 2 ms minimum residency,
the core repeatedly woke up just after entering deep idle. At a 14 V input
this raised average idle draw from 908 to 947 mW. The TEO governor uses
recent early wakeups to keep CPU0 in WFI during that traffic. An 8 ms
minimum residency keeps the midpoint between the two states above one
300 Hz scheduler tick, so TEO can still select WFI after the tick stops.
With TEO, an 8 ms threshold and brightness 104, four paired tests averaged
908 mW with WFI alone and 907 mW with per-core sleep enabled. The difference
was within the variation between runs.

To check the driver, governor and cumulative sleep statistics over SSH,
run the following commands twice, several seconds apart. The counters
report entries, microseconds and rejected requests respectively.

```sh
cd /sys/devices/system/cpu
cat cpuidle/current_driver cpuidle/current_governor
for state in cpu?/cpuidle/state1; do
    echo "$state"
    grep . "$state/usage" "$state/time" "$state/rejected"
done
```

### USB host interrupts

The Zero W's onboard hub (`1-1`, USB ID `1a86:8091`) keeps an interrupt
request queued for port changes. Its polling interval is 256 ms. The stock
SDK DWC2 driver enables start-of-frame interrupts for every high-speed USB
microframe while a periodic request is queued. CPU0 therefore checks for
work every 125 µs. See `dwc2_hcd_qh_add()` and `dwc2_hcd_qh_unlink()` in
`drivers/usb/dwc2/hcd_queue.c` and `dwc2_sof_intr()` in `hcd_intr.c`.

In six paired 10 s tests before patching, with brightness 104 and Wi-Fi
connected, temporarily pausing the hub's port-change request reduced host
interrupts from about 8000 to 4 per second. CPU0's reported time in
`cpu-sleep` rose from 0.13% to 46.5%. The Korad measured 907.2 mW normally
and 907.5 mW during the pause at 14 V. The difference was smaller than
the variation between pairs.

The [DWC2 patch](patches/lyra-dwc2-hub-sof.patch) keeps the request queued.
When the directly attached hub is the only periodic endpoint, a timer
restores start-of-frame interrupts 2 ms before its next scheduled poll.
Adding another periodic endpoint restores normal scheduling immediately.
The AIC8800DC Wi-Fi interface uses bulk transfers, which DWC2 can schedule
directly while start-of-frame interrupts are masked.

To check the rate, run `grep ff780000.usb /proc/interrupts` twice a second
apart. The ADB gadget uses a separate controller at `ff740000.usb`. With
the patch, a 60 s idle run averaged 75 host interrupts per second, 14.9%
CPU0 sleep time and 912 mW at the supply. The main benefit is fewer CPU
wakeups. The power readings showed no clear saving.

### Disconnected USB gadget

The ADB gadget keeps the OTG controller clocks and PHY active even when
the USB cable is disconnected. Detaching the gadget through configfs
suspended the OTG PHY and stopped its two bus clocks. Wi-Fi continued
to use the other port. At 14 V, ten paired comparisons gave a median
saving of 5 mW. The results varied from a 13 mW increase to a 57 mW
decrease, including a power spike shortly after boot. The image keeps
ADB available because detaching the gadget also prevents connecting
over USB until it is bound again.

### SPI1 autosuspend

The [Rockchip SPI fix](patches/lyra-spi-autosuspend.patch) uses the driver's
500 ms default when the device tree omits `rockchip,autosuspend-delay-ms`.
The original driver could pass an uninitialized negative delay to runtime
power management and leave both SPI1 clocks enabled indefinitely. This
controller serves `/dev/spidev1.1`. SPI NAND uses a separate controller.

On an idle board, check for `500`, `auto`, `suspended` and two zero clock
enable counts with the following commands.

```sh
cd /sys/bus/platform/devices/ff130000.spi/power
cat autosuspend_delay_ms control runtime_status
cd /sys/kernel/debug/clk
cat clk_spi1/clk_enable_count pclk_spi1/clk_enable_count
```

Four paired comparisons at 14 V with Wi-Fi and the dashboard running at
brightness 104 averaged 927.2 mW with SPI1 forced on and 925.8 mW with
autosuspend. That difference is one 0.1 mA step on the supply meter.

### DDR idle settings

The RK3506B v1.04 loader requests DDR3 at 750 MHz with automatic
self-refresh and power-down delays of `sr_idle=93` and `pd_idle=13`.
These are loader parameters. The SDK's Rockchip DMC driver has no RK3506
match, so Linux exposes no corresponding devfreq control on this board.
To inspect the generated loader without modifying it, run from the
project directory after syncing the SDK.

```sh
params=$(mktemp)
sdk/rkbin/tools/ddrbin_tool rk3506 -g "$params" \
    sdk/rkbin/bin/rk35/rk3506b_ddr_750MHz_v1.04-no-uart.bin
grep -E '^(ddr3_freq|sr_idle|pd_idle)=' "$params"
rm -f "$params"
```

### Clock tests with live CAN traffic

The Korad measured the whole setup at 14 V with USB disconnected, Wi-Fi
connected, the dashboard running at brightness 104 and both CAN buses
at 500 kbit/s. Each round included a reference window with three cores,
`ondemand` sampling every 10 ms and a 1200 MHz limit. Reference power
averaged about 936 mW.

Taking cores offline increased power in every round. Two online cores
added 17 mW on average across six rounds and one core added 21 mW
across four. In a separate timer test, the 95th percentile wake delay
rose from about 0.28 ms to 3.8 ms with one core. Changing the sampling
period to 40 ms added about 1.5 mW over four rounds. A 750 MHz cap saved
about 1 mW over ten rounds. Both tuning results varied in direction.

Reducing the display bus clock (`aclk_vop`) from 294.912 MHz to 147.456
or 98.304 MHz changed average draw by +0.8 and −1.7 mW respectively.
Results varied in both directions across six rounds. The panel pixel
clock stayed at 15.957 MHz and DRM reported 51.008 Hz at all three rates.

Keep both CAN clocks at 300 MHz. During a live switch to 100 MHz,
CAN1 received only 38 frames in four seconds instead of about 360,
even though the reported bitrate and sample point were unchanged and
error counters stayed at zero. Restoring the clocks stalled in
`napi_disable()` and required an emergency reboot. The test did not
isolate the clock rate from the driver's close and reopen sequence
or produce a usable power measurement.

## Wi-Fi power saving

The dashboard loads `aic8800_fdrv` with basic power saving on (`ps_on=1`).
The AIC8800DC firmware on the tested board advertises PS but lacks dynamic
power saving and U-APSD. The SDK's `set_power_mgmt` callback returns success
without sending a command to the firmware. Read the load-time settings in
`/sys/module/aic8800_fdrv/parameters/`. The default `listen_itv=0` follows
the access point's DTIM period and `listen_bcmc=1` retains broadcast and
multicast reception.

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
