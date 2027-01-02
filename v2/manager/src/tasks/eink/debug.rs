//! A stalled RTT reader is a hint, not a direct measurement of SWD power requests.

#[derive(Default)]
pub(super) struct DebugMonitor {
    pending: Option<(u32, u64)>,
}

impl DebugMonitor {
    #[cfg(target_os = "none")]
    pub fn label(&mut self) -> &'static str {
        use core::sync::atomic::{AtomicU32, Ordering};

        // SEGGER RTT control block through the first up channel's cursors.
        // defmt-rtt exports the symbol but keeps its Rust types private.
        #[repr(C)]
        struct Rtt {
            id: [u8; 16],
            up_count: u32,
            down_count: u32,
            name: u32,
            buffer: u32,
            size: u32,
            write: AtomicU32,
            read: AtomicU32,
        }
        unsafe extern "C" {
            static _SEGGER_RTT: Rtt;
        }

        // SAFETY: defmt-rtt provides this repr(C) layout on the 32-bit nRF.
        // Only sample the two atomic cursors; the probe owns the read cursor.
        let (read, write) =
            unsafe { (_SEGGER_RTT.read.load(Ordering::Relaxed), _SEGGER_RTT.write.load(Ordering::Relaxed)) };
        self.observe(
            cortex_m::peripheral::DCB::is_debugger_attached(),
            read,
            write,
            embassy_time::Instant::now().as_millis(),
        )
    }

    pub(super) fn observe(&mut self, debug_enabled: bool, read: u32, write: u32, now_ms: u64) -> &'static str {
        if !debug_enabled || read == write {
            self.pending = None;
            return if debug_enabled { "DBG" } else { "" };
        }
        // Nonblocking defmt-rtt wraps and overwrites unread logs. Watch the reader, not fullness.
        if let Some((previous, since)) = self.pending
            && read == previous
        {
            return if now_ms - since >= 10_000 { "DRT" } else { "DBG" };
        }
        self.pending = Some((read, now_ms));
        "DBG"
    }
}
