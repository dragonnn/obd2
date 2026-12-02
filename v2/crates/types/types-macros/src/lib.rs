//! Derive shims for the `types` crate.
//!
//! `types` re-exports these through its `macros` module so its sources never
//! name `defmt` directly. When `types` is built with the `defmt` feature the
//! real `defmt::Format` derive is used instead and this crate contributes
//! nothing.

use proc_macro::TokenStream;
use quote::quote;
use syn::{Data, DeriveInput, Fields, Ident, parse_macro_input};

/// No-op stand-in for `defmt::Format`.
///
/// Expands to nothing: the types keep their `Debug` derive, which is all any
/// non-defmt consumer (dashboard, simulator) needs.
#[proc_macro_derive(Format)]
pub fn format_noop(_input: TokenStream) -> TokenStream {
    TokenStream::new()
}

/// Generates debug-view accessors so PID payloads never have their fields
/// listed by hand a second time.
///
/// On a struct with named fields it generates:
///
/// ```ignore
/// pub fn debug_fields(&self) -> Vec<(&'static str, String)>
/// ```
///
/// pairing every field's name with its `Debug` rendering.
///
/// On an enum whose variants each hold exactly one field (like `Pid`), it
/// generates `debug_fields()` delegating to the payload's own
/// `debug_fields()`, plus `debug_name()` returning the variant name.
#[proc_macro_derive(DebugFields)]
pub fn debug_fields(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    let name = &input.ident;

    let expanded = match &input.data {
        Data::Struct(s) => struct_impl(name, &s.fields),
        Data::Enum(e) => {
            let variants = e.variants.iter().map(|v| {
                let fields = match &v.fields {
                    Fields::Unnamed(u) => &u.unnamed,
                    _ => {
                        return syn::Error::new_spanned(
                            &v.fields,
                            "DebugFields enum variants must hold exactly one field",
                        )
                        .to_compile_error()
                        .into();
                    }
                };
                if fields.len() != 1 {
                    return syn::Error::new_spanned(
                        &v.fields,
                        "DebugFields enum variants must hold exactly one field",
                    )
                    .to_compile_error()
                    .into();
                }
                let variant = &v.ident;
                quote! {
                    Self::#variant(value) => value.debug_fields(),
                }
            });
            let names = e.variants.iter().map(|v| {
                let variant = &v.ident;
                let text = variant.to_string();
                quote! { Self::#variant(_) => #text, }
            });
            quote! {
                impl #name {
                    /// The variant name, for the debug view.
                    pub fn debug_name(&self) -> &'static str {
                        match self { #(#names)* }
                    }

                    /// The payload's fields, see [`Self::debug_name`].
                    pub fn debug_fields(&self) -> ::alloc::vec::Vec<(&'static str, ::alloc::string::String)> {
                        match self { #(#variants)* }
                    }
                }
            }
        }
        Data::Union(u) => {
            return syn::Error::new_spanned(&u.union_token, "DebugFields does not support unions")
                .to_compile_error()
                .into();
        }
    };
    expanded.into()
}

fn struct_impl(name: &Ident, fields: &Fields) -> proc_macro2::TokenStream {
    let named = match fields {
        Fields::Named(named) => &named.named,
        _ => {
            return syn::Error::new_spanned(fields, "DebugFields requires named fields")
                .to_compile_error();
        }
    };

    let pushes = named.iter().map(|f| {
        let ident = f.ident.as_ref().unwrap();
        quote! {
            fields.push((stringify!(#ident), ::alloc::format!("{:?}", self.#ident)));
        }
    });

    quote! {
        impl #name {
            /// Every field as a (name, formatted value) pair, for the debug view.
            pub fn debug_fields(&self) -> ::alloc::vec::Vec<(&'static str, ::alloc::string::String)> {
                #[allow(unused_mut)]
                let mut fields = ::alloc::vec::Vec::new();
                #(#pushes)*
                fields
            }
        }
    }
}
