pub struct Clock {
    seconds: &'static mut [u8; 8],
    offset_hours: &'static mut u8,
}

pub fn init() -> Clock {
    // A clean clock starts at midnight with zero local offset.
    let buf = persistent_buff::PersistentBuff::take_managed().unwrap().take_validate(|b| b.fill(0));
    // Keep the UTC counter at its original offset across firmware updates.
    let (seconds, rest) = buf[1..].split_at_mut(8);
    Clock { seconds: seconds.try_into().unwrap(), offset_hours: &mut rest[0] }
}

impl Clock {
    pub fn seconds(&self) -> u64 {
        u64::from_le_bytes(*self.seconds)
    }

    pub fn offset_hours(&self) -> u8 {
        *self.offset_hours
    }

    pub fn set(&mut self, seconds: u64, offset_hours: u8) {
        *self.seconds = seconds.to_le_bytes();
        *self.offset_hours = offset_hours;
    }

    pub fn tick(&mut self) {
        *self.seconds = (self.seconds() + 1).to_le_bytes();
    }
}
