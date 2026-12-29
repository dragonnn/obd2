# Lyra Zero W boot performance

Measured 28–29 December 2026 on the RK3506B with SPI NAND and CO6300 AMOLED.
The baseline used the dashboard from `6b37ba8`. The final console-enabled test
used `3ee0b1d`. The boot path runs U-Boot, Linux 6.1.99,
BusyBox init and the Slint dashboard directly from an A/B SquashFS slot.

**The Kia logo now stays up until the dashboard takes over at about
2.3 s** on a warm reboot. This estimate uses the driver's delayed logo
release. The app slot opens at **1.475 s**, 129 ms earlier than on the
previous production image.

**The instrumented dashboard copied its first frame at 2.488 s**, down
from 2.627 s with U-Boot kernel prefetch alone. Moving CAN setup into the
dashboard, reducing root filesystem reads and trimming udev dependencies
cut the production interval from init to app slot open from **611 ms to
432 ms**. The kernel and bootloader were unchanged in this comparison.

## Production timeline

Times are seconds on the board's 24 MHz ARM counter. Each column gives the
median of three software reboots. The original image used kernel #165.
The next three columns used #166. The last column used #167 with the
framebuffer console disabled. The new image ran from slot A.
The first Linux timestamp includes the earlier loader stages and kernel decompression.
It cannot isolate U-Boot, DDR training or the time from applying power.

| Milestone | Before | Single logo | Kernel prefetch | CAN + rootfs + udev | Kia logo |
| --- | ---: | ---: | ---: | ---: | ---: |
| First Linux message | 0.990 | 0.953 | 0.735 | 0.734 | 0.740 |
| Kernel RNG ready | 1.220 | 1.183 | 0.961 | 0.965 | 0.966 |
| Linux adopts the panel | 1.316 | 1.278 | 1.057 | 1.059 | 1.060 |
| Framebuffer registered | 1.404 | 1.366 | 1.132 | 1.136 | 1.064 |
| Root SquashFS mounted | 1.424 | 1.386 | 1.152 | 1.156 | 1.071 |
| Linux starts /sbin/init | 1.431 | 1.394 | 1.160 | 1.163 | 1.074 |
| Touchscreen IRQ enabled | 1.505 | 1.471 | 1.248 | 1.250 | 1.249 |
| First udevd message | 1.848 | 1.810 | 1.577 | 1.500 | 1.401 |
| Active app slot opened | 2.052 | 2.023 | 1.770 | 1.604 | 1.475 |
| UART DMA channels acquired | 2.383 | 2.349 | 2.112 | 1.913 | 1.811 |
| SD filesystem mounted | 2.995 | 2.919 | 2.690 | 2.571 | 2.643 |
| Wi-Fi module loading (cfg80211) | 3.053 | 2.999 | 2.766 | 2.604 | 2.482 |

### Kia logo handoff

The [kernel configuration](buildroot/kernel/arch/arm/configs/rk3506-squashfs.config)
keeps fb0 and disables the framebuffer console. The median time from
panel adoption to fb0 registration fell from about 77 ms to **4 ms**.
The [dashboard](dashboard/src/board/mod.rs) selects fb0 after the first
Slint render. On all three reboots the panel retained its U-Boot state,
the display controller switched to the dashboard's 262×928 framebuffer
and no getty ran. ADB and SSH remained available.

Rockchip schedules logo memory release one second after dropping the
logo framebuffer (`rockchip_drm_fb_destroy` in `rockchip_drm_fb.c`).
The release appeared at 3.329, 3.354 and 3.329 s. Timer rounding, display
refresh and workqueue scheduling add latency, so subtracting one second
gives only an approximate handoff time. The previous instrumented
first-copy numbers below use a different measurement point.

## Early userspace changes

Three software reboots per row. Changes are cumulative. Times are medians,
and reads come from `/sys/block/mtdblock2/stat` when Rust entered `main()`.
The four new rows used the same instrumented executable in slot A. The
previous prefetch baseline used the older instrumented app in slot B.
The production app omits the measurement code.

| Change | Init to slot | Slot opens | First frame | Root reads at main |
| --- | ---: | ---: | ---: | ---: |
| U-Boot prefetch baseline | 621 ms | 1.778 s | 2.627 s | 7.11 MiB |
| CAN in the dashboard | 506 ms | 1.676 s | 2.588 s | 6.81 MiB |
| 64 KiB root SquashFS blocks | 494 ms | 1.653 s | 2.569 s | 6.67 MiB |
| 8 KiB root read-ahead | 463 ms | 1.626 s | 2.503 s | 5.11 MiB |
| Omit optional libkmod signer details | 437 ms | 1.598 s | **2.488 s** | 4.84 MiB |

**CAN.** The dashboard [configures both links](dashboard/src/can/link.rs)
in its existing OBD2 task over netlink, replacing the S14 script and six
`ip` processes. The app opens its slot sooner. CAN becomes available later,
once the app runs. The final benchmark logged completion of link setup at
1.956 s. The old service brought the links up before the slot opened.
The dashboard reuses configured links on restart. The production CAN socket
also sets close-on-exec so a child process cannot retain an obsolete listener.

**Root filesystem.** The [Buildroot configuration](buildroot/buildroot/configs/rockchip_rk3506_luckfox_defconfig)
uses 64 KiB LZ4 blocks. The comparison image grew from 34.25 to 35.62 MiB.
[S00loopback](buildroot/device/rootfs/etc/init.d/S00loopback) sets root
read-ahead to 8 KiB after the virtual mounts, before udev and Slint.
The block-size change alone had a small effect. Reducing speculative reads
saved another 66 ms at the first frame in this sample.

**udev.** Both udevd and udevadm linked OpenSSL through libkmod.
The [Buildroot patch](buildroot/patches/lyra-kmod-startup.patch) skips
optional PKCS#7 signer metadata parsing on this dashboard image when
kmod tools are disabled. Kernel signature enforcement, module autoloading,
udev rules and the hardware database are unchanged. The time from init
to udev's first message fell from 384 to 339 ms. First-frame medians
differed by 15 ms and the ranges overlapped. With all changes, the first
frame landed at 2.468, 2.499 and 2.488 s.

### Earlier dashboard frame measurements

The same instrumented dashboard ran three times per image with 500 ms
SD and Wi-Fi delays. It logged immediately after Slint's first framebuffer
copy. The production dashboard omits this marker.

| Measurement | Before | Single logo | Kernel prefetch |
| --- | ---: | ---: | ---: |
| First frame, median | 2.870 s | 2.815 s | **2.627 s** |
| First frame, range | 2.862–2.895 s | 2.809–2.876 s | 2.601–2.651 s |
| App slot open to first frame, median | 840 ms | 816 ms | 849 ms |

The single-logo and prefetch runs used the same instrumented executable
in slot B. The first Linux message moved from 952.9–953.3 ms to
733.1–734.9 ms. That is the clearest measurement of U-Boot's contribution.
The dashboard took 33 ms longer from slot open to frame in this small
sample, so the end-to-end gain was smaller.

Removing the second bitmap had already saved 37.4 ms at the first Linux
message. The original profiling runs used slot A and the first-frame
ranges overlap for that earlier change.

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

## U-Boot reads the kernel during panel startup

The [CO6300 device tree](buildroot/kernel/arch/arm/boot/dts/rk3506-luckfox-lyra-co6300.dtsi)
keeps the original timings. The [U-Boot patch](buildroot/patches/lyra-co6300-fit-prefetch.patch)
uses each wait to read 64 KiB chunks from SPI NAND directly into the FIT
buffer. U-Boot stops starting reads in the last 4 ms of each wait and
delays for any remaining time. A slow transfer can extend a wait.

| Panel phase | Minimum | Measured on all three production reboots |
| --- | ---: | ---: |
| Reset asserted | 50 ms | 50.001 ms |
| Reset released to initialization | 120 ms | 120.002 ms |
| Sleep Out to Display On | 60 ms | 60.002 ms |

U-Boot read all **4,654,080 bytes** needed by `boot_fit` during these waits
on every run. The separate logo resource had already been read. The loader
rechecks the device, partition start, length and fresh FIT header before
using the buffer. It reads any remainder normally. A failed transfer,
allocation failure or mismatch falls back to the original load path.
The existing FIT checks still run. Loader and recovery modes skip prefetch.

| U-Boot measurement | Median |
| --- | ---: |
| Enter `rockchip_show_logo()` | 266.1 ms |
| Return from `rockchip_show_logo()` | 529.1 ms |
| Time inside logo function, including waits | 263.0 ms |
| Load bootable FIT data after the logo | 0.438 ms |
| End of data load to first Linux message | 200.3 ms |

The last interval includes subsequent FIT processing, handoff, kernel
decompression and early Linux startup. The logo timestamp measures
software completion. Measuring when pixels light up requires an external
observation. The original loader, boot image, root filesystem and app
payloads were byte-identical between the single-logo and kernel prefetch columns.

Build with `./lyra-build uboot` and then `./lyra-build firmware`.
To read the eight big-endian cells over SSH from the host, run

```sh
ssh root@192.168.90.115 'cat /sys/firmware/devicetree/base/chosen/lyra,boot-profile' |
    python3 -c 'import struct, sys; print(struct.unpack(">8I", sys.stdin.buffer.read()))'
```

The cells give logo start and end, the three wait durations in table
order, FIT load start and successful reuse time, then bytes reused.
All times are in microseconds. The last two cells are zero on fallback.

## Baseline trace of the original 611 ms

Before the userspace changes the median interval from `Run /sbin/init` to the
first active-slot MTD message was **610.7 ms** across three reboots.
It measured **616.1 ms** on the first boot after restoring production.

A temporary BusyBox build sampled the monotonic clock at applet entry,
before each init action and before external shell commands. Kernel log
markers aligned the clocks. The startup scripts, kernel and dashboard
were unchanged. The three instrumented reboots took 629.2, 629.7 and
637.6 ms. The **19 ms** median difference includes the cost of tracing
and run-to-run variation. The table gives measured phase medians without
rescaling them to the production time.

| Phase | Median | Root reads through end of phase |
| --- | ---: | ---: |
| Kernel starts init to first BusyBox sysinit action | 149.7 ms | sysfs unavailable |
| [inittab](buildroot/device/rootfs/etc/inittab) mounts, directories, links and hostname | 70.5 ms | 1,944 KiB |
| Start rcS and bring up loopback | 31.0 ms | 2,076 KiB |
| Start syslogd and klogd | 40.5 ms | 2,148 KiB |
| [S10udev](buildroot/device/rootfs/etc/init.d/S10udev) until CAN script starts | 198.9 ms | 3,972 KiB |
| Former S14can0 script while input discovery runs | 112.6 ms | 5,024 KiB |
| [S15 launcher](buildroot/device/rootfs/etc/init.d/S15obd2-dashboard) to active slot open | 27.5 ms | 5,032 KiB at slot helper launch |

The read counts come from the sectors read field in
`/sys/block/mtdblock2/stat`. They cover all root filesystem activity
since boot, including concurrent work. The final sample precedes the
slot open by about 12 ms. The first usable sample, immediately after
the virtual mounts, already showed 1,892 KiB.

**BusyBox.** About 124 ms elapsed before the first marker inside BusyBox,
including binary and library loading. The first trace marker reached the
kernel log about 15 ms after sampling the clock, so the following
interval includes substantial instrumentation overhead. The four
separate `ln` commands to create the standard file descriptor links took
21.5 ms combined.

**udev.** The shell launched the daemon about 301 ms after Linux started
init. Another 130 ms elapsed before its first log line. That line follows
socket setup and precedes built-in initialization and rule loading in
eudev 3.2.14. CAN startup began about 60 ms later. Root reads increased
by 1,824 KiB during S10. There was no global settle wait.

**CAN and input.** S14 launched six `ip` processes. The first invocation
to the second took 63 ms while `udevadm` was also running. The remaining
five through launcher entry took 40 ms. Both jobs share the NAND bus.
The trace cannot assign the entire interval to CAN.

## What to try next

### 1. Profile the remaining U-Boot work

Split the 200 ms after the FIT read into image checks, relocation,
device tree fixups, kernel entry and decompression. The logo function
has about 33 ms of work outside the panel waits.

A smaller independent test is to rotate the 928 × 260 bitmap at build time.
U-Boot currently rotates the decoded image by 90° in a per-pixel loop.
Check orientation, stride and the Linux handoff before adopting it.

### 2. Profile the remaining root filesystem reads

Root reads reached 4.84 MiB by Rust `main()` and 9.46 MiB by the first
frame, compared with 4.53 MiB from the app slot. Check how much of
the later root traffic comes from SSH and USB startup. Keep recovery
available if the dashboard fails to start.

### 3. Profile the remaining dashboard and kernel work

- **Dashboard.** Median intervals were 185 ms from slot open to Rust
  `main()`, 298 ms from there through platform setup, 146 ms to create
  the window and read brightness, then 262 ms to the first frame.
  Split the platform interval around Inter font loading, font
  registration and libinput setup. The final interval also includes
  callback setup and event-loop startup.
- **Kernel.** A 68 ms gap separates the SquashFS version line from
  asymmetric key registration. The kernel's `System.map` places several
  filesystem initializers and `jent_mod_init` in between. The latter runs
  a synchronous jitter entropy startup check. Profile the initcalls with
  `initcall_debug` before assigning the delay to any one of them. Root
  mounting happens later and takes only 6.4 ms.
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
panel power mode. The board reported `0, 1, 0x9c` on all twelve production runs,
and Linux logged `Taking over U-Boot display`.
