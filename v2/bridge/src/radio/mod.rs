mod modem_tx;
mod schedule;

use ::radio::{
    Incoming, RadioDriver, SYNC_GUARD, SYNC_MISSED_SLOTS, SYNC_PROBE_INTERVAL, SyncReply,
};
use defmt::{Debug2Format, info, warn};
use embassy_futures::select::{Either3, select, select3};
use embassy_nrf::{Peri, bind_interrupts, peripherals, rng};
use embassy_time::{Duration, Instant, Timer};
use types::{State, TxFrame, TxMessage};

use crate::modem_uart::{RX_BUFFER_SIZE, UARTE_RECEIVE_CHANNEL, UARTE_SEND_CHANNEL};
use modem_tx::ModemTx;
use schedule::{Listen, Schedule};

// Separate the probes over successive attempts if both radios start transmitting together.
const PROBE_PERIOD: Duration =
    Duration::from_millis(SYNC_PROBE_INTERVAL.as_millis() + SYNC_GUARD.as_millis() / 4);

bind_interrupts!(struct Irqs {
    RNG => rng::InterruptHandler<peripherals::RNG>;
});

#[embassy_executor::task]
pub(super) async fn run(
    peripheral: Peri<'static, peripherals::RADIO>,
    random: Peri<'static, peripherals::RNG>,
) {
    ScheduledRadio {
        radio: RadioDriver::bridge(peripheral, rng::Rng::new(random, Irqs)),
        schedule: Schedule::new(Instant::now()),
        logged_search_end: None,
        pending_modem: None,
    }
    .run()
    .await;
}

struct ScheduledRadio {
    radio: RadioDriver<512>,
    schedule: Schedule,
    logged_search_end: Option<Instant>,
    pending_modem: Option<ModemTx<RX_BUFFER_SIZE>>,
}

#[derive(Clone, Copy)]
struct SynchronizedSlot {
    number: u32,
    active_since: Instant,
    next_guard: Instant,
}

impl SynchronizedSlot {
    fn log(self, now: Instant) {
        let end = now.min(self.next_guard);
        info!(
            "Radio synchronized to manager slot {} (active {} ms)",
            self.number,
            end.saturating_duration_since(self.active_since).as_millis()
        );
    }
}

impl ScheduledRadio {
    async fn run(mut self) -> ! {
        let mut next_probe = Instant::now();
        loop {
            if let Listen::SleepUntil(start) = self.schedule.listen(Instant::now()) {
                select(Timer::at(start), UARTE_RECEIVE_CHANNEL.ready_to_receive()).await;
            }

            self.radio.wake().await;
            let active_since = Instant::now();
            let mut synchronized_slot: Option<SynchronizedSlot> = None;
            loop {
                let now = Instant::now();
                if let Some(slot) = synchronized_slot.filter(|slot| now >= slot.next_guard) {
                    synchronized_slot = None;
                    slot.log(now);
                }
                self.log_search(now);
                let retry_at = self.pending_modem.as_ref().map(|packet| packet.retry_at);
                if retry_at.is_some_and(|at| now >= at) {
                    self.transmit_modem().await;
                    continue;
                }
                let end = match (self.schedule.listen(now), retry_at) {
                    (Listen::Until(end), _) => end,
                    (Listen::SleepUntil(start), Some(_)) => start,
                    (Listen::SleepUntil(_), None) => {
                        if let Ok(bytes) = UARTE_RECEIVE_CHANNEL.try_receive() {
                            self.pending_modem = Some(ModemTx::new(bytes));
                            continue;
                        }
                        break;
                    }
                };
                let probe = self.schedule.next_probe(now, next_probe);
                if now >= probe {
                    next_probe = now + PROBE_PERIOD;
                    self.radio.send_reply(SyncReply::Probe, false).await;
                    continue;
                }
                // Keep receiving manager traffic during backoff. Leave later UART
                // packets in the FIFO until this message succeeds or expires.
                let next_modem = async {
                    if retry_at.is_some() {
                        core::future::pending().await
                    } else {
                        UARTE_RECEIVE_CHANNEL.receive().await
                    }
                };
                let deadline = end.min(probe).min(retry_at.unwrap_or(Instant::MAX));
                match select3(self.radio.receive(), next_modem, Timer::at(deadline)).await {
                    Either3::First(Ok(())) => {
                        if let Some(number) = self.receive_frame().await {
                            let (guard_start, next_guard) =
                                self.schedule.synchronized_slot_bounds();
                            let slot = SynchronizedSlot {
                                number,
                                active_since: active_since.max(guard_start),
                                next_guard,
                            };
                            if let Some(previous) = synchronized_slot.replace(slot)
                                && previous.number != number
                            {
                                previous.log(Instant::now());
                            }
                        }
                    }
                    Either3::First(Err(error)) => warn!("Radio receive failed: {:?}", error),
                    Either3::Second(bytes) => self.pending_modem = Some(ModemTx::new(bytes)),
                    Either3::Third(()) => {}
                }
            }
            self.radio.sleep();
            if let Some(slot) = synchronized_slot {
                slot.log(Instant::now());
            }
        }
    }

    fn log_search(&mut self, now: Instant) {
        let (start, end, missed_slot) = self.schedule.search_window(now);
        if self
            .logged_search_end
            .is_some_and(|previous_end| now >= previous_end)
        {
            self.logged_search_end = None;
            warn!(
                "Radio SYNC_SEARCH timed out. Next search in {} ms",
                start.saturating_duration_since(now).as_millis()
            );
        }
        if start <= now && now < end && self.logged_search_end.is_none() {
            self.logged_search_end = Some(end);
            if let Some(slot) = missed_slot {
                warn!(
                    "Radio sync lost after {} missed manager beacons through slot {}. Entering SYNC_SEARCH for up to {} ms",
                    SYNC_MISSED_SLOTS,
                    slot,
                    (end - now).as_millis()
                );
            } else {
                info!(
                    "Radio SYNC_SEARCH started for up to {} ms",
                    (end - now).as_millis()
                );
            }
        }
    }

    async fn receive_frame(&mut self) -> Option<u32> {
        let received_at = Instant::now();
        match self.radio.decode()? {
            Incoming::Beacon {
                beacon,
                pending: manager_pending,
            } => {
                let slot = self.schedule.synchronize(received_at, beacon)?;
                let bridge_pending =
                    self.pending_modem.is_some() || !UARTE_RECEIVE_CHANNEL.is_empty();
                if self.logged_search_end.take().is_some() {
                    info!("Leaving SYNC_SEARCH after manager beacon for slot {}", slot);
                }
                if self
                    .radio
                    .send_reply(SyncReply::Ack(slot), bridge_pending)
                    .await
                {
                    self.schedule
                        .sync_ack_sent(Instant::now(), manager_pending || bridge_pending);
                }
                return Some(slot);
            }
            Incoming::Fragment => self.schedule.dashboard_traffic(received_at),
            Incoming::Message(bytes) => {
                self.schedule.dashboard_traffic(received_at);
                match TxMessage::from_bytes_encrypted(bytes) {
                    Ok(TxMessage {
                        frame: TxFrame::State(State::Shutdown(duration)),
                        ..
                    }) => {
                        let sleep = u64::try_from(duration.as_millis())
                            .ok()
                            .and_then(Duration::try_from_millis);
                        if let Some(sleep) = sleep {
                            self.schedule.shutdown_announced(received_at, sleep);
                            info!("Scheduled dashboard wake in {} ms", sleep.as_millis());
                        } else {
                            warn!("Dashboard shutdown duration out of range");
                        }
                    }
                    Ok(_) => {}
                    Err(error) => warn!(
                        "Dashboard message decode failed: {:?}",
                        Debug2Format(&error)
                    ),
                }
                // Forward the original ciphertext, including messages the bridge cannot decode.
                UARTE_SEND_CHANNEL.send(bytes.clone()).await;
            }
            _ => {}
        }
        None
    }

    async fn transmit_modem(&mut self) {
        let Some(packet) = &mut self.pending_modem else {
            return;
        };
        if packet.bytes.is_empty() {
            self.pending_modem = None;
            return;
        }
        // Restart at fragment zero because a sync reply during backoff can
        // advance the bridge's sequence number between attempts.
        let sent = self.radio.send_message(&packet.bytes).await;
        let finished = Instant::now();
        self.schedule.modem_sent(finished);
        if !sent {
            if packet.schedule_retry(finished) {
                warn!("Retrying modem packet, attempt {}", packet.attempt());
                return;
            }
            warn!("Dropping modem packet after {} attempts", packet.attempt());
        }
        self.pending_modem = None;
    }
}
