// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! Optional literal slots for nori's local debug builds. Only expression values
//! belong here. Patterns, resource IDs, field offsets and array lengths stay in Rust.

use super::{ident, rust_primitive_type};
use crate::expression_types::EasingCurve;
use crate::langtype::{EnumerationValue, Type};
use crate::llr::Expression;
use crate::sorted_map::SortedMap as BTreeMap;
use proc_macro2::{Literal, TokenStream};
use quote::{format_ident, quote};
use std::cell::RefCell;

#[derive(Default)]
pub struct LiteralTable {
    pub numbers: Vec<f64>,
    pub texts: Vec<String>,
    pub choices: Vec<usize>,
    pub curves: Vec<EasingCurve>,
    enum_readers: BTreeMap<String, TokenStream>,
}

std::thread_local! {
    static TABLE: RefCell<Option<LiteralTable>> = const { RefCell::new(None) };
}

/// slint-build calls generate synchronously and owns the compiler configuration.
/// Scope collection to that call, restoring the caller's state even on unwinding.
pub fn with_literal_table<T>(generate: impl FnOnce() -> T) -> (T, LiteralTable) {
    struct Restore(Option<LiteralTable>);
    impl Drop for Restore {
        fn drop(&mut self) {
            TABLE.set(self.0.take());
        }
    }
    let _restore = Restore(TABLE.replace(Some(LiteralTable::default())));
    let result = generate();
    (result, TABLE.take().unwrap())
}

fn push<T>(values: &mut Vec<T>, value: T) -> Literal {
    let index = values.len();
    values.push(value);
    Literal::usize_unsuffixed(index)
}

pub(super) fn number(n: f64, target: &Type) -> Option<TokenStream> {
    TABLE.with_borrow_mut(|table| {
        let slot = push(&mut table.as_mut()?.numbers, n);
        Some(match target {
            Type::Int32 => quote!(nori_i32(#slot)),
            Type::Duration => quote!(nori_i64(#slot)),
            _ => quote!(nori_f32(#slot)),
        })
    })
}

pub(super) fn expression(expr: &Expression) -> Option<TokenStream> {
    TABLE.with_borrow_mut(|table| {
        let table = table.as_mut()?;
        Some(match expr {
            Expression::NumberLiteral(n) => {
                let slot = push(&mut table.numbers, *n);
                quote!(nori_f64(#slot))
            }
            Expression::StringLiteral(s) => {
                let slot = push(&mut table.texts, s.to_string());
                quote!(nori_text(#slot))
            }
            Expression::BoolLiteral(b) => {
                let slot = push(&mut table.choices, usize::from(*b));
                quote!(nori_bool(#slot))
            }
            Expression::EasingCurve(curve) => {
                let slot = push(&mut table.curves, curve.clone());
                quote!(nori_curve(#slot))
            }
            Expression::EnumerationValue(value) => {
                let slot = push(&mut table.choices, value.value);
                let en = &value.enumeration;
                let reader = format_ident!("nori_enum_{}", ident(&en.name));
                table.enum_readers.entry(reader.to_string()).or_insert_with(|| {
                    let ty = rust_primitive_type(&Type::Enumeration(en.clone())).unwrap();
                    let arms = (0..en.values.len()).map(|value| {
                        let variant = EnumerationValue { enumeration: en.clone(), value };
                        let name = ident(&variant.to_pascal_case());
                        quote!(#value => #ty::#name,)
                    });
                    quote! {
                        fn #reader(slot: usize) -> #ty {
                            match nori_choice(slot) { #(#arms)* _ => unreachable!() }
                        }
                    }
                });
                quote!(#reader(#slot))
            }
            _ => return None,
        })
    })
}

pub(super) fn readers() -> Option<TokenStream> {
    TABLE.with_borrow(|table| {
        let enums = table.as_ref()?.enum_readers.values();
        Some(quote! { use crate::nori_literals::*; #(#enums)* })
    })
}
