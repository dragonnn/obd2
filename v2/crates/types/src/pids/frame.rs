use embedded_can::{Frame, Id, StandardId};

/// A Classic CAN frame shared by the PID code and the CAN backends.
#[derive(Clone, Debug)]
pub struct CanFrame {
    id: Id,
    // The requested length for remote frames.
    len: u8,
    remote: bool,
    data: [u8; 8],
}

impl Default for CanFrame {
    fn default() -> Self {
        Self {
            id: Id::Standard(StandardId::ZERO),
            len: 0,
            remote: false,
            data: [0; 8],
        }
    }
}

impl Frame for CanFrame {
    fn new(id: impl Into<Id>, data: &[u8]) -> Option<Self> {
        let mut payload = [0; 8];
        payload.get_mut(..data.len())?.copy_from_slice(data);
        Some(Self {
            id: id.into(),
            len: data.len() as u8,
            remote: false,
            data: payload,
        })
    }

    fn new_remote(id: impl Into<Id>, dlc: usize) -> Option<Self> {
        if dlc > 8 {
            return None;
        }
        Some(Self {
            id: id.into(),
            len: dlc as u8,
            remote: true,
            data: [0; 8],
        })
    }

    fn is_extended(&self) -> bool {
        matches!(self.id, Id::Extended(_))
    }

    fn is_remote_frame(&self) -> bool {
        self.remote
    }

    fn id(&self) -> Id {
        self.id
    }

    fn dlc(&self) -> usize {
        usize::from(self.len)
    }

    fn data(&self) -> &[u8] {
        if self.remote {
            &[]
        } else {
            &self.data[..self.dlc()]
        }
    }
}

#[cfg(feature = "defmt")]
impl defmt::Format for CanFrame {
    fn format(&self, fmt: defmt::Formatter) {
        let id = match self.id {
            Id::Standard(id) => u32::from(id.as_raw()),
            Id::Extended(id) => id.as_raw(),
        };
        defmt::write!(
            fmt,
            "CanFrame {{ id: {=u32:#x}, extended: {=bool}, remote: {=bool}, dlc: {=u8}, data: {=[u8]:#02x} }}",
            id,
            self.is_extended(),
            self.is_remote_frame(),
            self.len,
            self.data()
        );
    }
}
