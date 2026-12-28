## Current boot timeline

    Time    Milestone
━━━━━━━━━  ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━
1.13 s    Linux starts
─────────  ────────────────────────────────────────────────
1.36 s    RNG ready
─────────  ────────────────────────────────────────────────
1.68 s    Display initialized
─────────  ────────────────────────────────────────────────
1.79 s    Root filesystem mounted, init starts
─────────  ────────────────────────────────────────────────
2.55 s    udev starts
─────────  ────────────────────────────────────────────────
3.27 s    Active A/B slot opened
─────────  ────────────────────────────────────────────────
~3.29 s    Dashboard process starts
─────────  ────────────────────────────────────────────────
3.79 s    UART RPC initialized
─────────  ────────────────────────────────────────────────
3.81 s    SD card mounted
─────────  ────────────────────────────────────────────────
~4.20 s    Dashboard UI initialization nearing completion
─────────  ────────────────────────────────────────────────
6.00 s    Wi-Fi authentication

These use the hardware timer. The exact first visible dashboard frame isn't currently logged.

## Optimization opportunities

Optimization                               Estimated saving    Difficulty
━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━  ━━━━━━━━━━━━━━━━━━  ━━━━━━━━━━━━
Simplify early userspace initialization          200–400 ms    Low
─────────────────────────────────────────  ──────────────────  ────────────
Optimize or parallelize udev                     300–500 ms    Medium
─────────────────────────────────────────  ──────────────────  ────────────
Optimize dashboard binary loading                150–350 ms    Medium
─────────────────────────────────────────  ──────────────────  ────────────
Parallelize touchscreen initialization            80–150 ms    Low
─────────────────────────────────────────  ──────────────────  ────────────
Optimize U-Boot                                  200–400 ms    Higher
─────────────────────────────────────────  ──────────────────  ────────────
Trim unused kernel functionality                  50–100 ms    Medium

Estimates are preliminary and may overlap.

### 1. Early userspace initialization

754 ms pass between starting /sbin/init and starting udev.

Currently we have:

• 20 sequential startup commands in /etc/inittab.
• Full Bash as /bin/sh.
• Full util-linux mount for every individual mount.
• swapon -a despite having no swap.
• A sysctl initialization script despite having no configuration files.
• Rockchip's async-commit script invoking modetest.

I'd replace this with a minimal BusyBox-based initialization sequence.

### 2. udev

Another 727 ms pass between udev starting and the dashboard slot opening, including CAN initialization.

Currently we execute:

udevadm trigger --type=subsystems --action=add
udevadm trigger --type=devices --action=add
udevadm settle --timeout=30

This processes every device and waits for completion. We could prioritize the devices needed by Slint and let everything else initialize asynchronously.

### 3. Dashboard startup

The dashboard executable is currently 19.5 MiB uncompressed.

There is approximately 500 ms between opening the app partition and initializing UART, followed by another roughly 400 ms of UI initialization.

I'd investigate:

• NAND page faults and executable layout.
• SquashFS compression block size.
• Deferring SSH startup until Wi-Fi is ready.
• Rendering the first dashboard frame before starting nonessential background work.

### 4. Kernel

The kernel itself takes approximately 660 ms.

There is a confirmed 228 ms synchronous touchscreen initialization delay and another unexplained 67 ms interval during filesystem and cryptographic subsystem initialization.

Both are worth investigating.

## What is already working well

• Root SquashFS mount takes only 6 ms.
• RNG is ready before userspace on all eight boots.
• SD mounting is asynchronous and takes around 50 ms.
• No reported NAND ECC failures or bad blocks.
• U-Boot already has BOOTDELAY=0.

## My recommendation

Start with early userspace initialization and udev. Together, they occupy almost 1.5 seconds of the boot sequence.

I'd target 3.0–3.3 seconds to the visible dashboard as our next milestone, then investigate getting below 3 seconds.

I would also add precise first-frame timing to the dashboard so we can measure every improvement accurately.

No changes made to the board.