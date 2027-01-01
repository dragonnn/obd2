use alloc::vec::Vec;
use embedded_can::{Frame, StandardId};
use postcard_schema::Schema;
use serde::{Deserialize, Serialize};

use crate::macros::Format;

#[derive(Default, Debug, Format, PartialEq, Clone, Deserialize, Serialize, Schema)]
pub struct Obd2Frame {
    pub pid: u16,
    pub data: Vec<u8>,
}

impl Obd2Frame {
    pub const REQUEST_TIMEOUT: core::time::Duration = core::time::Duration::from_millis(1500);

    /// The radio protocol calls the standard CAN arbitration ID the PID.
    /// On failure, return the empty reply for the original request ID.
    pub fn request<F: Frame>(&self) -> Result<F, Self> {
        StandardId::new(self.pid)
            .filter(|_| (1..=8).contains(&self.data.len()))
            .and_then(|id| F::new(id, &self.data))
            .ok_or_else(|| Self {
                pid: self.pid,
                data: Vec::new(),
            })
    }

    /// Keep the request ID for the daemon, even for a functional (0x7DF) request.
    pub fn response(&self, data: &[u8]) -> Option<Self> {
        // Avoid allocating a full ISO-TP message for a 512-byte radio transport.
        // The delivery worker checks the exact size after framing and encryption.
        (data.len() <= 512).then(|| Self {
            pid: self.pid,
            data: data.to_vec(),
        })
    }
}

#[test]
fn custom_request_requires_a_standard_id_and_classic_can_data() {
    use crate::pids::CanFrame;
    use embedded_can::Id;

    let mut frame = Obd2Frame {
        pid: 0x7df,
        data: alloc::vec![2, 1, 13, 0, 0, 0, 0, 0],
    };
    let request = frame.request::<CanFrame>().unwrap();
    assert_eq!(
        request.id(),
        Id::Standard(StandardId::new(frame.pid).unwrap())
    );
    assert_eq!(request.data(), frame.data);
    assert!(frame.response(&[0; 513]).is_none());
    let check_failure = |frame: &Obd2Frame| {
        let reply = frame.request::<CanFrame>().unwrap_err();
        assert_eq!(reply.pid, frame.pid);
        assert!(reply.data.is_empty());
    };
    frame.pid = 0x800;
    check_failure(&frame);
    frame.pid = 0x7df;
    frame.data.push(0);
    check_failure(&frame);
    frame.data.clear();
    check_failure(&frame);
}
