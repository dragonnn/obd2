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

[`RxMessage::new`](crates/types/src/lib.rs#L642) sets `ack` for every nonzero
ID divisible by ten. The [manager](manager/src/tasks/radio/mod.rs#L270)
records `RxFrame::TxFrameAck` receipts and publishes other frames without
checking that flag. [`TxFrame`](crates/types/src/lib.rs#L373) has no reverse
ACK variant. The [modem](modem/src/tasks/uarte.rs#L139) generates local ACKs
for outgoing messages that do not require a remote ACK.

## Missing functionality

- [ ] **Medium** — Persist panic messages across resets and transmit them over radio.
- [ ] **Medium** — Report timer, ignition pin and normal wakeups.
- [ ] **Low** — Change the LED blink rate after successful OBD2 initialization.

## Charging display differences

- The [e-ink charging screen](manager/src/tasks/eink/widgets/charge.rs) uses a plug
  and a static direction arrow. The [legacy screen](../obd2-dashboard/src/tasks/lcd/charging.rs)
  showed grid and charger icons with animated energy flow.
- The [e-ink status row](manager/src/tasks/eink/state.rs#L214) shows radio sync
  status. The legacy screen indicated TX and RX activity separately.

## Driving display differences

| Reading | Legacy | Current |
| --- | --- | --- |
| Speed | OBD speed +10% | Raw OBD speed |
| Clutch temperatures | Individual C1 and C2 | Average ± deviation |
| Auxiliary voltage | BMS | ICU1 SMK, updated every 5 seconds |
| Battery SOC | One decimal | Whole percentage |
| Battery temperature | Min/max | Average ± deviation |
| Electric power | Two decimals | One decimal |
| Unknown gear | U | P |
| Park/neutral | PN | P |
| GPS activity | 250 ms | 5 seconds |

Compare the [legacy display](../obd2-dashboard/src/tasks/lcd/main.rs#L93)
with the [dashboard mappings](dashboard/src/ui.rs#L339).

## Potential regressions

- [Debug mode](dashboard/src/can/obd2/debug.rs) polls only the selected PID.
  The legacy dashboard continued polling the full driving set.
- After driving, the [manager](manager/src/tasks/car/state/mod.rs) enters
  `IgnitionOff` directly. With the car closed and a successful OBD2 loop,
  [polling can stop after 10 seconds](manager/src/tasks/car/state/ignition_off.rs#L74).
  The legacy dashboard entered `CheckCharging` immediately and waited another
  60 seconds when closed.
