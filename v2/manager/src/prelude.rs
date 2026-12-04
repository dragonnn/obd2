pub use crate::tasks::{
    can::obd2::{Obd2Event, Obd2PidSets, Obd2StateSender as Obd2Sender, sender as obd2_event_sender},
    car::state::{CarEvent, CarSender, sender as car_event_sender},
    lyra::state::{LyraEvent, LyraSender, sender as lyra_event_sender},
};
