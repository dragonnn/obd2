# Slint Rust Template

A template for a Rust application that's using [Slint](https://slint.rs/) for the user interface.

## About

This template helps you get started developing a Rust application with Slint as toolkit
for the user interface. It demonstrates the integration between the `.slint` UI markup and
Rust code, how to react to callbacks, get and set properties, and use basic widgets.

## Usage

1. Install Rust by following its [getting-started guide](https://www.rust-lang.org/learn/get-started).
   Once this is done, you should have the `rustc` compiler and the `cargo` build system installed in your `PATH`.
2. Download and extract the [ZIP archive of this repository](https://github.com/slint-ui/slint-rust-template/archive/refs/heads/main.zip).
3. Rename the extracted directory and change into it:
    ```
    mv slint-rust-template-main my-project
    cd my-project    
    ```
4. Build with `cargo`:
    ```
    cargo build
    ```
5. Run the application binary:
    ```
    cargo run
    ```

We recommend using an IDE for development, along with our [LSP-based IDE integration for `.slint` files](https://github.com/slint-ui/slint/blob/master/tools/lsp/README.md). You can also load this project directly in [Visual Studio Code](https://code.visualstudio.com) and install our [Slint extension](https://marketplace.visualstudio.com/items?itemName=Slint.slint).

## Next Steps

We hope that this template helps you get started, and that you enjoy exploring making user interfaces with Slint. To learn more
about the Slint APIs and the `.slint` markup language, check out our [online documentation](https://slint.dev/docs).

Don't forget to edit this readme to replace it by yours, and edit the `name =` field in `Cargo.toml` to match the name of your
project.

## Lyra CST3530 touch

The `board-kms` build uses Slint's existing libinput backend for input.
`src/touch.rs` identifies `Hynitron CST3530 Touchscreen` and applies the inverse
of the dashboard's 90-degree rendering rotation. Normalized portrait `(u, v)`
becomes landscape `(v, 1-u)`. Calibration is local to the application. The
kernel and `touch-test` retain native portrait coordinates. If the display
rotation changes, update this calibration along with `SLINT_KMS_ROTATION`.

A visual-only overlay shows pink rings with white centers for active contacts,
using the same calibrated libinput coordinates delivered to Slint. Complete
frames are coalesced into the latest positions and drawn at most every 40 ms
(25 Hz). Unchanged positions do not redraw. Touch-up, cancellation and device
removal clear the dots on the next scheduled update, even when input goes idle.
Slint continues receiving input events at their original rate. It does not intercept input destined for controls. Set the window's
`show-touch-indicators` property to `false` to hide the diagnostic overlay.
The hook records up to ten contacts; widget gesture handling remains Slint's.

From `../buildroot`, run `./lyra-build obd2` over USB ADB or
`./lyra-build obd2-ssh` over Wi-Fi. Both rebuild the dashboard, verify and
commit it to the inactive SPI NAND app slot, and restart it from
`/run/obd2/obd2`. The SD card no longer overrides the executable.
See [A/B setup and recovery](../buildroot/README.md#dashboard-updates-on-spi-nand)
for the one-time firmware migration.

The coordinate and contact-state checks can also run on the host:

```sh
rustc --edition 2024 --test src/touch_state.rs -o /tmp/touch-state-test
/tmp/touch-state-test
```

## Lyra SD card

On the board, the dashboard mounts the ext4 partition /dev/mmcblk0p1 at
/mnt/sdcard in a background Tokio task. The SD icon immediately left of Wi-Fi
is amber while probing, white when mounted, dim when absent and red on
mount failure. The probe waits up to five seconds for the device. Restart
the dashboard after inserting a card later. The mounts survive app restarts.
The desktop build leaves storage alone.

## Shutdown

Acquire `app_context.shutdown_guard()` before spawning work that must finish
before exit. If it returns `None`, shutdown has already drained the guards.
Move the guard into the task and keep it in scope through the last await.
A guard keeps the runtime alive. A task that must outlive cancellation of
its caller needs to run independently, as the Wi-Fi save does.

## Screen brightness

The Screen slider changes the backlight immediately. After 200 ms without a
change, the dashboard saves the panel value (0–255) to `/mnt/sdcard/brightness`.
On board boot, the backlight fades to the saved level over 480 ms
once the SD card mounts. App restarts restore it immediately. Moving the
slider during mounting or the fade takes priority. If the file is
missing or invalid, the dashboard keeps the current panel brightness.
Without a mounted card, changes last until the board loses power or reboots.

## Lyra Wi-Fi

The `board-kms` build manages `wlan0` over the wpa_supplicant control socket
at `/run/wpa_supplicant/wlan0`. It starts the supplicant if needed and uses
BusyBox `udhcpc` for DHCP on every connection. The desktop build leaves the
host's networking alone.

Open **Settings → Network** to scan. The list refreshes every 15 seconds
while open. Tap the refresh icon for another scan. Saved networks remain
available to manage when out of range. The connected network's detail
panel shows the current DHCP address. Use that address for SSH deployments
or reserve a stable lease on the router.

The dashboard reads `/mnt/sdcard/wifi.json` after the mount succeeds. If the
card is missing or fails to mount, manual connections use a temporary
`/run/obd2-wifi.json` that is lost on reboot. A missing file starts
with an empty list. Connecting successfully to a new network creates the
file. To preconfigure the board, use this format with your own values.

```json
{
  "networks": [
    { "ssid": "Home", "password": "replace-this", "auto_connect": true },
    { "ssid": "Guest", "password": null, "auto_connect": false }
  ]
}
```

Use one entry per SSID. A null password specifies an open network.
Secured networks use WPA-PSK. Auto-connect defaults to true. Switching it
off keeps the active connection until the link drops. Changes are written
directly with owner-only permissions (0600). Passwords are
stored as plain text on the card. Invalid files are left untouched and
retried after five seconds.

The HSMC machine listens for supplicant events and polls status every
three seconds when disconnected, every second during a manual connection
attempt, and every five seconds when connected. Other dashboard components
can subscribe with `app_context.wifi_updates.subscribe()` to receive the
latest link state, SSID, RSSI, IP address, scan results and errors.
