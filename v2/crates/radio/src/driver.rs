use crate::{
    Hfxo, SYNC_GUARD, SyncBeacon, SyncReply,
    link::{Incoming, Outgoing, Receiver, Role, SendProgress},
};
use defmt::{Debug2Format, warn};
use embassy_nrf::{
    Peri, bind_interrupts,
    mode::Async,
    pac, peripherals,
    radio::{
        self, Error,
        ieee802154::{Cca, Packet, Radio, RadioState},
    },
    rng::Rng,
};
use embassy_time::{Instant, Timer};

// Add 2 ms to uniform jitter for waits of 2–5, 2–9 and 2–9 ms per fragment.
pub(crate) const DATA_RETRY_MASKS: [u8; 3] = [3, 7, 7];

bind_interrupts!(struct Irqs {
    RADIO => radio::InterruptHandler<peripherals::RADIO>;
});

pub struct RadioDriver<const N: usize> {
    radio: Radio<'static>,
    packet: Packet,
    receiver: Receiver<N>,
    role: Role,
    sequence: u8,
    clock: Option<Hfxo>,
    data_rng: Option<Rng<'static, Async>>,
}

impl RadioDriver<1024> {
    pub fn manager(peripheral: Peri<'static, peripherals::RADIO>) -> Self {
        Self::new(peripheral, Role::Manager, None)
    }

    pub async fn send_beacon(&mut self, beacon: SyncBeacon, pending: bool) -> bool {
        let mut bytes = [0; SyncBeacon::MAX_LEN];
        let Ok(payload) = beacon.encode(&mut bytes) else {
            return false;
        };
        // Beacons use the slot number so they never interrupt a fragmented message's sequence.
        self.send(
            beacon.slot as u8,
            Outgoing::Sync { pending, payload },
            false,
        )
        .await
    }
}

impl RadioDriver<512> {
    pub fn bridge(peripheral: Peri<'static, peripherals::RADIO>, rng: Rng<'static, Async>) -> Self {
        Self::new(peripheral, Role::Bridge, Some(rng))
    }

    pub async fn send_reply(&mut self, reply: SyncReply, pending: bool) -> bool {
        let mut bytes = [0; SyncReply::MAX_LEN];
        let payload = reply.encode(&mut bytes);
        if !self
            .send(
                self.sequence,
                Outgoing::Sync { pending, payload },
                matches!(reply, SyncReply::Ack(_)),
            )
            .await
        {
            return false;
        }
        self.sequence = self.sequence.wrapping_add(1);
        true
    }

    pub async fn send_message(&mut self, bytes: &[u8]) -> bool {
        let mut progress = SendProgress::default();
        loop {
            match self.send_fragment(bytes, &mut progress).await {
                Some(true) => return true,
                Some(false) => continue,
                None => return false,
            }
        }
    }
}

impl<const N: usize> RadioDriver<N> {
    fn new(
        peripheral: Peri<'static, peripherals::RADIO>,
        role: Role,
        data_rng: Option<Rng<'static, Async>>,
    ) -> Self {
        let mut radio = Radio::new(peripheral, Irqs);
        radio.set_channel(crate::CHANNEL);
        radio.set_transmission_power(crate::TX_POWER_DBM);
        radio.set_cca(Cca::CarrierSense);
        Self {
            radio,
            role,
            packet: Packet::new(),
            receiver: Receiver::default(),
            data_rng,
            clock: None,
            // The legacy dashboard treats sequence zero as already received at boot.
            sequence: u8::from(role == Role::Bridge),
        }
    }

    pub fn awake(&self) -> bool {
        self.clock.is_some()
    }

    pub async fn wake(&mut self) {
        if !self.awake() {
            self.clock = Some(Hfxo::start().await);
        }
    }

    pub async fn receive(&mut self) -> Result<(), Error> {
        self.radio.receive(&mut self.packet).await
    }

    pub fn decode(&mut self) -> Option<Incoming<'_, N>> {
        self.receiver.decode(self.role, &self.packet)
    }

    /// Returns whether the last fragment was sent. Failure leaves the cursor unchanged.
    pub async fn send_fragment(
        &mut self,
        bytes: &[u8],
        progress: &mut SendProgress,
    ) -> Option<bool> {
        let fragment = progress.fragment(bytes)?;
        if !self.send(self.sequence, fragment, false).await {
            return None;
        }
        self.sequence = self.sequence.wrapping_add(1);
        Some(progress.advance(bytes.len()))
    }

    async fn send(&mut self, seq: u8, frame: Outgoing<'_>, sync_ack: bool) -> bool {
        let is_data = matches!(frame, Outgoing::Data { .. });
        let mut bytes = [0; Packet::CAPACITY as usize];
        let len = match self.role.encode(&mut bytes, seq, frame) {
            Ok(len) => len,
            Err(error) => {
                warn!("Radio frame encode failed: {:?}", Debug2Format(&error));
                return false;
            }
        };
        self.packet.copy_from_slice(&bytes[..len]);
        let until = Instant::now() + SYNC_GUARD;
        let mut retries = 0;
        // Keep retrying the encoded packet here so a busy channel never advances
        // the MAC sequence or restarts fragments already transmitted.
        loop {
            match self.radio.try_send(&mut self.packet).await {
                Ok(()) => return true,
                // The repeater may still be forwarding the beacon being acknowledged.
                Err(Error::ChannelInUse) if sync_ack && Instant::now() < until => {
                    Timer::after_millis(2).await
                }
                Err(Error::ChannelInUse) if is_data => {
                    let Some(rng) = self.data_rng.as_mut() else {
                        // The manager schedules its own retries between receives.
                        return false;
                    };
                    let Some(mask) = DATA_RETRY_MASKS.get(retries) else {
                        warn!(
                            "Radio data seq {} still busy after {} retries",
                            seq, retries
                        );
                        return false;
                    };
                    let mut random = [0];
                    rng.fill_bytes(&mut random).await;
                    retries += 1;
                    Timer::after_millis(2 + u64::from(random[0] & mask)).await;
                }
                Err(Error::ChannelInUse) => return false,
                Err(error) => {
                    warn!("Radio send failed: {:?}", error);
                    return false;
                }
            }
        }
    }

    pub fn sleep(&mut self) {
        self.disable();
        self.clock = None;
        self.receiver = Receiver::default();
    }

    fn disable(&mut self) {
        // Wait for DISABLED before releasing the clock. A cancelled receive
        // can leave the radio in RXIDLE, and a beacon can still be ramping down.
        self.radio.clear_all_interrupts();
        let registers = pac::RADIO;
        registers.shorts().write(|_| {});
        loop {
            let state = registers.state().read().state();
            match state {
                RadioState::Disabled => return,
                RadioState::RxDisable | RadioState::TxDisable => {}
                RadioState::Rx | RadioState::Tx => {
                    registers.tasks_stop().write_value(1);
                    while registers.state().read().state() == state {}
                }
                _ => {
                    registers.tasks_disable().write_value(1);
                    while registers.state().read().state() != RadioState::Disabled {}
                    return;
                }
            }
        }
    }
}
