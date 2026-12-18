use std::collections::VecDeque;
use std::ffi::CStr;
use std::io;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use syslog_tracing::{Facility, Options, Syslog};
use tracing::{Event, Subscriber};
use tracing_subscriber::fmt::format::{DefaultFields, FormatFields, Writer};
use tracing_subscriber::fmt::writer::{BoxMakeWriter, MakeWriterExt};
use tracing_subscriber::layer::{Context, SubscriberExt};
use tracing_subscriber::{EnvFilter, Layer};

use crate::LogEntry;

const IDENT: &CStr = c"obd2";
const LOG_CAPACITY: usize = 100;

#[derive(Clone)]
pub(crate) struct LogBuffer {
    start: Instant,
    history: Arc<Mutex<History>>,
}

struct History {
    entries: VecDeque<LogEntry>,
    changed: bool,
}

impl LogBuffer {
    pub(crate) fn new() -> Self {
        Self {
            start: Instant::now(),
            history: Arc::new(Mutex::new(History {
                entries: VecDeque::with_capacity(LOG_CAPACITY),
                changed: false,
            })),
        }
    }

    // The UI is the only reader. Skip rebuilding its model on idle ticks.
    pub(crate) fn snapshot_if_changed(&self) -> Option<Vec<LogEntry>> {
        let mut history = self.history.lock().unwrap();
        if !history.changed {
            return None;
        }
        history.changed = false;
        Some(history.entries.iter().cloned().collect())
    }
}

impl<S: Subscriber> Layer<S> for LogBuffer {
    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        // Format outside the lock, including structured fields such as %error.
        let mut message = String::new();
        let _ = DefaultFields::new().format_fields(Writer::new(&mut message), event);
        let meta = event.metadata();
        let secs = self.start.elapsed().as_secs();
        let entry = LogEntry {
            uptime: format!("{:02}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60).into(),
            level: meta.level().as_str().into(),
            source: meta.target().rsplit("::").next().unwrap_or_default().into(),
            message: message.into(),
        };
        let mut history = self.history.lock().unwrap();
        if history.entries.len() == LOG_CAPACITY {
            history.entries.pop_back();
        }
        history.entries.push_front(entry);
        history.changed = true;
    }
}

pub(crate) fn subscriber(logs: LogBuffer) -> impl Subscriber + Send + Sync + 'static {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("obd2=info"));

    // Keep stderr alongside syslog so the console still shows progress when the
    // dashboard starts before the syslog daemon is reachable.
    let writer = match Syslog::new(IDENT, Options::LOG_PID, Facility::User) {
        Some(syslog) => BoxMakeWriter::new(syslog.and(io::stderr)),
        None => BoxMakeWriter::new(io::stderr),
    };

    filtered_subscriber(logs, filter, writer)
}

fn filtered_subscriber(
    logs: LogBuffer,
    filter: EnvFilter,
    writer: BoxMakeWriter,
) -> impl Subscriber + Send + Sync + 'static {
    let output = tracing_subscriber::fmt::layer()
        .with_ansi(false)
        .with_timer(tracing_subscriber::fmt::time::Uptime::default())
        .with_writer(writer);

    tracing_subscriber::registry()
        .with(output)
        .with(logs)
        .with(filter)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logs_follow_the_shared_level_and_target_overrides() {
        let logs = LogBuffer::new();
        let subscriber = filtered_subscriber(
            logs.clone(),
            EnvFilter::new("obd2=info,obd2::rpc=trace"),
            BoxMakeWriter::new(io::sink),
        );
        tracing::subscriber::with_default(subscriber, || {
            debug!(target: "obd2::wifi", "filtered out");
            info!(target: "obd2::wifi", "Connected");
            trace!(target: "obd2::rpc", id = 42, "Answered host probe");
            warn!(target: "other", "unrelated");
        });

        let entries = logs.snapshot_if_changed().unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[1].message, "Connected");
        assert_eq!(entries[0].level, "TRACE");
        assert_eq!(entries[0].source, "rpc");
        assert_eq!(entries[0].message, "Answered host probe id=42");
        assert!(logs.snapshot_if_changed().is_none());
    }

    #[test]
    fn keeps_the_latest_events_across_refreshes_in_newest_first_order() {
        let logs = LogBuffer::new();
        let subscriber = tracing_subscriber::registry().with(logs.clone());
        tracing::subscriber::with_default(subscriber, || {
            for id in 0..LOG_CAPACITY {
                info!("{id}");
            }
            assert_eq!(logs.snapshot_if_changed().unwrap().len(), LOG_CAPACITY);
            warn!("newest");
        });

        let entries = logs.snapshot_if_changed().unwrap();
        assert_eq!(entries.len(), LOG_CAPACITY);
        assert_eq!(entries[0].level, "WARN");
        assert_eq!(entries[0].message, "newest");
        assert_eq!(entries.last().unwrap().message, "1");
    }
}
