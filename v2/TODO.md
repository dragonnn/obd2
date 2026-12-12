# TODO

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
