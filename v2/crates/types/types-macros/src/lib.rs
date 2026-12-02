//! Derive shims for the `types` crate.
//!
//! `types` re-exports these through its `macros` module so its sources never
//! name `defmt` directly. When `types` is built with the `defmt` feature the
//! real `defmt::Format` derive is used instead and this crate contributes
//! nothing.

use proc_macro::TokenStream;

/// No-op stand-in for `defmt::Format`.
///
/// Expands to nothing: the types keep their `Debug` derive, which is all any
/// non-defmt consumer (dashboard, simulator) needs.
#[proc_macro_derive(Format)]
pub fn format_noop(_input: TokenStream) -> TokenStream {
    TokenStream::new()
}
