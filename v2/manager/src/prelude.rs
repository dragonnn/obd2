pub use crate::tasks::{
    can::obd2::{Obd2Event, Obd2PidSets, Obd2StateSender as Obd2Sender, sender as obd2_event_sender},
    car::state::{CarEvent, CarSender, sender as car_event_sender},
    dashboard::state::{DashboardEvent, DashboardSender, sender as dashboard_event_sender},
    eink::state::{EinkCarState, EinkEvent, EinkSender, sender as eink_event_sender},
    radio::{RadioSender, sender as radio_event_sender},
};
