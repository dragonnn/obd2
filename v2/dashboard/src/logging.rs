use std::ffi::CStr;
use std::io;

use syslog_tracing::{Facility, Options, Syslog};
use tracing::Subscriber;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::writer::{BoxMakeWriter, MakeWriterExt};

const IDENT: &CStr = c"obd2";

pub(crate) fn subscriber() -> impl Subscriber + Send + Sync + 'static {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("obd2=info,obd2::rpc=debug"));

    // Keep stderr alongside syslog so the console still shows progress when the
    // dashboard starts before the syslog daemon is reachable.
    let writer = match Syslog::new(IDENT, Options::LOG_PID, Facility::User) {
        Some(syslog) => BoxMakeWriter::new(syslog.and(io::stderr)),
        None => BoxMakeWriter::new(io::stderr),
    };

    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false)
        .with_timer(tracing_subscriber::fmt::time::Uptime::default())
        .with_writer(writer)
        .finish()
}
