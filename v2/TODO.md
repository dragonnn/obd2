# TODO

## Shorten the manager's radio listening window after early ACKs

- [ ] Recalculate the listening deadline when ACKs arrive. Preserve the deadlines
  for outstanding messages and the normal traffic and sync windows. Currently,
  [radio delivery](manager/src/tasks/radio/delivery.rs#L71) keeps the radio awake
  for 35 seconds plus 10 seconds of traffic listening even after an immediate remote ACK.
- [ ] Test the shortened listening window with early ACKs and overlapping local
  and remote ACKs in the [delivery test](manager/tests/radio-delivery/lib.rs).

## Acknowledge incoming radio messages

- [ ] Decide whether the manager should acknowledge every incoming data message or only those with `RxMessage.ack` set.
- [ ] Add a reverse ACK such as `TxFrame::RxFrameAck(MessageId)`. Append it to preserve existing wire tags and check compatibility with deployed firmware.
- [ ] Have the manager reply with the original message ID before discarding the envelope. Keep broadcasting only `RxFrame` to subscribers.
- [ ] Have the modem consume the receipt. Neither side should request or send an ACK for an ACK.
- [ ] Test ID matching, duplicate deliveries, and prevention of ACK loops.

### Current behavior

[`RxMessage::new`](crates/types/src/lib.rs#L609) sets `ack` for every nonzero
ID divisible by ten. Neither the manager nor the legacy dashboard acts on
that flag. [`TxFrame`](crates/types/src/lib.rs#L342) has no reverse ACK variant.

The [modem](modem/src/tasks/uarte.rs#L132) generates local ACKs for
`TxMessage`s. The [manager](manager/src/tasks/radio/mod.rs#L257) records
incoming `RxFrame::TxFrameAck` receipts and publishes other frames.

In `../obd2-dashboard/src/tasks/ieee802154.rs`, lines 252–261 forward
incoming messages without replying. Lines 487–502 wait for ACKs for
outgoing messages.


## Missing functionality

  Priority    Feature                         Current status
━━━━━━━━━━  ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━  ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━
  High        Charging screen                 Manager detects charging and collects data, but e-ink only displays Car: Charging.
──────────  ──────────────────────────────  ──────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────
  High        Remote custom OBD2 requests     Legacy accepted RxFrame::Obd2Frame, executed the request and returned the response. No handler exists in the new combo.
──────────  ──────────────────────────────  ──────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────
  High        PID error telemetry             Legacy transmitted Obd2PidError on failures and timeouts. Manager has record_error() (manager/src/tasks/telemetry/mod.rs#L43), but nothing calls it.
──────────  ──────────────────────────────  ──────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────
  Medium      Panic reporting                 Legacy persisted panic messages across resets and transmitted them over radio.
──────────  ──────────────────────────────  ──────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────
  Medium      Wakeup reporting                Legacy reported timer, ignition pin and normal wakeup reasons.
──────────  ──────────────────────────────  ──────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────
  Medium      Explicit modem shutdown         Manager sends State::Shutdown, but omits the separate TxFrame::Shutdown that triggers immediate modem disconnection.
──────────  ──────────────────────────────  ──────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────
  Medium      PID debug failure indication    Legacy displayed None for failed requests. New debug cards retain previous successful values.
──────────  ──────────────────────────────  ──────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────
  Low         OBD2 initialization LED         Legacy changed its blinking frequency after successful initialization.

## Charging screen

This is the biggest missing visual feature. The legacy charging screen (../obd2-dashboard/src/tasks/lcd/charging.rs:87) displayed:

• HV battery SOC, voltage, cell voltage and deviation
• Minimum and maximum battery temperatures
• Charging power in kW and DC current in A
• AC input voltage and current
• On-board charger temperature
• Grid and charger icons with animated energy flow
• Radio TX/RX activity

The manager already collects these PIDs (manager/src/tasks/can/obd2/charging.rs). The missing piece is rendering them on e-ink (manager/src/tasks/eink/state.rs).

## Driving display differences

  Reading                Legacy                  New
━━━━━━━━━━━━━━━━━━━━━  ━━━━━━━━━━━━━━━━━━━━━━  ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━
  Speed                  OBD speed +10%          Raw OBD speed
─────────────────────  ──────────────────────  ───────────────────────────────────
  Clutch temperatures    Individual C1 and C2    Average ± deviation
─────────────────────  ──────────────────────  ───────────────────────────────────
  Auxiliary voltage      BMS                     ICU1 SMK, updated every 5 seconds
─────────────────────  ──────────────────────  ───────────────────────────────────
  Battery SOC            One decimal             Whole percentage
─────────────────────  ──────────────────────  ───────────────────────────────────
  Battery temperature    Min/max                 Average ± deviation
─────────────────────  ──────────────────────  ───────────────────────────────────
  Electric power         Two decimals            One decimal
─────────────────────  ──────────────────────  ───────────────────────────────────
  Unknown gear           U                       P
─────────────────────  ──────────────────────  ───────────────────────────────────
  Park/neutral           PN                      P
─────────────────────  ──────────────────────  ───────────────────────────────────
  GPS activity           250 ms                  5 seconds

The relevant mappings are in legacy main.rs (../obd2-dashboard/src/tasks/lcd/main.rs:93) and new ui.rs (dashboard/src/ui.rs#L165).

## Potential regressions

Three things particularly stand out.

• Fake startup readings. app-window.slint (dashboard/ui/app-window.slint#L16) initializes speed to 74 km/h, gear to D3, coolant to 88°C and power to 11 kW. These can remain visible if their respective PIDs fail.
• Debug mode interrupts normal polling. The new dashboard exclusively polls the selected PID while debugging. Legacy continued collecting the entire driving set.
• Shorter charging detection window. Legacy entered CheckCharging immediately after driving, then waited another 60 seconds when closed. The new manager enters IgnitionOff directly and can stop polling after just 10 seconds
  (manager/src/tasks/car/state/ignition_off.rs#L69) when closed.

## Already covered

• All 13 driving, 7 charging and 5 parked PID requests
• Battery, motors, RPM, energy flow, fuel consumption and coolant
• Humidity, compressor status and evaporator temperature
• Radio activity and GPS
• Logs, PID debugging, screen brightness and restart controls
• Adaptive 5/15/30/60-minute parked polling intervals
• Charging detection and temperature telemetry

The old standalone AC page was essentially an unfinished snowflake icon. I wouldn't count that as a meaningful loss.

My recommended order would be charging information on e-ink, invalid/stale reading handling, PID error telemetry, modem shutdown signaling, then panic and wakeup reporting.

This was a source-level audit. I haven't tested either implementation against the car, and no files were changed.