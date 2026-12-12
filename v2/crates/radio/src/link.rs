use crate::wire::{dashboard_data, encode_frame};
use crate::{MANAGER_ADDRESS, MODEM_BRIDGE_ADDRESS, REPEATER_ADDRESS, SyncBeacon, SyncReply};
use byte::TryRead;
use ieee802154::mac::{
    Address, FooterMode, Frame, FrameContent, FrameType, PanId, ShortAddress,
    beacon::{
        Beacon, BeaconOrder, GuaranteedTimeSlotInformation, PendingAddress, SuperframeOrder,
        SuperframeSpecification,
    },
};

const CHUNK_SIZE: usize = 100;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Role {
    Manager,
    Bridge,
}

impl Role {
    fn address(self) -> Address {
        match self {
            Self::Manager => MANAGER_ADDRESS,
            Self::Bridge => MODEM_BRIDGE_ADDRESS,
        }
    }

    fn peer(self) -> Address {
        match self {
            Self::Manager => MODEM_BRIDGE_ADDRESS,
            Self::Bridge => MANAGER_ADDRESS,
        }
    }

    pub(crate) fn encode(
        self,
        bytes: &mut [u8],
        seq: u8,
        outgoing: Outgoing<'_>,
    ) -> byte::Result<usize> {
        let (content, destination, pending, payload) = match outgoing {
            Outgoing::Data {
                count,
                index,
                payload,
            } => (
                FrameContent::Data,
                Some(Address::Short(PanId(count), ShortAddress(index))),
                self == Role::Manager && index == 0,
                payload,
            ),
            Outgoing::Sync { pending, payload } => (
                FrameContent::Beacon(Beacon {
                    superframe_spec: SuperframeSpecification {
                        beacon_order: BeaconOrder::OnDemand,
                        superframe_order: SuperframeOrder::Inactive,
                        final_cap_slot: 15,
                        battery_life_extension: false,
                        pan_coordinator: self == Self::Manager,
                        association_permit: false,
                    },
                    guaranteed_time_slot_info: GuaranteedTimeSlotInformation::new(),
                    pending_address: PendingAddress::new(),
                }),
                None,
                pending,
                payload,
            ),
        };
        encode_frame(
            bytes,
            self.address(),
            seq,
            content,
            destination,
            pending,
            payload,
        )
    }
}

pub(crate) enum Outgoing<'a> {
    Data {
        count: u16,
        index: u16,
        payload: &'a [u8],
    },
    Sync {
        pending: bool,
        payload: &'a [u8],
    },
}

#[derive(Default)]
pub struct SendProgress(usize);

impl SendProgress {
    pub(crate) fn fragment<'a>(&self, bytes: &'a [u8]) -> Option<Outgoing<'a>> {
        let mut chunks = bytes.chunks(CHUNK_SIZE);
        Some(Outgoing::Data {
            count: chunks.len().try_into().ok()?,
            index: self.0.try_into().ok()?,
            payload: chunks.nth(self.0)?,
        })
    }

    pub(crate) fn advance(&mut self, len: usize) -> bool {
        self.0 += 1;
        self.0 == len.div_ceil(CHUNK_SIZE)
    }
}

pub enum Incoming<'a, const N: usize> {
    Beacon { beacon: SyncBeacon, pending: bool },
    Reply { reply: SyncReply, pending: bool },
    Battery(u16),
    Fragment,
    Message(&'a heapless::Vec<u8, N>),
}

#[derive(Default)]
pub(crate) struct Receiver<const N: usize> {
    bytes: heapless::Vec<u8, N>,
    next_chunk: Option<(u16, u16, u8)>,
    last_sequence: Option<u8>,
}

impl<const N: usize> Receiver<N> {
    pub(crate) fn decode(&mut self, role: Role, bytes: &[u8]) -> Option<Incoming<'_, N>> {
        let (frame, _) = Frame::try_read(bytes, FooterMode::None).ok()?;
        let header = frame.header;
        let dashboard = dashboard_data(header.source, header.frame_type);
        let payload = if dashboard {
            frame.payload
        } else {
            frame.payload.strip_suffix(&[0, 0])?
        };
        if role == Role::Manager
            && header.source == Some(REPEATER_ADDRESS)
            && header.frame_type == FrameType::Data
        {
            return Some(Incoming::Battery(u16::from_le_bytes(
                payload.try_into().ok()?,
            )));
        }
        if header.source != Some(role.peer()) {
            return None;
        }
        if header.frame_type == FrameType::Beacon {
            let pending = header.frame_pending;
            return Some(match role {
                Role::Manager => Incoming::Reply {
                    reply: SyncReply::decode(payload)?,
                    pending,
                },
                Role::Bridge => Incoming::Beacon {
                    beacon: SyncBeacon::decode(payload)?,
                    pending,
                },
            });
        }
        if header.frame_type != FrameType::Data {
            return None;
        }
        let Some(Address::Short(PanId(count), ShortAddress(index))) = header.destination else {
            return None;
        };
        if dashboard && (!header.ack_request || header.frame_pending != (index == 0)) {
            return None;
        }
        let seq = header.seq;
        if index >= count || self.last_sequence == Some(seq) {
            return None;
        }
        if index == 0 {
            self.bytes.clear();
        } else if self.next_chunk != Some((count, index, seq)) {
            return None;
        }
        self.next_chunk = None;
        self.bytes.extend_from_slice(payload).ok()?;
        self.last_sequence = Some(seq);
        if index + 1 == count {
            Some(Incoming::Message(&self.bytes))
        } else {
            self.next_chunk = Some((count, index + 1, seq.wrapping_add(1)));
            Some(Incoming::Fragment)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encode_battery_frame;

    #[test]
    fn dashboard_matches_legacy_headers_and_keeps_trailing_zeros() {
        let mut rx = Receiver::<512>::default();
        let mut packet = [0; 125];
        // Flags, sequence, fragment count/index, source PAN and address.
        let first = [0x31, 0x88, 0x71, 2, 0, 0, 0, 0x22, 0x22, 0x22, 0x22];
        let last = [0x21, 0x88, 0x72, 2, 0, 1, 0, 0x22, 0x22, 0x22, 0x22];
        for (index, header) in [first, last].into_iter().enumerate() {
            let payload: &[u8] = if index == 0 { &[42; 100] } else { &[7, 0, 0] };
            let n = Role::Manager
                .encode(
                    &mut packet,
                    header[2],
                    Outgoing::Data {
                        count: 2,
                        index: index as u16,
                        payload,
                    },
                )
                .unwrap();
            assert_eq!(&packet[..11], &header);
            assert_eq!(&packet[11..n], payload);
            match rx.decode(Role::Bridge, &packet[..n]) {
                Some(Incoming::Fragment) if index == 0 => {}
                Some(Incoming::Message(msg)) if index == 1 => assert_eq!(&msg[100..], payload),
                _ => panic!(),
            }
        }
    }

    #[test]
    fn dashboard_single_frame_matches_capture_layout() {
        let mut rx = Receiver::<512>::default();
        let packet = [
            0x31, 0x88, 0x5a, 1, 0, 0, 0, 0x22, 0x22, 0x22, 0x22, 0x6d, 0x8f, 0xbb, 0x7b,
        ];
        assert!(
            matches!(rx.decode(Role::Bridge,&packet), Some(Incoming::Message(msg)) if msg.as_slice()==&packet[11..])
        );
        assert!(rx.decode(Role::Manager, &packet).is_none());
    }

    #[test]
    fn both_directions_preserve_ciphertext_and_wrap_sequence() {
        for (src, dst) in [(Role::Manager, Role::Bridge), (Role::Bridge, Role::Manager)] {
            let mut rx = Receiver::<512>::default();
            let mut tx = SendProgress::default();
            let mut packet = [0; 125];
            let mut data = [42; 201];
            data[199..].fill(0);
            for seq in [255, 0, 1] {
                let n = src
                    .encode(&mut packet, seq, tx.fragment(&data).unwrap())
                    .unwrap();
                let header_len = 11;
                let chunk = data.chunks(100).nth(tx.0).unwrap();
                if src == Role::Manager {
                    assert_eq!(&packet[header_len..n], chunk);
                } else {
                    assert_eq!(&packet[header_len..n - 2], chunk);
                    assert_eq!(&packet[n - 2..n], &[0, 0]);
                }
                let done = tx.advance(data.len());
                match rx.decode(dst, &packet[..n]) {
                    Some(Incoming::Fragment) => assert!(!done),
                    Some(Incoming::Message(bytes)) => {
                        assert!(done);
                        assert_eq!(bytes.as_slice(), data);
                    }
                    _ => panic!(),
                }
                assert!(rx.decode(dst, &packet[..n]).is_none());
            }
        }
    }

    #[test]
    fn sync_frames_round_trip_with_pending_flag() {
        let mut rx = Receiver::<512>::default();
        let mut packet = [0; 125];
        let beacon = SyncBeacon {
            slot: 77,
            period_ms: 11000,
            length_ms: 1000,
            until_next_slot_ms: Some(23),
        };
        let mut buf = [0; SyncBeacon::MAX_LEN];
        let n = Role::Manager
            .encode(
                &mut packet,
                77,
                Outgoing::Sync {
                    pending: true,
                    payload: beacon.encode(&mut buf).unwrap(),
                },
            )
            .unwrap();
        assert!(
            matches!(rx.decode(Role::Bridge,&packet[..n]),Some(Incoming::Beacon{beacon:b,pending:true}) if b==beacon)
        );
        for reply in [SyncReply::Probe, SyncReply::Ack(77)] {
            let mut buf = [0; SyncReply::MAX_LEN];
            let n = Role::Bridge
                .encode(
                    &mut packet,
                    1,
                    Outgoing::Sync {
                        pending: true,
                        payload: reply.encode(&mut buf),
                    },
                )
                .unwrap();
            assert!(
                matches!(rx.decode(Role::Manager,&packet[..n]),Some(Incoming::Reply{reply:r,pending:true}) if r==reply)
            );
        }
    }

    #[test]
    fn battery_requires_explicit_zero_footer() {
        let mut rx = Receiver::<1024>::default();
        let mut packet = [0; 125];
        let n = encode_battery_frame(&mut packet, 3, 3789).unwrap();
        assert_eq!(&packet[n - 2..n], &[0, 0]);
        assert!(matches!(
            rx.decode(Role::Manager, &packet[..n]),
            Some(Incoming::Battery(3789))
        ));
        assert!(rx.decode(Role::Manager, &packet[..n - 2]).is_none());
        packet[n - 1] = 1;
        assert!(rx.decode(Role::Manager, &packet[..n]).is_none());
    }

    #[test]
    fn rejects_gaps_and_recovers_after_overflow() {
        let mut rx = Receiver::<3>::default();
        let mut packet = [0; 125];
        for (seq, index, payload) in [
            (1, 1, 1),
            (2, 0, 2),
            (4, 1, 3),
            (3, 1, 4),
            (5, 0, 5),
            (6, 1, 6),
        ] {
            let bytes = [payload; 2];
            let payload = if seq == 4 || seq == 6 {
                &bytes[..1]
            } else {
                &bytes[..]
            };
            let n = Role::Manager
                .encode(
                    &mut packet,
                    seq,
                    Outgoing::Data {
                        count: 2,
                        index,
                        payload,
                    },
                )
                .unwrap();
            let received = rx.decode(Role::Bridge, &packet[..n]);
            match seq {
                2 | 5 => assert!(matches!(received, Some(Incoming::Fragment))),
                6 => assert!(
                    matches!(received,Some(Incoming::Message(msg)) if msg.as_slice() == [5,5,6])
                ),
                _ => assert!(received.is_none()),
            }
        }
    }
}
