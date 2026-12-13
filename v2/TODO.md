# TODO

## Shorten the manager's radio listening window after early ACKs

- [ ] Recalculate the listening deadline when ACKs arrive. Preserve the deadlines
  for outstanding messages and the normal traffic and sync windows. Currently,
  [radio delivery](manager/src/tasks/radio/delivery.rs#L51) keeps the radio awake
  for 35 seconds plus 10 seconds of traffic listening even after an immediate remote ACK.
- [ ] Test early ACKs and overlapping local and remote ACKs. Update the
  [delivery test](manager/tests/radio-delivery/lib.rs) for the 35-second remote timeout.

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
