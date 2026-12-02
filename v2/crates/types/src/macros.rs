//! Single place where `types` reaches for logging/formatting facilities.
//!
//! With the `defmt` feature (default) the real defmt macros and the
//! `defmt::Format` derive are re-exported, so embedded consumers behave
//! exactly as before. Without it, `Format` becomes a no-op derive from
//! `types-macros`, `unwrap!` expands to `.expect(...)` and the log macros
//! come from `tracing` (feature `tracing`) or expand to nothing, so std
//! consumers (dashboard, simulator) never link defmt.
//!
//! The `macro_rules!` defined here are textually scoped crate-wide via the
//! `#[macro_use]` on this module in `lib.rs`.

#![allow(unused_macros)] // call sites may not use every level in every feature combo

#[cfg(feature = "defmt")]
pub use defmt::*;

#[cfg(not(feature = "defmt"))]
pub use types_macros::Format;

pub use types_macros::DebugFields;

#[cfg(all(not(feature = "defmt"), feature = "tracing"))]
pub use tracing::{debug, error, info, trace, warn};

#[cfg(not(feature = "defmt"))]
macro_rules! unwrap {
    ($e:expr $(,)?) => {
        $e.expect(concat!("unwrap failed: ", stringify!($e)))
    };
    ($e:expr, $($arg:tt)*) => {
        $e.expect(concat!("unwrap failed: ", stringify!($e)))
    };
}

// Neither `defmt` nor `tracing`: keep the crate building with logging elided.
// Textually scoped crate-wide via `#[macro_use]` in `lib.rs` (an explicit
// `use` of `warn` would clash with the builtin `#[warn]` attribute).
#[cfg(all(not(feature = "defmt"), not(feature = "tracing")))]
macro_rules! trace {
    ($($arg:tt)*) => {};
}
#[cfg(all(not(feature = "defmt"), not(feature = "tracing")))]
macro_rules! debug {
    ($($arg:tt)*) => {};
}
#[cfg(all(not(feature = "defmt"), not(feature = "tracing")))]
macro_rules! info {
    ($($arg:tt)*) => {};
}
#[cfg(all(not(feature = "defmt"), not(feature = "tracing")))]
macro_rules! warn {
    ($($arg:tt)*) => {};
}
#[cfg(all(not(feature = "defmt"), not(feature = "tracing")))]
macro_rules! error {
    ($($arg:tt)*) => {};
}
