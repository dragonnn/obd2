# Lyra Zero W boot performance

Measured 28 December 2026 on the RK3506B with SPI NAND, CO6300 AMOLED and the
dashboard from `6b37ba8`. The usual boot path runs U-Boot, Linux 6.1.99,
BusyBox init and the Slint dashboard directly from an A/B SquashFS slot.

**Reading the kernel during panel startup brought Linux forward by
218.3 ms.** The instrumented dashboard copied its first frame at **2.627 s**,
187 ms earlier than the single-logo baseline. U-Boot kept all 230 ms of
panel waits. Of the **611 ms** between starting `/sbin/init` and opening the
app slot, the largest measured phase was udev startup at about 199 ms.

## Production timeline

Times are seconds on the board's 24 MHz ARM counter. Each column gives the
median of three software reboots. The original image used kernel #165.
Both single-logo tests used #166 and the same production app in slot A.
The first Linux timestamp includes the earlier loader stages and kernel decompression.
It cannot isolate U-Boot, DDR training or the time from applying power.

| Milestone | Before | Single logo | Kernel prefetch |
| --- | ---: | ---: | ---: |
| First Linux message | 0.990 | 0.953 | 0.735 |
| Kernel RNG ready | 1.220 | 1.183 | 0.961 |
| Linux adopts the panel | 1.316 | 1.278 | 1.057 |
| Framebuffer registered | 1.404 | 1.366 | 1.132 |
| Root SquashFS mounted | 1.424 | 1.386 | 1.152 |
| Linux starts /sbin/init | 1.431 | 1.394 | 1.160 |
| Touchscreen IRQ enabled | 1.505 | 1.471 | 1.248 |
| First udevd message | 1.848 | 1.810 | 1.577 |
| Active app slot opened | 2.052 | 2.023 | 1.770 |
| UART DMA channels acquired | 2.383 | 2.349 | 2.112 |
| SD filesystem mounted | 2.995 | 2.919 | 2.690 |
| Wi-Fi module loading (cfg80211) | 3.053 | 2.999 | 2.766 |

### First dashboard frame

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
payloads were byte-identical across the two single-logo measurements.

Build with `./lyra-build uboot` and then `./lyra-build firmware`.
To read the eight big-endian cells over SSH from the host, run

```sh
ssh root@192.168.90.115 'cat /sys/firmware/devicetree/base/chosen/lyra,boot-profile' |
    python3 -c 'import struct, sys; print(struct.unpack(">8I", sys.stdin.buffer.read()))'
```

The cells give logo start and end, the three wait durations in table
order, FIT load start and successful reuse time, then bytes reused.
All times are in microseconds. The last two cells are zero on fallback.

## Where the 611 ms before the app slot goes

On production firmware the median interval from `Run /sbin/init` to the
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
| [S14can0](buildroot/device/rootfs/etc/init.d/S14can0) while input discovery runs | 112.6 ms | 5,024 KiB |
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

### 2. Reduce early userspace reads and process launches

**Test one `ip -batch -` invocation for both CAN interfaces.** On
the running Lyra, six read-only `ip link show` commands took 41.7 ms in
separate processes and 8.3 ms in one batch. Each of three trials averaged
12 groups with warm caches. The 33 ms difference estimates process
overhead. Measure actual boot with the bitrate, restart settings and both
links verified, and check that libinput still sees the touchscreen when
the dashboard starts earlier.

The root filesystem uses 128 KiB LZ4 blocks and 128 KiB read-ahead.
Test 64 KiB root blocks and smaller root read-ahead separately. Set
read-ahead early enough to cover startup. The existing 8 KiB app tuning
runs in S15, after most of this interval. In the three kernel prefetch
profiling boots, root reads reached 7.11 MiB by Rust `main()` and
10.31 MiB by the first frame, compared with 4.36 MiB from the app slot.

### 3. Profile the remaining dashboard and kernel work

- **Dashboard.** Median intervals were 232 ms from slot open to Rust
  `main()`, 270 ms from there through platform setup, 137 ms to create
  the window and read brightness, then 209 ms to the first frame.
  Split the platform interval around Inter font loading, font
  registration and libinput setup. The final interval also includes
  callback setup and event-loop startup.
- **Kernel.** A 68 ms gap separates the SquashFS version line from
  asymmetric key registration. The kernel's `System.map` places several
  filesystem initializers and `jent_mod_init` in between. The latter runs
  a synchronous jitter entropy startup check. Profile the initcalls with
  `initcall_debug` before assigning the delay to any one of them. Root
  mounting happens later and takes only 6.3 ms.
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
panel power mode. The board reported `0, 1, 0x9c` on all nine production runs,
and Linux logged `Taking over U-Boot display`.
