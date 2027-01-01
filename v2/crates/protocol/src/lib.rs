//! Shared UART RPC definitions for the nRF manager and dashboard application.
//!
//! Keep hardware drivers and endpoint handlers out of this crate so it can be
//! used unchanged by both the no_std firmware and the Linux client.
//!
//! The nRF manager is the postcard-rpc server and the dashboard application is the
//! client. The firmware still starts control exchanges: it publishes a topic,
//! and the client answers with a normal endpoint request. That keeps every
//! request/response pair on the library's own sequence numbers instead of
//! reusing a sequence number across an unsolicited message.

#![no_std]

use postcard_rpc::{TopicDirection, endpoints, topics};
use types::{Obd2Frame, Pid, PidError, RxFrame};

pub const MAX_ECHO_BYTES: usize = 128;

/// Arbitrary bytes echoed unchanged, including zero bytes.
pub type EchoPayload = heapless::Vec<u8, MAX_ECHO_BYTES>;

/// Correlates a firmware-initiated request with the client's answer. IDs must
/// not be reused across power cycles within one nRF boot.
pub type ControlId = u64;

endpoints! {
    list = ENDPOINTS;
    | EndpointTy          | RequestTy   | ResponseTy  | Path                     |
    | ----------          | ---------   | ----------  | ----                     |
    | EchoEndpoint        | EchoPayload | EchoPayload | "dashboard/echo"         |
    | HostAliveEndpoint   | ControlId   | ()          | "dashboard/host-alive"   |
    | ShutdownAckEndpoint | ControlId   | ()          | "dashboard/shutdown-ack" |
}

topics! {
    list = TOPICS_IN;
    direction = TopicDirection::ToServer;
    | TopicTy                | MessageTy | Path                            |
    | -------                | --------- | ----                            |
    | Obd2PidTopic           | Pid       | "dashboard/obd2-pid"            |
    | Obd2PidErrorTopic      | PidError  | "dashboard/obd2-pid-error"      |
    | Obd2PidsRefreshedTopic | ()        | "dashboard/obd2-pids-refreshed" |
    | Obd2ResponseTopic      | Obd2Frame | "dashboard/obd2-response"       |
}

topics! {
    list = TOPICS_OUT;
    direction = TopicDirection::ToClient;
    | TopicTy              | MessageTy | Path                     |
    | -------              | --------- | ----                     |
    | RadioEventTopic      | RxFrame   | "dashboard/radio-event"  |
    | Obd2RequestTopic     | Obd2Frame | "dashboard/obd2-request" |
    | RadioTxTopic         | bool      | "radio/tx"               |
    | RadioRxTopic         | bool      | "radio/rx"               |
    | HostProbeTopic       | ControlId | "dashboard/host-probe"   |
    | ShutdownRequestTopic | ControlId | "dashboard/shutdown-req" |
}
