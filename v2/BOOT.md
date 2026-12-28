# Lyra Zero W boot performance

Measured 28 December 2026 on the RK3506B with SPI NAND, CO6300 AMOLED and the
dashboard from `6b37ba8`. The usual boot path runs U-Boot, Linux 6.1.99,
BusyBox init and the Slint dashboard directly from an A/B SquashFS slot.

**Removing the unused boot bitmap brought the first Linux message forward
by 37.4 ms.** The instrumented dashboard copied its first frame at **2.815 s**
on the new image. The next U-Boot experiment should overlap kernel reads
with the CO6300 panel's **230 ms** of programmed waits. On Linux, investigate
the **629 ms** between starting `/sbin/init` and opening the app slot.

## Production timeline

Times are seconds on the board's 24 MHz ARM counter. Each column gives the
median of three software reboots (kernel builds #165 and #166). The first
Linux timestamp includes the earlier loader stages and kernel decompression.
It cannot isolate U-Boot, DDR training or the time from applying power.

| Milestone | Before | Single logo |
| --- | ---: | ---: |
| First Linux message | 0.990 | 0.953 |
| Kernel RNG ready | 1.220 | 1.183 |
| Linux adopts the panel | 1.316 | 1.278 |
| Framebuffer registered | 1.404 | 1.366 |
| Root SquashFS mounted | 1.424 | 1.386 |
| Linux starts /sbin/init | 1.431 | 1.394 |
| Touchscreen IRQ enabled | 1.505 | 1.471 |
| First udevd message | 1.848 | 1.810 |
| Active app slot opened | 2.052 | 2.023 |
| UART DMA channels acquired | 2.383 | 2.349 |
| SD filesystem mounted | 2.995 | 2.919 |
| Wi-Fi module loading (cfg80211) | 3.053 | 2.999 |

### First dashboard frame

The same instrumented dashboard ran three times per image with 500 ms
SD and Wi-Fi delays. It logged immediately after Slint's first framebuffer
copy. The production dashboard omits this marker.

| Measurement | Before | Single logo |
| --- | ---: | ---: |
| First frame, median | 2.870 s | **2.815 s** |
| First frame, range | 2.862–2.895 s | 2.809–2.876 s |
| App slot open to first frame, median | 840 ms | 816 ms |

The frame median improved by 56 ms, but the ranges overlap and the active
slot differed (A before, B after). The first Linux message gives a clearer
measure of the packaging change. It ranged from 989.9 to 990.6 ms before
and 952.9 to 953.3 ms after. Median time from that line to init stayed
near 441 ms.

One additional boot with the old image logged Linux at 1.165 s and the
app slot at 2.203 s. The extra 175 ms was already present at the first
Linux message. Its reset source was unconfirmed, so it is outside the
reboot comparison. For typical in-car startup, repeat with power removed
between runs and record power-on and first visible frame together.

## Why a smaller boot image helped

Both `logo,uboot` and `logo,kernel` on the live DSI route name `logo.bmp`.
The SDK also packed a 706,376-byte `logo_kernel.bmp`. Rockchip's
`fit_image_init_resource()` reads and checks the entire resource section
before looking up the selected logo. The unused file therefore cost I/O
even though the display never selected it.

The [CO6300 packaging patch](buildroot/patches/lyra-co6300-single-logo.patch)
skips that second file for this board. It keeps the SDK asset for other
boards. The displayed bitmap and device tree were identical after unpacking.
The U-Boot binary, loader and partition table were unchanged. The production
comparison used slot B before and slot A after the full flash. Both contained
the dashboard with the same executable code.

| Payload | Before | Single logo |
| --- | ---: | ---: |
| FIT resource section | 1,498,624 B | 791,552 B |
| Complete boot image | 6,153,728 B | 5,446,656 B |

The 707,072-byte reduction includes packing overhead. The 4,585,944-byte
kernel payload remains an internally LZ4-compressed ARM `zImage`. The FIT
label `uncompressed` refers to its outer wrapper.

To reproduce the packaging change, run `./lyra-build kernel` followed by
`./lyra-build firmware` from `buildroot/`. The resource lives in the boot
image. An app-only update leaves it unchanged.

## What to try next

### 1. Overlap panel startup with NAND reads

The [CO6300 device tree](buildroot/kernel/arch/arm/boot/dts/rk3506-luckfox-lyra-co6300.dtsi)
and U-Boot's `drivers/video/drm/rockchip_panel.c` specify three synchronous
waits. Reset is held for 50 ms, the controller gets 120 ms after reset
release, and DCS Sleep Out (`0x11`) is followed by 60 ms before Display On.
The driver uses `mdelay()` in each case.

Currently `board_late_init()` shows the logo before `boot_fit` reads the
kernel. First measure panel reset, logo decode and rotation, FIT reads and
kernel handoff using counter timestamps passed to Linux through `/chosen`.
This keeps UART available for RPC. The current build disables console
output and bootstage logging, and the board had no U-Boot trace in pstore.

Start by reading part of the kernel during the 120 ms settling interval.
Keep the reset and DCS minimum times, reuse the bytes in the normal FIT
path, and retain image checks and USB loader recovery. Measure time to
both the logo and the dashboard. The 230 ms is a ceiling on the waits
available for overlap. Simply moving panel initialization to Linux would
move those waits and lose the early logo.

A smaller independent test is to rotate the 928 × 260 bitmap at build time.
U-Boot currently rotates the decoded image by 90° in a per-pixel loop.
Check orientation, stride and the Linux handoff before adopting it.

### 2. Reduce early userspace reads

The first udevd log arrives **420 ms** after Linux starts init. Time the
BusyBox mounts, console output, logging services and daemon startup within
that interval. The next **204 ms** until the slot opens include the rest
of daemon startup, [input discovery](buildroot/device/rootfs/etc/init.d/S10udev),
[CAN setup](buildroot/device/rootfs/etc/init.d/S14can0) and the launcher.
There is no global udev settle left to remove.

The root filesystem uses 128 KiB LZ4 blocks and 128 KiB read-ahead. In the
three single-logo profiling boots, root partition reads reached 7.06 MiB by
Rust `main()` and 10.22 MiB by the first frame, compared with 4.36 MiB from
the app slot by that frame. These counters include other running services.

Record `/sys/block/mtdblock2/stat` at each boundary.
Test 64 KiB root blocks and smaller root read-ahead separately. Set
read-ahead early enough to cover startup. The existing 8 KiB app tuning
runs in S15, after most of this interval. Also test moving the S50 SSH
startup work past the first frame while preserving access if the UI fails.
Keep input properties ready for libinput and both CAN interfaces up.

### 3. Profile the remaining dashboard and kernel work

- **Dashboard.** Median intervals were 225 ms from slot open to Rust
  `main()`, 271 ms from there through platform setup, 128 ms to create
  the window and read brightness, then 193 ms to the first frame.
  Split the platform interval around Inter font loading, font
  registration and libinput setup. The final interval also includes
  callback setup and event-loop startup.
- **Kernel.** A 68 ms gap separates the SquashFS version line from
  asymmetric key registration. The kernel's `System.map` places several
  filesystem initializers and `jent_mod_init` in between. The latter runs
  a synchronous jitter entropy startup check. Profile the initcalls with
  `initcall_debug` before assigning the delay to any one of them. Root
  mounting happens later and takes only 6.5 ms.
- **Display.** Panel handoff to framebuffer registration takes 73–88 ms.
  The last 28 ms follow the console switch log.
  Test deferred framebuffer console takeover while keeping `/dev/fb0`
  and a usable boot diagnostic path.

## Baselines to keep

- The touchscreen worker preserves reset timing and runs in parallel.
  Touch was ready before udev on every measured reboot. RNG readiness
  also preceded userspace.
- The [dashboard runtime](dashboard/src/runtime.rs) starts UART and OBD2
  immediately and waits 500 ms before starting SD and Wi-Fi. On the old
  image, median first frame improved from 2.986 to 2.870 s. The SD mount
  and Wi-Fi connection each finished about 0.4 s later.
- Copying the binary to tmpfs took 1.26 s by itself. The first frame
  regressed to 3.675 s. Keep direct execution from 64 KiB LZ4 SquashFS.
- U-Boot already has `BOOTDELAY=0`. Both device trees request 80 MHz
  quad reads. Linux reported 78.95 MHz on `sclk_fspi`. Measure U-Boot's
  actual clock and throughput before changing the bus rate.

## Repeating the measurements

Use the bracketed kernel timestamps in `/var/log/messages*` and `dmesg`.
The 16 KiB kernel ring can lose its first lines. Match each saved boot
against the live `pid_max` and `Run /sbin/init` timestamps because early
SD-backed log fragments can be out of order. Use the first active-slot
open, as later coldplug also probes inactive MTD partitions. Phase
times are medians of differences within each boot. They need not equal
the difference between two column medians.

After a kernel build, inspect the payloads from `buildroot/` with

```sh
sdk/u-boot/tools/dumpimage -l sdk/output/firmware/boot.img
sdk/kernel/scripts/resource_tool --unpack --print --image=sdk/kernel/resource.img
```

Check the panel status in `/sys/firmware/devicetree/base/display-subsystem/route/route-dsi/logo,uboot-status`.
The three big-endian cells should report success, enabled output and the
panel power mode. The board reported `0, 1, 0x9c` on all six production runs,
and Linux logged `Taking over U-Boot display`.
