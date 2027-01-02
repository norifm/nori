// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

// cSpell: ignore conv gdata powf punct vref rescope rfold updt écran

/*! module for the Rust code generator

Some convention used in the generated code:
 - `_self` is of type `Pin<&ComponentType>`  where ComponentType is the type of the generated sub component,
   this is existing for any evaluation of a binding
 - `self_rc` is of type `VRc<ItemTreeVTable, ComponentType>` or `Rc<ComponentType>` for globals
   this is usually a local variable to the init code that shouldn't be relied upon by the binding code.
*/

use super::accessor_names::{self, AccessorKind};
use crate::CompilerConfiguration;
use crate::builtin_functions::BuiltinFunction;
use crate::diagnostics::SourceLocation;
use crate::expression_types::{EasingCurve, MinMaxOp, OperatorClass, Orientation};
use crate::langtype::{Enumeration, EnumerationValue, Struct, StructName, Type};
use crate::llr::{
    self, ArrayOutput, CROSS_WIDTH_LOCAL, EvaluationContext as llr_EvaluationContext,
    EvaluationScope, Expression, GRID_MEASURE_CHILD_INDEX_LOCAL, GRID_MEASURE_REPEATER_INDEX_LOCAL,
    MEASURE_KNOWN_W_LOCAL, ParentScope, RadialGradientShape, TypeResolutionContext as _,
};
use crate::object_tree::Document;
use crate::sorted_map::SortedMap as BTreeMap;
use crate::source_path::SourcePath;
use crate::typeloader::LibraryInfo;
use itertools::Either;
use proc_macro2::{Ident, TokenStream, TokenTree};
use quote::{format_ident, quote};
use smol_str::SmolStr;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::str::FromStr;

#[path = "rust_literals.rs"]
pub mod literals;

#[derive(Clone)]
struct RustGeneratorContext {
    /// Path to the SharedGlobals structure that contains the global and the WindowAdapter
    global_access: TokenStream,
}

type EvaluationContext<'a> = llr_EvaluationContext<'a, RustGeneratorContext>;

pub fn ident(ident: &str) -> proc_macro2::Ident {
    match ident {
        // These keywords can't be raw identifiers
        "self" | "Self" | "super" | "crate" => format_ident!("{}_", ident),
        // No keyword contains `_`
        _ if ident.contains('-') => format_ident!("{}", ident.replace('-', "_")),
        _ => format_ident!("r#{}", ident),
    }
}

pub fn parse_rust_module(module: &str) -> std::io::Result<TokenStream> {
    use syn::parse::Parser;
    use syn::punctuated::Punctuated;

    // Not `syn::Path`: its generic arguments bring the destructors of all of syn's types and
    // expressions. An identifier can't be a keyword, which leaves out `crate`, `self` and `super`.
    let path = Punctuated::<Ident, syn::Token![::]>::parse_separated_nonempty
        .parse_str(module)
        .map_err(|error| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("Invalid rust_module {module:?}: {error}"),
            )
        })?;
    Ok(quote!(#path))
}

#[test]
fn rust_module_paths() {
    for (module, expected) in [
        ("backend", "backend"),
        ("backend::ui", "backend :: ui"),
        ("backend::ui::widgets", "backend :: ui :: widgets"),
        (" foo  ::  bar ", "foo :: bar"),
        ("foo\n::\nbar", "foo :: bar"),
        ("backend::r#type", "backend :: r#type"),
        ("backend /* comment */ :: ui", "backend :: ui"),
        ("backend::écran", "backend :: écran"),
    ] {
        assert_eq!(parse_rust_module(module).unwrap().to_string(), expected, "{module:?}");
    }

    for module in [
        "",
        " ",
        "🍰🍔🍕",
        "not _ valid _ code",
        "backend-ui",
        "backend::type",
        "backend::",
        "backend::::ui",
        "backend<T>",
        "backend::<T>::ui",
        "backend::ui()",
        "::backend::ui",
        "crate::backend",
        "self::backend",
        "super::backend",
        "Self::backend",
        "backend::crate",
        "backend::self",
        "backend::super",
        "backend::Self",
        "r#self::ui",
    ] {
        let error = parse_rust_module(module).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput, "{module:?}");
        assert!(error.to_string().contains("Invalid rust_module"), "{module:?}: {error}");
    }
}

pub(super) fn library_symbol_path(library_info: &LibraryInfo, symbol: Ident) -> TokenStream {
    let package = ident(&library_info.package);
    let module = library_info.module.as_ref().map(|module| quote!(#module::));
    quote!(#package::#module #symbol)
}

/// Returns the identifier used for the Property<()> that tracks when a
/// callback handler is changed from native code.
fn callback_tracker_ident(callback_name: &str) -> proc_macro2::Ident {
    format_ident!("callback_tracker_{}", callback_name.replace('-', "_"))
}

impl quote::ToTokens for Orientation {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        let tks = match self {
            Orientation::Horizontal => {
                quote!(sp::Orientation::Horizontal)
            }
            Orientation::Vertical => {
                quote!(sp::Orientation::Vertical)
            }
        };
        tokens.extend(tks);
    }
}

pub fn rust_primitive_type(ty: &Type) -> Option<proc_macro2::TokenStream> {
    match ty {
        Type::Void => Some(quote!(())),
        Type::Int32 => Some(quote!(i32)),
        Type::Float32 => Some(quote!(f32)),
        Type::String => Some(quote!(sp::SharedString)),
        Type::Color => Some(quote!(sp::Color)),
        Type::DataTransfer => Some(quote!(sp::DataTransfer)),
        Type::Easing => Some(quote!(sp::EasingCurve)),
        Type::MouseCursor => Some(quote!(sp::MouseCursorInner)),
        Type::ComponentFactory => Some(quote!(slint::ComponentFactory)),
        Type::Duration => Some(quote!(i64)),
        Type::Angle => Some(quote!(f32)),
        Type::PhysicalLength => Some(quote!(sp::Coord)),
        Type::LogicalLength => Some(quote!(sp::Coord)),
        Type::Rem => Some(quote!(f32)),
        Type::Percent => Some(quote!(f32)),
        Type::Bool => Some(quote!(bool)),
        Type::Image => Some(quote!(sp::Image)),
        Type::StyledText => Some(quote!(sp::StyledText)),
        Type::Struct(s) => {
            struct_name_to_tokens(&s.name).or_else(|| {
                let elem =
                    s.fields.values().map(rust_primitive_type).collect::<Option<Vec<_>>>()?;
                // This will produce a tuple
                Some(quote!((#(#elem,)*)))
            })
        }
        Type::Array(o) => {
            let inner = rust_primitive_type(o)?;
            Some(quote!(sp::ModelRc<#inner>))
        }
        Type::Enumeration(e) => {
            let i = ident(&e.name);
            if e.node.is_some() { Some(quote!(#i)) } else { Some(quote!(sp::#i)) }
        }
        Type::Keys => Some(quote!(sp::Keys)),
        Type::Brush => Some(quote!(slint::Brush)),
        Type::ArrayOfCoord => Some(quote!(sp::SharedVector<sp::Coord>)),
        Type::ArrayOfU16 => Some(quote!(sp::SharedVector<u16>)),
        _ => None,
    }
}

/// Tokens evaluating to `Option<SharedString>`: the value expression encoded per
/// `i_slint_core::debug_info`, or `None` for a type without a debug encoding.
fn element_testable_property_value_tokens(
    ty: &Type,
    value: proc_macro2::TokenStream,
) -> Option<proc_macro2::TokenStream> {
    Some(match ty {
        Type::Bool => quote!(sp::Some(sp::debug_info::format_bool(#value))),
        Type::Int32 | Type::Duration => {
            quote!(sp::Some(sp::debug_info::format_integer(#value as i64)))
        }
        Type::Float32
        | Type::Angle
        | Type::Percent
        | Type::Rem
        | Type::PhysicalLength
        | Type::LogicalLength => quote!(sp::Some(sp::debug_info::format_float(#value as f32))),
        Type::String => quote!(sp::Some(#value)),
        Type::Color => quote!(sp::Some(sp::debug_info::format_color(#value))),
        Type::Brush => quote!(sp::debug_info::format_brush(&(#value))),
        Type::Enumeration(e) => {
            let enum_ty = rust_primitive_type(ty)?;
            let arms = e.values.iter().enumerate().map(|(value, s)| {
                let variant =
                    ident(&EnumerationValue { value, enumeration: e.clone() }.to_pascal_case());
                let s = s.as_str();
                quote!(#enum_ty::#variant => #s,)
            });
            // The catch-all arm covers non_exhaustive builtin enums; an enum value
            // is never an empty string.
            quote!({
                let value_name = match #value { #(#arms)* _ => "" };
                if value_name.is_empty() { sp::None } else { sp::Some(value_name.into()) }
            })
        }
        _ => return None,
    })
}

fn rust_property_type(ty: &Type) -> Option<proc_macro2::TokenStream> {
    match ty {
        Type::LogicalLength => Some(quote!(sp::LogicalLength)),
        Type::Easing => Some(quote!(sp::EasingCurve)),
        Type::MouseCursor => Some(quote!(sp::MouseCursorInner)),
        _ => rust_primitive_type(ty),
    }
}

fn primitive_property_value(ty: &Type, property_accessor: MemberAccess) -> TokenStream {
    match (ty, property_accessor, rust_property_type(ty)) {
        (Type::LogicalLength, MemberAccess::Place(place), _) => quote!(sp::length(&#place)),
        (Type::LogicalLength, MemberAccess::ParentPlace(parent, suffix), Some(ty)) => {
            let field = parent.field(&suffix, &ty);
            quote!(sp::parent_length(#field))
        }
        (_, MemberAccess::ParentPlace(parent, suffix), Some(rust_ty)) => {
            let field = parent.field(&suffix, &rust_ty);
            quote!(sp::parent_field::<#rust_ty, _>(#field))
        }
        (_, property_accessor, _) => {
            primitive_value_from_property_value(ty, property_accessor.get_property())
        }
    }
}

fn primitive_value_from_property_value(ty: &Type, value: TokenStream) -> TokenStream {
    match ty {
        Type::LogicalLength => quote!(#value.get()),
        _ => value,
    }
}

fn set_primitive_property_value(ty: &Type, value_expression: TokenStream) -> TokenStream {
    match ty {
        Type::LogicalLength => {
            let rust_ty = rust_primitive_type(ty).unwrap_or(quote!(_));
            quote!(sp::LogicalLength::new(#value_expression as #rust_ty))
        }
        _ => value_expression,
    }
}

/// Compile `expr` to a value of the type [`rust_primitive_type`] gives for `target`, for a place
/// that needs no parentheses around it.
///
/// Casts and parentheses are not free: rustc checks each cast, and looks at each pair of
/// parentheses. Most values are of the right type, or are numbers that can be written as such.
fn compile_as(expr: &Expression, target: &Type, ctx: &EvaluationContext) -> TokenStream {
    let ty = expr.ty(ctx);
    let to_number = target.as_unit_product().is_some();
    if matches!(ty, Type::Invalid) || to_number != ty.as_unit_product().is_some() {
        let value = compile_expression_to_value(expr, ctx);
        return quote!((#value) as _);
    }
    if !to_number {
        return match expr {
            Expression::Condition { .. } => compile_condition(expr, Some(target), ctx),
            _ => without_parentheses(compile_expression_to_value(expr, ctx)),
        };
    }
    let rust_ty = rust_primitive_type(target);
    match expr {
        Expression::NumberLiteral(n) if rust_ty.is_some() => {
            if let Some(literal) = number_literal(*n, target) {
                return literal;
            }
        }
        Expression::Condition { .. } => return compile_condition(expr, Some(target), ctx),
        Expression::PropertyReference(_)
            if rust_ty.as_ref().map(TokenStream::to_string)
                == rust_primitive_type(&ty).as_ref().map(TokenStream::to_string) =>
        {
            return without_parentheses(compile_expression_to_value(expr, ctx));
        }
        _ => (),
    }
    let value = compile_expression_to_value(expr, ctx);
    let value = if single_token(&value) { value } else { quote!((#value)) };
    let rust_ty = rust_ty.unwrap_or_else(|| quote!(_));
    quote!(#value as #rust_ty)
}

/// `n` as a literal of the number type `ty`, unless it takes a conversion.
fn number_literal(n: f64, ty: &Type) -> Option<TokenStream> {
    if let Some(slot) = literals::number(n, ty) {
        return Some(slot);
    }
    let literal = match ty {
        Type::Int32 | Type::Duration => {
            let integer = n as i32;
            if f64::from(integer) != n {
                return None;
            }
            proc_macro2::Literal::i32_unsuffixed(integer.checked_abs()?)
        }
        _ => {
            let n = n as f32;
            if !n.is_finite() {
                return None;
            }
            proc_macro2::Literal::f32_unsuffixed(n.abs())
        }
    };
    Some(if n.is_sign_negative() { quote!(-#literal) } else { quote!(#literal) })
}

/// Like [`compile_as`], for the type of the Rust property of type `target`.
fn compile_as_property(expr: &Expression, target: &Type, ctx: &EvaluationContext) -> TokenStream {
    let value = compile_as(expr, target, ctx);
    match target {
        Type::LogicalLength => quote!(sp::LogicalLength::new(#value)),
        _ => value,
    }
}

/// `value` without the parentheses around it, if it means the same at the start of a statement.
fn without_parentheses(mut value: TokenStream) -> TokenStream {
    loop {
        let mut tokens = value.clone().into_iter();
        let (Some(TokenTree::Group(group)), None) = (tokens.next(), tokens.next()) else {
            return value;
        };
        let content = group.stream();
        let is_comma = |t: &TokenTree| matches!(t, TokenTree::Punct(p) if p.as_char() == ',');
        if group.delimiter() != proc_macro2::Delimiter::Parenthesis
            || content.is_empty()
            || content.clone().into_iter().any(|t| is_comma(&t))
            || !is_whole_statement(&content)
        {
            return value;
        }
        value = content;
    }
}

/// Whether a statement that starts with `value` does not end within it: one that starts with a
/// block does at the end of that block.
fn is_whole_statement(value: &TokenStream) -> bool {
    let mut tokens = value.clone().into_iter().peekable();
    let starts_block = match tokens.peek() {
        Some(TokenTree::Ident(i)) => ["if", "match", "unsafe", "loop"].iter().any(|k| i == k),
        Some(TokenTree::Group(group)) => group.delimiter() == proc_macro2::Delimiter::Brace,
        _ => false,
    };
    if !starts_block {
        return true;
    }
    while let Some(token) = tokens.next() {
        let is_block = matches!(&token, TokenTree::Group(group)
            if group.delimiter() == proc_macro2::Delimiter::Brace);
        let goes_on = tokens.peek().is_none_or(|t| matches!(t, TokenTree::Ident(i) if i == "else"));
        if is_block && !goes_on {
            return false;
        }
    }
    true
}

/// Generate the rust code for the given component.
pub fn generate(
    doc: &Document,
    compiler_config: &CompilerConfiguration,
) -> std::io::Result<TokenStream> {
    if let Some(module) = &compiler_config.rust_module {
        parse_rust_module(module)?;
    }
    if std::env::var("SLINT_LIVE_PREVIEW").is_ok() {
        return super::rust_live_preview::generate(doc, compiler_config);
    }

    // A previous failed expansion on this thread must never supply offsets or
    // parent accessors to an unrelated invocation of the generator.
    FIELD_OFFSETS.take();
    PARENT_ACCESSORS.take();
    ITEM_TREES.take();

    let module_header = generate_module_header();

    let library_imports = {
        let doc_used_types = doc.used_types.borrow();
        doc_used_types
            .library_types_imports
            .iter()
            .map(|(symbol, library_info)| {
                let symbol_path = library_symbol_path(library_info, ident(symbol));
                quote!(
                    pub use #symbol_path;
                )
            })
            .chain(doc_used_types.library_global_imports.iter().map(|(symbol, library_info)| {
                let symbol_path = library_symbol_path(library_info, ident(symbol));
                let inner_symbol_name = smol_str::format_smolstr!("Inner{}", symbol);
                let inner_symbol_path =
                    library_symbol_path(library_info, ident(&inner_symbol_name));
                quote!(pub use #symbol_path, #inner_symbol_path;)
            }))
            .collect::<Vec<_>>()
    };

    let llr = crate::llr::lower_to_item_tree::lower_to_item_tree(doc, compiler_config);

    if llr.public_components.is_empty() {
        return Ok(Default::default());
    }

    let inner_module = generate_types(&doc.used_types.borrow().structs_and_enums, &llr);

    // Each sub-component in its own module: rustc doesn't split a module into several codegen
    // units, so with incremental compilation one change would rebuild all of them.
    let sub_compos = llr
        .used_sub_components
        .iter()
        .map(|sub_compo| {
            let module = format_ident!("sc_{}", ident(&llr.sub_components[*sub_compo].name));
            let code = generate_sub_component(*sub_compo, &llr, None, false);
            quote!(mod #module { use super::*; #code } use #module::*;)
        })
        .collect::<Vec<_>>();
    let public_components =
        llr.public_components.iter().map(|p| generate_public_component(p, &llr, compiler_config));

    let popup_menu =
        llr.popup_menu.as_ref().map(|p| generate_item_tree(&p.item_tree, &llr, None, None, true));

    let mut global_exports = Vec::<TokenStream>::new();
    if let Some(library_name) = &compiler_config.library_name {
        // Building as a library, SharedGlobals needs to be exported
        let ident = format_ident!("{}SharedGlobals", library_name);
        global_exports.push(quote!(SharedGlobals as #ident));
    }
    let globals =
        llr.globals.iter_enumerated().filter(|(_, glob)| glob.must_generate()).map(
            |(idx, glob)| generate_global(idx, glob, &llr, compiler_config, &mut global_exports),
        );
    let library_globals_getters = llr
        .globals
        .iter_enumerated()
        .filter(|(_, glob)| glob.from_library)
        .map(|(_idx, glob)| generate_global_getters(glob, &llr));
    let shared_globals = generate_shared_globals(doc, &llr, compiler_config);
    let globals_ids = llr.globals.iter().filter(|glob| glob.exported).flat_map(|glob| {
        std::iter::once(ident(&glob.name)).chain(glob.aliases.iter().map(|x| ident(x)))
    });
    let compo_ids = llr.public_components.iter().map(|c| ident(&c.name));

    let resource_symbols = generate_resources(doc);
    // The inner module was meant to be internal private, but projects have been reaching into it
    // so we can't change the name of this module
    let generated_mod = doc
        .last_exported_component()
        .map(|c| format_ident!("slint_generated{}", ident(&c.id)))
        .unwrap_or_else(|| format_ident!("slint_generated"));

    let (type_reexports, deprecated_type_exports) = type_exports(&llr, &generated_mod);

    #[cfg(not(feature = "bundle-translations"))]
    let translations = quote!();
    #[cfg(feature = "bundle-translations")]
    let translations = llr.translations.as_ref().map(|t| generate_translations(t, &llr));

    // The iterators above are lazy: what they generate has to come before the accessors it uses.
    let globals = quote!(#(#globals)*);
    let public_components = quote!(#(#public_components)*);
    let popup_menu =
        popup_menu.map(|code| quote!(mod popup_menu { use super::*; #code } use popup_menu::*;));
    let item_trees = take_item_trees();
    let parent_accessors = generate_parent_accessors(&llr);
    let field_offsets = generate_field_offsets(&llr);
    let literal_readers = literals::readers();

    Ok(quote! {
        mod #generated_mod {
            #module_header
            #literal_readers
            #(#library_imports)*
            #inner_module
            #globals
            #(#library_globals_getters)*
            #(#sub_compos)*
            #popup_menu
            #public_components
            #item_trees
            #parent_accessors
            #field_offsets
            #shared_globals
            #(#resource_symbols)*
            #translations
        }
        #[allow(unused_imports)]
        pub use #generated_mod::{#(#compo_ids,)* #(#type_reexports,)* #(#globals_ids,)* #(#global_exports,)*};
        #(#deprecated_type_exports)*
        #[allow(unused_imports)]
        pub use slint::{ComponentHandle as _, Global as _, ModelExt as _};
    })
}

/// What the generated module starts with.
///
/// The functions of the module are a single `unsafe` block each, as everything they do with their
/// component or global relies on that being alive and pinned. They either know it from a `Pin`, a
/// handle or a `sp::StrongComponent`, or they are `unsafe` and require it: those that take `&self`,
/// the address of a component or a `sp::This`. Closures are part of the block they are in, functions
/// are not. What they promise to the runtime in turn is in its module `generated_code`.
///
/// Nothing in the blocks is written by the user: the expressions are compiled from Slint. Code of the
/// application only gets in as the handler of a callback, which it passes as a value.
pub(super) fn generate_module_header() -> TokenStream {
    quote! {
        #![allow(non_snake_case, non_camel_case_types)]
        #![allow(unused)]
        #![allow(clippy::all, clippy::pedantic, clippy::nursery)]
        #![allow(unknown_lints, if_let_rescope, tail_expr_drop_order)] // We don't have fancy Drop

        use slint::private_unstable_api::re_exports as sp;
        use sp::{RepeatedItemTree as _, ModelExt as _, Model as _, ItemTree as _};
    }
}

/// Generate the definitions of the structs and enums, as the inner module's token stream.
pub fn generate_types(used_types: &[Type], unit: &llr::CompilationUnit) -> TokenStream {
    let structs_and_enum_def = used_types.iter().filter_map(|ty| match ty {
        Type::Struct(s) => match s.as_ref() {
            the_struct @ Struct { name: StructName::User { .. }, .. } => {
                Some(generate_struct(the_struct, unit))
            }
            _ => None,
        },
        Type::Enumeration(en) => Some(generate_enum(en)),
        _ => None,
    });

    let version_check = format_ident!(
        "VersionCheck_{}_{}_{}",
        env!("CARGO_PKG_VERSION_MAJOR"),
        env!("CARGO_PKG_VERSION_MINOR"),
        env!("CARGO_PKG_VERSION_PATCH"),
    );

    quote! {
        #(#structs_and_enum_def)*
        const _THE_SAME_VERSION_MUST_BE_USED_FOR_THE_COMPILER_AND_THE_RUNTIME : slint::#version_check = slint::#version_check;
    }
}

/// Render the re-exports of [`llr::CompilationUnit::type_exports`]: `pub use` for a type
/// exposed under a name, and a deprecated `pub type` alias for one kept only for backward
/// compatibility. Returns the `pub use` items (spliced into the module's use list) and the
/// deprecated aliases (emitted as standalone items).
pub(super) fn type_exports(
    unit: &llr::CompilationUnit,
    generated_mod: &Ident,
) -> (Vec<TokenStream>, Vec<TokenStream>) {
    let mut reexports = Vec::new();
    let mut deprecated_type_exports = Vec::new();
    for e in &unit.type_exports {
        let exported = ident(&e.exported_name);
        let internal = ident(&e.internal_name);
        if let Some(note) = e.deprecation_note() {
            // A `#[deprecated] pub use` does not warn on use, but a deprecated type alias does.
            deprecated_type_exports.push(quote! {
                #[deprecated(note = #note)]
                #[allow(dead_code, non_camel_case_types)]
                pub type #exported = #generated_mod::#internal;
            });
        } else if e.is_alias() {
            reexports.push(quote!(#internal as #exported));
        } else {
            reexports.push(quote!(#exported));
        }
    }
    (reexports, deprecated_type_exports)
}

fn generate_public_component(
    llr: &llr::PublicComponent,
    unit: &llr::CompilationUnit,
    compiler_config: &CompilerConfiguration,
) -> TokenStream {
    let public_component_id = ident(&llr.name);
    let inner_component_id = inner_component_id(&unit.sub_components[llr.item_tree.root]);

    let component = generate_item_tree(&llr.item_tree, unit, None, None, false);
    // The application can name what is directly in the generated module, and `pub(super)` there is
    // its own module. A component is not for it: with the name it could give it a `Drop` or make it
    // `Unpin`, and move it while it is pinned.
    let component_module = format_ident!("component_{}", public_component_id);
    let component = quote!(
        mod #component_module {
            use super::*;
            #component
        }
        use #component_module::*;
    );

    let ctx = EvaluationContext {
        compilation_unit: unit,
        current_scope: EvaluationScope::SubComponent(llr.item_tree.root, None),
        generator_state: RustGeneratorContext { global_access: quote!(_self.tree_base.globals()) },
        argument_types: &[],
    };

    let property_and_callback_accessors = public_api(
        &llr.public_properties,
        &llr.private_properties,
        quote!(sp::VRc::as_pin_ref(&self.0)),
        &ctx,
    );

    // The SystemTrayIcon native item sits as item 0 of the root sub-component when the
    // public component inherits SystemTrayIcon.
    let tray_field =
        matches!(llr.top_level_type, llr::TopLevelComponentType::SystemTrayIcon).then(|| {
            let tray_item =
                &unit.sub_components[llr.item_tree.root].items[llr::ItemInstanceIdx::from(0usize)];
            debug_assert_eq!(
                tray_item.ty.class_name.as_str(),
                "SystemTrayIcon",
                "TopLevelComponentType::SystemTrayIcon expects the root item to be a SystemTrayIcon"
            );
            ident(&tray_item.name)
        });

    // SystemTrayIcon-rooted components don't have a `WindowAdapter`. Skip the
    // eager creation calls in `new` / `new_with_context` so instantiating
    // a tray doesn't spin up a hidden window adapter as a side effect.
    let (eager_create_window, ensure_tree_instantiated) = match llr.top_level_type {
        llr::TopLevelComponentType::Window => (
            Some(quote!(
                // ensure that the window exist as this point so further call to window() don't panic
                inner.tree_base.globals().window_adapter_ref()?;
            )),
            Some(quote!(
                let window = inner.tree_base.globals().window_adapter_ref()?;
                sp::WindowInner::from_pub(window.window()).ensure_tree_instantiated();
            )),
        ),
        llr::TopLevelComponentType::SystemTrayIcon => (None, None),
    };

    #[cfg(feature = "bundle-translations")]
    let init_bundle_translations = unit.translations.as_ref().map(|_| {
        quote!(
            inner.tree_base.globals().context().set_static_bundled_languages(_SLINT_BUNDLED_TRANSLATIONS);
        )
    });
    #[cfg(not(feature = "bundle-translations"))]
    let init_bundle_translations = quote!();

    let new_with_existing_window_enabled = compiler_config
        .experimental_features
        .contains(crate::ExperimentalFeature::NewWithExistingWindow);

    let new_with_context_vis = new_with_existing_window_enabled.then(|| quote!(pub));

    let new_with_existing_window_impl: Option<TokenStream> = match llr.top_level_type {
        llr::TopLevelComponentType::Window => Some(quote!(
            #[cfg(#new_with_existing_window_enabled)]
            pub fn new_with_existing_window(window: &slint::Window) -> ::core::result::Result<Self, slint::PlatformError> {
                slint::private_unstable_api::ensure_context()?;
                let inner = #inner_component_id::new(sp::WindowInner::from_pub(window).context().clone())?;
                inner.tree_base.globals().create_window_from_existing(window)?;
                #init_bundle_translations
                unsafe { sp::user_init_tree::<SharedGlobals>(&sp::VRc::into_dyn(inner.clone())); }
                #ensure_tree_instantiated
                ::core::result::Result::Ok(Self(inner))
            }
        )),
        llr::TopLevelComponentType::SystemTrayIcon => None,
    };

    // Window-rooted components get the full `ComponentHandle` impl. SystemTrayIcon
    // gets an inherent impl with no `window()` accessor: a tray icon is not a
    // `slint::Window` and the previous accessor's body would panic at runtime.
    let handle_impl = {
        let common = |vis: TokenStream| {
            quote!(
                #vis fn as_weak(&self) -> slint::Weak<Self> {
                    slint::Weak::new(sp::VRc::downgrade(&self.0))
                }

                #vis fn clone_strong(&self) -> Self {
                    Self(self.0.clone())
                }

                #vis fn global<'a, T: slint::Global<'a, Self>>(&'a self) -> T {
                    T::get(&self)
                }
            )
        };
        match llr.top_level_type {
            llr::TopLevelComponentType::Window => {
                let common = common(quote!());
                quote!(
                    impl slint::ComponentHandle for #public_component_id {
                        #common

                        fn run(&self) -> ::core::result::Result<(), slint::PlatformError> {
                            self.show()?;
                            sp::WindowInner::from_pub(self.window()).context().run_event_loop()?;
                            self.hide()?;
                            ::core::result::Result::Ok(())
                        }

                        fn show(&self) -> ::core::result::Result<(), slint::PlatformError> {
                            self.0.tree_base.globals().window_adapter_ref()?.window().show()
                        }

                        fn hide(&self) -> ::core::result::Result<(), slint::PlatformError> {
                            self.0.tree_base.globals().window_adapter_ref()?.window().hide()
                        }

                        fn window(&self) -> &slint::Window {
                            self.0.tree_base.globals().window_adapter_ref().unwrap().window()
                        }
                    }
                )
            }
            llr::TopLevelComponentType::SystemTrayIcon => {
                let tray_field = tray_field.as_ref().unwrap();
                let common = common(quote!(pub));
                // No `run()`: a tray icon doesn't drive the event loop. `show`/`hide`
                // toggle the `visible` property; the platform side of the change
                // tracker turns that into a real show/hide of the OS tray icon.
                quote!(
                    impl #public_component_id {
                        #common

                        pub fn show(&self) -> ::core::result::Result<(), slint::PlatformError> {
                            let _self = sp::VRc::as_pin_ref(&self.0);
                            _self.#tray_field.visible
                                .set(true);
                            ::core::result::Result::Ok(())
                        }

                        pub fn hide(&self) -> ::core::result::Result<(), slint::PlatformError> {
                            let _self = sp::VRc::as_pin_ref(&self.0);
                            _self.#tray_field.visible
                                .set(false);
                            ::core::result::Result::Ok(())
                        }
                    }
                )
            }
        }
    };

    quote!(
        #component
        pub struct #public_component_id(sp::VRc<sp::ItemTreeVTable, #inner_component_id>);

        impl #public_component_id {
            pub fn new() -> ::core::result::Result<Self, slint::PlatformError> {
                Self::new_with_context(slint::private_unstable_api::ensure_context()?)
            }

            #new_with_context_vis fn new_with_context(ctx: sp::SlintContext) -> ::core::result::Result<Self, slint::PlatformError> {
                let inner = #inner_component_id::new(ctx)?;
                #eager_create_window
                #init_bundle_translations
                unsafe { sp::user_init_tree::<SharedGlobals>(&sp::VRc::into_dyn(inner.clone())); }
                #ensure_tree_instantiated
                ::core::result::Result::Ok(Self(inner))
            }

            #new_with_existing_window_impl

            #property_and_callback_accessors
        }

        impl From<#public_component_id> for sp::VRc<sp::ItemTreeVTable, #inner_component_id> {
            fn from(value: #public_component_id) -> Self {
                value.0
            }
        }

        impl slint::StrongHandle for #public_component_id {
            type WeakInner = sp::VWeak<sp::ItemTreeVTable, #inner_component_id>;

            fn upgrade_from_weak_inner(inner: &Self::WeakInner) -> sp::Option<Self> {
                sp::Some(Self(inner.upgrade()?))
            }
        }

        #handle_impl
    )
}

fn generate_shared_globals(
    doc: &Document,
    llr: &llr::CompilationUnit,
    compiler_config: &CompilerConfiguration,
) -> TokenStream {
    let global_names = llr
        .globals
        .iter()
        .filter(|g| g.must_generate())
        .map(|g| format_ident!("global_{}", ident(&g.name)))
        .collect::<Vec<_>>();
    let global_types =
        llr.globals.iter().filter(|g| g.must_generate()).map(global_inner_name).collect::<Vec<_>>();

    let from_library_global_names = llr
        .globals
        .iter()
        .filter(|g| g.from_library)
        .map(|g| format_ident!("global_{}", ident(&g.name)))
        .collect::<Vec<_>>();

    let from_library_global_types =
        llr.globals.iter().filter(|g| g.from_library).map(global_inner_name).collect::<Vec<_>>();
    let apply_constant_scale_factor = compiler_config.const_scale_factor.map(|factor| {
        quote!(sp::WindowInner::from_pub(adapter.window()).set_const_scale_factor(#factor);)
    });

    let library_global_vars = llr
        .globals
        .iter()
        .filter(|g| g.from_library)
        .map(|g| {
            let library_info = doc.library_exports.get(g.name.as_str()).unwrap();
            let shared_globals_var_name =
                format_ident!("library_{}_shared_globals", library_info.name);
            let global_name = format_ident!("global_{}", ident(&g.name));
            quote!( #shared_globals_var_name.#global_name )
        })
        .collect::<Vec<_>>();
    let pub_token = if compiler_config.library_name.is_some() { quote!(pub) } else { quote!() };

    let new_with_existing_window_enabled = compiler_config
        .experimental_features
        .contains(crate::ExperimentalFeature::NewWithExistingWindow);

    let (library_shared_globals_names, library_shared_globals_types): (Vec<_>, Vec<_>) = doc
        .imports
        .iter()
        .filter_map(|import| import.library_info.clone())
        .map(|library_info| {
            let struct_name = format_ident!("{}SharedGlobals", library_info.name);
            let shared_globals_var_name =
                format_ident!("library_{}_shared_globals", library_info.name);
            let shared_globals_type_name = library_symbol_path(&library_info, struct_name);
            (quote!(#shared_globals_var_name), shared_globals_type_name)
        })
        .unzip();

    let needs_window_adapter = llr.needs_window_adapter();

    // `create_window_from_existing` is only invoked from a Window-rooted public component's
    // `new_with_existing_window`. Emit it only when something actually calls it; otherwise
    // `#![deny(warnings)]` builds (e.g. test-driver-rust with `--features build-time`) trip on
    // dead_code. `window_adapter_impl` / `window_adapter_ref` are kept unconditionally because
    // expression codegen (layout-info, font metrics) still references them on every tree.
    let optional_window_adapter_helpers = needs_window_adapter.then(|| {
        quote!(
            #[cfg(#new_with_existing_window_enabled)]
            fn create_window_from_existing(&self, window: &slint::Window) -> sp::Result<(), slint::PlatformError> {
                let adapter = sp::WindowInner::from_pub(window).window_adapter();
                let root_rc = self.root_item_tree_weak.upgrade().unwrap();
                sp::WindowInner::from_pub(adapter.window()).set_component(&root_rc);
                #apply_constant_scale_factor
                self.window_adapter.set(adapter).map_err(|_|()).expect("The window shouldn't be initialized before this call");
                sp::Ok(())
            }
        )
    });
    // SystemTrayIcon-only compilation units have no window, and must not create one for an item
    // tree that asks. Without one there is no renderer to free graphics resources with either,
    // and tray-rooted items allocate none.
    let (existing_window_adapter, create_window_adapter) = if needs_window_adapter {
        (quote!(self.window_adapter.get().cloned()), quote!(sp::Some(self.window_adapter_impl())))
    } else {
        (quote!(sp::None), quote!(sp::None))
    };

    quote! {
        pub struct SharedGlobals {
            #(#pub_token #global_names : ::core::pin::Pin<sp::Rc<#global_types>>,)*
            #(#pub_token #from_library_global_names : ::core::pin::Pin<sp::Rc<#from_library_global_types>>,)*
            window_adapter : sp::OnceCell<sp::WindowAdapterRc>,
            context : sp::SlintContext,
            root_item_tree_weak : sp::VWeak<sp::ItemTreeVTable>,
            #(
            #library_shared_globals_names : sp::Rc<#library_shared_globals_types>,)*
        }
        impl SharedGlobals {
            #pub_token fn new(root_item_tree_weak : sp::VWeak<sp::ItemTreeVTable>, context: sp::SlintContext) -> sp::Rc<Self> {
                #(let #library_shared_globals_names = #library_shared_globals_types::new(root_item_tree_weak.clone(), context.clone());)*
                sp::Rc::new(Self {
                    #(#global_names : #global_types::new(),)*
                    #(#from_library_global_names : #library_global_vars.clone(),)*
                    window_adapter : ::core::default::Default::default(),
                    context,
                    root_item_tree_weak,
                    #(#library_shared_globals_names,)*
                })
            }

            // Run the eager initialization of the globals. This must be called only *after* the
            // root component's `globals` field has been set (see the root component's `new`),
            // because a global's init may evaluate a binding (e.g. `Palette.color-scheme`) that
            // resolves the root's window adapter through `globals`, which would otherwise panic.
            #pub_token fn init_globals(self: &sp::Rc<Self>) {
                #(self.#library_shared_globals_names.init_globals();)*
                #(self.#global_names.clone().init(self);)*
            }

            // Clone the SharedGlobals struct but use a different window adapter. This is for example used for popup windows, because they need access to the globals, but need their own window adapter
            #pub_token fn clone_with_window_adapter(&self, window_adapter: sp::WindowAdapterRc) -> sp::Rc<Self> {
                sp::Rc::new(Self {
                    #(#global_names : self.#global_names.clone(),)*
                    #(#from_library_global_names : self.#from_library_global_names.clone(),)*
                    window_adapter: window_adapter.into(),
                    context: self.context.clone(),
                    root_item_tree_weak: self.root_item_tree_weak.clone(),
                    #(#library_shared_globals_names: self.#library_shared_globals_names.clone(),)*
                })
            }

            fn window_adapter_impl(&self) -> sp::Rc<dyn sp::WindowAdapter> {
                sp::Rc::clone(self.window_adapter_ref().unwrap())
            }

            #pub_token fn context(&self) -> &sp::SlintContext {
                &self.context
            }

            fn scale_factor(&self) -> f32 {
                self.window_adapter_ref().unwrap().window().scale_factor()
            }

            fn window_adapter_ref(&self) -> sp::Result<&sp::Rc<dyn sp::WindowAdapter>, slint::PlatformError>
            {
                self.window_adapter.get_or_try_init(|| {
                    let adapter = self.context.create_window_adapter()?;
                    let root_rc = self.root_item_tree_weak.upgrade().unwrap();
                    sp::WindowInner::from_pub(adapter.window()).set_component(&root_rc);
                    #apply_constant_scale_factor
                    ::core::result::Result::Ok(adapter)
                })
            }

            #optional_window_adapter_helpers
        }

        impl sp::GeneratedGlobals for SharedGlobals {
            fn existing_window_adapter(&self) -> sp::Option<sp::WindowAdapterRc> {
                #existing_window_adapter
            }
            fn create_window_adapter(&self) -> sp::Option<sp::WindowAdapterRc> {
                #create_window_adapter
            }
            fn slint_context(&self) -> &sp::SlintContext {
                &self.context
            }
        }
    }
}

/// Compile the `@rust-attr(...)` captured on a struct or enum declaration into outer
/// attributes, emitting a `compile_error!` for any whose text does not tokenize.
fn rust_attributes_tokens(
    attributes: &[SmolStr],
    kind: &str,
    name: &SmolStr,
    node: Option<&SourceLocation>,
) -> TokenStream {
    let attrs = attributes.iter().map(|attr| match TokenStream::from_str(attr) {
        Ok(t) => quote!(#[#t]),
        Err(_) => {
            let source_location = node.cloned().unwrap_or_default();
            let error = format!(
                "Error parsing @rust-attr for {kind} '{name}' declared at {source_location}"
            );
            quote!(compile_error!(#error);)
        }
    });
    quote! { #(#attrs)* }
}

fn generate_struct(the_struct: &Struct, unit: &llr::CompilationUnit) -> TokenStream {
    let component_id = struct_name_to_tokens(&the_struct.name).unwrap();
    let (declared_property_vars, declared_property_types): (Vec<_>, Vec<_>) = the_struct
        .fields
        .iter()
        .map(|(name, ty)| (ident(name), rust_primitive_type(ty).unwrap()))
        .unzip();

    let StructName::User { name, .. } = &the_struct.name else {
        unreachable!("generating non-user struct")
    };

    let attributes =
        rust_attributes_tokens(the_struct.rust_attributes(), "struct", name, the_struct.node());

    // With user-declared field default values, `Default` cannot be derived anymore
    let default_impl = (!the_struct.field_defaults.is_empty()).then(|| {
        // Constant expressions cannot access the globals; make sure a bug in that
        // assumption breaks the build of the generated code with a clear message
        let ctx = EvaluationContext::new_const(
            unit,
            RustGeneratorContext {
                global_access: quote!(compile_error!("no global access in a constant expression")),
            },
        );
        let (field_names, field_values): (Vec<_>, Vec<_>) = the_struct
            .fields
            .keys()
            .map(|field_name| {
                let value = match the_struct.field_defaults.get(field_name) {
                    Some(expr) => {
                        let value = compile_expression(&Expression::from_constant(expr), &ctx);
                        quote!(#value as _)
                    }
                    None => quote!(::core::default::Default::default()),
                };
                (ident(field_name), value)
            })
            .unzip();
        quote! {
            impl ::core::default::Default for #component_id {
                fn default() -> Self {
                    Self { #(#field_names: #field_values,)* }
                }
            }
        }
    });
    let default_derive = default_impl.is_none().then(|| quote!(Default,));

    quote! {
        #attributes
        #[derive(#default_derive PartialEq, Debug, Clone)]
        pub struct #component_id {
            #(pub #declared_property_vars : #declared_property_types),*
        }
        #default_impl
    }
}

fn generate_enum(en: &std::sync::Arc<Enumeration>) -> TokenStream {
    let enum_name = ident(&en.name);

    let enum_values = (0..en.values.len()).map(|value| {
        let i = ident(&EnumerationValue { value, enumeration: en.clone() }.to_pascal_case());
        if value == en.default_value { quote!(#[default] #i) } else { quote!(#i) }
    });
    let attributes =
        rust_attributes_tokens(&en.rust_attributes, "enum", &en.name, en.node.as_ref());
    quote! {
        #attributes
        #[derive(Default, Copy, Clone, PartialEq, Debug)]
        pub enum #enum_name {
            #(#enum_values,)*
        }
    }
}

/// Walk `field_access` on `root_ty`, producing the Rust access suffix
/// (e.g. `.foo.bar`) and the type of the leaf field.
fn lower_field_access_chain(root_ty: &Type, field_access: &[SmolStr]) -> (TokenStream, Type) {
    let mut access = quote!();
    let mut ty = root_ty;
    for f in field_access {
        let Type::Struct(s) = ty else { panic!("Field of two way binding on a non-struct type") };
        let a = struct_field_access(s, f);
        access.extend(quote!(.#a));
        ty = s.fields.get(f).unwrap();
    }
    (access, ty.clone())
}

/// Emit a `link_two_way_to_model_data` call wiring `p1` to a row of the
/// model described by `info`, optionally through a struct `field_access`.
fn generate_model_two_way_binding(
    ctx: &EvaluationContext,
    info: &llr::ResolvedModelTwoWayBinding,
    p1: &TokenStream,
    field_access: &[SmolStr],
) -> TokenStream {
    let body_sc = &ctx.compilation_unit.sub_components[info.body_sub_component];
    let data_f = ident(&body_sc.properties[info.data_prop].name);
    let data_f = get_field(quote!(x.#data_f));
    let index_f = ident(&body_sc.properties[info.index_prop].name);
    let index_f = get_field(quote!(x.#index_f));
    let repeater = format_ident!("repeater{}", usize::from(info.repeater_index));
    let repeater = pin_field(quote!(parent.#repeater));

    let scope = |level: usize| match level {
        0 => ctx.current_sub_component().map(inner_component_id).unwrap(),
        _ => inner_component_id(
            &ctx.compilation_unit.sub_components[ctx.parent_sub_component_idx(level).unwrap()],
        ),
    };
    let item_tree_weak = match parent_access_path(info.parent_level, ctx) {
        None => quote!(_self.tree_base.weak()),
        Some(parent) => quote!(#parent.unwrap().tree_base.weak()),
    };
    let body = scope(info.parent_level);
    let owner = scope(info.parent_level + 1);

    // The leaf field type may differ from the property type (e.g. struct
    // field `f32` vs property `LogicalLength`); apply the usual conversions.
    let (access_model, getter_value) = if field_access.is_empty() {
        (quote!(let data = value.clone();), data_f.clone())
    } else {
        let (access, ty) = lower_field_access_chain(info.data_prop_ty, field_access);
        let to_struct_value = primitive_value_from_property_value(&ty, quote!(value.clone()));
        let to_property_value = set_primitive_property_value(&ty, quote!(#data_f #access .clone()));
        (
            quote! {
                let mut data = #data_f;
                data #access = #to_struct_value;
            },
            to_property_value,
        )
    };

    quote! { sp::Property::link_two_way_to_model_data(#p1, #item_tree_weak,
        |item_tree_weak| item_tree_weak.upgrade::<#body>().map(|x| #getter_value),
        |item_tree_weak, value| {
            if let Some(x) = item_tree_weak.upgrade::<#body>() {
                if let Some(parent) = x.tree_link.parent().upgrade::<#owner>() {
                    let index = #index_f;
                    #access_model
                    #repeater.model_set_row_data(index as usize, data);
                }
            }
        }
    )}
}

fn handle_property_init(
    prop: &llr::MemberReference,
    binding_expression: &llr::BindingExpression,
    init: &mut Vec<TokenStream>,
    ctx: &EvaluationContext,
) {
    let rust_property = access_member(prop, ctx).unwrap();
    let prop_type = ctx.property_ty(prop);

    // Components use the helpers of `generated_code`, which are not instantiated per component:
    // the functions they take get the address of theirs. Globals are behind a plain Rc and use
    // those of the `slint` crate, generic over the component.
    let inner_component = ctx.current_sub_component().map(inner_component_id);
    // A closure evaluating `body` on the component, in the form expected by
    // the selected helper. Optionally takes extra arguments.
    let self_closure = |args: TokenStream, body: TokenStream| match &inner_component {
        Some(inner) => quote!(|object: sp::Object #args| {
            let _self = sp::component::<#inner>(object);
            #body
        }),
        None => quote!(move |self_rc #args| { let _self = self_rc.as_ref(); #body }),
    };
    // Like `self_closure`, but a function item when the types can be spelled out: converting a
    // closure to a function pointer generates one more function per binding.
    let self_fn = |args: TokenStream, ret: Option<TokenStream>, body: TokenStream| match (
        ret,
        &inner_component,
    ) {
        (Some(ret), Some(inner)) => quote!({
            unsafe fn binding(object: sp::Object #args) -> #ret {
                unsafe {
                    let _self = &*(object as *const #inner);
                    #body
                }
            }
            binding
        }),
        _ => self_closure(args, body),
    };
    // The call that installs the functions `args` on the property or callback
    let install = |generated: &str, global: &str, args: TokenStream| {
        if inner_component.is_some() {
            let name = format_ident!("{generated}");
            let place = access_member(prop, ctx).unwrap_place();
            quote!(sp::#name(&#place, self_rc, #args);)
        } else {
            let name = format_ident!("{global}");
            quote!(slint::private_unstable_api::#name(#rust_property, &self_rc, #args);)
        }
    };

    if let Type::Callback(callback) = &prop_type {
        let mut ctx2 = ctx.clone();
        ctx2.argument_types = &callback.args;
        let expression = binding_expression.expression.borrow();
        let body = if matches!(callback.return_type, Type::Void) {
            let body = without_parentheses(compile_expression(&expression, &ctx2));
            quote!(#body;)
        } else {
            compile_as(&expression, &callback.return_type, &ctx2)
        };
        let arg_types = callback.args.iter().map(rust_primitive_type).collect::<Option<Vec<_>>>();
        let (args, ret) = match arg_types {
            Some(arg_types) => {
                (quote!(, args: &(#(#arg_types,)*)), rust_primitive_type(&callback.return_type))
            }
            None => (quote!(, args), None),
        };
        let handler = self_fn(args, ret, body);
        let install = install("handle", "set_callback_handler", handler);
        init.push(install);
    } else if let Some(forward) = forward_binding(prop, binding_expression, ctx) {
        init.push(forward);
    } else {
        let expression = binding_expression.expression.borrow();
        let value = |target: &Type| {
            // No cast for the never type, as with return statements inside a block the type of the
            // return expression is `()` instead of `!`.
            if expression.ty(ctx) == Type::Invalid {
                let value = compile_expression(&expression, ctx);
                let value = set_primitive_property_value(target, value);
                quote!((#value))
            } else {
                compile_as_property(&expression, target, ctx)
            }
        };
        init.push(match binding_expression.kind {
            llr::BindingKind::Constant => {
                let value = value(prop_type);
                let place = access_member(prop, ctx).unwrap_place();
                quote! { #place.set(#value); }
            }
            llr::BindingKind::State => {
                let binding_tokens = self_fn(quote!(), Some(quote!(i32)), value(&Type::Int32));
                install("bind_state", "set_property_state_binding", binding_tokens)
            }
            llr::BindingKind::Normal => {
                let binding_tokens =
                    self_fn(quote!(), rust_property_type(prop_type), value(prop_type));
                match &binding_expression.animation {
                    Some(llr::Animation::Static(anim)) => {
                        let anim = compile_expression(anim, ctx);
                        let details = self_closure(quote!(), quote!((#anim, None)));
                        install(
                            "bind_animated",
                            "set_animated_property_binding",
                            quote!(#binding_tokens, #details),
                        )
                    }
                    Some(llr::Animation::Transition(animation)) => {
                        let animation = compile_expression(animation, ctx);
                        let details = self_closure(
                            quote!(),
                            quote!({
                                let (animation, change_time) = #animation;
                                (animation, Some(change_time))
                            }),
                        );
                        install(
                            "bind_animated",
                            "set_animated_property_binding",
                            quote!(#binding_tokens, #details),
                        )
                    }
                    None => install("bind", "set_property_binding", binding_tokens),
                }
            }
        });
    }
}

/// The binding of `prop` when all it does is to read another property of the same type, in this
/// component or a parent. That takes data instead of a function.
fn forward_binding(
    prop: &llr::MemberReference,
    binding: &llr::BindingExpression,
    ctx: &EvaluationContext,
) -> Option<TokenStream> {
    let expression = binding.expression.borrow();
    if !matches!(binding.kind, llr::BindingKind::Normal)
        || binding.animation.is_some()
        || ctx.current_global().is_some()
    {
        return None;
    }
    let target_ty = ctx.property_ty(prop);
    let (source, is_brush) = match &*expression {
        Expression::PropertyReference(source) => (source, false),
        Expression::Cast { from, to: Type::Brush } => match from.as_ref() {
            Expression::PropertyReference(source) if *ctx.property_ty(source) == Type::Color => {
                (source, true)
            }
            _ => return None,
        },
        Expression::LayoutCacheAccess {
            layout_cache_prop, index, repeater_index: None, ..
        } => {
            let source = forward_source(layout_cache_prop, &Type::ArrayOfCoord, ctx)?;
            let target = access_member(prop, ctx).unwrap_place();
            let index = proc_macro2::Literal::usize_unsuffixed(*index);
            return (*target_ty == Type::LogicalLength).then(
                || quote!(sp::bind_cache::<SharedGlobals>(&#target, self_rc, #source, #index);),
            );
        }
        _ => return None,
    };
    if let llr::MemberReference::Global { .. } = source {
        if !is_brush && ctx.property_ty(source) != target_ty {
            return None;
        }
        let source = access_member(source, ctx).unwrap_place();
        let target = access_member(prop, ctx).unwrap_place();
        let function = if is_brush { quote!(bind_brush) } else { quote!(bind_global) };
        return Some(quote!(sp::#function(&#target, self_rc, &#source);));
    }
    if is_brush {
        return None;
    }
    let source = forward_source(source, target_ty, ctx)?;
    let target = access_member(prop, ctx).unwrap_place();
    let ty = rust_property_type(target_ty)?;
    Some(quote!(sp::forward::<#ty, SharedGlobals>(&#target, self_rc, #source);))
}

/// The arguments for `forward` to read the property `source` of type `ty`.
fn forward_source(
    source: &llr::MemberReference,
    ty: &Type,
    ctx: &EvaluationContext,
) -> Option<TokenStream> {
    let rust_ty = rust_property_type(ty)?;
    if ctx.property_ty(source) != ty {
        return None;
    }
    let (level, field) = match (source, access_member(source, ctx)) {
        (llr::MemberReference::Relative { .. }, MemberAccess::ParentPlace(parent, suffix)) => {
            let field = field_offset(*parent.path.last().unwrap(), &suffix, &rust_ty);
            (parent.path.len() - 1, field)
        }
        (llr::MemberReference::Relative { .. }, MemberAccess::Place(place)) => {
            // The place is relative to `_self`.
            let suffix = place.into_iter().skip(1).collect::<TokenStream>();
            let this = ctx.parent_sub_component_idx(0)?;
            (0, field_offset(this, &suffix, &rust_ty))
        }
        _ => return None,
    };
    let level = proc_macro2::Literal::usize_unsuffixed(level);
    Some(quote!(#level, #field))
}

/// The member at `suffix` (`.sub_component.field`) of the current component, or of the parent
/// component `parent_level` levels up.
fn pinned_member(
    parent_level: usize,
    suffix: TokenStream,
    ctx: &EvaluationContext,
) -> MemberAccess {
    match ParentPath::new(parent_level, ctx) {
        None => MemberAccess::Place(quote!(_self #suffix)),
        Some(parent) => MemberAccess::ParentPlace(parent, suffix),
    }
}

/// How to get to a parent of the current component. It can be gone.
#[derive(Clone)]
struct ParentPath {
    /// The component and its parents, from the closest one to the one this is about
    path: Vec<llr::SubComponentIdx>,
}

impl ParentPath {
    /// `None` when `level` is 0, for what is in the current component.
    fn new(level: usize, ctx: &EvaluationContext) -> Option<Self> {
        if level == 0 {
            return None;
        }
        Some(Self { path: (0..=level).map(|l| ctx.parent_sub_component_idx(l).unwrap()).collect() })
    }

    /// The parent, as an `Option`. See [`generate_parent_accessors`].
    fn component(&self) -> TokenStream {
        PARENT_ACCESSORS.with(|all| {
            // Each one goes through the one before it.
            for (level, parent) in self.path.iter().enumerate().skip(1) {
                all.borrow_mut().insert((self.path[0].into(), level, (*parent).into()));
            }
        });
        let accessor = parent_accessor_ident(self.path.len() - 1);
        quote!(_self.#accessor())
    }

    /// The arguments for the functions of `generated_code` that read the `Property<ty>` at
    /// `suffix` in the parent.
    fn field(&self, suffix: &TokenStream, ty: &TokenStream) -> TokenStream {
        let level = proc_macro2::Literal::usize_unsuffixed(self.path.len() - 1);
        let field = field_offset(*self.path.last().unwrap(), suffix, ty);
        quote!(&_self.tree_link, #level, #field)
    }
}

type FieldOffsets = (Ident, std::collections::HashMap<String, usize>, Vec<TokenStream>);

std::thread_local! {
    /// The fields [`field_offset`] was asked for, by component.
    static FIELD_OFFSETS: RefCell<BTreeMap<usize, FieldOffsets>> = const { RefCell::new(BTreeMap::new()) };
    /// See [`emit_item_tree`].
    static ITEM_TREES: RefCell<Vec<TokenStream>> = const { RefCell::new(Vec::new()) };
}

/// The offset of the `Property<ty>` at `suffix` in `component`, as two arguments: a table and the
/// index in it. `offset_of!` in the code itself would be one more constant for rustc to check and
/// evaluate at each use, and there are more uses than bindings.
fn field_offset(
    component: llr::SubComponentIdx,
    suffix: &TokenStream,
    ty: &TokenStream,
) -> TokenStream {
    FIELD_OFFSETS.with(|all| {
        let mut all = all.borrow_mut();
        let (table, known, fields) = all.entry(component.into()).or_insert_with(|| {
            // In upper case: rustc looks for the uses of any other static to suggest renaming it.
            (format_ident!("FIELDS_{}", usize::from(component)), Default::default(), Vec::new())
        });
        let index = *known.entry(suffix.to_string()).or_insert_with(|| {
            fields.push(
                quote!(sp::bound_field::<#ty, _>(it, &raw const (*it) #suffix)),
            );
            fields.len() - 1
        });
        let index = proc_macro2::Literal::usize_unsuffixed(index);
        quote!(&#table, #index)
    })
}

/// The tables of [`field_offset`], for everything generated since the last call.
fn generate_field_offsets(root: &llr::CompilationUnit) -> TokenStream {
    let tables = FIELD_OFFSETS.take();
    let tables = tables.iter().map(|(component, (table, _, fields))| {
        let id = inner_component_id(&root.sub_components[llr::SubComponentIdx::from(*component)]);
        let len = fields.len();
        quote!(static #table: [sp::BoundField; #len] = unsafe {
            let it = ::core::mem::MaybeUninit::<#id>::uninit();
            let it = it.as_ptr();
            [#(#fields),*]
        };)
    });
    quote!(#(#tables)*)
}

/// Keeps the code of an item tree for [`take_item_trees`].
fn emit_item_tree(code: TokenStream) {
    ITEM_TREES.with(|all| all.borrow_mut().push(code));
}

/// The item trees generated since the last call, in modules: LLVM compiles one on one core at most,
/// and most of an application can be a single window.
fn take_item_trees() -> TokenStream {
    const MODULES: usize = 48;
    let trees = ITEM_TREES.take();
    let sizes = trees.iter().map(|tree| count_tokens(tree.clone())).collect::<Vec<_>>();
    let limit = (sizes.iter().sum::<usize>() / MODULES).max(50_000);
    let mut modules: Vec<Vec<TokenStream>> = vec![Vec::new()];
    let mut size = 0;
    for (tree, tokens) in trees.into_iter().zip(sizes) {
        if size >= limit {
            modules.push(Vec::new());
            size = 0;
        }
        size += tokens;
        modules.last_mut().unwrap().push(tree);
    }
    let modules = modules.iter().enumerate().map(|(index, trees)| {
        let module = format_ident!("item_trees_{index}");
        quote!(mod #module { use super::*; #(#trees)* } use #module::*;)
    });
    quote!(#(#modules)*)
}

fn count_tokens(code: TokenStream) -> usize {
    code.into_iter()
        .map(|token| match token {
            TokenTree::Group(group) => 1 + count_tokens(group.stream()),
            _ => 1,
        })
        .sum()
}

/// The pinned projection to `place`, a field of a pinned component. See [`generate_module_header`] for what
/// makes that sound.
///
/// Spelled as a field access rather than with `FIELD_OFFSETS`: rustc then checks one method per
/// access instead of four, compiles none of them once per component, and the components need no
/// function per field.
fn pin_field(place: TokenStream) -> TokenStream {
    quote!(sp::pin_field(&#place))
}

/// The value of the property at `place`, a field of a pinned component. See [`generate_module_header`] for what
/// makes that sound.
fn get_field(place: TokenStream) -> TokenStream {
    quote!(sp::get_field(&#place))
}

std::thread_local! {
    /// The parents the code generated so far walks to: the component, how many levels up and the
    /// parent there. See [`parent_access_path`] and [`generate_parent_accessors`].
    static PARENT_ACCESSORS: RefCell<BTreeSet<(usize, usize, usize)>> = const { RefCell::new(BTreeSet::new()) };
}

/// The parent `parent_level` levels up, an `Option` since it can be gone, or `None` when
/// `parent_level` is 0 (the member lives on the current component).
fn parent_access_path(parent_level: usize, ctx: &EvaluationContext) -> Option<TokenStream> {
    ParentPath::new(parent_level, ctx).map(|parent| parent.component())
}

fn parent_accessor_ident(parent_level: usize) -> Ident {
    format_ident!("parent_{parent_level}")
}

/// The functions [`parent_access_path`] calls, for everything generated since the last call.
fn generate_parent_accessors(root: &llr::CompilationUnit) -> TokenStream {
    let accessors = PARENT_ACCESSORS.take();
    let accessors = accessors.iter().map(|(component, level, parent)| {
        let component =
            inner_component_id(&root.sub_components[llr::SubComponentIdx::from(*component)]);
        let parent = inner_component_id(&root.sub_components[llr::SubComponentIdx::from(*parent)]);
        let accessor = parent_accessor_ident(*level);
        let child = (*level > 1).then(|| {
            let accessor = parent_accessor_ident(*level - 1);
            quote!(.#accessor()?)
        });
        quote!(impl #component {
            fn #accessor(&self) -> sp::Option<sp::StrongComponent<#parent>> {
                unsafe { self #child.tree_link.parent().upgrade() }
            }
        })
    });
    quote!(#(#accessors)*)
}

/// Returns the code to access the change-tracker `Property<()>` for an exported callback.
/// Returns `None` if the callback doesn't have a tracker.
fn access_callback_tracker(
    reference: &llr::MemberReference,
    ctx: &EvaluationContext,
) -> Option<MemberAccess> {
    fn in_global(
        g: &llr::GlobalComponent,
        callback_idx: &llr::CallbackIdx,
        _self: TokenStream,
    ) -> Option<MemberAccess> {
        if !g.callbacks[*callback_idx].needs_tracker {
            return None;
        }
        let tracker_name = callback_tracker_ident(&g.callbacks[*callback_idx].name);
        Some(MemberAccess::Place(quote!(#_self.#tracker_name)))
    }

    match reference {
        llr::MemberReference::Global {
            global_index,
            member: llr::LocalMemberIndex::Callback(callback_idx),
        } => {
            let global = &ctx.compilation_unit.globals[*global_index];
            let s = if matches!(ctx.current_scope, EvaluationScope::Global(i) if i == *global_index)
            {
                quote!(_self)
            } else {
                let global_access = &ctx.generator_state.global_access;
                let global_id = format_ident!("global_{}", ident(&global.name));
                quote!(#global_access.#global_id)
            };
            in_global(global, callback_idx, s)
        }
        llr::MemberReference::Relative { parent_level, local_reference } => {
            let llr::LocalMemberIndex::Callback(callback_idx) = &local_reference.reference else {
                return None;
            };
            if let Some(current_global) = ctx.current_global() {
                return in_global(current_global, callback_idx, quote!(_self));
            }
            let sc_idx = ctx.parent_sub_component_idx(*parent_level)?;
            let (compo_path, sub_component) = follow_sub_component_path(
                ctx.compilation_unit,
                sc_idx,
                &local_reference.sub_component_path,
            );
            if !sub_component.callbacks[*callback_idx].needs_tracker {
                return None;
            }
            let tracker_name = callback_tracker_ident(&sub_component.callbacks[*callback_idx].name);
            Some(pinned_member(*parent_level, quote!(#compo_path.#tracker_name), ctx))
        }
        _ => None,
    }
}

/// Public API for Global and root component
fn public_api(
    public_properties: &llr::PublicProperties,
    private_properties: &llr::PrivateProperties,
    self_init: TokenStream,
    ctx: &EvaluationContext,
) -> TokenStream {
    let mut property_and_callback_accessors: Vec<TokenStream> = Vec::new();
    for (name, p) in public_properties {
        let prop = access_member(&p.prop, ctx).unwrap();

        if let Type::Callback(callback) = &p.ty {
            let callback_args =
                callback.args.iter().map(|a| rust_primitive_type(a).unwrap()).collect::<Vec<_>>();
            let return_type = rust_primitive_type(&callback.return_type).unwrap();
            let args_name =
                (0..callback.args.len()).map(|i| format_ident!("arg_{}", i)).collect::<Vec<_>>();
            let caller_ident = accessor_names::rust_accessor_ident(name, AccessorKind::Invoker);
            property_and_callback_accessors.push(quote!(
                pub fn #caller_ident(&self, #(#args_name : #callback_args,)*) -> #return_type {
                    unsafe {
                        let _self = #self_init;
                        #prop.call(&(#(#args_name,)*))
                    }
                }
            ));
            let on_ident = accessor_names::rust_accessor_ident(name, AccessorKind::Handler);
            let args_index = (0..callback_args.len()).map(proc_macro2::Literal::usize_unsuffixed);
            let set_dirty = access_callback_tracker(&p.prop, ctx)
                .map(|t| t.then(|t| quote!({ #t.mark_dirty(); })));
            property_and_callback_accessors.push(quote!(
                pub fn #on_ident(&self, mut f: impl FnMut(#(#callback_args),*) -> #return_type + 'static) {
                    unsafe {
                        let _self = #self_init;
                        #prop.set_handler(
                            // FIXME: why do i need to clone here?
                            move |args| f(#(args.#args_index.clone()),*)
                        );
                        #set_dirty
                    }
                }
            ));
        } else if let Type::Function(function) = &p.ty {
            let callback_args =
                function.args.iter().map(|a| rust_primitive_type(a).unwrap()).collect::<Vec<_>>();
            let return_type = rust_primitive_type(&function.return_type).unwrap();
            let args_name =
                (0..function.args.len()).map(|i| format_ident!("arg_{}", i)).collect::<Vec<_>>();
            let caller_ident = accessor_names::rust_accessor_ident(name, AccessorKind::Invoker);
            property_and_callback_accessors.push(quote!(
                pub fn #caller_ident(&self, #(#args_name : #callback_args,)*) -> #return_type {
                    unsafe {
                        let _self = #self_init;
                        #prop(#(#args_name,)*)
                    }
                }
            ));
        } else {
            let rust_property_type = rust_primitive_type(&p.ty).unwrap();

            let getter_ident = accessor_names::rust_accessor_ident(name, AccessorKind::Getter);

            let prop_expression = primitive_property_value(&p.ty, MemberAccess::Direct(prop));

            property_and_callback_accessors.push(quote!(
                pub fn #getter_ident(&self) -> #rust_property_type {
                    unsafe {
                        let _self = #self_init;
                        #prop_expression
                    }
                }
            ));

            let setter_ident = accessor_names::rust_accessor_ident(name, AccessorKind::Setter);
            if !p.read_only() {
                let set_value = property_set_value_tokens(
                    &p.prop,
                    set_primitive_property_value(&p.ty, quote!(value)),
                    ctx,
                );
                property_and_callback_accessors.push(quote!(
                    pub fn #setter_ident(&self, value: #rust_property_type) {
                        unsafe {
                            let _self = #self_init;
                            #set_value
                        }
                    }
                ));
            } else {
                property_and_callback_accessors.push(quote!(
                    fn #setter_ident(&self, _read_only_property : ()) { }
                ));
            }
        }
    }

    for (name, ty) in private_properties {
        if let Type::Function { .. } = ty {
            let caller_ident = accessor_names::rust_accessor_ident(name, AccessorKind::Invoker);
            property_and_callback_accessors
                .push(quote!( fn #caller_ident(&self, _private_function: ()) {} ));
        } else {
            let getter_ident = accessor_names::rust_accessor_ident(name, AccessorKind::Getter);
            let setter_ident = accessor_names::rust_accessor_ident(name, AccessorKind::Setter);
            property_and_callback_accessors.push(quote!(
                fn #getter_ident(&self, _private_property: ()) {}
                fn #setter_ident(&self, _private_property: ()) {}
            ));
        }
    }

    quote!(#(#property_and_callback_accessors)*)
}

/// Maximum number of statements in a generated `init`-like function body.
/// rustc's per-function-body work scales super-linearly, so bigger bodies are
/// split into chunk functions. Measured on a large project, the build time
/// stops improving below 128 statements per chunk.
const INIT_CHUNK_SIZE: usize = 128;

/// When `stmts` is bigger than [`INIT_CHUNK_SIZE`], move the statements into
/// `{prefix}_chunk_{i}` functions (added to `chunk_fns`) and return the calls
/// to them. Each statement must only use the names bound by `params` and
/// `prologue` (`quote!` is not hygienic, so the exact names matter).
///
/// When `fallible` is set the chunks return `Result` and are called with `?`,
/// so `init`'s statements can use the `?` operator (e.g. for font registration).
fn emit_in_chunks(
    prefix: &str,
    stmts: Vec<TokenStream>,
    params: &TokenStream,
    args: &TokenStream,
    prologue: &TokenStream,
    fallible: bool,
    chunk_fns: &mut Vec<TokenStream>,
) -> Vec<TokenStream> {
    if stmts.len() <= INIT_CHUNK_SIZE {
        return stmts;
    }
    let (ret, ok, question) = if fallible {
        (
            quote!(-> ::core::result::Result<(), slint::PlatformError>),
            quote!(::core::result::Result::Ok(())),
            quote!(?),
        )
    } else {
        (quote!(), quote!(), quote!())
    };
    stmts
        .chunks(INIT_CHUNK_SIZE)
        .enumerate()
        .map(|(i, chunk)| {
            let name = format_ident!("{prefix}_chunk_{i}");
            // inline(never) stops the MIR inliner from re-merging the chunks
            // into one huge function.
            chunk_fns.push(quote!(
                #[inline(never)]
                unsafe fn #name(#params) #ret {
                    unsafe {
                        #prologue
                        #(#chunk)*
                        #ok
                    }
                }
            ));
            quote!(Self::#name(#args)#question;)
        })
        .collect()
}

/// Generate the rust code for the given component.
fn generate_sub_component(
    component_idx: llr::SubComponentIdx,
    root: &llr::CompilationUnit,
    parent_ctx: Option<&ParentScope>,
    is_item_tree_root: bool,
) -> TokenStream {
    let extra_components = generate_child_item_trees(component_idx, root, parent_ctx);
    generate_sub_component_body(
        component_idx,
        root,
        parent_ctx,
        is_item_tree_root,
        extra_components,
    )
}

/// Generate the popup windows, menus, and repeated components of the sub-component.
fn generate_child_item_trees(
    component_idx: llr::SubComponentIdx,
    root: &llr::CompilationUnit,
    parent_ctx: Option<&ParentScope>,
) -> Vec<TokenStream> {
    let component = &root.sub_components[component_idx];
    let ctx = EvaluationContext::new_sub_component(
        root,
        component_idx,
        RustGeneratorContext { global_access: quote!(_self.tree_base.globals()) },
        parent_ctx,
    );
    let popups = component.popup_windows.iter().map(|popup| {
        generate_item_tree(&popup.item_tree, root, Some(&ParentScope::new(&ctx, None)), None, true)
    });
    let menus = component.menu_item_trees.iter().map(|tree| {
        generate_item_tree(tree, root, Some(&ParentScope::new(&ctx, None)), None, false)
    });
    let repeated = component.repeated.iter_enumerated().map(|(idx, repeated)| {
        generate_repeated_component(repeated, root, &ParentScope::new(&ctx, Some(idx)))
    });
    popups.chain(menus).chain(repeated).collect()
}

fn generate_sub_component_body(
    component_idx: llr::SubComponentIdx,
    root: &llr::CompilationUnit,
    parent_ctx: Option<&ParentScope>,
    is_item_tree_root: bool,
    extra_components: Vec<TokenStream>,
) -> TokenStream {
    extra_components.into_iter().for_each(emit_item_tree);
    let component = &root.sub_components[component_idx];
    let inner_component_id = inner_component_id(component);

    let ctx = EvaluationContext::new_sub_component(
        root,
        component_idx,
        RustGeneratorContext { global_access: quote!(_self.tree_base.globals()) },
        parent_ctx,
    );

    let mut declared_property_vars = Vec::new();
    let mut declared_property_types = Vec::new();
    let mut declared_callbacks = Vec::new();
    let mut declared_callbacks_types = Vec::new();
    let mut declared_callbacks_ret = Vec::new();

    for property in component.properties.iter() {
        let prop_ident = ident(&property.name);
        let rust_property_type = rust_property_type(&property.ty).unwrap();
        declared_property_vars.push(prop_ident.clone());
        declared_property_types.push(rust_property_type.clone());
    }
    let mut callback_tracker_names = Vec::new();

    for callback in component.callbacks.iter() {
        let cb_ident = ident(&callback.name);
        let callback_args =
            callback.args.iter().map(|a| rust_primitive_type(a).unwrap()).collect::<Vec<_>>();
        let return_type = rust_primitive_type(&callback.ret_ty).unwrap();
        declared_callbacks.push(cb_ident.clone());
        declared_callbacks_types.push(callback_args);
        declared_callbacks_ret.push(return_type);
        if callback.needs_tracker {
            callback_tracker_names.push(callback_tracker_ident(&callback.name));
        }
    }

    let change_tracker_names = component
        .change_callbacks
        .iter()
        .enumerate()
        .map(|(idx, _)| format_ident!("change_tracker{idx}"));

    let declared_functions = generate_functions(component.functions.as_ref(), &ctx);

    let mut init = Vec::new();
    let mut item_names = Vec::new();
    let mut item_types = Vec::new();

    #[cfg(slint_debug_property)]
    init.push(quote!(
        #(self_rc.#declared_property_vars.debug_name.replace(
            concat!(stringify!(#inner_component_id), ".", stringify!(#declared_property_vars)).into());)*
    ));

    for item in &component.items {
        item_names.push(ident(&item.name));
        item_types.push(ident(&item.ty.class_name));
        #[cfg(slint_debug_property)]
        {
            let mut it = Some(&item.ty);
            let elem_name = ident(&item.name);
            while let Some(ty) = it {
                for (prop, info) in &ty.properties {
                    if info.ty.is_property_type() && prop != "commands" {
                        let name = format!("{}::{}.{}", component.name, item.name, prop);
                        let prop = ident(&prop);
                        init.push(
                            quote!(self_rc.#elem_name.#prop.debug_name.replace(#name.into());),
                        );
                    }
                }
                it = ty.parent.as_ref();
            }
        }
    }

    let mut repeated_element_components: Vec<TokenStream> = Vec::new();
    // With the index of its first node
    let mut dynamic: Vec<(u32, TokenStream)> = Vec::new();

    for (idx, repeated) in component.repeated.iter_enumerated() {
        let idx = usize::from(idx) as u32;

        if let Some(item_index) = repeated.container_item_index {
            let embed_item = access_local_member(
                &llr::LocalMemberIndex::Native {
                    item_index,
                    prop_name: Default::default(),
                    kind: llr::NativeMemberKind::Property,
                }
                .into(),
                &ctx,
            );

            dynamic.push((
                idx,
                quote!(sp::Dynamic {
                    first: #idx,
                    last: #idx,
                    offset: sp::PlaceOffset::START,
                    kind: sp::DynamicKind::Custom(&const { unsafe { sp::CustomRepeater {
                        visit: sp::erase_visit(|_self: &Self, order, visitor| {
                            #embed_item.visit_children_item(-1, order, visitor)
                        }),
                        range: sp::erase_range(|_self: &Self| #embed_item.subtree_range()),
                        instance: sp::erase_instance(|_self: &Self, subtree_index| {
                            if subtree_index == 0 {
                                #embed_item.subtree_component()
                            } else {
                                ::core::default::Default::default()
                            }
                        }),
                        ensure_instantiated: sp::erase_ensure_instantiated(|_self: &Self| {
                            #embed_item.ensure_updated()
                        }),
                    } } }),
                }),
            ));
        } else {
            let repeater_id = format_ident!("repeater{}", idx);
            let rep_inner_component_id =
                self::inner_component_id(&root.sub_components[repeated.sub_tree.root]);

            let model = compile_expression(&repeated.model.borrow(), &ctx);
            let is_conditional = repeated.index_prop.is_none();
            let forward = match &*repeated.model.borrow() {
                Expression::PropertyReference(source) if is_conditional => {
                    forward_source(source, &Type::Bool, &ctx)
                }
                _ => None,
            };
            init.push(if let Some(source) = forward {
                quote!(sp::forward::<bool, SharedGlobals>(&_self.#repeater_id.model(), self_rc, #source);)
            } else if is_conditional {
                quote! {
                    sp::bind(&_self.#repeater_id.model(), self_rc, {
                        unsafe fn binding(object: sp::Object) -> bool {
                            unsafe {
                                let _self = &*(object as *const #inner_component_id);
                                (#model) as _
                            }
                        }
                        binding
                    });
                }
            } else {
                quote! {
                    _self.#repeater_id.set_model_binding({
                        let self_weak = _self.tree_base.weak();
                        move || {
                            let self_rc = self_weak.upgrade::<Self>().unwrap();
                            let _self = &*self_rc;
                            (#model) as _
                        }
                    });
                }
            });
            if let Some(listview) = &repeated.listview {
                let content_y = access_member(&listview.content_y, &ctx).unwrap();
                let lv_h = access_member(&listview.listview_height, &ctx).unwrap();
                let lv_w = access_member(&listview.listview_width, &ctx).unwrap();
                let content_w = listview.content_width.as_ref().map_or_else(
                    || quote!(None),
                    |w| {
                        let w = access_member(w, &ctx).unwrap();
                        quote!(Some(#w))
                    },
                );
                let content_h = listview.content_height.as_ref().map_or_else(
                    || quote!(None),
                    |h| {
                        let h = access_member(h, &ctx).unwrap();
                        quote!(Some(#h))
                    },
                );

                dynamic.push((idx, quote!(sp::Dynamic {
                    first: #idx,
                    last: #idx,
                    offset: sp::PlaceOffset::START,
                    kind: sp::DynamicKind::Custom(&const { unsafe { sp::CustomRepeater {
                        visit: sp::erase_visit(|_self: &Self, order, visitor| {
                            sp::pin_field(&_self.#repeater_id).track_changes_listview(
                                #content_w, #content_h, #content_y, #lv_w.get(), #lv_h
                            );
                            sp::pin_field(&_self.#repeater_id).visit(order, visitor)
                        }),
                        range: sp::erase_range(|_self: &Self| {
                            sp::pin_field(&_self.#repeater_id).track_instance_changes();
                            sp::IndexRange::from(_self.#repeater_id.range())
                        }),
                        instance: sp::erase_instance(|_self: &Self, subtree_index| {
                            match _self.#repeater_id.instance_at(subtree_index) {
                                Some(instance) => sp::VRc::downgrade(&sp::VRc::into_dyn(instance)),
                                None => ::core::default::Default::default(),
                            }
                        }),
                        ensure_instantiated: sp::erase_ensure_instantiated(|_self: &Self| {
                            sp::pin_field(&_self.#repeater_id).ensure_generated_listview(
                                &|| sp::new_tree::<#rep_inner_component_id, SharedGlobals>(
                                    _self.tree_base.weak(), _self.tree_base.globals().clone()
                                ),
                                #content_w, #content_h, #content_y, #lv_w.get(), #lv_h
                            )
                        }),
                    } } }),
                })));
            } else {
                let kind = if is_conditional {
                    quote!(Conditional(sp::new_tree::<#rep_inner_component_id, SharedGlobals>))
                } else {
                    quote!(Repeater(&const {
                        sp::RepeaterFunctions::<#rep_inner_component_id>::info::<SharedGlobals>()
                    }))
                };
                dynamic.push((idx, quote!(sp::Dynamic {
                    first: #idx,
                    last: #idx,
                    offset: sp::offset(it as *const (), &raw const (*it).#repeater_id as *const ()),
                    kind: sp::DynamicKind::#kind,
                })));
            }
            repeated_element_components.push(if is_conditional {
                quote!(#repeater_id: sp::Conditional<#rep_inner_component_id>)
            } else {
                quote!(#repeater_id: sp::Repeater<#rep_inner_component_id>)
            });
        }
    }

    let mut accessible_role_branch = Vec::new();
    let mut accessible_string_property_branch = Vec::new();
    let mut accessibility_action_branch = Vec::new();
    let mut supported_accessibility_actions = BTreeMap::<u32, BTreeSet<_>>::new();
    for ((index, what), expr) in &component.accessible_prop {
        let mut ctx = ctx.clone();
        ctx.argument_types = match what.as_str() {
            "ActionSetValue" => &[Type::String],
            "ActionSetSelectionOffsets" => &[Type::Int32, Type::Int32],
            _ => &[],
        };
        let e = compile_expression(&expr.borrow(), &ctx);
        if what == "Role" {
            accessible_role_branch.push(quote!(#index => #e,));
        } else if let Some(what) = what.strip_prefix("Action") {
            let arg_count = crate::generator::accessibility_action_argument_count(what);
            let what = ident(what);
            accessibility_action_branch.push(if arg_count == 0 {
                quote!((#index, sp::AccessibilityAction::#what) => { #e })
            } else {
                let arg = (0..arg_count).map(|i| format_ident!("arg_{i}")).collect::<Vec<_>>();
                quote!((#index, sp::AccessibilityAction::#what(#(#arg),*)) => { let args = (#(#arg,)*); #e })
            });
            supported_accessibility_actions.entry(*index).or_default().insert(what);
        } else {
            let what = ident(what);
            accessible_string_property_branch.push(
                quote!((#index, sp::AccessibleStringProperty::#what) => { *result = #e; true }),
            );
        }
    }
    let mut supported_accessibility_actions_branch = supported_accessibility_actions
        .into_iter()
        .map(|(index, values)| quote!(#index => #(sp::SupportedAccessibilityAction::#values)|*,))
        .collect::<Vec<_>>();

    let mut item_geometry_branch = component
        .geometries
        .iter()
        .enumerate()
        .filter_map(|(i, x)| x.as_ref().map(|x| (i, x)))
        .map(|(index, expr)| {
            let expr = compile_expression(&expr.borrow(), &ctx);
            let index = index as u32;
            quote!(#index => #expr,)
        })
        .collect::<Vec<_>>();

    let mut item_element_infos_branch = component
        .element_infos
        .iter()
        .map(|(item_index, ids)| quote!(#item_index => { return sp::Some(#ids.into()); }))
        .collect::<Vec<_>>();

    let mut element_testable_properties_branch = component
        .testable_properties
        .iter()
        .map(|(item_index, props)| {
            let encoded: String = props.iter().map(|p| format!("{}:{}\n", p.name, p.ty)).collect();
            quote!(#item_index => { return sp::Some(#encoded.into()); })
        })
        .collect::<Vec<_>>();

    let mut element_testable_property_value_branch = component
        .testable_properties
        .iter()
        .map(|(item_index, props)| {
            let name_arms = props.iter().filter_map(|p| {
                let name = p.name.as_str();
                let value =
                    compile_expression(&Expression::PropertyReference(p.prop.clone()), &ctx);
                let encoded = element_testable_property_value_tokens(&p.ty, value)?;
                Some(quote!(#name => #encoded,))
            });
            quote!(#item_index => { return match property_name { #(#name_arms)* _ => sp::None }; })
        })
        .collect::<Vec<_>>();

    let mut user_init_code: Vec<TokenStream> = Vec::new();

    let mut sub_component_names: Vec<Ident> = Vec::new();
    let mut sub_component_types: Vec<Ident> = Vec::new();

    for sub in &component.sub_components {
        let field_name = ident(&sub.name);
        let sc = &root.sub_components[sub.ty];
        let sub_component_id = self::inner_component_id(sc);
        let local_tree_index: u32 = sub.index_in_tree as _;
        let local_index_of_first_child: u32 = sub.index_of_first_child_in_tree as _;
        let global_access = &ctx.generator_state.global_access;

        // For children of sub-components, the item index generated by the generate_item_indices pass
        // starts at 1 (0 is the root element).
        let global_index = if local_tree_index == 0 {
            quote!(tree_index)
        } else {
            quote!(tree_index_of_first_child + #local_tree_index - 1)
        };
        let global_children = if local_index_of_first_child == 0 {
            quote!(0)
        } else {
            quote!(tree_index_of_first_child + #local_index_of_first_child - 1)
        };

        let sub_compo_field = quote!(_self.#field_name);
        let sub_this = quote!(self_rc.part(&raw const _self.#field_name));

        init.push(quote!(#sub_component_id::init(
            #sub_this, #global_access.clone(), #global_index, #global_children
        )?;));
        if sc.needs_user_init(root) {
            user_init_code.push(quote!(#sub_component_id::user_init(#sub_this);));
        }

        let sub_component_repeater_count = sc.repeater_count(root);
        if sub_component_repeater_count > 0 {
            let repeater_offset = sub.repeater_offset;
            let last_repeater = repeater_offset + sub_component_repeater_count - 1;
            dynamic.push((
                repeater_offset,
                quote!(sp::Dynamic {
                    first: #repeater_offset,
                    last: #last_repeater,
                    offset: sp::offset(it as *const (), &raw const (*it).#field_name as *const ()),
                    kind: sp::DynamicKind::Component(#sub_component_id::DYNAMIC),
                }),
            ));
        }

        let sub_items_count = sc.child_item_count(root);
        let sub_has_accessibility = sc.has_accessibility(root);
        if sub_has_accessibility {
            accessible_role_branch.push(quote!(
                #local_tree_index => #sub_compo_field.accessible_role(0),
            ));
            accessible_string_property_branch.push(quote!(
                (#local_tree_index, _) => #sub_compo_field.accessible_string_property(0, what, result),
            ));
            accessibility_action_branch.push(quote!(
                (#local_tree_index, _) => #sub_compo_field.accessibility_action(0, action),
            ));
            supported_accessibility_actions_branch.push(quote!(
                #local_tree_index => #sub_compo_field.supported_accessibility_actions(0),
            ));
        }
        if sub_items_count > 1 {
            let range_begin = local_index_of_first_child;
            let range_end = range_begin + sub_items_count - 2 + sc.repeater_count(root);
            item_geometry_branch.push(quote!(
                #range_begin..=#range_end => return #sub_compo_field.item_geometry(index - #range_begin + 1),
            ));
            if sub_has_accessibility {
                accessible_role_branch.push(quote!(
                    #range_begin..=#range_end => #sub_compo_field.accessible_role(index - #range_begin + 1),
                ));
                accessible_string_property_branch.push(quote!(
                    (#range_begin..=#range_end, _) => #sub_compo_field.accessible_string_property(index - #range_begin + 1, what, result),
                ));
                accessibility_action_branch.push(quote!(
                    (#range_begin..=#range_end, _) => #sub_compo_field.accessibility_action(index - #range_begin + 1, action),
                ));
                supported_accessibility_actions_branch.push(quote!(
                    #range_begin..=#range_end => #sub_compo_field.supported_accessibility_actions(index - #range_begin + 1),
                ));
            }
            if sc.has_element_infos(root) {
                item_element_infos_branch.push(quote!(
                    #range_begin..=#range_end => #sub_compo_field.item_element_infos(index - #range_begin + 1),
                ));
            }
            if sc.has_testable_properties(root) {
                element_testable_properties_branch.push(quote!(
                    #range_begin..=#range_end => #sub_compo_field.element_testable_properties(index - #range_begin + 1),
                ));
                element_testable_property_value_branch.push(quote!(
                    #range_begin..=#range_end => #sub_compo_field.element_testable_property_value(index - #range_begin + 1, property_name),
                ));
            }
        }

        sub_component_names.push(field_name);
        sub_component_types.push(sub_component_id);
    }

    let popup_id_names =
        component.popup_windows.iter().enumerate().map(|(i, _)| internal_popup_id(i));

    for twb in &component.two_way_bindings {
        let p1 = access_local_member(&twb.prop1, &ctx);
        let r = if let Some(info) = twb.resolve_model(&ctx) {
            generate_model_two_way_binding(&ctx, &info, &p1, &twb.field_access)
        } else {
            let p2 = access_member(&twb.prop2, &ctx);
            p2.then(|p2| {
                if twb.field_access.is_empty() {
                    quote!(sp::Property::link_two_way(#p1, #p2))
                } else {
                    let (access, ty) =
                        lower_field_access_chain(ctx.property_ty(&twb.prop2), &twb.field_access);
                    let to_property_value =
                        set_primitive_property_value(&ty, quote!(s #access .clone()));
                    let to_struct_value =
                        primitive_value_from_property_value(&ty, quote!((*v).clone()));
                    quote!(sp::Property::link_two_way_with_map(#p2, #p1, |s| #to_property_value, |s, v| s #access = #to_struct_value))
                }
            })
        };
        init.push(quote!(#r;))
    }

    // The pre-init code (custom font registration) runs before the property initialization.
    let pre_init_code: Vec<TokenStream> = component
        .pre_init_code
        .iter()
        .map(|e| {
            let code = compile_expression(&e.borrow(), &ctx);
            quote!(#code;)
        })
        .collect();
    init.splice(0..0, pre_init_code);

    // Initialize all properties which have an initial value in the slint file
    // This sets up also the callback handler and bindings
    for (prop, expression) in &component.property_init {
        handle_property_init(prop, expression, &mut init, &ctx)
    }
    if !component.const_properties.is_empty() {
        let constant_count = component.const_properties.len();
        let fields = component.const_properties.iter().map(|prop| {
            let (path, sc) =
                follow_sub_component_path_idents(root, component, &prop.sub_component_path);
            match &prop.reference {
                llr::LocalMemberIndex::Property(index) => {
                    let name = ident(&sc.properties[*index].name);
                    quote!(#path #name)
                }
                llr::LocalMemberIndex::Native { item_index, prop_name, .. } => {
                    let item = ident(&sc.items[*item_index].name);
                    let prop = ident(prop_name);
                    quote!(#path #item.#prop)
                }
                _ => unreachable!("only properties can be constant"),
            }
        });
        init.push(quote!({
            static CONSTANT_PROPERTIES: [sp::PlaceOffset; #constant_count] = unsafe {
                let it = ::core::mem::MaybeUninit::<#inner_component_id>::uninit();
                let it = it.as_ptr();
                sp::offsets(it as *const (), [#(&raw const (*it).#fields as *const ()),*])
            };
            sp::set_constant_offsets(_self as *const Self as sp::Object, &CONSTANT_PROPERTIES)
        };));
    }

    user_init_code.extend(component.init_code.iter().map(|e| {
        let code = compile_expression(&e.borrow(), &ctx);
        quote!(#code;)
    }));

    user_init_code.extend(component.change_callbacks.iter().enumerate().map(|(idx, (p, e))| {
        let code = compile_expression(&e.borrow(), &ctx);
        let prop = compile_expression(&Expression::PropertyReference(p.clone()), &ctx);
        let change_tracker = format_ident!("change_tracker{idx}");
        quote! {
            #[allow(dead_code, unused)]
            sp::track_change(
                &_self.#change_tracker,
                self_rc,
                |object| {
                    let _self = sp::component::<Self>(object);
                    #prop
                },
                |object, _| {
                    let _self = sp::component::<Self>(object);
                    #code;
                }
            );
        }
    }));

    let layout_info_h = compile_expression_no_parenthesis(&component.layout_info_h.borrow(), &ctx);
    let layout_info_v = compile_expression_no_parenthesis(&component.layout_info_v.borrow(), &ctx);
    let grid_layout_input_for_repeated_fn =
        component.grid_layout_input_for_repeated.as_ref().map(|expr| {
            let expr = compile_expression_no_parenthesis(&expr.borrow(), &ctx);
            quote! {
                unsafe fn grid_layout_input_for_repeated(
                    &self,
                    new_row: bool,
                    result: &mut [sp::GridLayoutInputData],
                ) { unsafe {
                    let _self = self;
                    #expr
                } }
            }
        });

    let flexbox_layout_item_info_for_repeated_fn =
        component.flexbox_layout_item_info_for_repeated.as_ref().map(|expr| {
            let expr = compile_expression(&expr.borrow(), &ctx);
            quote! {
                unsafe fn flexbox_layout_item_info_for_repeated(
                    &self,
                ) -> sp::FlexboxLayoutItemInfo { unsafe {
                    let _self = self;
                    #expr
                } }
            }
        });

    let cross_axis_self_alignment_for_repeated_fn =
        component.cross_axis_self_alignment_for_repeated.as_ref().map(|(_, expr)| {
            let expr = compile_expression(&expr.borrow(), &ctx);
            quote! {
                unsafe fn cross_axis_self_alignment_for_repeated(
                    &self,
                ) -> sp::CrossAxisAlignment { unsafe {
                    let _self = self;
                    #expr
                } }
            }
        });

    let layout_order_for_repeated_fn =
        component.layout_order_for_repeated.as_ref().map(|(_, expr)| {
            let expr = compile_expression(&expr.borrow(), &ctx);
            quote! {
                unsafe fn layout_order_for_repeated(&self) -> i32 { unsafe {
                    let _self = self;
                    #expr
                } }
            }
        });

    let timer_names =
        component.timers.iter().enumerate().map(|(idx, _)| format_ident!("timer{idx}"));
    let update_timers = (!component.timers.is_empty()).then(|| {
        let updt = component.timers.iter().enumerate().map(|(idx, tmr)| {
            let ident = format_ident!("timer{idx}");
            let interval = compile_expression(&tmr.interval.borrow(), &ctx);
            let running = compile_expression(&tmr.running.borrow(), &ctx);
            let callback = compile_expression(&tmr.triggered.borrow(), &ctx);
            let context = access_context(&ctx);
            quote!(
                let millis = if #running { (#interval) as i64 } else { -1 };
                if millis >= 0 {
                    let interval = ::core::time::Duration::from_millis(millis as u64);
                    if !self.#ident.running() || interval != self.#ident.interval() {
                        let self_weak = self.tree_base.weak();
                        #context.start_timer(&self.#ident, sp::TimerMode::Repeated, interval, move || {
                            if let Some(self_rc) = self_weak.upgrade::<Self>() {
                                let _self = &*self_rc;
                                #callback
                            }
                        });
                    }
                } else {
                    self.#ident.stop();
                }
            )
        });
        user_init_code.push(quote!(_self.update_timers();));
        quote!(
            unsafe fn update_timers(&self) { unsafe {
                let _self = self;
                #(#updt)*
            } }
        )
    });

    let tree_link =
        is_item_tree_root.then(|| quote!(pub(super) tree_link: sp::TreeLink<SharedGlobals>,));
    debug_assert_eq!(component.needs_user_init(root), !user_init_code.is_empty());
    let this = quote!(let _self = &*(self_rc.object() as *const Self););
    let mut chunk_fns = Vec::new();
    let init = emit_in_chunks(
        "init",
        init,
        &quote!(self_rc: sp::This, tree_index: u32, tree_index_of_first_child: u32),
        &quote!(self_rc, tree_index, tree_index_of_first_child),
        &this,
        true,
        &mut chunk_fns,
    );
    let user_init_code = emit_in_chunks(
        "user_init",
        user_init_code,
        &quote!(self_rc: sp::This),
        &quote!(self_rc),
        &this,
        false,
        &mut chunk_fns,
    );

    let user_init_fn = (!user_init_code.is_empty()).then(|| {
        quote!(
            pub(super) unsafe fn user_init(self_rc: sp::This) {
                unsafe {
                    #this
                    #(#user_init_code)*
                }
            }
        )
    });
    let accessibility_fns = component.has_accessibility(root).then(|| {
        quote!(
            pub(super) unsafe fn accessible_role(&self, index: u32) -> sp::AccessibleRole { unsafe {
                let _self = self;
                match index {
                    #(#accessible_role_branch)*
                    _ => sp::AccessibleRole::default(),
                }
            } }

            pub(super) unsafe fn accessible_string_property(
                &self,
                index: u32,
                what: sp::AccessibleStringProperty,
                result: &mut sp::SharedString,
            ) -> bool { unsafe {
                let _self = self;
                match (index, what) {
                    #(#accessible_string_property_branch)*
                    _ => false,
                }
            } }

            pub(super) unsafe fn accessibility_action(&self, index: u32, action: &sp::AccessibilityAction) { unsafe {
                let _self = self;
                match (index, action) {
                    #(#accessibility_action_branch)*
                    _ => (),
                }
            } }

            pub(super) unsafe fn supported_accessibility_actions(&self, index: u32) -> sp::SupportedAccessibilityAction { unsafe {
                let _self = self;
                match index {
                    #(#supported_accessibility_actions_branch)*
                    _ => ::core::default::Default::default(),
                }
            } }
        )
    });
    let has_repeaters = component.has_repeaters(root);
    // The runtime searches them
    dynamic.sort_by_key(|(first, _)| *first);
    let dynamic = dynamic.into_iter().map(|(_, node)| node);
    let dynamic = has_repeaters.then(|| {
        quote!(
            /// What instantiates the dynamic nodes of the component
            pub(super) const DYNAMIC: &'static [sp::Dynamic<SharedGlobals>] = unsafe {
                let it = ::core::mem::MaybeUninit::<Self>::uninit();
                let it = it.as_ptr();
                sp::check_component(it as *const (), &raw const (*it).tree_base);
                &[#(#dynamic),*]
            };
        )
    });
    let tree_fns = quote!(
        pub(super) unsafe fn layout_info(&self, orientation: sp::Orientation) -> sp::LayoutInfo { unsafe {
            let _self = self;
            match orientation {
                sp::Orientation::Horizontal => #layout_info_h,
                sp::Orientation::Vertical => #layout_info_v,
            }
        } }

        pub(super) unsafe fn item_geometry(&self, index: u32) -> sp::LogicalRect { unsafe {
            let _self = self;
            // The result of the expression is an anonymous struct, `{height: length, width: length, x: length, y: length}`
            // fields are in alphabetical order
            let (h, w, x, y) = match index {
                #(#item_geometry_branch)*
                _ => return ::core::default::Default::default()
            };
            sp::euclid::rect(x, y, w, h)
        } }

        #accessibility_fns
    );
    let element_infos_fn = component.has_element_infos(root).then(|| {
        quote!(
            pub(super) unsafe fn item_element_infos(&self, index: u32) -> sp::Option<sp::SharedString> { unsafe {
                let _self = self;
                match index {
                    #(#item_element_infos_branch)*
                    _ => { ::core::default::Default::default() }
                }
            } }
        )
    });
    let testable_properties_fns = component.has_testable_properties(root).then(|| {
        quote!(
            pub(super) unsafe fn element_testable_properties(&self, index: u32) -> sp::Option<sp::SharedString> { unsafe {
                let _self = self;
                match index {
                    #(#element_testable_properties_branch)*
                    _ => { ::core::default::Default::default() }
                }
            } }

            pub(super) unsafe fn element_testable_property_value(&self, index: u32, property_name: &str) -> sp::Option<sp::SharedString> { unsafe {
                #![allow(unused, unreachable_patterns)]
                let _self = self;
                match index {
                    #(#element_testable_property_value_branch)*
                    _ => { ::core::default::Default::default() }
                }
            } }
        )
    });

    quote!(
        #[derive(Default)]
        #[repr(C)]
        pub struct #inner_component_id {
            pub(super) tree_base: sp::ComponentBase<SharedGlobals>,
            #tree_link
            #(pub(super) #item_names : sp::#item_types,)*
            #(pub(super) #sub_component_names : #sub_component_types,)*
            #(pub(super) #popup_id_names : ::core::cell::Cell<sp::Option<::core::num::NonZeroU32>>,)*
            #(pub(super) #declared_property_vars : sp::Property<#declared_property_types>,)*
            #(pub(super) #declared_callbacks : sp::Callback<(#(#declared_callbacks_types,)*), #declared_callbacks_ret>,)*
            #(pub(super) #callback_tracker_names : sp::Property<()>,)*
            #(pub(super) #repeated_element_components,)*
            #(pub(super) #change_tracker_names : sp::ChangeTracker,)*
            #(pub(super) #timer_names : sp::Timer,)*
        }

        impl #inner_component_id {
            pub(super) unsafe fn init(
                self_rc: sp::This,
                globals: sp::Rc<SharedGlobals>,
                tree_index: u32,
                tree_index_of_first_child: u32,
            ) -> ::core::result::Result<(), slint::PlatformError> {
                unsafe {
                    #this
                    _self.tree_base.start(self_rc, globals, tree_index, tree_index_of_first_child);
                    #(#init)*
                    ::core::result::Result::Ok(())
                }
            }

            #user_init_fn

            #(#chunk_fns)*

            #dynamic

            #grid_layout_input_for_repeated_fn

            #flexbox_layout_item_info_for_repeated_fn

            #cross_axis_self_alignment_for_repeated_fn

            #layout_order_for_repeated_fn

            #tree_fns

            #element_infos_fn

            #testable_properties_fns

            #update_timers

            #(#declared_functions)*
        }

    )
}

fn generate_functions(functions: &[llr::Function], ctx: &EvaluationContext) -> Vec<TokenStream> {
    functions
        .iter()
        .map(|f| {
            let mut ctx2 = ctx.clone();
            ctx2.argument_types = &f.args;
            let tokens_for_expression = compile_expression(&f.code.borrow(), &ctx2);
            let as_ = if f.ret_ty == Type::Void {
                Some(quote!(;))
            } else if f.code.borrow().ty(&ctx2) == Type::Invalid {
                // Don't cast if the Rust code is the never type, as with return statements inside a block, the
                // type of the return expression is `()` instead of `!`.
                None
            } else {
                Some(quote!(as _))
            };
            let fn_id = ident(&format!("fn_{}", f.name));
            let args_ty =
                f.args.iter().map(|a| rust_primitive_type(a).unwrap()).collect::<Vec<_>>();
            let return_type = rust_primitive_type(&f.ret_ty).unwrap();
            let args_name =
                (0..f.args.len()).map(|i| format_ident!("arg_{}", i)).collect::<Vec<_>>();

            quote! {
                #[allow(dead_code, unused)]
                pub unsafe fn #fn_id(&self, #(#args_name : #args_ty,)*) -> #return_type { unsafe {
                    let _self = self;
                    let args = (#(#args_name,)*);
                    (#tokens_for_expression) #as_
                } }
            }
        })
        .collect()
}

fn generate_global(
    global_idx: llr::GlobalIdx,
    global: &llr::GlobalComponent,
    root: &llr::CompilationUnit,
    compiler_config: &CompilerConfiguration,
    global_exports: &mut Vec<TokenStream>,
) -> TokenStream {
    let mut declared_property_vars = Vec::new();
    let mut declared_property_types = Vec::new();
    let mut declared_callbacks = Vec::new();
    let mut declared_callbacks_types = Vec::new();
    let mut declared_callbacks_ret = Vec::new();

    for property in global.properties.iter() {
        declared_property_vars.push(ident(&property.name));
        declared_property_types.push(rust_property_type(&property.ty).unwrap());
    }
    let mut callback_tracker_names = Vec::new();

    for callback in &global.callbacks {
        let callback_args =
            callback.args.iter().map(|a| rust_primitive_type(a).unwrap()).collect::<Vec<_>>();
        declared_callbacks.push(ident(&callback.name));
        declared_callbacks_types.push(callback_args);
        declared_callbacks_ret.push(rust_primitive_type(&callback.ret_ty));
        if callback.needs_tracker {
            callback_tracker_names.push(callback_tracker_ident(&callback.name));
        }
    }

    let mut init = Vec::new();
    let inner_component_id = global_inner_name(global);

    #[cfg(slint_debug_property)]
    init.push(quote!(
        #(self_rc.#declared_property_vars.debug_name.replace(
            concat!(stringify!(#inner_component_id), ".", stringify!(#declared_property_vars)).into());)*
    ));

    let ctx = EvaluationContext::new_global(
        root,
        global_idx,
        RustGeneratorContext { global_access: quote!(_self.globals()) },
    );

    let declared_functions = generate_functions(global.functions.as_ref(), &ctx);

    for (property_index, expression) in &global.init_values {
        handle_property_init(
            &llr::LocalMemberReference::from(property_index.clone()).into(),
            expression,
            &mut init,
            &ctx,
        )
    }
    for (property_index, cst) in global.const_properties.iter_enumerated() {
        if *cst {
            let rust_property = access_local_member(&property_index.into(), &ctx);
            init.push(quote!(#rust_property.set_constant();))
        }
    }

    let public_component_id = ident(&global.name);
    let global_id = format_ident!("global_{}", public_component_id);

    let change_tracker_names = global
        .change_callbacks
        .keys()
        .map(|idx| format_ident!("change_tracker{}", usize::from(*idx)));
    init.extend(global.change_callbacks.iter().map(|(p, e)| {
        let code = compile_expression(&e.borrow(), &ctx);
        let prop = access_local_member(&(*p).into(), &ctx);
        let change_tracker = format_ident!("change_tracker{}", usize::from(*p));
        quote! {
            #[allow(dead_code, unused)]
            _self.#change_tracker.init(
                self_rc.globals.get().unwrap().clone(),
                move |global_weak| {
                    let self_rc = global_weak.upgrade().unwrap().#global_id.clone();
                    let _self = self_rc.as_ref();
                    #prop.get()
                },
                move |global_weak, _| {
                    let self_rc = global_weak.upgrade().unwrap().#global_id.clone();
                    let _self = self_rc.as_ref();
                    #code;
                }
            );
        }
    }));

    let mut chunk_fns = Vec::new();
    let init = emit_in_chunks(
        "init",
        init,
        &quote!(self_rc: ::core::pin::Pin<sp::Rc<Self>>),
        &quote!(self_rc.clone()),
        &quote!(let _self = self_rc.as_ref();),
        false,
        &mut chunk_fns,
    );

    let pub_token = if compiler_config.library_name.is_some() && !global.is_builtin {
        global_exports.push(quote! (#inner_component_id));
        quote!(pub)
    } else {
        quote!()
    };

    let public_interface = global.exported.then(|| {
        let property_and_callback_accessors = public_api(
            &global.public_properties,
            &global.private_properties,
            quote!(self.0.as_ref()),
            &ctx,
        );
        let aliases = global.aliases.iter().map(|name| ident(name));
        let getters = generate_global_getters(global, root);

        let strong_handle_impl = quote!(
            impl slint::StrongHandle for #public_component_id<'static> {
                type WeakInner = sp::Weak<#inner_component_id>;

                fn upgrade_from_weak_inner(inner: &Self::WeakInner) -> ::core::option::Option<Self> {
                    let inner = ::core::pin::Pin::new(inner.upgrade()?);
                    ::core::option::Option::Some(Self(inner, ::core::marker::PhantomData::default()))
                }
            }
        );

        quote!(
            pub struct #public_component_id<'a>(#pub_token ::core::pin::Pin<sp::Rc<#inner_component_id>>, #pub_token ::core::marker::PhantomData<&'a #inner_component_id>);

            impl<'a> #public_component_id<'a> {
                #property_and_callback_accessors
            }
            #(pub type #aliases<'a> = #public_component_id<'a>;)*
            #getters

            #strong_handle_impl
        )
    });

    let private_interface = (!global.is_builtin).then(|| {
        quote!(
            #[derive(sp::FieldOffsets, Default)]
            #[const_field_offset(sp::const_field_offset)]
            #[repr(C)]
            #[pin]
            pub struct #inner_component_id {
                #(#pub_token  #declared_property_vars: sp::Property<#declared_property_types>,)*
                #(#pub_token  #declared_callbacks: sp::Callback<(#(#declared_callbacks_types,)*), #declared_callbacks_ret>,)*
                #(#pub_token  #callback_tracker_names : sp::Property<()>,)*
                #(#pub_token  #change_tracker_names : sp::ChangeTracker,)*
                globals : sp::OnceCell<sp::Weak<SharedGlobals>>,
            }

            impl #inner_component_id {
                // Shorthand used by the generated expression code: the member access is
                // emitted for every global property access, so keep it as small as possible.
                fn globals(&self) -> sp::Rc<SharedGlobals> {
                    self.globals.get().unwrap().upgrade().unwrap()
                }
                fn new() -> ::core::pin::Pin<sp::Rc<Self>> {
                    sp::Rc::pin(Self::default())
                }
                fn init(self: ::core::pin::Pin<sp::Rc<Self>>, globals: &sp::Rc<SharedGlobals>) {
                    unsafe {
                        let _ = self.globals.set(sp::Rc::downgrade(globals));
                        let self_rc = self;
                        let _self = self_rc.as_ref();
                        #(#init)*
                    }
                }

                #(#chunk_fns)*

                #(#declared_functions)*
            }
        )
    });

    quote!(#private_interface #public_interface)
}

fn generate_global_getters(
    global: &llr::GlobalComponent,
    root: &llr::CompilationUnit,
) -> TokenStream {
    let public_component_id = ident(&global.name);
    let global_id = format_ident!("global_{}", public_component_id);

    let getters = root.public_components.iter().map(|c| {
        let root_component_id = ident(&c.name);
        quote! {
            impl<'a> slint::Global<'a, #root_component_id> for #public_component_id<'a> {
                type StaticSelf = #public_component_id<'static>;

                fn get(component: &'a #root_component_id) -> Self {
                    Self(component.0.tree_base.globals().#global_id.clone(), ::core::marker::PhantomData::default())
                }

                fn as_weak(&self) -> slint::Weak<Self::StaticSelf> {
                    let inner = ::core::pin::Pin::into_inner(self.0.clone());
                    slint::Weak::new(sp::Rc::downgrade(&inner))
                }
            }
        }
    });

    quote! (
        #(#getters)*
    )
}

fn generate_item_tree(
    sub_tree: &llr::ItemTree,
    root: &llr::CompilationUnit,
    parent_ctx: Option<&ParentScope>,
    index_property: Option<llr::PropertyIdx>,
    is_popup: bool,
) -> TokenStream {
    let item_tree_body =
        generate_item_tree_body(sub_tree, root, parent_ctx, index_property, is_popup);
    let sub_comp = generate_sub_component(sub_tree.root, root, parent_ctx, true);
    quote!(#sub_comp #item_tree_body)
}

/// What makes a component an item tree of its own: its `TreeInfo`, for the code all of them share.
fn generate_item_tree_body(
    sub_tree: &llr::ItemTree,
    root: &llr::CompilationUnit,
    parent_ctx: Option<&ParentScope>,
    index_property: Option<llr::PropertyIdx>,
    is_popup: bool,
) -> TokenStream {
    let inner_component_id = self::inner_component_id(&root.sub_components[sub_tree.root]);
    let parent_node = match parent_ctx {
        None => quote!(None),
        Some(ParentScope { repeater_index: None, .. }) => quote!(Root),
        Some(ParentScope { repeater_index: Some(idx), sub_component, .. }) => {
            let index = root.sub_components[*sub_component].repeated[*idx].index_in_tree;
            quote!(Repeater(#index))
        }
    };
    let mut item_tree_array: Vec<TokenStream> = Vec::new();
    let mut item_array = Vec::new();
    let mut z_sorted_nodes: Vec<(usize, &llr::TreeNode)> = Vec::new();
    sub_tree.tree.visit_in_array(&mut |node, children_offset, parent_index| {
        let parent_index = parent_index as u32;
        let (_, component) =
            follow_sub_component_path(root, sub_tree.root, &node.sub_component_path);

        if node.z_sort_order_property.is_some() {
            z_sorted_nodes.push((item_tree_array.len(), node));
        }

        match node.item_index {
            Either::Right(mut repeater_index) => {
                assert_eq!(node.children.len(), 0);
                let mut sub_component = &root.sub_components[sub_tree.root];
                for i in &node.sub_component_path {
                    repeater_index += sub_component.sub_components[*i].repeater_offset;
                    sub_component = &root.sub_components[sub_component.sub_components[*i].ty];
                }
                item_tree_array.push(quote!(
                    sp::ItemTreeNode::DynamicTree {
                        index: #repeater_index,
                        parent_index: #parent_index,
                    }
                ));
            }
            Either::Left(item_index) => {
                let item = &component.items[item_index];

                let children_count = node.children.len() as u32;
                let children_index = children_offset as u32;
                let item_array_len = item_array.len() as u32;
                let is_accessible = node.is_accessible;
                item_tree_array.push(quote!(
                    sp::ItemTreeNode::Item {
                        is_accessible: #is_accessible,
                        children_count: #children_count,
                        children_index: #children_index,
                        parent_index: #parent_index,
                        item_array_index: #item_array_len,
                    }
                ));

                let (path, _) = follow_sub_component_path_idents(
                    root,
                    &root.sub_components[sub_tree.root],
                    &node.sub_component_path,
                );
                let name = ident(&item.name);
                let class = ident(&item.ty.class_name);
                item_array.push(quote!(
                    sp::item_place::<sp::#class>(it as *const (), &raw const (*it).#path #name)
                ));
            }
        }
    });

    let root_component = &root.sub_components[sub_tree.root];
    let optional = |has: bool, value: TokenStream| {
        if has { quote!(sp::Some(#value)) } else { quote!(sp::None) }
    };
    let debug_info = optional(root.has_debug_info, {
        let infos = optional(
            root_component.has_element_infos(root),
            quote!(sp::erase_element_info(#inner_component_id::item_element_infos)),
        );
        let has_testable_properties = root_component.has_testable_properties(root);
        let properties = optional(
            has_testable_properties,
            quote!(sp::erase_element_info(#inner_component_id::element_testable_properties)),
        );
        let value = optional(
            has_testable_properties,
            quote!(sp::erase_property_value(#inner_component_id::element_testable_property_value)),
        );
        quote!(sp::DebugInfo {
            element_infos: #infos,
            testable_properties: #properties,
            testable_property_value: #value,
        })
    });
    let accessibility = optional(
        root_component.has_accessibility(root),
        quote!(sp::Accessibility {
            role: sp::erase_role(#inner_component_id::accessible_role),
            string_property: sp::erase_string_property(#inner_component_id::accessible_string_property),
            action: sp::erase_action(#inner_component_id::accessibility_action),
            supported_actions: sp::erase_supported_actions(#inner_component_id::supported_accessibility_actions),
        }),
    );
    let dynamic = if root_component.has_repeaters(root) {
        quote!(#inner_component_id::DYNAMIC)
    } else {
        quote!(&[])
    };
    let user_init =
        optional(root_component.needs_user_init(root), quote!(#inner_component_id::user_init));
    let subtree_index = index_property.map_or_else(
        || quote!(sp::None),
        |index| {
            debug_assert_eq!(root_component.properties[index].ty, Type::Int32);
            let index = ident(&root_component.properties[index].name);
            quote!(sp::Some(sp::property_offset::<i32>(it as *const (), &raw const (*it).#index)))
        },
    );
    let z_sorted = z_sorted_nodes.iter().map(|(index, _)| *index as isize).collect::<Vec<_>>();
    let collect_z_fn = (!z_sorted_nodes.is_empty()).then(|| {
        let ctx = EvaluationContext::new_sub_component(
            root,
            sub_tree.root,
            RustGeneratorContext { global_access: quote!(_self.tree_base.globals()) },
            parent_ctx,
        );
        let z_match_arms = z_sorted_nodes.iter().map(|(node_idx, node)| {
            let idx_lit = *node_idx as isize;
            let sources = node.z_sort_order_property.as_ref().unwrap();
            // The closure pushes one (child_offset, instance, z) entry per child, or one
            // per instance for repeated children with per-instance z; the runtime sorts
            // the entries and visits them in z order.
            let pushes = sources.iter().zip(&node.children).enumerate().map(|(k, (source, child))| {
                let k = k as u32;
                match source {
                    llr::ZSource::Expression(e) => {
                        let e = compile_expression(&e.borrow(), &ctx);
                        quote!(push(#k, sp::None, #e as f32);)
                    }
                    llr::ZSource::RepeaterInstances => {
                        let itertools::Either::Right(repeater_index) = child.item_index else {
                            unreachable!("per-instance z is only set on repeated children")
                        };
                        let (compo_path, _) =
                            follow_sub_component_path(root, sub_tree.root, &child.sub_component_path);
                        let repeater = format_ident!("repeater{}", repeater_index);
                        let repeater = pin_field(quote!(_self #compo_path.#repeater));
                        quote!(#repeater.for_each_instance_z(&mut |instance, z| push(#k, sp::Some(instance), z));)
                    }
                }
            });
            quote!(#idx_lit => { #(#pushes)* })
        });
        quote! {
            /// For the nodes in `z_sorted`
            pub(super) unsafe fn collect_z(&self, index: isize, push: &mut dyn FnMut(u32, sp::Option<u32>, f32)) { unsafe {
                let _self = self;
                match index {
                    #(#z_match_arms)*
                    _ => {}
                }
            } }
        }
    });
    let collect_z = optional(
        collect_z_fn.is_some(),
        quote!(sp::erase_collect_z(#inner_component_id::collect_z)),
    );

    // The root component is the one that is not instantiated by another. Its globals refer to it,
    // and are initialized once it has them (see `init_globals`).
    let new_fn = (!is_popup && parent_ctx.is_none()).then(|| {
        quote!(
            pub(super) fn new(
                context: sp::SlintContext,
            ) -> ::core::result::Result<sp::VRc<sp::ItemTreeVTable, Self>, slint::PlatformError>
            {
                let self_rc = sp::VRc::new(Self::default());
                let tree = sp::VRc::into_dyn(self_rc.clone());
                let globals = SharedGlobals::new(sp::VRc::downgrade(&tree), context);
                unsafe {
                    sp::prepare_tree(
                        &tree,
                        <Self as sp::GeneratedTree<SharedGlobals>>::INFO,
                        sp::None,
                        globals.clone(),
                    );
                    globals.init_globals();
                    sp::init_tree::<SharedGlobals>(&tree)?;
                }
                ::core::result::Result::Ok(self_rc)
            }
        )
    });
    let extra_fns = (new_fn.is_some() || collect_z_fn.is_some())
        .then(|| quote!(impl #inner_component_id { #new_fn #collect_z_fn }));

    let info_id = format_ident!("INFO_{}", usize::from(sub_tree.root));
    quote!(
        #extra_fns

        unsafe impl sp::HasStaticVTable<sp::ItemTreeVTable> for #inner_component_id {
            const STATIC_VTABLE: &'static sp::ItemTreeVTable = &#info_id.vtable;
        }

        unsafe impl sp::GeneratedTree<SharedGlobals> for #inner_component_id {
            const INFO: &'static sp::TreeInfo<SharedGlobals> = &#info_id;
        }

        static #info_id: sp::TreeInfo<SharedGlobals> = unsafe {
            let it = ::core::mem::MaybeUninit::<#inner_component_id>::uninit();
            let it = it.as_ptr();
            sp::check_tree(it as *const (), &raw const (*it).tree_base, &raw const (*it).tree_link);
            sp::TreeInfo {
                owner: sp::ComponentTag::of::<#inner_component_id>(),
                vtable: sp::tree_vtable::<SharedGlobals>(),
                nodes: &[#(#item_tree_array),*],
                items: &[#(#item_array),*],
                dynamic: #dynamic,
                parent_node: sp::ParentNode::#parent_node,
                init: #inner_component_id::init,
                user_init: #user_init,
                drop: sp::erase_drop::<#inner_component_id>(),
                layout: ::core::alloc::Layout::new::<#inner_component_id>(),
                subtree_index: #subtree_index,
                layout_info: sp::erase_layout_info(#inner_component_id::layout_info),
                item_geometry: sp::erase_item_geometry(#inner_component_id::item_geometry),
                accessibility: #accessibility,
                debug_info: #debug_info,
                z_sorted: &[#(#z_sorted),*],
                collect_z: #collect_z,
            }
        };
    )
}

fn generate_repeated_component(
    repeated: &llr::RepeatedElement,
    unit: &llr::CompilationUnit,
    parent_ctx: &ParentScope,
) -> TokenStream {
    let component =
        generate_item_tree(&repeated.sub_tree, unit, Some(parent_ctx), repeated.index_prop, false);
    generate_repeated_component_body(repeated, unit, parent_ctx, component)
}

fn generate_repeated_component_body(
    repeated: &llr::RepeatedElement,
    unit: &llr::CompilationUnit,
    parent_ctx: &ParentScope,
    component: TokenStream,
) -> TokenStream {
    let ctx = EvaluationContext {
        compilation_unit: unit,
        current_scope: EvaluationScope::SubComponent(repeated.sub_tree.root, Some(parent_ctx)),
        generator_state: RustGeneratorContext { global_access: quote!(_self.tree_base.globals()) },
        argument_types: &[],
    };

    let root_sc = &unit.sub_components[repeated.sub_tree.root];
    let inner_component_id = self::inner_component_id(root_sc);

    let grid_layout_input_data_fn = root_sc.grid_layout_input_for_repeated.as_ref().map(|_| {
        let has_inner_repeaters = llr::has_inner_repeaters(&root_sc.row_child_templates);
        if has_inner_repeaters {
            let templates = root_sc.row_child_templates.as_ref().unwrap();
            let static_count = llr::static_child_count(templates);

            // Generate fill code: one snippet per template entry.
            // new_row is re-evaluated per slot (write_idx == 0 && new_row) so that only the
            // first produced slot is marked as starting a new row.
            let fill_code: Vec<TokenStream> = templates
                .iter()
                .map(|entry| match entry {
                    llr::RowChildTemplateInfo::Static { .. } => quote! {
                        if write_idx < result.len() {
                            let mut data = statics[static_idx].clone();
                            data.new_row = write_idx == 0 && new_row;
                            result[write_idx] = data;
                        }
                        write_idx += 1;
                        static_idx += 1;
                    },
                    llr::RowChildTemplateInfo::Repeated { repeater_index, .. } => {
                        let inner_rep_id =
                            format_ident!("repeater{}", usize::from(*repeater_index));
                        quote! {
                            sp::pin_field(&_self.#inner_rep_id).track_instance_changes();
                            let inner_len = _self.#inner_rep_id.len();
                            for _i in 0..inner_len {
                                if write_idx < result.len() {
                                    // Let the inner cell report its own col/row/colspan/rowspan.
                                    if let Some(inner) = _self.#inner_rep_id.instance_at(_i) {
                                        inner.as_pin_ref().grid_layout_input_data(write_idx == 0 && new_row, core::slice::from_mut(&mut result[write_idx]));
                                    }
                                }
                                write_idx += 1;
                            }
                        }
                    }
                })
                .collect();
            let static_setup = if static_count > 0 {
                quote! {
                    let mut statics: [sp::GridLayoutInputData; #static_count] =
                        ::core::array::from_fn(|_| Default::default());
                    _self.grid_layout_input_for_repeated(new_row, &mut statics);
                    let mut static_idx: usize = 0;
                }
            } else {
                quote! {}
            };
            let static_finalize = if static_count > 0 {
                quote! {
                    let _ = static_idx; // avoid unused_assignments warning
                }
            } else {
                quote! {}
            };

            quote! {
                fn grid_layout_input_data(
                    self: ::core::pin::Pin<&Self>,
                    new_row: bool,
                    result: &mut [sp::GridLayoutInputData],
                ) { unsafe {
                    let _self = self.get_ref();
                    #static_setup
                    let mut write_idx: usize = 0;
                    #(#fill_code)*
                    #static_finalize
                    // Fill any remaining slots with auto-placed placeholders
                    // (Default leads to col=ROW_COL_AUTO, row=ROW_COL_AUTO, colspan=1, rowspan=1).
                    result[write_idx..].fill(Default::default());
                } }
            }
        } else {
            quote! {
                fn grid_layout_input_data(
                    self: ::core::pin::Pin<&Self>,
                    new_row: bool,
                    result: &mut [sp::GridLayoutInputData],
                ) { unsafe {
                    self.grid_layout_input_for_repeated(new_row, result)
                } }
            }
        }
    });

    let extra_fn = if let Some(listview) = &repeated.listview {
        let p_y = access_member(&listview.prop_y, &ctx).unwrap();
        let p_height = access_member(&listview.prop_height, &ctx).unwrap();
        quote! {
            fn listview_layout(
                self: ::core::pin::Pin<&Self>,
                offset_y: &mut sp::LogicalLength,
            ) -> sp::LogicalLength { unsafe {
                let _self = self.get_ref();
                #p_y.set(*offset_y);
                *offset_y += #p_height.get();
                sp::LogicalLength::new(self.layout_info(sp::Orientation::Horizontal).min)
            } }
        }
    } else {
        // The cell's `cross-axis-self-alignment` in a box layout, filled into the
        // returned LayoutItemInfo for the cross axis only, so the main-axis cache
        // stays independent of it; the remaining literals default it to `auto`.
        let align_self_field =
            root_sc.cross_axis_self_alignment_for_repeated.as_ref().map(|(cross_o, _)| {
                let cross_o = match cross_o {
                    Orientation::Horizontal => quote!(sp::Orientation::Horizontal),
                    Orientation::Vertical => quote!(sp::Orientation::Vertical),
                };
                quote!(cross_axis_self_alignment: if o == #cross_o {
                    self.cross_axis_self_alignment_for_repeated()
                } else {
                    ::core::default::Default::default()
                },)
            });
        // Likewise `layout-order`, for the main axis only: it just reorders that
        // solve.
        let order_field = root_sc.layout_order_for_repeated.as_ref().map(|(main_o, _)| {
            let main_o = match main_o {
                Orientation::Horizontal => quote!(sp::Orientation::Horizontal),
                Orientation::Vertical => quote!(sp::Orientation::Vertical),
            };
            quote!(layout_order: if o == #main_o {
                self.layout_order_for_repeated()
            } else {
                0
            },)
        });
        let layout_item_info_fn = root_sc.child_of_layout.then(|| {
            // Generate layout_item_info (from the RepeatedItemTree trait) in terms of ItemTree::layout_info
            if root_sc.is_repeated_row {
                // Repeated grid Rows cannot carry per-item box layout properties;
                // the row-scan literals below default those fields.
                debug_assert!(root_sc.cross_axis_self_alignment_for_repeated.is_none());
                debug_assert!(root_sc.layout_order_for_repeated.is_none());

                // A GridLayout measures an inner repeated child at the column
                // width it assigns it, like the static children measure at
                // their own (lazily pulled) width.
                let inner_constraint = |measure_at_cross_width: bool| {
                    let Some(e) =
                        root_sc.grid_row_child_cross_width.as_ref().filter(|_| measure_at_cross_width)
                    else {
                        return quote!(inner.as_pin_ref().layout_info(o));
                    };
                    let idx = ident(GRID_MEASURE_CHILD_INDEX_LOCAL);
                    let w = compile_expression(&e.borrow(), &ctx);
                    quote!(match o {
                        sp::Orientation::Vertical => inner
                            .as_pin_ref()
                            .layout_item_info_at_cross_width(({ let #idx = index; #w }) as f32)
                            .constraint,
                        sp::Orientation::Horizontal => inner.as_pin_ref().layout_info(o),
                    })
                };
                let body = if let Some(templates) = &root_sc.row_child_templates {
                    // Generate a sequential scan through all templates in declaration order.
                    // For each Static: check if count == index and return the precomputed info.
                    // For each Repeated: check if index falls within [count, count+len), and return the inner instance's info.
                    let n = templates.len();
                    let scan_steps: Vec<TokenStream> = templates
                        .iter()
                        .enumerate()
                        .map(|(i, entry)| {
                            let is_last = i + 1 == n;
                            match entry {
                            llr::RowChildTemplateInfo::Static { child_index } => {
                                let child = &root_sc.grid_layout_children[*child_index];
                                let layout_info_h_code =
                                    compile_expression(&child.layout_info_h.borrow(), &ctx);
                                let layout_info_v_code =
                                    compile_expression(&child.layout_info_v.borrow(), &ctx);
                                let advance = (!is_last).then(|| quote! { count += 1; });
                                quote! {
                                    if count == index {
                                        return sp::LayoutItemInfo {
                                            constraint: match o {
                                                sp::Orientation::Horizontal => #layout_info_h_code,
                                                sp::Orientation::Vertical => #layout_info_v_code,
                                            },
                                            ..::core::default::Default::default()
                                        };
                                    }
                                    #advance
                                }
                            }
                            llr::RowChildTemplateInfo::Repeated {
                                repeater_index,
                                measure_at_cross_width,
                            } => {
                                let inner_rep_id =
                                    format_ident!("repeater{}", usize::from(*repeater_index));
                                let inner_constraint = inner_constraint(*measure_at_cross_width);
                                let advance = (!is_last).then(|| quote! { count += inner_len; });
                                quote! {
                                    {
                                        sp::pin_field(&_self.#inner_rep_id).track_instance_changes();
                                        let inner_len = _self.#inner_rep_id.len();
                                        if index >= count && index - count < inner_len {
                                            if let Some(inner) = _self.#inner_rep_id.instance_at(index - count) {
                                                return sp::LayoutItemInfo {
                                                    constraint: #inner_constraint,
                                                    ..::core::default::Default::default()
                                                };
                                            }
                                        }
                                        #advance
                                    }
                                }
                            }
                        }})
                        .collect();

                    quote! {
                        if let Some(index) = child_index {
                            let _self = self.get_ref();
                            let mut count = 0usize;
                            #(#scan_steps)*
                            sp::LayoutItemInfo::default()
                        } else {
                            sp::LayoutItemInfo { constraint: self.layout_info(o), #align_self_field #order_field ..::core::default::Default::default() }
                        }
                    }
                } else {
                    quote! {
                        sp::LayoutItemInfo { constraint: self.layout_info(o), #align_self_field #order_field ..::core::default::Default::default() }
                    }
                };

                quote! {
                    fn layout_item_info(
                        self: ::core::pin::Pin<&Self>,
                        o: sp::Orientation,
                        child_index: sp::Option<usize>,
                    ) -> sp::LayoutItemInfo { unsafe {
                        #body
                    } }
                }
            } else { // not a repeated row
                quote! {
                    fn layout_item_info(
                        self: ::core::pin::Pin<&Self>,
                        o: sp::Orientation,
                        _child_index: sp::Option<usize>,
                    ) -> sp::LayoutItemInfo { unsafe {
                        sp::LayoutItemInfo { constraint: self.layout_info(o), #align_self_field #order_field ..::core::default::Default::default() }
                    } }
                }
            }
        });
        let flexbox_layout_item_info_fn =
            root_sc.flexbox_layout_item_info_for_repeated.as_ref().map(|_| {
                // Break the height-for-width recursion for a repeated instance
                // in a column FlexboxLayout: its vertical info must not read
                // self.width (set by the parent flex cache it is feeding).
                // Use the constrained vertical info (computed at the instance's
                // own preferred width via layoutinfo-v-with-constraint) instead.
                let v_constrained =
                    root_sc.layout_info_v_constrained_for_repeated.as_ref().map(|e| {
                        let v_info = compile_expression(&e.borrow(), &ctx);
                        quote! {
                            if matches!(o, sp::Orientation::Vertical) && child_index.is_none() {
                                info.constraint = #v_info;
                                return info;
                            }
                        }
                    });
                // A column FlexboxLayout calls this with its real container width
                // so a height-for-width instance wraps to the same height as an
                // equivalent static cell (instead of the preferred-width single
                // line that `flexbox_layout_item_info` returns). The expression
                // reads the `cross_width` local (matches CROSS_WIDTH_LOCAL).
                let at_cross_width_body = root_sc
                    .layout_info_v_at_cross_width_for_repeated
                    .as_ref()
                    .map(|e| {
                        let v_info = compile_expression(&e.borrow(), &ctx);
                        quote! { info.constraint = #v_info; }
                    })
                    .unwrap_or_else(|| {
                        quote! {
                            info.constraint =
                                self.layout_item_info(sp::Orientation::Vertical, sp::None).constraint;
                        }
                    });
                let cross_width_param = ident(CROSS_WIDTH_LOCAL);
                quote! {
                    fn flexbox_layout_item_info(
                        self: ::core::pin::Pin<&Self>,
                        o: sp::Orientation,
                        child_index: sp::Option<usize>,
                    ) -> sp::FlexboxLayoutItemInfo { unsafe {
                        let _self = self.get_ref();
                        let mut info = self.flexbox_layout_item_info_for_repeated();
                        #v_constrained
                        info.constraint = self.layout_item_info(o, child_index).constraint;
                        info
                    } }
                    fn flexbox_layout_item_info_at_cross_width(
                        self: ::core::pin::Pin<&Self>,
                        #cross_width_param: f32,
                    ) -> sp::FlexboxLayoutItemInfo { unsafe {
                        let _self = self.get_ref();
                        let mut info = self.flexbox_layout_item_info_for_repeated();
                        #at_cross_width_body
                        info
                    } }
                }
            });
        // A box layout calls this with the width it lays the instance out at,
        // so a height-for-width instance measures like an equivalent static
        // cell. Mirrors the flexbox `flexbox_layout_item_info_at_cross_width`;
        // the trait default (the plain `layout_item_info`) covers the other
        // repeated components. The per-item fields are the same as in
        // `layout_item_info`; `o` is fixed, so bind it locally and reuse those
        // guards. Don't delegate to `layout_item_info` for them: it measures
        // the constraint through `layout_info`, which is what this accessor
        // exists to avoid.
        let layout_item_info_at_cross_width_fn = root_sc
            .layout_info_v_at_cross_width_for_repeated
            .as_ref()
            .filter(|_| root_sc.flexbox_layout_item_info_for_repeated.is_none())
            .map(|e| {
                let info = compile_expression(&e.borrow(), &ctx);
                let param = ident(CROSS_WIDTH_LOCAL);
                quote! {
                    fn layout_item_info_at_cross_width(
                        self: ::core::pin::Pin<&Self>,
                        #param: f32,
                    ) -> sp::LayoutItemInfo { unsafe {
                        let _self = self.get_ref();
                        let o = sp::Orientation::Vertical;
                        sp::LayoutItemInfo { constraint: #info, #align_self_field #order_field ..::core::default::Default::default() }
                    } }
                }
            });
        quote! {
            #layout_item_info_fn
            #flexbox_layout_item_info_fn
            #layout_item_info_at_cross_width_fn
            #grid_layout_input_data_fn
        }
    };

    let data_type = if let Some(data_prop) = repeated.data_prop {
        rust_primitive_type(&root_sc.properties[data_prop].ty).unwrap()
    } else {
        quote!(())
    };

    let access_prop = |property_index: llr::PropertyIdx| {
        let reference = llr::LocalMemberReference::from(property_index);
        access_member(&reference.into(), &ctx).unwrap_place()
    };
    let index_prop = repeated.index_prop.into_iter().map(access_prop);
    let set_data_expr = repeated.data_prop.into_iter().map(|property_index| {
        let prop_type = ctx.relative_property_ty(&property_index.into(), 0);
        let data_prop = access_prop(property_index);
        let value_tokens = set_primitive_property_value(prop_type, quote!(_data));
        quote!(#data_prop.set(#value_tokens);)
    });
    let update_fn = (repeated.index_prop.is_some() || repeated.data_prop.is_some()).then(|| {
        quote!(
            fn update(&self, _index: usize, _data: Self::Data) {
                let _self = self;
                #(#index_prop.set(_index as _);)*
                #(#set_data_expr)*
            }
        )
    });
    // The instance of a conditional element is initialized through its `TreeInfo`.
    let init_fn = (repeated.index_prop.is_some() && root_sc.needs_user_init(unit)).then(|| {
        quote!(
            fn init(&self) {
                unsafe { Self::user_init(self.tree_base.strong().this()) }
            }
        )
    });
    let z_order_fn = repeated.dynamic_z.as_ref().map(|z_ref| {
        let ctx = EvaluationContext::new_sub_component(
            unit,
            repeated.sub_tree.root,
            RustGeneratorContext { global_access: quote!(_self.tree_base.globals()) },
            Some(parent_ctx),
        );
        let z_prop = access_member(z_ref, &ctx).get_property();
        quote! {
            fn z_order(self: ::core::pin::Pin<&Self>) -> sp::Option<f32> { unsafe {
                let _self = self.get_ref();
                sp::Some(#z_prop as f32)
            } }
        }
    });

    quote!(
        #component

        impl sp::RepeatedItemTree for #inner_component_id {
            type Data = #data_type;
            #update_fn
            #init_fn
            #z_order_fn
            #extra_fn
        }
    )
}

/// Return an identifier suitable for this component for internal use
fn inner_component_id(component: &llr::SubComponent) -> proc_macro2::Ident {
    format_ident!("Inner{}", ident(&component.name))
}

fn internal_popup_id(index: usize) -> proc_macro2::Ident {
    let mut name = index.to_string();
    name.insert_str(0, "popup_id_");
    ident(&name)
}

fn global_inner_name(g: &llr::GlobalComponent) -> TokenStream {
    if g.is_builtin {
        let i = ident(&g.name);
        quote!(sp::#i)
    } else {
        let i = format_ident!("Inner{}", ident(&g.name));
        quote!(#i)
    }
}

fn property_set_value_tokens(
    property: &llr::MemberReference,
    value_tokens: TokenStream,
    ctx: &EvaluationContext,
) -> TokenStream {
    let prop = access_member(property, ctx);
    if let Some((animation, map)) = &ctx.property_info(property).animation {
        let mut animation = (*animation).clone();
        map.map_expression(&mut animation);
        let animation_tokens = compile_expression(&animation, ctx);
        return prop
            .then(|prop| quote!(#prop.set_animated_value(#value_tokens, #animation_tokens)));
    }
    prop.then_place(|prop| quote!(#prop.set(#value_tokens)))
}

/// Returns the code that can access the given property or callback
fn access_member(reference: &llr::MemberReference, ctx: &EvaluationContext) -> MemberAccess {
    fn in_global(
        g: &llr::GlobalComponent,
        index: &llr::LocalMemberIndex,
        _self: TokenStream,
    ) -> MemberAccess {
        match index {
            llr::LocalMemberIndex::Property(property_idx) => {
                let property_name = ident(&g.properties[*property_idx].name);
                MemberAccess::Place(quote!(#_self.#property_name))
            }
            llr::LocalMemberIndex::Callback(callback_idx) => {
                let callback_name = ident(&g.callbacks[*callback_idx].name);
                MemberAccess::Place(quote!(#_self.#callback_name))
            }
            llr::LocalMemberIndex::Function(function_idx) => {
                let fn_id = ident(&format!("fn_{}", g.functions[*function_idx].name));
                MemberAccess::Direct(quote!(#_self.#fn_id))
            }
            llr::LocalMemberIndex::Native { .. }
            | llr::LocalMemberIndex::Timer(_)
            | llr::LocalMemberIndex::Repeater(_) => {
                unreachable!()
            }
        }
    }

    match reference {
        llr::MemberReference::Relative { parent_level, local_reference } => {
            if let Some(current_global) = ctx.current_global() {
                return in_global(current_global, &local_reference.reference, quote!(_self));
            }

            match &local_reference.reference {
                llr::LocalMemberIndex::Property(property_index) => {
                    let (compo_path, sub_component) = follow_sub_component_path(
                        ctx.compilation_unit,
                        ctx.parent_sub_component_idx(*parent_level).unwrap(),
                        &local_reference.sub_component_path,
                    );
                    let property_name = ident(&sub_component.properties[*property_index].name);
                    pinned_member(*parent_level, quote!(#compo_path.#property_name), ctx)
                }
                llr::LocalMemberIndex::Callback(callback_index) => {
                    let (compo_path, sub_component) = follow_sub_component_path(
                        ctx.compilation_unit,
                        ctx.parent_sub_component_idx(*parent_level).unwrap(),
                        &local_reference.sub_component_path,
                    );
                    let callback_name = ident(&sub_component.callbacks[*callback_index].name);
                    pinned_member(*parent_level, quote!(#compo_path.#callback_name), ctx)
                }
                llr::LocalMemberIndex::Function(function_index) => {
                    let parent_path = parent_access_path(*parent_level, ctx);
                    let mut sub_component = &ctx.compilation_unit.sub_components
                        [ctx.parent_sub_component_idx(*parent_level).unwrap()];
                    let mut compo_path =
                        parent_path.as_ref().map_or_else(|| quote!(_self), |_| quote!(x));
                    for i in &local_reference.sub_component_path {
                        let sub_component_name = ident(&sub_component.sub_components[*i].name);
                        compo_path = quote!(#compo_path.#sub_component_name);
                        sub_component = &ctx.compilation_unit.sub_components
                            [sub_component.sub_components[*i].ty];
                    }
                    let fn_id =
                        ident(&format!("fn_{}", sub_component.functions[*function_index].name));
                    match parent_path {
                        None => MemberAccess::Direct(quote!(#compo_path.#fn_id)),
                        Some(parent_path) => {
                            MemberAccess::OptionFn(parent_path, quote!(#compo_path.#fn_id))
                        }
                    }
                }
                llr::LocalMemberIndex::Timer(timer_index) => {
                    let (compo_path, _) = follow_sub_component_path(
                        ctx.compilation_unit,
                        ctx.parent_sub_component_idx(*parent_level).unwrap(),
                        &local_reference.sub_component_path,
                    );
                    let timer_ident = format_ident!("timer{}", usize::from(*timer_index));
                    pinned_member(*parent_level, quote!(#compo_path.#timer_ident), ctx)
                }
                llr::LocalMemberIndex::Repeater(repeater_index) => {
                    let (compo_path, _) = follow_sub_component_path(
                        ctx.compilation_unit,
                        ctx.parent_sub_component_idx(*parent_level).unwrap(),
                        &local_reference.sub_component_path,
                    );
                    let repeater_ident = format_ident!("repeater{}", usize::from(*repeater_index));
                    pinned_member(*parent_level, quote!(#compo_path.#repeater_ident), ctx)
                }
                llr::LocalMemberIndex::Native { item_index, prop_name, .. } => {
                    let (compo_path, sub_component) = follow_sub_component_path(
                        ctx.compilation_unit,
                        ctx.parent_sub_component_idx(*parent_level).unwrap(),
                        &local_reference.sub_component_path,
                    );
                    let item_name = ident(&sub_component.items[*item_index].name);
                    if prop_name.is_empty() {
                        // then this is actually a reference to the element itself
                        pinned_member(*parent_level, quote!(#compo_path.#item_name), ctx)
                    } else if matches!(
                        sub_component.items[*item_index].ty.lookup_property(prop_name),
                        Some(&Type::Function(..))
                    ) {
                        let property_name = ident(prop_name);
                        match parent_access_path(*parent_level, ctx) {
                            None => {
                                let item = pin_field(quote!(_self #compo_path.#item_name));
                                MemberAccess::Direct(quote!(#item.#property_name))
                            }
                            Some(parent_path) => {
                                let item = pin_field(quote!(x #compo_path.#item_name));
                                MemberAccess::OptionFn(parent_path, quote!(#item.#property_name))
                            }
                        }
                    } else {
                        let property_name = ident(prop_name);
                        pinned_member(
                            *parent_level,
                            quote!(#compo_path.#item_name.#property_name),
                            ctx,
                        )
                    }
                }
            }
        }
        llr::MemberReference::Global { global_index, member } => {
            let global = &ctx.compilation_unit.globals[*global_index];
            let s = if matches!(ctx.current_scope, EvaluationScope::Global(i) if i == *global_index)
            {
                quote!(_self)
            } else {
                let global_access = &ctx.generator_state.global_access;
                let global_id = format_ident!("global_{}", ident(&global.name));
                quote!(#global_access.#global_id)
            };
            in_global(global, member, s)
        }
    }
}

fn access_local_member(
    reference: &llr::LocalMemberReference,
    ctx: &EvaluationContext,
) -> TokenStream {
    access_member(&reference.clone().into(), ctx).unwrap()
}

/// Helper to access a member property/callback of a component.
///
/// Because the parent can be deleted (issue #3464), this might be an option when accessing the parent
#[derive(Clone)]
enum MemberAccess {
    /// The token stream is just an expression to the member
    Direct(TokenStream),
    /// The token stream is the place of the member in the current component or a global
    Place(TokenStream),
    /// The parent component, and the place of the member in it, from the first `.`
    ParentPlace(ParentPath, TokenStream),
    /// The token stream is a an expression to an option of the member
    Option(TokenStream),
    /// The first token stream is an option of the component, and the second is a path to the
    /// function relative to that component bound as `x`
    OptionFn(TokenStream, TokenStream),
}

impl MemberAccess {
    /// Used for code that is meant to return `()`
    fn then(self, f: impl FnOnce(TokenStream) -> TokenStream) -> TokenStream {
        self.then_named("x", f)
    }

    /// Like [`Self::then`], but names the binding the member is spliced from, so that this access
    /// can be nested inside another one without shadowing it.
    fn then_named(self, binding: &str, f: impl FnOnce(TokenStream) -> TokenStream) -> TokenStream {
        self.then_boxed(binding, Box::new(f))
    }

    /// Compiled once, not for each closure.
    fn then_boxed(
        self,
        binding: &str,
        f: Box<dyn FnOnce(TokenStream) -> TokenStream + '_>,
    ) -> TokenStream {
        let binding = format_ident!("{binding}");
        match self {
            MemberAccess::Direct(t) => f(t),
            MemberAccess::Place(place) => f(pin_field(place)),
            MemberAccess::ParentPlace(parent, suffix) => {
                let parent = parent.component();
                let r = f(pin_field(quote!(#binding #suffix)));
                quote!({ if let Some(#binding) = #parent { let _ = #r; } })
            }
            MemberAccess::Option(t) => {
                let r = f(quote!(#binding));
                quote!({ if let Some(#binding) = #t { let _ = #r; } })
            }
            MemberAccess::OptionFn(opt, inner) => {
                let r = f(inner);
                quote!({ if let Some(x) = &#opt { let _ = #r; } })
            }
        }
    }

    fn map_or_default(self, f: impl FnOnce(TokenStream) -> TokenStream) -> TokenStream {
        self.map_or_default_boxed(Box::new(f))
    }

    fn map_or_default_boxed(
        self,
        f: Box<dyn FnOnce(TokenStream) -> TokenStream + '_>,
    ) -> TokenStream {
        match self {
            MemberAccess::Direct(t) => f(t),
            MemberAccess::Place(place) => f(pin_field(place)),
            MemberAccess::ParentPlace(parent, suffix) => {
                let parent = parent.component();
                let r = f(pin_field(quote!(x #suffix)));
                quote!(match #parent { Some(x) => #r, None => ::core::default::Default::default() })
            }
            MemberAccess::Option(t) => {
                let r = f(quote!(x));
                quote!(match #t { Some(x) => #r, None => ::core::default::Default::default() })
            }
            MemberAccess::OptionFn(opt, inner) => {
                let r = f(inner);
                quote!(match &#opt { Some(x) => #r, None => ::core::default::Default::default() })
            }
        }
    }

    fn get_property(self) -> TokenStream {
        match self {
            MemberAccess::Direct(t) => quote!(#t.get()),
            MemberAccess::Place(place) => get_field(place),
            MemberAccess::ParentPlace(parent, suffix) => {
                let parent = parent.component();
                let value = get_field(quote!(x #suffix));
                quote!(match #parent { Some(x) => #value, None => ::core::default::Default::default() })
            }
            MemberAccess::Option(_) => self.map_or_default(|x| quote!(#x.get())),
            MemberAccess::OptionFn(..) => panic!("function is not a property"),
        }
    }

    /// To be used when we know that the reference was local
    #[track_caller]
    fn unwrap(&self) -> TokenStream {
        match self {
            MemberAccess::Direct(t) => quote!(#t),
            MemberAccess::Place(place) => pin_field(place.clone()),
            _ => panic!("not a local property?"),
        }
    }

    /// Like [`Self::unwrap`], to call a function that needs no pinned reference
    #[track_caller]
    fn unwrap_place(self) -> TokenStream {
        match self {
            MemberAccess::Place(place) => place,
            _ => self.unwrap(),
        }
    }

    /// Like [`Self::then`], to call a function that needs no pinned reference
    fn then_place(self, f: impl FnOnce(TokenStream) -> TokenStream) -> TokenStream {
        match self {
            MemberAccess::Place(place) => f(place),
            MemberAccess::ParentPlace(parent, suffix) => {
                let parent = parent.component();
                let r = f(quote!(x #suffix));
                quote!({ if let Some(x) = #parent { let _ = #r; } })
            }
            _ => self.then(f),
        }
    }
}

/// The place of the sub-component at `sub_component_path` within `root`, from the first `.`
fn follow_sub_component_path<'a>(
    compilation_unit: &'a llr::CompilationUnit,
    root: llr::SubComponentIdx,
    sub_component_path: &[llr::SubComponentInstanceIdx],
) -> (TokenStream, &'a llr::SubComponent) {
    let mut compo_path = quote!();
    let mut sub_component = &compilation_unit.sub_components[root];
    for i in sub_component_path {
        let sub_component_name = ident(&sub_component.sub_components[*i].name);
        compo_path = quote!(#compo_path.#sub_component_name);
        sub_component = &compilation_unit.sub_components[sub_component.sub_components[*i].ty];
    }
    (compo_path, sub_component)
}

/// Like [`follow_sub_component_path`], as the start of a field path for `offset_of!`: `a.b.`
fn follow_sub_component_path_idents<'a>(
    compilation_unit: &'a llr::CompilationUnit,
    root: &'a llr::SubComponent,
    sub_component_path: &[llr::SubComponentInstanceIdx],
) -> (TokenStream, &'a llr::SubComponent) {
    let mut compo_path = quote!();
    let mut sub_component = root;
    for i in sub_component_path {
        let sub_component_name = ident(&sub_component.sub_components[*i].name);
        compo_path = quote!(#compo_path #sub_component_name.);
        sub_component = &compilation_unit.sub_components[sub_component.sub_components[*i].ty];
    }
    (compo_path, sub_component)
}

fn access_window_adapter_field(ctx: &EvaluationContext) -> TokenStream {
    let global_access = &ctx.generator_state.global_access;
    quote!(&#global_access.window_adapter_impl())
}

/// The component instance that holds the native item `pr` refers to.
///
/// This is an `Option` when the item lives in an ancestor component: that chain can die while a
/// callback of a repeated element is still running — the enclosing popup closed itself, or the
/// model dropped the row the element belongs to — and then nothing must be emitted at all.
fn item_owner(pr: &llr::MemberReference, ctx: &EvaluationContext) -> MemberAccess {
    let llr::MemberReference::Relative { parent_level, .. } = pr else { unreachable!() };
    match parent_access_path(*parent_level, ctx) {
        None => MemberAccess::Direct(quote!(_self)),
        Some(parent_path) => MemberAccess::Option(parent_path),
    }
}

/// Tokens for the native item `pr` is about, relative to the component instance holding it (see
/// [`item_owner`]): the item and its `ItemRc`.
///
/// Taking the owner as a parameter is what lets a caller that needs both get them out of a single
/// walk of the parent chain.
fn native_item_from_owner(
    pr: &llr::MemberReference,
    ctx: &EvaluationContext,
    owner: &TokenStream,
) -> (TokenStream, TokenStream) {
    let llr::MemberReference::Relative { parent_level, local_reference } = pr else {
        unreachable!()
    };
    let llr::LocalMemberIndex::Native { item_index, .. } = &local_reference.reference else {
        unreachable!()
    };
    let root = ctx.parent_sub_component_idx(*parent_level).unwrap();
    let (suffix, sub_component) =
        follow_sub_component_path(ctx.compilation_unit, root, &local_reference.sub_component_path);
    let item_name = ident(&sub_component.items[*item_index].name);
    let member = pin_field(quote!(#owner #suffix.#item_name));
    let compo = quote!(#owner #suffix);
    let item_index_in_tree = sub_component.items[*item_index].index_in_tree;
    let item_index = proc_macro2::Literal::u32_unsuffixed(item_index_in_tree);
    (member, quote!(#compo.tree_base.item(#item_index)))
}

/// Compile `expr` to a Rust expression returning an owned value.
fn compile_expression_to_value(expr: &Expression, ctx: &EvaluationContext) -> TokenStream {
    /// Whether the code generated by [`compile_expression`] always evaluates to a fresh owned
    /// value, so that no `.clone()` is needed to use it as a value.
    fn produces_owned_value(expr: &Expression) -> bool {
        match expr {
            Expression::StringLiteral(..)
            | Expression::NumberLiteral(..)
            | Expression::BoolLiteral(..)
            | Expression::KeysLiteral(..)
            // compiles to a `.get()` (or `.map(...).unwrap_or_default()`) call
            | Expression::PropertyReference(..)
            // compiles to `args.N.clone()`
            | Expression::FunctionParameterReference { .. }
            // compiles to `x.row_data_tracked(i).unwrap_or_default()`
            | Expression::ArrayIndex { .. }
            | Expression::Cast { .. }
            | Expression::BuiltinFunctionCall { .. }
            | Expression::CallBackCall { .. }
            | Expression::FunctionCall { .. }
            | Expression::ExtraBuiltinFunctionCall { .. }
            | Expression::BinaryExpression { .. }
            | Expression::UnaryOp { .. }
            | Expression::ImageReference { .. }
            | Expression::Array { .. }
            | Expression::Struct { .. }
            | Expression::EasingCurve(..)
            | Expression::LinearGradient { .. }
            | Expression::RadialGradient { .. }
            | Expression::ConicGradient { .. }
            | Expression::EnumerationValue(..)
            | Expression::Closure { .. }
            | Expression::DashArray(..)
            // compile to their branches or last expression compiled as a value
            | Expression::Condition { .. }
            | Expression::CodeBlock(..) => true,
            // moves the field out of the owned temporary
            Expression::StructFieldAccess { base, .. } => produces_owned_value(base),
            _ => false,
        }
    }

    let compiled_expr = compile_expression(expr, ctx);
    let is_owned = produces_owned_value(expr) || is_copy(&expr.ty(ctx));
    if is_owned { compiled_expr } else { quote!((#compiled_expr).clone()) }
}

impl quote::ToTokens for crate::expression_types::ImageReference {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        let tks = match self {
            crate::expression_types::ImageReference::None => {
                quote!(sp::Image::default())
            }
            crate::expression_types::ImageReference::Source(SourcePath::File(path)) => {
                let path = path.to_string_lossy();
                quote!(sp::Image::load_from_path(::std::path::Path::new(#path)).unwrap_or_default())
            }
            crate::expression_types::ImageReference::Source(url) => {
                let url = url.to_string();
                // URL image references only work on the web, where the browser fetches them.
                quote!({
                    #[cfg(target_arch = "wasm32")]
                    { sp::load_as_html_image(#url).unwrap_or_default() }
                    #[cfg(not(target_arch = "wasm32"))]
                    { sp::Image::default() }
                })
            }
            crate::expression_types::ImageReference::DataUri(_) => {
                unreachable!("data: URIs are embedded before code generation")
            }
            crate::expression_types::ImageReference::EmbeddedData { resource_id, extension } => {
                let symbol = format_ident!("SLINT_EMBEDDED_RESOURCE_{}", resource_id.0);
                let format = proc_macro2::Literal::byte_string(extension.as_bytes());
                quote!(sp::load_image_from_embedded_data(#symbol.into(), sp::Slice::from_slice(#format)))
            }
            crate::expression_types::ImageReference::EmbeddedTexture { resource_id } => {
                let symbol = format_ident!("SLINT_EMBEDDED_RESOURCE_{}", resource_id.0);
                quote!(
                    sp::Image::from(sp::ImageInner::StaticTextures(&#symbol))
                )
            }
        };
        tokens.extend(tks);
    }
}

/// Compile `expr` to a Rust expression which may potentially return a reference.
///
/// The body of every non-trivial match arm lives in its own helper
/// function or closure: this function recurses for nested expressions,
/// and with all arm bodies inlined, its stack frame in unoptimized builds becomes
/// so large that deeply nested expressions overflow the stack.
#[allow(
    clippy::redundant_closure_call,
    reason = "in debug builds, the closures keep the locals of the arms out of this recursive frame"
)]
fn compile_expression(expr: &Expression, ctx: &EvaluationContext) -> TokenStream {
    if let Some(slot) = literals::expression(expr) {
        return slot;
    }
    match expr {
        Expression::StringLiteral(s) => {
            let s = s.as_str();
            quote!(sp::SharedString::from(#s))
        }
        Expression::KeysLiteral(..) => compile_keys_literal(expr),
        Expression::NumberLiteral(n) => {
            if n.is_nan() {
                quote!(f64::NAN)
            } else if n.is_infinite() {
                if *n > 0. { quote!(f64::INFINITY) } else { quote!(f64::NEG_INFINITY) }
            } else {
                quote!(#n)
            }
        }
        Expression::BoolLiteral(b) => quote!(#b),
        Expression::Cast { .. } => compile_cast(expr, ctx),
        Expression::PropertyReference(nr) => {
            let access = access_member(nr, ctx);
            let prop_type = ctx.property_ty(nr);
            primitive_property_value(prop_type, access)
        }
        Expression::BuiltinFunctionCall { function, arguments, .. } => {
            compile_builtin_function_call(function.clone(), arguments, ctx)
        }
        Expression::CallBackCall { .. } => compile_callback_call(expr, ctx),
        Expression::FunctionCall { .. } => compile_function_call(expr, ctx),
        Expression::ExtraBuiltinFunctionCall { .. } => {
            compile_extra_builtin_function_call(expr, ctx)
        }
        Expression::FunctionParameterReference { index } => {
            let i = proc_macro2::Literal::usize_unsuffixed(*index);
            quote! {args.#i.clone()}
        }
        Expression::StructFieldAccess { base, name } => match base.ty(ctx) {
            Type::Struct(s) => {
                let base_e = compile_expression_no_parenthesis(base, ctx);
                let f = struct_field_access(&s, name);
                quote!((#base_e).#f)
            }
            _ => panic!("Expression::StructFieldAccess's base expression is not an Object type"),
        },
        Expression::ArrayIndex { .. } => compile_array_index(expr, ctx),
        Expression::CodeBlock(..) => compile_code_block(expr, ctx),
        Expression::PropertyAssignment { property, value } => (|| {
            let value = compile_as_property(value, ctx.property_ty(property), ctx);
            property_set_value_tokens(property, value, ctx)
        })(),
        Expression::ModelDataAssignment { .. } => compile_model_data_assignment(expr, ctx),
        Expression::ArrayIndexAssignment { .. } => compile_array_index_assignment(expr, ctx),
        Expression::SliceIndexAssignment { slice_name, index, value } => (|| {
            let slice_ident = ident(slice_name);
            let value_e = compile_expression(value, ctx);
            quote!(#slice_ident[#index] = #value_e)
        })(),
        Expression::BinaryExpression { .. } => compile_binary_expression(expr, ctx),
        Expression::UnaryOp { sub, op } => (|| {
            let sub = compile_expression(sub, ctx);
            if *op == '+' {
                // there is no unary '+' in rust
                return sub;
            }
            let op = proc_macro2::Punct::new(*op, proc_macro2::Spacing::Alone);
            quote!( (#op #sub) )
        })(),
        Expression::ImageReference { .. } => compile_image_reference(expr),
        Expression::Condition { .. } => (|| {
            // Only a number needs the place it is for to decide on its type.
            let ty = expr.ty(ctx);
            let known = ty.as_unit_product().is_none() && !matches!(ty, Type::Void | Type::Invalid);
            compile_condition(expr, known.then_some(&ty), ctx)
        })(),
        Expression::Array { .. } => compile_array(expr, ctx),
        Expression::Struct { .. } => compile_struct(expr, ctx),

        Expression::StoreLocalVariable { name, value } => (|| {
            let value = compile_expression_to_value_no_parenthesis(value, ctx);
            let name = ident(name);
            quote!(let #name = #value;)
        })(),
        Expression::ReadLocalVariable { name, .. } => {
            let name = ident(name);
            quote!(#name)
        }
        Expression::MouseCursor(cursor) => (|| match cursor {
            llr::MouseCursorInner::BuiltIn(expression) => {
                let expression = compile_expression(expression, ctx);
                quote!(sp::MouseCursorInner::BuiltIn(#expression.clone()))
            }
            llr::MouseCursorInner::CustomMouseCursor { image, hotspot_x, hotspot_y } => {
                let image = compile_expression(image, ctx);
                let hotspot_x = compile_expression(hotspot_x, ctx);
                let hotspot_y = compile_expression(hotspot_y, ctx);

                quote!(sp::MouseCursorInner::CustomMouseCursor { image: #image.clone(), hotspot_x: #hotspot_x.clone() as i32, hotspot_y: #hotspot_y.clone() as i32 })
            }
        })(),
        Expression::EasingCurve(EasingCurve::CubicBezier(a, b, c, d)) => {
            quote!(sp::EasingCurve::CubicBezier([#a, #b, #c, #d]))
        }
        Expression::EasingCurve(EasingCurve::Spring(a)) => {
            quote!(sp::EasingCurve::Spring(#a))
        }
        // The other curves have no parameters and map to a runtime variant with the same name.
        Expression::EasingCurve(e) => {
            let ident = format_ident!("{e:?}");
            quote!(sp::EasingCurve::#ident)
        }
        Expression::LinearGradient { .. } => compile_linear_gradient(expr, ctx),
        Expression::RadialGradient { .. } => compile_radial_gradient(expr, ctx),
        Expression::ConicGradient { .. } => compile_conic_gradient(expr, ctx),
        Expression::EnumerationValue(value) => (|| {
            let base_ident = ident(&value.enumeration.name);
            let value_ident = ident(&value.to_pascal_case());
            if value.enumeration.node.is_some() {
                quote!(#base_ident::#value_ident)
            } else {
                quote!(sp::#base_ident::#value_ident)
            }
        })(),
        Expression::LayoutCacheAccess { .. } => compile_layout_cache_access(expr, ctx),
        Expression::GridRepeaterCacheAccess { .. } => compile_grid_repeater_cache_access(expr, ctx),
        Expression::WithLayoutItemInfo {
            cells_variable,
            repeater_indices_var_name,
            repeater_steps_var_name,
            elements,
            orientation,
            repeated_cross_size,
            sub_expression,
        } => generate_with_layout_item_info(
            cells_variable,
            repeater_indices_var_name.as_ref().map(SmolStr::as_str),
            repeater_steps_var_name.as_ref().map(SmolStr::as_str),
            elements.as_ref(),
            *orientation,
            repeated_cross_size.as_deref(),
            sub_expression,
            ctx,
        ),

        Expression::WithFlexboxLayoutItemInfo {
            cells_h_variable,
            cells_v_variable,
            flex_props_variable,
            repeater_indices_var_name,
            elements,
            repeated_cross_width,
            sub_expression,
        } => generate_with_flexbox_layout_item_info(
            cells_h_variable,
            cells_v_variable,
            flex_props_variable.as_deref(),
            repeater_indices_var_name.as_ref().map(SmolStr::as_str),
            elements.as_ref(),
            repeated_cross_width.as_deref(),
            sub_expression,
            ctx,
        ),

        Expression::SolveFlexboxLayoutWithMeasure { data, repeater_indices, measure_cells } => {
            (|| {
                let data = compile_expression(data, ctx);
                let repeater_indices = compile_expression(repeater_indices, ctx);
                let closure = generate_flexbox_measure_closure(measure_cells, ctx);
                quote! { {
                    #closure
                    sp::solve_flexbox_layout_with_measure(&#data, #repeater_indices, Some(&mut measure))
                } }
            })()
        }

        Expression::FlexboxLayoutInfoCrossAxisWithMeasure { arguments, measure_cells } => (|| {
            let a = compile_builtin_arguments(arguments, ctx);
            let closure = generate_flexbox_measure_closure(measure_cells, ctx);
            quote! { {
                #closure
                sp::flexbox_layout_info_cross_axis_with_measure(#(#a as _,)* Some(&mut measure))
            } }
        })(
        ),

        Expression::BoxLayoutInfoOrthoWithMeasure { solve_data, padding_ortho, measure_cells } => {
            (|| {
                let data = compile_expression(solve_data, ctx);
                let padding = compile_expression(padding_ortho, ctx);
                let known_size_ident = ident(MEASURE_KNOWN_W_LOCAL);
                let steps = measure_cells.iter().map(|cell| match cell {
                llr::BoxMeasureCell::Static { info } => {
                    let info = compile_expression(info, ctx);
                    quote!(
                        {
                            let #known_size_ident = box_ortho_solved.as_slice()[cursor * 2 + 1] as f32;
                            let _ = #known_size_ident;
                            cells_vec.push(sp::LayoutItemInfo { constraint: { #info }, ..::core::default::Default::default() });
                            cursor += 1;
                        }
                    )
                }
                llr::BoxMeasureCell::Repeated(repeater) => {
                    let repeater_id =
                        format_ident!("repeater{}", usize::from(repeater.repeater_index));
                    quote!(
                        for i in 0.._self.#repeater_id.len() {
                            if let Some(sub_comp) = _self.#repeater_id.instance_at(i) {
                                cells_vec.push(sub_comp.as_pin_ref().layout_item_info_at_cross_width(
                                    box_ortho_solved.as_slice()[cursor * 2 + 1] as f32,
                                ));
                            } else {
                                cells_vec.push(::core::default::Default::default());
                            }
                            cursor += 1;
                        }
                    )
                }
            });
                let min_cell_count = measure_cells.len();
                quote! { {
                    let box_ortho_solved = sp::solve_box_layout(&#data, sp::Slice::from_slice(&[]));
                    let mut cells_vec = sp::Vec::with_capacity(#min_cell_count);
                    let mut cursor = 0usize;
                    #(#steps)*
                    let _ = cursor;
                    sp::box_layout_info_ortho(sp::Slice::from_slice(&cells_vec), &#padding)
                } }
            })()
        }

        Expression::WithGridInputData {
            cells_variable,
            repeater_indices_var_name,
            repeater_steps_var_name,
            elements,
            sub_expression,
        } => generate_with_grid_input_data(
            cells_variable,
            repeater_indices_var_name,
            repeater_steps_var_name,
            elements.as_ref(),
            sub_expression,
            ctx,
        ),

        Expression::MinMax { .. } => compile_min_max(expr, ctx),
        Expression::EmptyComponentFactory => quote!(slint::ComponentFactory::default()),
        Expression::EmptyDataTransfer => quote!(slint::DataTransfer::default()),
        Expression::TranslationReference { .. } => compile_translation_reference(expr, ctx),
        Expression::Closure { arg_name, expression } => (|| {
            let arg_name = ident(arg_name);
            let expression = compile_expression(expression, ctx);
            quote! {
                |#arg_name| {#expression}
            }
        })(),
        Expression::DashArray(dash_array) => {
            (|| quote!(sp::SharedVector::<sp::Coord>::from_slice(&[#((#dash_array) as sp::Coord),*])))(
            )
        }
        // Generated code has no debug hooks; use the wrapped expression.
        Expression::DebugHook { expression, .. } => compile_expression(expression, ctx),
    }
}

fn compile_keys_literal(expr: &Expression) -> TokenStream {
    let Expression::KeysLiteral(keys) = expr else { unreachable!() };
    let key = &*keys.key;
    let alt = keys.modifiers.alt;
    let control = keys.modifiers.control;
    let shift = keys.modifiers.shift;
    let meta = keys.modifiers.meta;
    let ignore_shift = keys.ignore_shift;
    let ignore_alt = keys.ignore_alt;

    quote!(
        sp::make_keys(
            #key.into(),
            {
                let mut modifiers = sp::KeyboardModifiers::default();
                modifiers.alt = #alt;
                modifiers.control = #control;
                modifiers.shift = #shift;
                modifiers.meta = #meta;
                modifiers
            },
            #ignore_shift,
            #ignore_alt))
}

fn access_context(ctx: &EvaluationContext) -> TokenStream {
    let global_access = &ctx.generator_state.global_access;
    quote!(#global_access.context())
}

fn compile_cast(expr: &Expression, ctx: &EvaluationContext) -> TokenStream {
    let Expression::Cast { from, to } = expr else { unreachable!() };
    let f = compile_expression_to_value(from, ctx);
    match (from.ty(ctx), to) {
        (Type::Float32, Type::Int32) => {
            quote!(((#f) as i32))
        }
        (from, Type::String) if from.as_unit_product().is_some() => {
            let context = access_context(ctx);
            quote!(#context.format_number((#f) as f64))
        }
        (Type::Float32, Type::Model) | (Type::Int32, Type::Model) => {
            quote!(sp::ModelRc::new(#f.max(::core::default::Default::default()) as usize))
        }
        (Type::Float32, Type::Color) => {
            quote!(sp::Color::from_argb_encoded((#f) as u32))
        }
        (Type::Color, Type::Brush) => {
            quote!(slint::Brush::SolidColor(#f))
        }
        (Type::Brush, Type::Color) => {
            quote!(#f.color())
        }
        (Type::Struct(lhs), Type::Struct(rhs)) => {
            debug_assert_eq!(
                lhs.fields, rhs.fields,
                "cast of struct with deferent fields should be handled before llr"
            );
            match (&lhs.name, &rhs.name) {
                (StructName::None, targetstruct) if targetstruct.is_some() => {
                    // Convert from an anonymous struct to a named one
                    let fields = lhs.fields.iter().enumerate().map(|(index, (name, _))| {
                        let index = proc_macro2::Literal::usize_unsuffixed(index);
                        let name = ident(name);
                        quote!(the_struct.#name = (obj.#index).clone() as _;)
                    });
                    let id = struct_name_to_tokens(targetstruct).unwrap();
                    quote!({ let obj = #f; let mut the_struct = #id::default(); #(#fields)* the_struct })
                }
                (sourcestruct, StructName::None) if sourcestruct.is_some() => {
                    // Convert from a named struct to an anonymous one
                    let fields = lhs.fields.keys().map(|name| ident(name));
                    quote!({ let obj = #f; (#(obj.#fields,)*) })
                }
                (sourcestruct, targetstruct) if sourcestruct != targetstruct => {
                    let fields = lhs.fields.keys().map(|name| {
                        let name = ident(name);
                        quote!(the_struct.#name = obj.#name.clone() as _;)
                    });
                    let id = struct_name_to_tokens(targetstruct).unwrap();
                    quote!({ let obj = #f; let mut the_struct = #id::default(); #(#fields)* the_struct })
                }
                _ => f,
            }
        }
        (Type::Array(..), Type::PathData)
            if matches!(
                from.as_ref(),
                Expression::Array { element_ty: Type::Struct { .. }, .. }
            ) =>
        {
            let path_elements = match from.as_ref() {
                Expression::Array { element_ty: _, values, output: _ } => values
                    .iter()
                    .map(|path_elem_expr|
                        // Close{} is a struct with no fields in markup, and PathElement::Close has no fields
                        if matches!(path_elem_expr, Expression::Struct { ty, .. } if ty.fields.is_empty()) {
                            quote!(sp::PathElement::Close)
                        } else {
                            compile_expression(path_elem_expr, ctx)
                        }
                    ),
                _ => {
                    unreachable!()
                }
            };
            quote!(sp::PathData::Elements(sp::SharedVector::<_>::from_slice(&[#((#path_elements).into()),*])))
        }
        (Type::Struct { .. }, Type::PathData)
            if matches!(from.as_ref(), Expression::Struct { .. }) =>
        {
            let (events, points) = match from.as_ref() {
                Expression::Struct { ty: _, values } => (
                    compile_expression(&values["events"], ctx),
                    compile_expression(&values["points"], ctx),
                ),
                _ => {
                    unreachable!()
                }
            };
            quote!(sp::PathData::Events(sp::SharedVector::<_>::from_slice(&#events), sp::SharedVector::<_>::from_slice(&#points)))
        }
        (Type::String, Type::PathData) => {
            quote!(sp::PathData::Commands(#f))
        }
        (Type::Enumeration(e), Type::String) => {
            let cases = e.values.iter().enumerate().map(|(idx, v)| {
                // Patterns must name variants even when values come from a literal table.
                let ty = rust_primitive_type(&Type::Enumeration(e.clone())).unwrap();
                let variant = EnumerationValue { value: idx, enumeration: e.clone() };
                let name = ident(&variant.to_pascal_case());
                let c = quote!(#ty::#name);
                let v = v.as_str();
                quote!(#c => sp::SharedString::from(#v))
            });
            quote!(match #f { #(#cases,)*  _ => sp::SharedString::default() })
        }
        (_, Type::Void) => {
            quote!({#f;})
        }
        _ => f,
    }
}

fn compile_callback_call(expr: &Expression, ctx: &EvaluationContext) -> TokenStream {
    let Expression::CallBackCall { callback, arguments } = expr else { unreachable!() };
    let f = access_member(callback, ctx);
    let register_dep =
        access_callback_tracker(callback, ctx).map(|t| t.then(|t| quote!({ #t.get(); })));
    let Type::Callback(ty) = ctx.property_ty(callback) else { unreachable!() };
    let a = arguments.iter().zip(&ty.args).map(|(a, ty)| compile_as(a, ty, ctx));
    if expr.ty(ctx) == Type::Void {
        f.then(|f| quote!({ #register_dep #f.call(&(#(#a,)*)); }))
    } else {
        f.map_or_default(|f| quote!({ #register_dep #f.call(&(#(#a,)*)) }))
    }
}

fn compile_function_call(expr: &Expression, ctx: &EvaluationContext) -> TokenStream {
    let Expression::FunctionCall { function, arguments } = expr else { unreachable!() };
    let a = arguments.iter().map(|a| compile_argument(a, ctx));
    let f = access_member(function, ctx);
    if expr.ty(ctx) == Type::Void {
        f.then(|f| quote!(#f( #(#a),*)))
    } else {
        f.map_or_default(|f| quote!(#f( #(#a),*)))
    }
}

/// Compile an argument of a function whose parameters are not known here: numbers get a cast.
fn compile_argument(expr: &Expression, ctx: &EvaluationContext) -> TokenStream {
    let ty = expr.ty(ctx);
    if ty.as_unit_product().is_some() {
        let value = compile_expression_to_value(expr, ctx);
        quote!(#value as _)
    } else {
        compile_as(expr, &ty, ctx)
    }
}

/// Compile builtin-call arguments: structs are passed by reference.
fn compile_builtin_arguments(
    arguments: &[Expression],
    ctx: &EvaluationContext,
) -> Vec<TokenStream> {
    arguments
        .iter()
        .map(|a| {
            let arg = compile_expression(a, ctx);
            if matches!(a.ty(ctx), Type::Struct { .. }) { quote!(&#arg) } else { arg }
        })
        .collect()
}

fn compile_extra_builtin_function_call(expr: &Expression, ctx: &EvaluationContext) -> TokenStream {
    let Expression::ExtraBuiltinFunctionCall { function, arguments, return_ty: _ } = expr else {
        unreachable!()
    };
    let f = ident(function);
    let a = compile_builtin_arguments(arguments, ctx);
    quote! { sp::#f(#(#a as _),*) }
}

fn compile_array_index(expr: &Expression, ctx: &EvaluationContext) -> TokenStream {
    let Expression::ArrayIndex { array, index } = expr else { unreachable!() };
    debug_assert!(matches!(array.ty(ctx), Type::Array(_)));
    let base_e = compile_expression(array, ctx);
    let index_e = compile_expression(index, ctx);
    quote!(match &#base_e { x => {
        let index = (#index_e) as usize;
        x.row_data_tracked(index).unwrap_or_default()
    }})
}

fn compile_code_block(expr: &Expression, ctx: &EvaluationContext) -> TokenStream {
    let Expression::CodeBlock(sub) = expr else { unreachable!() };
    let is_own_local = |name: &SmolStr| {
        sub.iter().any(|e| matches!(e, Expression::StoreLocalVariable { name: n, .. } if n == name))
    };
    let mut body = TokenStream::new();
    for (i, e) in sub.iter().enumerate() {
        let is_last = i + 1 == sub.len();
        // a local of this block is dead after it, so the block can move it out
        let needs_value = is_last
            && e.ty(ctx) != Type::Void
            && !matches!(e, Expression::ReadLocalVariable { name, .. } if is_own_local(name));
        let compile: fn(&Expression, &EvaluationContext) -> TokenStream =
            if needs_value { compile_expression_to_value } else { compile_expression };
        body.extend(remove_parenthesis(e, ctx, compile));
        if !is_last && !matches!(e, Expression::StoreLocalVariable { .. }) {
            body.extend(quote!(;));
        }
    }
    quote!({ #body })
}

fn compile_model_data_assignment(expr: &Expression, ctx: &EvaluationContext) -> TokenStream {
    let Expression::ModelDataAssignment { level, value } = expr else { unreachable!() };
    let value = compile_expression_to_value(value, ctx);
    let owner = MemberAccess::Option(parent_access_path(level + 1, ctx).unwrap());
    let EvaluationScope::SubComponent(mut sc, mut par) = ctx.current_scope else { unreachable!() };
    let mut repeater_index = None;
    for _ in 0..=*level {
        let x = par.unwrap();
        par = x.parent;
        repeater_index = x.repeater_index;
        sc = x.sub_component;
    }
    let repeater_index = repeater_index.unwrap();
    let sub_component = &ctx.compilation_unit.sub_components[sc];
    let local_reference = sub_component.repeated[repeater_index].index_prop.unwrap().into();
    let index_prop = llr::MemberReference::Relative { parent_level: *level, local_reference };
    let index_access = access_member(&index_prop, ctx).get_property();
    let repeater = format_ident!("repeater{}", usize::from(repeater_index));
    owner.then_named("model_owner", |path| {
        let repeater = pin_field(quote!(#path.#repeater));
        quote!(#repeater.model_set_row_data(#index_access as _, #value as _))
    })
}

fn compile_array_index_assignment(expr: &Expression, ctx: &EvaluationContext) -> TokenStream {
    let Expression::ArrayIndexAssignment { array, index, value } = expr else { unreachable!() };
    debug_assert!(matches!(array.ty(ctx), Type::Array(_)));
    let base_e = compile_expression(array, ctx);
    let index_e = compile_expression(index, ctx);
    let value_e = compile_expression_to_value(value, ctx);
    quote!((#base_e).set_row_data(#index_e as isize as usize, #value_e as _))
}

fn compile_binary_expression(expr: &Expression, ctx: &EvaluationContext) -> TokenStream {
    // Long chains of binary operators, such as `a && b && c && ...`, nest on the
    // left side. Iterate that spine instead of recursing into it, so that the
    // stack depth stays bounded no matter how long the chain is.
    let mut spine = Vec::new();
    let mut node = expr;
    while let Expression::BinaryExpression { lhs, rhs, op } = node {
        spine.push((rhs, *op));
        node = lhs;
    }
    let mut result = compile_expression_to_value_no_parenthesis(node, ctx);
    let mut result_ty = node.ty(ctx);
    let mut is_f64 = compiles_to_f64(node, ctx);
    for (rhs, op) in spine.into_iter().rev() {
        result = compile_binary_operator(result, &result_ty, is_f64, rhs, op, ctx);
        is_f64 = is_f64_operator(op, &result_ty);
        result_ty = llr::binary_expression_ty(op, || result_ty);
    }
    result
}

/// Whether the code for the operator results in an `f64`
fn is_f64_operator(op: char, lhs_ty: &Type) -> bool {
    matches!(crate::expression_types::operator_class(op), OperatorClass::ArithmeticOp)
        && !matches!(lhs_ty, Type::String | Type::Struct { .. })
}

/// Whether the code for `expr` is known to result in an `f64`, which needs no cast to one
fn compiles_to_f64(expr: &Expression, ctx: &EvaluationContext) -> bool {
    match expr {
        Expression::NumberLiteral(n) => n.is_finite(),
        // All but the last operator of a chain are in `lhs`, which only the type of is asked for.
        Expression::BinaryExpression { lhs, op, .. } => is_f64_operator(*op, &lhs.ty(ctx)),
        _ => false,
    }
}

fn compile_binary_operator(
    lhs: TokenStream,
    lhs_ty: &Type,
    lhs_is_f64: bool,
    rhs: &Expression,
    op: char,
    ctx: &EvaluationContext,
) -> TokenStream {
    let rhs_is_f64 = compiles_to_f64(rhs, ctx);
    let rhs = compile_expression_to_value_no_parenthesis(rhs, ctx);
    let as_f64 = |is_f64: bool| (!is_f64).then(|| quote!(as f64));

    if lhs_ty.as_unit_product().is_some() && (op == '=' || op == '!') {
        let maybe_negate = if op == '!' { quote!(!) } else { quote!() };
        quote!(#maybe_negate sp::ApproxEq::<f64>::approx_eq(&(#lhs as f64), &(#rhs as f64)))
    } else {
        let (conv1, conv2) = match crate::expression_types::operator_class(op) {
            OperatorClass::ArithmeticOp => match lhs_ty {
                Type::String => (None, Some(quote!(.as_str()))),
                Type::Struct { .. } => (None, None),
                _ => (as_f64(lhs_is_f64), as_f64(rhs_is_f64)),
            },
            OperatorClass::ComparisonOp if lhs_ty.as_unit_product().is_some() => {
                (as_f64(lhs_is_f64), as_f64(rhs_is_f64))
            }
            _ => (None, None),
        };

        let op = match op {
            '=' => quote!(==),
            '!' => quote!(!=),
            '≤' => quote!(<=),
            '≥' => quote!(>=),
            '&' => quote!(&&),
            '|' => quote!(||),
            _ => proc_macro2::TokenTree::Punct(proc_macro2::Punct::new(
                op,
                proc_macro2::Spacing::Alone,
            ))
            .into(),
        };
        let operand = |value: TokenStream, conversion: Option<TokenStream>| {
            let value = match single_token(&value) {
                true => value,
                false => quote!((#value)),
            };
            match conversion {
                Some(conversion) => quote!((#value #conversion)),
                None => value,
            }
        };
        let (lhs, rhs) = (operand(lhs, conv1), operand(rhs, conv2));
        quote!( (#lhs #op #rhs) )
    }
}

/// Whether `value` needs no parentheses wherever it is used
fn single_token(value: &TokenStream) -> bool {
    let mut tokens = value.clone().into_iter();
    let simple = match tokens.next() {
        Some(TokenTree::Literal(_) | TokenTree::Ident(_)) => true,
        Some(TokenTree::Group(group)) => group.delimiter() == proc_macro2::Delimiter::Parenthesis,
        _ => false,
    };
    simple && tokens.next().is_none()
}

fn compile_image_reference(expr: &Expression) -> TokenStream {
    let Expression::ImageReference { resource_ref, nine_slice } = expr else { unreachable!() };
    match &nine_slice {
        Some([a, b, c, d]) => {
            quote! {{ let mut image = #resource_ref; image.set_nine_slice_edges(#a, #b, #c, #d); image }}
        }
        None => quote!(#resource_ref),
    }
}

/// Compile a condition, whose branches are of the type `target` if that is known.
fn compile_condition(
    expr: &Expression,
    target: Option<&Type>,
    ctx: &EvaluationContext,
) -> TokenStream {
    // Every link of an `else if` chain has the type of the chain's last false branch
    let ty = expr.ty(ctx);
    let compile = |expr: &Expression| match target {
        _ if ty == Type::Void => compile_expression_no_parenthesis(expr, ctx),
        Some(target) => compile_as(expr, target, ctx),
        None => compile_expression_to_value(expr, ctx),
    };
    let semi = match target {
        _ if ty == Type::Void => quote!(;),
        Some(_) => quote!(),
        None => quote!(as _),
    };
    // An `else if` chain nests in the false branch: iterate it, so the stack depth stays bounded.
    let mut links = Vec::new();
    let mut expr = expr;
    while let Expression::Condition { condition, true_expr, false_expr } = expr {
        let true_code = compile(true_expr);
        let true_code = if target.is_none() { quote!((#true_code)) } else { true_code };
        links.push((compile_expression_no_parenthesis(condition, ctx), true_code));
        expr = false_expr;
    }
    let false_code = match target {
        Some(_) => compile(expr),
        None => remove_parenthesis(expr, ctx, |expr, _| compile(expr)),
    };
    links.into_iter().rev().fold(false_code, |false_code, (condition_code, true_code)| {
        quote!(
            if #condition_code {
                #true_code #semi
            } else {
                #false_code
            }
        )
    })
}

/// Maximum number of elements an array literal constructs in one function.
/// Like [`INIT_CHUNK_SIZE`], this keeps a function body from getting too big:
/// the build time is flat up to 64 elements per chunk and explodes at 128.
const ARRAY_CHUNK_SIZE: usize = 32;

fn compile_array(expr: &Expression, ctx: &EvaluationContext) -> TokenStream {
    let Expression::Array { values, element_ty, output } = expr else { unreachable!() };
    let val = values.iter().map(|e| match output {
        ArrayOutput::Model => compile_as(e, element_ty, ctx),
        // These are for functions of the runtime, which have number types of their own.
        ArrayOutput::Slice | ArrayOutput::Vector => compile_expression_to_value(e, ctx),
    });
    match output {
        ArrayOutput::Model => {
            let rust_element_ty = rust_primitive_type(element_ty).unwrap();
            let vec = if values.len() > ARRAY_CHUNK_SIZE && !is_copy(element_ty) {
                let len = values.len();
                let chunks = values.chunks(ARRAY_CHUNK_SIZE).map(|chunk| {
                    let val = chunk.iter().map(|e| compile_as(e, element_ty, ctx));
                    // Pushing one by one also keeps the elements out of a big stack temporary.
                    quote!(slint::private_unstable_api::build_array_chunk(|| {
                        #(_array.push(#val);)*
                    });)
                });
                quote!({
                    let mut _array = sp::Vec::<#rust_element_ty>::with_capacity(#len);
                    #(#chunks)*
                    _array
                })
            } else {
                quote!(sp::vec![#(#val),*])
            };
            quote!(sp::ModelRc::new(sp::VecModel::<#rust_element_ty>::from(#vec)))
        }
        ArrayOutput::Slice => quote!(sp::Slice::from_slice(&[#(#val),*])),
        ArrayOutput::Vector => quote!(sp::vec![#(#val as _),*]),
    }
}

/// Whether the Rust type of `ty` is `Copy`, so its values need no `.clone()`
/// and a literal array of it compiles to a constant blob.
/// Types that aren't listed are cloned and chunked, which is the safe direction.
fn is_copy(ty: &Type) -> bool {
    matches!(
        ty,
        Type::Int32
            | Type::Float32
            | Type::Bool
            | Type::Color
            | Type::Duration
            | Type::Angle
            | Type::PhysicalLength
            | Type::LogicalLength
            | Type::Rem
            | Type::Percent
            | Type::Enumeration(_)
    )
}

fn compile_struct(expr: &Expression, ctx: &EvaluationContext) -> TokenStream {
    let Expression::Struct { ty, values } = expr else { unreachable!() };
    if ty.name.is_some() {
        let name_tokens = struct_name_to_tokens(&ty.name).unwrap();
        // A struct literal can only be used when all the fields are public, there
        // is no hidden field (like euclid's `_unit`), and the struct is not
        // `#[non_exhaustive]`. That holds for the generated user structs and for
        // the listed builtin structs.
        use crate::langtype::BuiltinStruct as BS;
        let supports_struct_literal = match &ty.name {
            StructName::User { .. } => true,
            StructName::Builtin(b) => {
                b.is_layout_data()
                    || matches!(
                        b,
                        BS::LayoutInfo
                            | BS::LayoutItemInfo
                            | BS::FlexboxLayoutItemInfo
                            | BS::FlexItemProps
                            | BS::Padding
                            | BS::PropertyAnimation
                            | BS::StateInfo
                    )
            }
            StructName::None => false,
        };
        let is_layout_info = matches!(&ty.name, StructName::Builtin(BS::LayoutInfo));
        if is_layout_info && values.len() == ty.fields.len() {
            // The most common struct by far. Its fields are in this order, all of them lengths for Rust.
            let field = |k: &SmolStr| {
                let target = if k == "stretch" { Type::Float32 } else { Type::LogicalLength };
                compile_as(&values[k], &target, ctx)
            };
            // Most change a few fields of another one. Naming the rest costs a cast for each.
            let source = ty.fields.keys().find_map(|k| copied_layout_info(&values[k], k));
            if let Some(source) = source {
                let changed = ty
                    .fields
                    .keys()
                    .filter(|k| copied_layout_info(&values[*k], k) != Some(source))
                    .map(|k| (ident(k), field(k)));
                let (keys, changed): (Vec<_>, Vec<_>) = changed.unzip();
                let source = ident(source);
                return quote!(sp::LayoutInfo { #(#keys: #changed,)* ..#source });
            }
            let values = ty.fields.keys().map(field);
            quote!(sp::layout_info(#(#values),*))
        } else if supports_struct_literal {
            let (keys, elem): (Vec<_>, Vec<_>) = ty
                .fields
                .keys()
                .filter(|k| values.contains_key(*k))
                .map(|k| (ident(k), compile_field(&values[k], &ty.fields[k], ty, ctx)))
                .unzip();
            let default_rest = (keys.len() != ty.fields.len())
                .then(|| quote!(..::core::default::Default::default()));
            quote!(#name_tokens{#(#keys: #elem,)* #default_rest})
        } else {
            let elem = ty
                .fields
                .keys()
                .map(|k| values.get(k).map(|e| compile_field(e, &ty.fields[k], ty, ctx)));
            let keys = ty.fields.keys().map(|k| ident(k));
            quote!({ let mut the_struct = #name_tokens::default(); #(the_struct.#keys = #elem;)* the_struct})
        }
    } else {
        // This will produce a tuple. Numbers are converted, as an intermediate result might be f64
        // and that's usually not what the type in the tuple is in the end.
        let elem = ty
            .fields
            .iter()
            .map(|(k, field_ty)| values.get(k).map(|e| compile_as(e, field_ty, ctx)));
        quote!((#(#elem,)*))
    }
}

/// The local variable with a `LayoutInfo` when `value` is just the `field` of it.
fn copied_layout_info<'a>(value: &'a Expression, field: &str) -> Option<&'a SmolStr> {
    let Expression::StructFieldAccess { base, name } = value else { return None };
    let Expression::ReadLocalVariable { name: variable, ty: Type::Struct(ty) } = base.as_ref()
    else {
        return None;
    };
    let is_layout_info =
        matches!(ty.name, StructName::Builtin(crate::langtype::BuiltinStruct::LayoutInfo));
    (is_layout_info && name == field).then_some(variable)
}

/// Compile the value of a field of type `target` in the named struct `owner`.
fn compile_field(
    expr: &Expression,
    target: &Type,
    owner: &Struct,
    ctx: &EvaluationContext,
) -> TokenStream {
    // The number types in the structs of the runtime can differ from those of Slint.
    let is_number = target.as_unit_product().is_some();
    match &owner.name {
        StructName::User { .. } => compile_as(expr, target, ctx),
        _ if is_number => compile_argument(expr, ctx),
        _ => compile_as(expr, target, ctx),
    }
}

fn compile_linear_gradient(expr: &Expression, ctx: &EvaluationContext) -> TokenStream {
    let Expression::LinearGradient { angle, stops } = expr else { unreachable!() };
    let angle = compile_expression(angle, ctx);
    let stops = stops.iter().map(|(color, stop)| {
        let color = compile_expression(color, ctx);
        let position = compile_expression(stop, ctx);
        quote!(sp::GradientStop{ color: #color, position: #position as _ })
    });
    quote!(slint::Brush::LinearGradient(
        sp::LinearGradientBrush::new(#angle as _, [#(#stops),*])
    ))
}

fn compile_radial_gradient(expr: &Expression, ctx: &EvaluationContext) -> TokenStream {
    let Expression::RadialGradient { center, shape, stops } = expr else { unreachable!() };
    let stops = stops.iter().map(|(color, stop)| {
        let color = compile_expression(color, ctx);
        let position = compile_expression(stop, ctx);
        quote!(sp::GradientStop{ color: #color, position: #position as _ })
    });
    let brush_expr = match shape {
        RadialGradientShape::Circle(None) => {
            quote!(sp::RadialGradientBrush::new_circle([#(#stops),*]))
        }
        RadialGradientShape::Circle(Some(r)) => {
            let r = compile_expression(r, ctx);
            quote!(sp::RadialGradientBrush::new_circle([#(#stops),*]).with_radius(#r as f32))
        }
        RadialGradientShape::Ellipse(None) => {
            quote!(sp::RadialGradientBrush::new_ellipse([#(#stops),*]))
        }
        RadialGradientShape::Ellipse(Some((rx, ry))) => {
            let rx = compile_expression(rx, ctx);
            let ry = compile_expression(ry, ctx);
            quote!(sp::RadialGradientBrush::new_ellipse([#(#stops),*]).with_radii(#rx as f32, #ry as f32))
        }
    };
    let brush_expr = if let Some((cx, cy)) = center {
        let cx = compile_expression(cx, ctx);
        let cy = compile_expression(cy, ctx);
        quote!(#brush_expr.with_center(#cx as f32, #cy as f32))
    } else {
        brush_expr
    };
    quote!(slint::Brush::RadialGradient(#brush_expr))
}

fn compile_conic_gradient(expr: &Expression, ctx: &EvaluationContext) -> TokenStream {
    let Expression::ConicGradient { from_angle, center, stops } = expr else { unreachable!() };
    let from_angle = compile_expression(from_angle, ctx);
    let stops = stops.iter().map(|(color, stop)| {
        let color = compile_expression(color, ctx);
        let position = compile_expression(stop, ctx);
        quote!(sp::GradientStop{ color: #color, position: #position as _ })
    });
    let brush_expr = quote!(sp::ConicGradientBrush::new(#from_angle as _, [#(#stops),*]));
    let brush_expr = if let Some((cx, cy)) = center {
        let cx = compile_expression(cx, ctx);
        let cy = compile_expression(cy, ctx);
        quote!(#brush_expr.with_center(#cx as f32, #cy as f32))
    } else {
        brush_expr
    };
    quote!(slint::Brush::ConicGradient(#brush_expr))
}

fn compile_layout_cache_access(expr: &Expression, ctx: &EvaluationContext) -> TokenStream {
    let Expression::LayoutCacheAccess {
        layout_cache_prop,
        index,
        repeater_index,
        entries_per_item,
    } = expr
    else {
        unreachable!()
    };
    let access = access_member(layout_cache_prop, ctx);
    if matches!(ctx.property_ty(layout_cache_prop), Type::ArrayOfCoord) {
        // The two places a layout is usually in get by with one call.
        let arguments = match &access {
            MemberAccess::Place(place) => Some((quote!(cache), quote!(&#place))),
            MemberAccess::ParentPlace(parent, suffix) => {
                let ty = rust_property_type(&Type::ArrayOfCoord).unwrap();
                Some((quote!(parent_cache), parent.field(suffix, &ty)))
            }
            _ => None,
        };
        if let Some((function, place)) = arguments {
            return match repeater_index {
                Some(ri) => {
                    let offset = compile_expression(ri, ctx);
                    let function = format_ident!("{}_of_repeated", function.to_string());
                    quote!(sp::#function(#place, #index, #offset as usize * #entries_per_item))
                }
                None => quote!(sp::#function(#place, #index)),
            };
        }
    }
    access.map_or_default(|cache| {
        if let Some(ri) = repeater_index {
            let offset = compile_expression(ri, ctx);
            quote!({
                let cache = #cache.get();
                *cache.get((cache[#index] as usize) + #offset as usize * #entries_per_item).unwrap_or(&(0 as _))
            })
        } else {
            quote!(#cache.get()[#index])
        }
    })
}

fn compile_grid_repeater_cache_access(expr: &Expression, ctx: &EvaluationContext) -> TokenStream {
    let Expression::GridRepeaterCacheAccess {
        layout_cache_prop,
        index,
        repeater_index,
        stride,
        child_offset,
        inner_repeater_index,
        entries_per_item,
    } = expr
    else {
        unreachable!()
    };
    access_member(layout_cache_prop, ctx).map_or_default(|cache| {
        let offset = compile_expression(repeater_index, ctx);
        let stride_val = compile_expression(stride, ctx);
        let inner_offset = inner_repeater_index.as_ref().map(|inner_ri| {
            let inner_offset = compile_expression(inner_ri, ctx);
            quote!(+ #inner_offset as usize * #entries_per_item)
        });

        quote!({
            let cache = #cache.get();
            cache.get(#index)
                .and_then(|base| cache.get(*base as usize + #offset as usize * (#stride_val as usize) + #child_offset #inner_offset))
                .copied()
                .unwrap_or(0 as _)
        })
    })
}

fn compile_min_max(expr: &Expression, ctx: &EvaluationContext) -> TokenStream {
    let Expression::MinMax { ty, op, lhs, rhs } = expr else { unreachable!() };
    let (lhs, rhs) = match rust_primitive_type(ty) {
        // The type has to be known for the call
        Some(t) => match lhs.as_ref() {
            Expression::NumberLiteral(_) | Expression::Condition { .. } => {
                let lhs = compile_expression(lhs, ctx);
                (quote!((#lhs as #t)), compile_as(rhs, ty, ctx))
            }
            _ => {
                let lhs = compile_as(lhs, ty, ctx);
                (quote!((#lhs)), compile_as(rhs, ty, ctx))
            }
        },
        None => (compile_expression(lhs, ctx), compile_expression_no_parenthesis(rhs, ctx)),
    };
    match op {
        MinMaxOp::Min => {
            quote!(#lhs.min(#rhs))
        }
        MinMaxOp::Max => {
            quote!(#lhs.max(#rhs))
        }
    }
}

fn compile_translation_reference(expr: &Expression, ctx: &EvaluationContext) -> TokenStream {
    let Expression::TranslationReference { format_args, string_index, plural } = expr else {
        unreachable!()
    };
    let args = compile_expression(format_args, ctx);
    let context = access_context(ctx);
    match plural {
        Some(plural) => {
            let plural = compile_expression(plural, ctx);
            quote!(#context.translate_from_bundle_with_plural(
                &self::_SLINT_TRANSLATED_STRINGS_PLURALS[#string_index],
                &self::_SLINT_TRANSLATED_PLURAL_RULES,
                sp::Slice::<sp::SharedString>::from(#args).as_slice(),
                #plural as _
            ))
        }
        None => {
            quote!(#context.translate_from_bundle(&self::_SLINT_TRANSLATED_STRINGS[#string_index], sp::Slice::<sp::SharedString>::from(#args).as_slice()))
        }
    }
}

fn struct_field_access(s: &Struct, name: &str) -> proc_macro2::TokenTree {
    if s.name.is_none() {
        let index = s
            .fields
            .keys()
            .position(|k| k == name)
            .expect("Expression::StructFieldAccess: Cannot find a key in an object");
        proc_macro2::Literal::usize_unsuffixed(index).into()
    } else {
        ident(name).into()
    }
}

/// The globals for a popup, in `shared_global`'s scope: with its own window adapter when
/// `window`'s backend creates one.
fn popup_globals(window: &TokenStream, window_kind: &TokenStream) -> TokenStream {
    quote! {
        if let Some(popup_window_adapter) = #window.create_child_window_adapter(#window_kind) {
            shared_global.clone_with_window_adapter(popup_window_adapter)
        } else {
            shared_global.clone()
        }
    }
}

#[allow(
    clippy::redundant_closure_call,
    reason = "in debug builds, the closures keep the locals of the arms out of this recursive frame"
)]
fn compile_builtin_function_call(
    function: BuiltinFunction,
    arguments: &[Expression],
    ctx: &EvaluationContext,
) -> TokenStream {
    let mut a = arguments.iter().map(|a| compile_expression_to_value(a, ctx));
    let current_id = ctx.current_sub_component().map(inner_component_id);
    match function {
        runtime_builtin_function!() => (|| {
            let name = format_ident!("{}", function.runtime_function().unwrap());
            let ty = function.ty();
            let context = function.runtime_function_takes_context().then(|| {
                let context = access_context(ctx);
                quote!(&#context)
            });
            let (item, arguments) = llr::split_element_argument(&function, arguments);
            let arg_types = &ty.args[usize::from(item.is_some())..];
            let args = arguments.iter().zip(arg_types).map(|(a, ty)| {
                let a = compile_expression_to_value(a, ctx);
                if ty.as_unit_product().is_some() { quote!((#a) as _) } else { a }
            });
            let call = |item| {
                let args = context.into_iter().chain(item).chain(args);
                quote!(sp::builtin_functions::#name(#(#args),*))
            };
            match item {
                None => call(None),
                Some(pr) => item_owner(pr, ctx).map_or_default(|owner| {
                    let (item, item_rc) = native_item_from_owner(pr, ctx, &owner);
                    call(Some(quote!(
                        sp::builtin_functions::ItemArg { item: #item, rc: #item_rc }.into()
                    )))
                }),
            }
        })(),
        BuiltinFunction::SetFocusItem => (|| {
            if let [Expression::PropertyReference(pr)] = arguments {
                let window_tokens = access_window_adapter_field(ctx);
                item_owner(pr, ctx).then(|owner| {
                    let (_, focus_item) = native_item_from_owner(pr, ctx, &owner);
                    quote!(sp::WindowInner::from_pub(#window_tokens.window()).set_focus_item(&#focus_item, true, sp::FocusReason::Programmatic))
                })
            } else {
                panic!("internal error: invalid args to SetFocusItem {arguments:?}")
            }
        })(),
        BuiltinFunction::ClearFocusItem => (|| {
            if let [Expression::PropertyReference(pr)] = arguments {
                let window_tokens = access_window_adapter_field(ctx);
                item_owner(pr, ctx).then(|owner| {
                    let (_, focus_item) = native_item_from_owner(pr, ctx, &owner);
                    quote!(sp::WindowInner::from_pub(#window_tokens.window()).set_focus_item(&#focus_item, false, sp::FocusReason::Programmatic))
                })
            } else {
                panic!("internal error: invalid args to ClearFocusItem {arguments:?}")
            }
        })(),
        BuiltinFunction::ShowPopupWindow => (|| {
            // `owner_ref` is the popup's declaring component (its `popup_id` and scope);
            // `anchor_ref` is the parent item for positioning.
            if let [
                Expression::NumberLiteral(popup_index),
                close_policy,
                Expression::PropertyReference(owner_ref),
                Expression::PropertyReference(anchor_ref),
                is_open_args @ ..,
            ] = arguments
            {
                let llr::MemberReference::Relative { parent_level, local_reference } = owner_ref
                else {
                    unreachable!()
                };
                let component_access_tokens = parent_access_path(*parent_level, ctx)
                    .map_or(MemberAccess::Direct(quote!(_self)), MemberAccess::Option);
                let (suffix, _) = follow_sub_component_path(
                    ctx.compilation_unit,
                    ctx.parent_sub_component_idx(*parent_level).unwrap(),
                    &local_reference.sub_component_path,
                );
                ctx.with_reference_scope(
                    *parent_level,
                    &local_reference.sub_component_path,
                    |parent_ctx| {
                let popup = &ctx.compilation_unit.sub_components[parent_ctx.sub_component]
                    .popup_windows[*popup_index as usize];
                let popup_window_id =
                    inner_component_id(&ctx.compilation_unit.sub_components[popup.item_tree.root]);
                let popup_ctx = EvaluationContext::new_sub_component(
                    ctx.compilation_unit,
                    popup.item_tree.root,
                    RustGeneratorContext { global_access: quote!(_self.tree_base.globals()) },
                    Some(&parent_ctx),
                );
                let position = compile_expression(&popup.position.borrow(), &popup_ctx);
                let close_policy = compile_expression(close_policy, ctx);
                let popup_id_name = internal_popup_id(*popup_index as usize);
                let window_kind = if popup.is_tooltip {
                    quote!(sp::WindowKind::ToolTip)
                } else {
                    quote!(sp::WindowKind::Popup)
                };
                let globals_init = popup_globals(&quote!(window), &window_kind);
                // The optional 4th argument is a property reference to the synthesized `is-open`,
                // mapped in this show call's own frame (see lower_show_popup_window), so it resolves
                // directly against `ctx`/`_self`, exactly like `parent_ref`.
                let is_open_set_expr = is_open_args.first().map(|arg| {
                    let Expression::PropertyReference(is_open_ref) = arg else {
                        unreachable!(
                            "ShowPopupWindow is-open argument must be a property reference"
                        )
                    };
                    access_member(is_open_ref, ctx).then(|p| quote!(#p.set(value)))
                });
                item_owner(anchor_ref, ctx).then_named("anchor_owner", |owner| {
                    let (_, parent_item) = native_item_from_owner(anchor_ref, ctx, &owner);
                    component_access_tokens.then(|component_access_tokens| {
                    let compo = quote!(#component_access_tokens #suffix);
                    // Keep the parent's `is-open` in sync: `show_popup` invokes this setter with `true`
                    // immediately and with `false` from every close path (see window.rs). Passing it
                    // directly into `show_popup` avoids an extra registration call and a second popup
                    // lookup. Menus and `is-open`-less popups get a no-op setter.
                    let (is_open_self_weak_decl, is_open_setter) = match &is_open_set_expr {
                        Some(set_expr) => (
                            quote!(let is_open_self_weak = _self.tree_base.weak();),
                            quote! {
                                sp::Box::new(move |value: bool| {
                                    if let Some(is_open_self) = is_open_self_weak.upgrade::<#current_id>() {
                                        let _self = &*is_open_self;
                                        #set_expr
                                    }
                                })
                            },
                        ),
                        None => (quote!(), quote!(sp::Box::new(|_| {}))),
                    };
                    quote!({
                        let parent_item = &#parent_item;
                        // Use the newly created window adapter if we are able to create one. Otherwise use the parent's one
                        let shared_global = #compo.tree_base.globals();
                        let window_adapter = shared_global.window_adapter_impl();
                        let window = sp::WindowInner::from_pub(window_adapter.window());
                        let globals = #globals_init;

                        let popup_instance = sp::new_tree::<#popup_window_id, SharedGlobals>(#compo.tree_base.weak(), globals);
                        if let Some(current_id) = #compo.#popup_id_name.take() {
                            window.close_popup(current_id);
                        }

                        let popup_for_position = sp::StrongComponent::<#popup_window_id>::root(&popup_instance);
                        let access_position = sp::Box::new(move || {
                            let _self = &*popup_for_position; #position
                        });

                        #is_open_self_weak_decl
                        let popup_id = window.show_popup(
                            &popup_instance,
                            access_position,
                            #close_policy,
                            parent_item,
                            #window_kind,
                            #is_open_setter,
                        );
                        #compo.#popup_id_name.set(Some(popup_id));
                        sp::user_init_tree::<SharedGlobals>(&popup_instance);
                    })
                    })
                })
                    },
                )
            } else {
                panic!("internal error: invalid args to ShowPopupWindow {arguments:?}")
            }
        })(),
        BuiltinFunction::ClosePopupWindow => (|| {
            if let [
                Expression::NumberLiteral(popup_index),
                Expression::PropertyReference(parent_ref),
            ] = arguments
            {
                let llr::MemberReference::Relative { parent_level, local_reference } = parent_ref
                else {
                    unreachable!()
                };
                let component_access_tokens = parent_access_path(*parent_level, ctx)
                    .map_or(MemberAccess::Direct(quote!(_self)), MemberAccess::Option);
                let (suffix, _) = follow_sub_component_path(
                    ctx.compilation_unit,
                    ctx.parent_sub_component_idx(*parent_level).unwrap(),
                    &local_reference.sub_component_path,
                );
                let popup_id_name = internal_popup_id(*popup_index as usize);
                let current_id_tokens = match component_access_tokens {
                    MemberAccess::Option(token_stream) => quote!(
                        #token_stream.and_then(|a| a #suffix.#popup_id_name.take().map(|id| (a #suffix.tree_base.globals().clone(), id)))
                    ),
                    MemberAccess::Direct(token_stream) => {
                        quote!(#token_stream #suffix.#popup_id_name.take().map(|id|(#token_stream #suffix.tree_base.globals().clone(), id)))
                    }
                    _ => unreachable!(),
                };
                quote!(
                    if let Some((globals, current_id)) = #current_id_tokens {
                        sp::WindowInner::from_pub(globals.window_adapter_impl().window()).close_popup(current_id);
                    }
                )
            } else {
                panic!("internal error: invalid args to ClosePopupWindow {arguments:?}")
            }
        })(),
        BuiltinFunction::ShowPopupMenu | BuiltinFunction::ShowPopupMenuInternal => (|| {
            let [Expression::PropertyReference(context_menu_ref), entries, position] = arguments
            else {
                panic!("internal error: invalid args to ShowPopupMenu {arguments:?}")
            };

            let context_menu = access_member(context_menu_ref, ctx);
            let position = compile_expression(position, ctx);

            let popup = ctx
                .compilation_unit
                .popup_menu
                .as_ref()
                .expect("there should be a popup menu if we want to show it");
            let popup_id =
                inner_component_id(&ctx.compilation_unit.sub_components[popup.item_tree.root]);
            let window_adapter_tokens = access_window_adapter_field(ctx);

            let popup_ctx = EvaluationContext::new_sub_component(
                ctx.compilation_unit,
                popup.item_tree.root,
                RustGeneratorContext { global_access: quote!(_self.tree_base.globals()) },
                None,
            );
            let access_entries = access_member(&popup.entries, &popup_ctx).unwrap();
            let access_sub_menu = access_member(&popup.sub_menu, &popup_ctx).unwrap();
            let access_activated = access_member(&popup.activated, &popup_ctx).unwrap();
            let access_close = access_member(&popup.close, &popup_ctx).unwrap();

            let close_popup = context_menu.clone().then(|context_menu| quote!{
                if let Some(current_id) = #context_menu.popup_id.take() {
                    sp::WindowInner::from_pub(#window_adapter_tokens.window()).close_popup(current_id);
                }
            });

            let set_id = context_menu
                .clone()
                .then(|context_menu| quote!(#context_menu.popup_id.set(Some(id))));
            item_owner(context_menu_ref, ctx).then_named("context_menu_owner", |owner| {
                let (_, context_menu_rc) = native_item_from_owner(context_menu_ref, ctx, &owner);
                let slint_show = quote! {
                    #close_popup
                    let access_position = sp::Box::new(move || position);
                    let id = sp::WindowInner::from_pub(window_adapter.window()).show_popup(
                        &popup_instance,
                        access_position,
                        sp::PopupClosePolicy::CloseOnClickOutside,
                        &#context_menu_rc,
                        sp::WindowKind::Menu,
                        sp::Box::new(|_| {}),
                    );
                    #set_id;
                    sp::user_init_tree::<SharedGlobals>(&popup_instance);
                };

                let menu_globals = popup_globals(
                    &quote!(sp::WindowInner::from_pub(window_adapter.window())),
                    &quote!(sp::WindowKind::Menu),
                );
                let common_init = quote! {
                    let position = #position;
                    let window_adapter = #window_adapter_tokens;
                    let shared_global = _self.tree_base.globals();
                    let globals = #menu_globals;
                    let popup_instance = sp::new_root_tree::<#popup_id, SharedGlobals>(globals);
                    let popup_component = sp::StrongComponent::<#popup_id>::root(&popup_instance);
                    let parent_weak = _self.tree_base.weak();
                };

                if let Expression::NumberLiteral(tree_index) = entries {
                    // We have an MenuItem tree
                    let current_sub_component = ctx.current_sub_component().unwrap();
                    let item_tree_id = inner_component_id(
                        &ctx.compilation_unit.sub_components
                            [current_sub_component.menu_item_trees[*tree_index as usize].root],
                    );
                    quote! {{
                        #common_init
                        let menu_item_tree_instance = sp::new_tree::<#item_tree_id, SharedGlobals>(_self.tree_base.weak(), _self.tree_base.globals().clone());
                        let context_menu_item_tree = sp::VRc::new(sp::MenuFromItemTree::new(menu_item_tree_instance));
                        let context_menu_item_tree_ = context_menu_item_tree.clone();
                        {
                            let mut entries = sp::SharedVector::default();
                            sp::Menu::sub_menu(&*context_menu_item_tree, sp::Option::None, &mut entries);
                            let _self = &*popup_component;
                            #access_entries.set(sp::ModelRc::new(sp::SharedVectorModel::from(entries)));
                            let context_menu_item_tree = context_menu_item_tree_.clone();
                            #access_sub_menu.set_handler(move |entry| {
                                let mut entries = sp::SharedVector::default();
                                sp::Menu::sub_menu(&*context_menu_item_tree, sp::Option::Some(&entry.0), &mut entries);
                                sp::ModelRc::new(sp::SharedVectorModel::from(entries))
                            });
                            let context_menu_item_tree = context_menu_item_tree_.clone();
                            #access_activated.set_handler(move |entry| {
                                sp::Menu::activate(&*context_menu_item_tree_, &entry.0);
                            });
                            let self_weak = parent_weak.clone();
                            #access_close.set_handler(move |()| {
                                let Some(self_rc) = self_weak.upgrade::<#current_id>() else { return };
                                let _self = &*self_rc;
                                #close_popup
                            });
                        }
                        let context_menu_item_tree = sp::VRc::into_dyn(context_menu_item_tree);
                        if !sp::WindowInner::from_pub(window_adapter.window()).show_native_popup_menu(context_menu_item_tree, position, &#context_menu_rc) {
                            #slint_show
                        }
                    }}
                } else {
                    // ShowPopupMenuInternal: entries should be an expression of type array of MenuEntry
                    debug_assert!(
                        matches!(entries.ty(ctx), Type::Array(ty) if matches!(&*ty, Type::Struct{..}))
                    );
                    let entries = compile_expression(entries, ctx);
                    let forward_callback = |access, cb| {
                        let call = context_menu
                            .clone()
                            .map_or_default(|context_menu| quote!(#context_menu.#cb.call(entry)));
                        quote!(
                            let self_weak = parent_weak.clone();
                            #access.set_handler(move |entry| {
                                if let Some(self_rc) = self_weak.upgrade::<#current_id>() {
                                    let _self = &*self_rc;
                                    #call
                                } else { ::core::default::Default::default() }
                            });
                        )
                    };
                    let fw_sub_menu = forward_callback(access_sub_menu.clone(), quote!(sub_menu));
                    let fw_activated =
                        forward_callback(access_activated.clone(), quote!(activated));
                    quote! {{
                        #common_init
                        let entries = #entries;
                        {
                            let _self = &*popup_component;
                            #access_entries.set(entries.clone());
                            #fw_sub_menu
                            #fw_activated
                            let self_weak = parent_weak.clone();
                            #access_close.set_handler(move |()| {
                                let Some(self_rc) = self_weak.upgrade::<#current_id>() else { return };
                                let _self = &*self_rc;
                                #close_popup
                            });
                        }
                        #slint_show
                    }}
                }
            })
        })(),
        BuiltinFunction::ListViewEnsureRowVisible => (|| {
            if let [
                Expression::PropertyReference(repeater),
                Expression::PropertyReference(flickable),
                row,
                behavior,
            ] = arguments
            {
                let row = compile_expression(row, ctx);
                let behavior = compile_expression(behavior, ctx);
                item_owner(flickable, ctx).map_or_default(|owner| {
                    let (_, item_rc) = native_item_from_owner(flickable, ctx, &owner);
                    access_member(repeater, ctx).then_named("repeater", |repeater| {
                        quote!(#repeater.listview_ensure_row_visible(#row, #behavior, &#item_rc))
                    })
                })
            } else {
                panic!("internal error: invalid args to ListViewEnsureRowVisible {arguments:?}")
            }
        })(),
        BuiltinFunction::ImplicitLayoutInfo(orient) => (|| {
            if let [Expression::PropertyReference(pr), constraint_expr] = arguments {
                let window_adapter_tokens = access_window_adapter_field(ctx);
                let constraint = compile_expression(constraint_expr, ctx);
                item_owner(pr, ctx).map_or_default(|owner| {
                    let (item, item_rc) = native_item_from_owner(pr, ctx, &owner);
                    quote!(
                        sp::Item::layout_info(#item, #orient, #constraint as _, #window_adapter_tokens, &#item_rc)
                    )
                })
            } else {
                panic!("internal error: invalid args to ImplicitLayoutInfo {arguments:?}")
            }
        })(),
        BuiltinFunction::RegisterCustomFontByPath => (|| {
            if let [Expression::StringLiteral(path)] = arguments {
                let global_access = &ctx.generator_state.global_access;
                let path = path.as_str();
                // The `?` requires the enclosing generated function to return `Result`: font
                // registration is only emitted in `init()`, which does.
                quote!(#global_access.window_adapter_ref()?.renderer().register_font_from_path(&std::path::PathBuf::from(#path)).unwrap())
            } else {
                panic!("internal error: invalid args to RegisterCustomFontByPath {arguments:?}")
            }
        })(),
        BuiltinFunction::RegisterCustomFontByMemory => (|| {
            if let [Expression::NumberLiteral(resource_id)] = &arguments {
                let global_access = &ctx.generator_state.global_access;
                let resource_id: usize = *resource_id as _;
                let symbol = format_ident!("SLINT_EMBEDDED_RESOURCE_{}", resource_id);
                quote!(#global_access.window_adapter_ref()?.renderer().register_font_from_memory(#symbol.into()).unwrap())
            } else {
                panic!("internal error: invalid args to RegisterCustomFontByMemory {arguments:?}")
            }
        })(),
        BuiltinFunction::RegisterBitmapFont => (|| {
            if let [Expression::NumberLiteral(resource_id)] = &arguments {
                let global_access = &ctx.generator_state.global_access;
                let resource_id: usize = *resource_id as _;
                let symbol = format_ident!("SLINT_EMBEDDED_RESOURCE_{}", resource_id);
                quote!(#global_access.window_adapter_ref()?.renderer().register_bitmap_font(&#symbol))
            } else {
                panic!("internal error: invalid args to RegisterBitmapFont must be a number")
            }
        })(),
        BuiltinFunction::GetWindowScaleFactor => {
            let global_access = &ctx.generator_state.global_access;
            quote!(#global_access.scale_factor())
        }
        BuiltinFunction::GetWindowDefaultFontSize => {
            quote!(sp::WindowItem::resolved_default_font_size(_self.tree_base.origin()).get())
        }
        BuiltinFunction::AnimationTick => {
            quote!(sp::animation_tick())
        }
        BuiltinFunction::Debug => (|| {
            let context = access_context(ctx);
            quote!(slint::private_unstable_api::debug(&#context, #(#a)*))
        })(),
        BuiltinFunction::ImageSize => quote!( #(#a)*.size()),
        BuiltinFunction::ArrayLength => (|| {
            quote!(match &#(#a)* { x => {
                x.model_tracker().track_row_count_changes();
                x.row_count() as i32
            }})
        })(),
        BuiltinFunction::ArrayPush => (|| {
            let context = access_context(ctx);
            let model = a.next().unwrap();
            let value = a.next().unwrap();
            quote!({
                let model = &#model;
                let value = #value;
                sp::report_model_error(&#context, "push", None, model.push_row(value));
            })
        })(),
        BuiltinFunction::ArrayRemove => (|| {
            let context = access_context(ctx);
            let model = a.next().unwrap();
            let index = a.next().unwrap();
            quote!({
                let model = &#model;
                let result = match usize::try_from(#index) {
                    Ok(index) => model.remove_row(index),
                    Err(_) => Err(sp::ModelError::out_of_bounds(model.row_count())),
                };
                sp::report_model_error(&#context, "remove", None, result);
            })
        })(),
        BuiltinFunction::ArrayInsert => (|| {
            let context = access_context(ctx);
            let model = a.next().unwrap();
            let index = a.next().unwrap();
            let value = a.next().unwrap();
            quote!({
                let model = &#model;
                let index = #index;
                let value = #value;
                let result = match usize::try_from(index) {
                    Ok(index) => model.insert_row(index, value),
                    Err(_) => Err(sp::ModelError::out_of_bounds(model.row_count())),
                };
                sp::report_model_error(&#context, "insert", None, result);
            })
        })(),
        BuiltinFunction::ColorScheme => (|| {
            // A `Palette.color-scheme` binding inside a SystemTrayIcon-rooted component
            // resolves against the tray's own scheme; everything else falls back to the
            // process-wide value held by the SlintContext.
            let global_access = &ctx.generator_state.global_access;
            let context = access_context(ctx);
            quote!({
                let _root = #global_access.root_item_tree_weak.upgrade().unwrap();
                #context.color_scheme(Some(&_root))
            })
        })(),
        BuiltinFunction::SupportsNativeMenuBar => (|| {
            let window_adapter_tokens = access_window_adapter_field(ctx);
            quote!(sp::WindowInner::from_pub(#window_adapter_tokens.window()).supports_native_menu_bar())
        })(),
        BuiltinFunction::SetupMenuBar => (|| {
            let window_adapter_tokens = access_window_adapter_field(ctx);
            let [
                Expression::PropertyReference(entries_r),
                Expression::PropertyReference(sub_menu_r),
                Expression::PropertyReference(activated_r),
                Expression::NumberLiteral(tree_index),
                Expression::BoolLiteral(no_native),
                condition,
                visible,
                ..,
            ] = arguments
            else {
                panic!("internal error: incorrect arguments to SetupMenuBar")
            };

            // We have an MenuItem tree
            let current_sub_component = ctx.current_sub_component().unwrap();
            let item_tree_id = inner_component_id(
                &ctx.compilation_unit.sub_components
                    [current_sub_component.menu_item_trees[*tree_index as usize].root],
            );

            let access_entries = access_member(entries_r, ctx).unwrap();
            let access_sub_menu = access_member(sub_menu_r, ctx).unwrap();
            let access_activated = access_member(activated_r, ctx).unwrap();

            let compile_prop = |prop_expr: &Expression| {
                let binding = compile_expression(prop_expr, ctx);
                quote!({
                    let self_weak = _self.tree_base.weak();
                    move || {
                        let Some(self_rc) = self_weak.upgrade::<#current_id>() else { return false };
                        let _self = &*self_rc;
                        #binding
                    }
                })
            };

            let condition_tokens = compile_prop(condition);
            let visible_tokens = compile_prop(visible);

            let native_impl = {
                let menu_from_item_tree = quote!(sp::VRc::new(sp::MenuFromItemTree::new_with_condition_and_visible(menu_item_tree_instance, #condition_tokens, #visible_tokens)));
                if *no_native {
                    quote!(let menu_item_tree = #menu_from_item_tree;)
                } else {
                    quote! {
                        let menu_item_tree = #menu_from_item_tree;
                        if sp::WindowInner::from_pub(#window_adapter_tokens.window()).supports_native_menu_bar() {
                            let menu_item_tree_dyn = sp::VRc::into_dyn(sp::VRc::clone(&menu_item_tree));
                            sp::WindowInner::from_pub(#window_adapter_tokens.window()).setup_menubar(menu_item_tree_dyn);
                        }
                    }
                }
            };

            quote!({
                let menu_item_tree_instance = sp::new_tree::<#item_tree_id, SharedGlobals>(_self.tree_base.weak(), _self.tree_base.globals().clone());
                #native_impl
                // These handlers keep the menu item tree alive on the component; the native menu bar
                // holds only a weak reference to it.
                {
                    let menu_item_tree_ = sp::VRc::clone(&menu_item_tree);
                    #access_entries.set_binding(move || {
                        let mut entries = sp::SharedVector::default();
                        sp::VRc::borrow(&menu_item_tree_).sub_menu(sp::Option::None, &mut entries);
                        sp::ModelRc::new(sp::SharedVectorModel::from(entries))
                    });
                    let menu_item_tree_ = sp::VRc::clone(&menu_item_tree);
                    #access_sub_menu.set_handler(move |entry| {
                        let mut entries = sp::SharedVector::default();
                        sp::VRc::borrow(&menu_item_tree_).sub_menu(sp::Option::Some(&entry.0), &mut entries);
                        sp::ModelRc::new(sp::SharedVectorModel::from(entries))
                    });
                    let menu_item_tree_ = menu_item_tree.clone();
                    #access_activated.set_handler(move |entry| {
                        sp::VRc::borrow(&menu_item_tree_).activate(&entry.0);
                    });
                }
                sp::WindowInner::from_pub(#window_adapter_tokens.window())
                    .setup_menubar_shortcuts(sp::VRc::into_dyn(menu_item_tree));
            })
        })(),
        BuiltinFunction::SetupSystemTrayIcon => (|| {
            let [
                Expression::PropertyReference(system_tray_ref),
                Expression::NumberLiteral(tree_index),
                rest @ ..,
            ] = arguments
            else {
                panic!("internal error: incorrect arguments to SetupSystemTrayIcon")
            };

            let current_sub_component = ctx.current_sub_component().unwrap();
            let item_tree_id = inner_component_id(
                &ctx.compilation_unit.sub_components
                    [current_sub_component.menu_item_trees[*tree_index as usize].root],
            );

            let system_tray = access_member(system_tray_ref, ctx).unwrap();
            let (_, system_tray_rc) = native_item_from_owner(system_tray_ref, ctx, &quote!(_self));

            // `if cond : Menu { ... }` lowers the condition into a closure that
            // gates the menu's shadow tree.
            let condition_tokens = if let Some(condition) = rest.first() {
                let binding = compile_expression(condition, ctx);
                quote!({
                    let self_weak = _self.tree_base.weak();
                    move || {
                        let Some(self_rc) = self_weak.upgrade::<#current_id>() else { return false };
                        let _self = &*self_rc;
                        #binding
                    }
                })
            } else {
                quote!(|| true)
            };

            let menu_from_item_tree = quote!(sp::MenuFromItemTree::new_with_condition_and_visible(
                menu_item_tree_instance,
                #condition_tokens,
                || true
            ));

            quote!({
                let menu_item_tree_instance = sp::new_tree::<#item_tree_id, SharedGlobals>(_self.tree_base.weak(), _self.tree_base.globals().clone());
                let menu_vrc = sp::VRc::into_dyn(sp::VRc::new(#menu_from_item_tree));
                #system_tray.set_menu(&#system_tray_rc, menu_vrc);
            })
        })(),
        BuiltinFunction::ParseDate => (|| {
            let (d, f) = (a.next().unwrap(), a.next().unwrap());
            quote!(sp::ModelRc::new(sp::parse_date(#d.as_str(), #f.as_str()).map(|d| sp::VecModel::from_slice(&d)).unwrap_or_default()))
        })(),
        BuiltinFunction::DateNow => {
            quote!(sp::ModelRc::new(sp::VecModel::from_slice(&sp::date_now())))
        }
        BuiltinFunction::TextInputFocused => (|| {
            let window_adapter_tokens = access_window_adapter_field(ctx);
            quote!(sp::WindowInner::from_pub(#window_adapter_tokens.window()).text_input_focused())
        })(),
        BuiltinFunction::SetTextInputFocused => (|| {
            let window_adapter_tokens = access_window_adapter_field(ctx);
            quote!(sp::WindowInner::from_pub(#window_adapter_tokens.window()).set_text_input_focused(#(#a)*))
        })(),
        BuiltinFunction::Translate => (|| {
            let context = access_context(ctx);
            quote!(slint::private_unstable_api::translate(&#context, #((#a) as _),*))
        })(),
        BuiltinFunction::UpdateTimers => {
            quote!(_self.update_timers())
        }
        // start and stop are unreachable because they are lowered to simple assignment of running
        BuiltinFunction::StartTimer => unreachable!(),
        BuiltinFunction::StopTimer => unreachable!(),
        BuiltinFunction::RestartTimer => (|| {
            if let [Expression::PropertyReference(pr)] = arguments {
                access_member(pr, ctx).then(|timer| quote!(#timer.restart()))
            } else {
                panic!("internal error: invalid args to RestartTimer {arguments:?}")
            }
        })(),
        BuiltinFunction::MacosBringAllWindowsToFront => {
            quote!(sp::macos_bring_all_windows_to_front())
        }
        BuiltinFunction::ParseMarkdown => (|| {
            let format_string = a.next().unwrap();
            let args = a.next().unwrap();
            quote!(sp::parse_markdown(&#format_string, &#args))
        })(),
        BuiltinFunction::ArrayAny => (|| {
            let model = a.next().unwrap();
            let predicate = a.next().unwrap();
            quote!(sp::model_any(&#model, #predicate))
        })(),
        BuiltinFunction::ArrayAll => (|| {
            let model = a.next().unwrap();
            let predicate = a.next().unwrap();
            quote!(sp::model_all(&#model, #predicate))
        })(),
        BuiltinFunction::ArrayFindIndex => (|| {
            let model = a.next().unwrap();
            let predicate = a.next().unwrap();
            quote!(sp::model_find_index(&#model, #predicate))
        })(),
    }
}

fn struct_name_to_tokens(name: &StructName) -> Option<proc_macro2::TokenStream> {
    match name {
        StructName::None => None,
        StructName::User { name, .. } => Some(proc_macro2::TokenTree::from(ident(name)).into()),
        StructName::Builtin(builtin_struct) => {
            let name: &'static str = builtin_struct.into();
            let name = format_ident!("{}", name);
            use crate::langtype::BuiltinStruct as BS;
            match builtin_struct {
                BS::ColorRgba => Some(quote!(sp::RgbaColor<u8>)),
                BS::ColorHsva => Some(quote!(sp::HsvaColor)),
                BS::ColorOklch => Some(quote!(sp::OklchColor)),
                BS::LogicalPosition | BS::LogicalSize => Some(quote!(slint::#name)),
                s if s.is_public() => Some(quote!(slint::language::#name)),
                _ => Some(quote!(sp::#name)),
            }
        }
    }
}

fn generate_common_repeater_code(
    // Which repeater this is about
    repeater_index: llr::RepeatedElementIdx,
    // If not set, we're only going over repeaters and calling a function on repeated items
    // If set, we're also generating code to fill in this "repeated indices" array
    repeated_indices_var_name: &Option<Ident>,
    // ... which currently has this size, so this is where we'll write
    repeated_indices_size: &mut usize,
    // ... and this "repeater steps" array (number of items in repeated rows)
    repeater_steps_var_name: &Option<Ident>,
    repeater_count_code: &mut TokenStream,
    // The name of the items vector to use for measuring length (e.g., "items_vec" or "items_vec_h")
    items_vec_name: &str,
) -> (TokenStream, Option<usize>) {
    let repeater_id = format_ident!("repeater{}", usize::from(repeater_index));
    *repeater_count_code = quote!(#repeater_count_code + _self.#repeater_id.len());

    let items_vec_ident = ident(items_vec_name);
    let mut repeater_code = quote!(
        sp::pin_field(&_self.#repeater_id).track_instance_changes();
    );
    let mut rs_idx_for_init = None;
    if let Some(ri) = repeated_indices_var_name {
        let ri_idx = *repeated_indices_size;
        repeater_code = quote!(
            #repeater_code
            #ri[#ri_idx] = #items_vec_ident.len() as u32;
            #ri[#ri_idx + 1] = _self.#repeater_id.len() as u32;
        );
        *repeated_indices_size += 2;
        if repeater_steps_var_name.is_some() {
            rs_idx_for_init = Some(ri_idx / 2);
        }
    }

    (repeater_code, rs_idx_for_init)
}

fn generate_common_repeater_indices_init_code(
    repeated_indices_var_name: &Option<Ident>,
    repeated_indices_size: usize,
    repeater_steps_var_name: &Option<Ident>,
) -> TokenStream {
    if let Some(ri) = repeated_indices_var_name {
        let rs_init = if let Some(rs) = repeater_steps_var_name {
            quote!(let mut #rs = [0u32; #repeated_indices_size / 2];)
        } else {
            quote!()
        };
        quote!(
            let mut #ri = [0u32; #repeated_indices_size];
            #rs_init
        )
    } else {
        quote!()
    }
}

/// For each inner repeater in `templates`, generates code to track instance
/// changes and add its length to `total`.
/// The code uses `pin` and `total` from the caller's code.
fn build_inner_track_and_len(templates: &[llr::RowChildTemplateInfo]) -> Vec<TokenStream> {
    templates
        .iter()
        .filter_map(|e| match e {
            llr::RowChildTemplateInfo::Repeated { repeater_index, .. } => {
                let inner_rep_id = format_ident!("repeater{}", usize::from(*repeater_index));
                Some(quote! {
                    sp::pin_field(&pin.#inner_rep_id).track_instance_changes();
                    total += pin.#inner_rep_id.len();
                })
            }
            _ => None,
        })
        .collect()
}

fn generate_repeater_push_code(
    repeater_index: llr::RepeatedElementIdx,
    row_child_templates: &Option<Vec<llr::RowChildTemplateInfo>>,
    repeated_indices_var_name: &Option<proc_macro2::Ident>,
    repeated_indices_size: &mut usize,
    repeater_steps_var_name: &Option<proc_macro2::Ident>,
    repeated_count_code: &mut TokenStream,
    dynamic_loop_code: impl FnOnce(
        proc_macro2::Ident,
        usize,
        Vec<TokenStream>,
        Option<TokenStream>,
    ) -> TokenStream,
    static_loop_code: impl FnOnce(proc_macro2::Ident, usize, bool) -> TokenStream,
) -> TokenStream {
    let row_templates = row_child_templates.as_deref();
    if llr::has_inner_repeaters(row_child_templates) {
        let templates = row_templates.unwrap();
        let static_count = llr::static_child_count(templates);
        let inner_track_and_len = build_inner_track_and_len(templates);

        let (common_push_code, rs_idx) = self::generate_common_repeater_code(
            repeater_index,
            repeated_indices_var_name,
            repeated_indices_size,
            repeater_steps_var_name,
            repeated_count_code,
            "items_vec",
        );
        let rs_init = rs_idx.and_then(|idx| {
            repeater_steps_var_name.as_ref().map(|rs| quote!(#rs[#idx] = total_item_count as u32;))
        });

        let repeater_id = format_ident!("repeater{}", usize::from(repeater_index));
        let loop_code = dynamic_loop_code(repeater_id, static_count, inner_track_and_len, rs_init);
        quote!(
            #common_push_code
            #loop_code
        )
    } else {
        let step = row_templates.map_or(1, |t| t.len());
        let (common_push_code, rs_idx) = self::generate_common_repeater_code(
            repeater_index,
            repeated_indices_var_name,
            repeated_indices_size,
            repeater_steps_var_name,
            repeated_count_code,
            "items_vec",
        );
        let rs_init = rs_idx.and_then(|idx| {
            repeater_steps_var_name.as_ref().map(|rs| quote!(#rs[#idx] = #step as u32;))
        });
        let repeater_id = format_ident!("repeater{}", usize::from(repeater_index));
        let loop_code = static_loop_code(repeater_id, step, row_templates.is_none());
        quote!(
            #common_push_code
            #rs_init
            #loop_code
        )
    }
}

fn generate_with_grid_input_data(
    cells_variable: &str,
    repeated_indices_var_name: &SmolStr,
    repeater_steps_var_name: &SmolStr,
    elements: &[Either<Expression, llr::GridLayoutRepeatedElement>],
    sub_expression: &Expression,
    ctx: &EvaluationContext,
) -> TokenStream {
    let repeated_indices_var_name = Some(ident(repeated_indices_var_name));
    let repeater_steps_var_name = Some(ident(repeater_steps_var_name));
    let mut fixed_count = 0usize;
    let mut repeated_count_code = quote!();
    let mut push_code = Vec::new();
    let mut repeated_indices_size = 0usize;
    for item in elements {
        match item {
            Either::Left(value) => {
                let value = compile_expression(value, ctx);
                fixed_count += 1;
                push_code.push(quote!(items_vec.push(#value);))
            }
            Either::Right(repeater) => {
                let repeater_push_code = generate_repeater_push_code(
                    repeater.repeater_index,
                    &repeater.row_child_templates,
                    &repeated_indices_var_name,
                    &mut repeated_indices_size,
                    &repeater_steps_var_name,
                    &mut repeated_count_code,
                    |repeater_id, static_count, inner_track_and_len, rs_init| {
                        quote!({
                            let len = _self.#repeater_id.len();
                            let max_total = (0..len).filter_map(|i| {
                                _self.#repeater_id.instance_at(i).map(|rc| {
                                    let pin = rc.as_pin_ref();
                                    let mut total = #static_count;
                                    #(#inner_track_and_len)*
                                    total
                                })
                            }).max().unwrap_or(#static_count);
                            let total_item_count = max_total;
                            #rs_init
                            let start_offset = items_vec.len();
                            items_vec.extend(::core::iter::repeat_with(::core::default::Default::default).take(len * total_item_count));
                            for i in 0..len {
                                if let Some(sub_comp) = _self.#repeater_id.instance_at(i) {
                                    let offset = start_offset + i * total_item_count;
                                    sub_comp.as_pin_ref().grid_layout_input_data(new_row, &mut items_vec[offset..offset + total_item_count]);
                                }
                            }
                        })
                    },
                    |repeater_id, step, is_column_repeater| {
                        // Only reset new_row for column-repeaters. For repeated rows, each sub-comp
                        // is its own row so new_row stays true.
                        let reset_new_row_code =
                            if is_column_repeater { quote!(new_row = false;) } else { quote!() };
                        quote!({
                            let len = _self.#repeater_id.len();
                            let start_offset = items_vec.len();
                            items_vec.extend(::core::iter::repeat_with(::core::default::Default::default).take(len * #step));
                            for i in 0..len {
                                if let Some(sub_comp) = _self.#repeater_id.instance_at(i) {
                                    let offset = start_offset + i * #step;
                                    sub_comp.as_pin_ref().grid_layout_input_data(new_row, &mut items_vec[offset..offset + #step]);
                                    #reset_new_row_code
                                }
                            }
                        })
                    },
                );
                let new_row = repeater.new_row;
                push_code.push(quote!(
                    let mut new_row = #new_row;
                    #repeater_push_code
                ));
            }
        }
    }
    let ri_init_code = generate_common_repeater_indices_init_code(
        &repeated_indices_var_name,
        repeated_indices_size,
        &repeater_steps_var_name,
    );
    let ri_from_slice =
        repeated_indices_var_name.map(|ri| quote!(let #ri = sp::Slice::from_slice(&#ri);));
    let rs_from_slice =
        repeater_steps_var_name.map(|rs| quote!(let #rs = sp::Slice::from_slice(&#rs);));
    let cells_variable = ident(cells_variable);
    let sub_expression = compile_expression(sub_expression, ctx);

    quote! { {
        #ri_init_code
        let mut items_vec = sp::Vec::with_capacity(#fixed_count #repeated_count_code);
        #(#push_code)*
        let #cells_variable = sp::Slice::from_slice(&items_vec);
        #ri_from_slice
        #rs_from_slice
        #sub_expression
    } }
}

fn generate_with_layout_item_info(
    cells_variable: &str,
    repeated_indices_var_name: Option<&str>,
    repeater_steps_var_name: Option<&str>,
    elements: &[Either<Expression, llr::LayoutRepeatedElement>],
    orientation: Orientation,
    repeated_cross_size: Option<&Expression>,
    sub_expression: &Expression,
    ctx: &EvaluationContext,
) -> TokenStream {
    let repeated_indices_var_name = repeated_indices_var_name.map(ident);
    let repeater_steps_var_name = repeater_steps_var_name.map(ident);
    // Content width forwarded to repeated cells on a vertical box layout's
    // main-axis pass, so a height-for-width instance measures at the width it
    // is laid out at, like a static cell. Evaluated once, not per instance.
    let cross_size_init = repeated_cross_size.map(|e| {
        let cs = compile_expression(e, ctx);
        quote!(let box_cross_size = (#cs) as f32;)
    });
    let mut fixed_count = 0usize;
    let mut repeated_count_code = quote!();
    let mut push_code = Vec::new();
    let mut repeated_indices_size = 0usize;
    for item in elements {
        match item {
            Either::Left(value) => {
                let value = compile_expression(value, ctx);
                fixed_count += 1;
                push_code.push(quote!(items_vec.push(#value);))
            }
            Either::Right(repeater) => {
                // A grid measures each instance at its own solved column width,
                // read from the horizontal cache with the loop counter bound to
                // `GRID_MEASURE_REPEATER_INDEX_LOCAL`.
                let grid_cross_width = repeater.cross_width.as_ref().map(|e| {
                    let idx = ident(GRID_MEASURE_REPEATER_INDEX_LOCAL);
                    let w = compile_expression(e, ctx);
                    quote!({ let #idx = i; #w })
                });
                let repeater_push_code = generate_repeater_push_code(
                    repeater.repeater_index,
                    &repeater.row_child_templates,
                    &repeated_indices_var_name,
                    &mut repeated_indices_size,
                    &repeater_steps_var_name,
                    &mut repeated_count_code,
                    |repeater_id, static_count, inner_track_and_len, rs_init| {
                        // Only box layouts set a cross size, and their repeaters
                        // never have row templates.
                        debug_assert!(cross_size_init.is_none());
                        quote!(
                            {
                                let len = _self.#repeater_id.len();
                                let max_total = (0..len).filter_map(|i| {
                                    _self.#repeater_id.instance_at(i).map(|rc| {
                                        let pin = rc.as_pin_ref();
                                        let mut total = #static_count;
                                        #(#inner_track_and_len)*
                                        total
                                    })
                                }).max().unwrap_or(#static_count);
                                let total_item_count = max_total;
                                #rs_init
                                for i in 0..len {
                                    if let Some(sub_comp) = _self.#repeater_id.instance_at(i) {
                                        for child_idx in 0..total_item_count {
                                            items_vec.push(sub_comp.as_pin_ref().layout_item_info(#orientation, Some(child_idx)));
                                        }
                                    } else {
                                        // Not-yet-instantiated slot: push placeholder cells so the cell
                                        // count stays in sync with the repeater length written above.
                                        items_vec.extend(::core::iter::repeat_with(::core::default::Default::default).take(total_item_count));
                                    }
                                }
                            }
                        )
                    },
                    |repeater_id, step, is_column_repeater| {
                        if step == 0 {
                            quote!()
                        } else if step == 1 && is_column_repeater {
                            // Column-repeater: each sub-component IS a cell; None returns its own layout_info
                            let item_info = match (&cross_size_init, &grid_cross_width, orientation)
                            {
                                (Some(_), _, Orientation::Vertical) => quote!(
                                    sub_comp
                                        .as_pin_ref()
                                        .layout_item_info_at_cross_width(box_cross_size)
                                ),
                                (Some(_), _, Orientation::Horizontal) => {
                                    unreachable!("a horizontal main pass forwards no cross size")
                                }
                                (None, Some(w), _) => quote!(
                                    sub_comp
                                        .as_pin_ref()
                                        .layout_item_info_at_cross_width((#w) as f32)
                                ),
                                (None, None, _) => quote!(
                                    sub_comp.as_pin_ref().layout_item_info(#orientation, None)
                                ),
                            };
                            quote!(
                                for i in 0.._self.#repeater_id.len() {
                                    if let Some(sub_comp) = _self.#repeater_id.instance_at(i) {
                                       items_vec.push(#item_info);
                                    } else {
                                        items_vec.push(::core::default::Default::default());
                                    }
                                }
                            )
                        } else {
                            // Multi-step repeaters only exist in grids, which
                            // never set a cross size.
                            debug_assert!(cross_size_init.is_none());
                            quote!(
                                for i in 0.._self.#repeater_id.len() {
                                    if let Some(sub_comp) = _self.#repeater_id.instance_at(i) {
                                        for child_idx in 0..#step {
                                            items_vec.push(sub_comp.as_pin_ref().layout_item_info(#orientation, Some(child_idx)));
                                        }
                                    } else {
                                        items_vec.extend(::core::iter::repeat_with(::core::default::Default::default).take(#step));
                                    }
                                }
                            )
                        }
                    },
                );
                push_code.push(repeater_push_code);
            }
        }
    }
    let ri_init_code = generate_common_repeater_indices_init_code(
        &repeated_indices_var_name,
        repeated_indices_size,
        &repeater_steps_var_name,
    );

    let ri_from_slice =
        repeated_indices_var_name.map(|ri| quote!(let #ri = sp::Slice::from_slice(&#ri);));
    let rs_from_slice =
        repeater_steps_var_name.map(|rs| quote!(let #rs = sp::Slice::from_slice(&#rs);));
    let cells_variable = ident(cells_variable);
    let sub_expression = compile_expression(sub_expression, ctx);

    quote! { {
        #ri_init_code
        #cross_size_init
        let mut items_vec = sp::Vec::with_capacity(#fixed_count #repeated_count_code);
        #(#push_code)*
        let #cells_variable = sp::Slice::from_slice(&items_vec);
        #ri_from_slice
        #rs_from_slice
        #sub_expression
    } }
}

fn generate_with_flexbox_layout_item_info(
    cells_h_variable: &str,
    cells_v_variable: &str,
    flex_props_variable: Option<&str>,
    repeated_indices_var_name: Option<&str>,
    elements: &[Either<(Expression, Expression, Expression), llr::LayoutRepeatedElement>],
    repeated_cross_width: Option<&Expression>,
    sub_expression: &Expression,
    ctx: &EvaluationContext,
) -> TokenStream {
    // With no flex-props variable the sub-expression only reads the cells, so
    // don't evaluate (and thus depend on) a static cell's flex properties. A
    // repeated cell still computes its props inside the bundled item-info call,
    // whose constraint half is needed either way.
    let wants_flex_props = flex_props_variable.is_some();
    let repeated_indices_var_name = repeated_indices_var_name.map(ident);
    // Container width forwarded to repeated cells' vertical query (column flex),
    // so a height-for-width instance wraps to the real width like a static cell.
    let cross_width = repeated_cross_width.map(|w| compile_expression(w, ctx));
    let mut fixed_count = 0usize;
    let mut repeated_count_code = quote!();
    let mut push_code = Vec::new();
    let mut repeated_indices_size = 0usize;

    for item in elements {
        match item {
            Either::Left((value_h, value_v, value_flex)) => {
                let value_h = compile_expression(value_h, ctx);
                let value_v = compile_expression(value_v, ctx);
                let flex_push = wants_flex_props.then(|| {
                    let value_flex = compile_expression(value_flex, ctx);
                    quote!(items_vec_flex.push(#value_flex);)
                });
                fixed_count += 1;
                push_code.push(quote!(
                    items_vec_h.push(#value_h);
                    items_vec_v.push(#value_v);
                    #flex_push
                ))
            }
            Either::Right(repeater) => {
                let (common_push_code, _rs_idx) = self::generate_common_repeater_code(
                    repeater.repeater_index,
                    &repeated_indices_var_name,
                    &mut repeated_indices_size,
                    &None, // No repeater_steps for flexbox
                    &mut repeated_count_code,
                    "items_vec_h", // Use items_vec_h for length tracking (same as items_vec_v)
                );
                let repeater_id = format_ident!("repeater{}", usize::from(repeater.repeater_index));
                // For a column flex, measure each instance's vertical info at the
                // container width; otherwise use its preferred-width default.
                let v_query = if let Some(w) = &cross_width {
                    quote!(sub_comp.as_pin_ref().flexbox_layout_item_info_at_cross_width((#w) as f32))
                } else {
                    quote!(
                        sub_comp
                            .as_pin_ref()
                            .flexbox_layout_item_info(sp::Orientation::Vertical, None)
                    )
                };
                // The instance vtable returns the bundled `FlexboxLayoutItemInfo`;
                // split it into the constraint cell and the flex props.
                let flex_push =
                    wants_flex_props.then(|| quote!(items_vec_flex.push(info_h.props);));
                let flex_placeholder = wants_flex_props
                    .then(|| quote!(items_vec_flex.push(::core::default::Default::default());));
                let loop_code = quote!(for i in 0.._self.#repeater_id.len() {
                    if let Some(sub_comp) = _self.#repeater_id.instance_at(i) {
                        let info_h = sub_comp.as_pin_ref().flexbox_layout_item_info(sp::Orientation::Horizontal, None);
                        let info_v = #v_query;
                        #flex_push
                        items_vec_h.push(sp::LayoutItemInfo { constraint: info_h.constraint, ..::core::default::Default::default() });
                        items_vec_v.push(sp::LayoutItemInfo { constraint: info_v.constraint, ..::core::default::Default::default() });
                    } else {
                        // Not-yet-instantiated slot: push placeholder cells so the cell
                        // count stays in sync with the repeater length written above.
                        items_vec_h.push(::core::default::Default::default());
                        items_vec_v.push(::core::default::Default::default());
                        #flex_placeholder
                    }
                });
                push_code.push(quote!(
                    #common_push_code
                    #loop_code
                ));
            }
        }
    }

    let ri_init_code = generate_common_repeater_indices_init_code(
        &repeated_indices_var_name,
        repeated_indices_size,
        &None,
    );

    let ri_from_slice =
        repeated_indices_var_name.map(|ri| quote!(let #ri = sp::Slice::from_slice(&#ri);));
    let cells_h_variable = ident(cells_h_variable);
    let cells_v_variable = ident(cells_v_variable);
    let (flex_decl, flex_slice) = flex_props_variable
        .map(|v| {
            let v = ident(v);
            (
                quote!(let mut items_vec_flex = sp::Vec::with_capacity(#fixed_count #repeated_count_code);),
                quote!(let #v = sp::Slice::from_slice(&items_vec_flex);),
            )
        })
        .unzip();
    let sub_expression = compile_expression(sub_expression, ctx);

    quote! { {
        #ri_init_code
        let mut items_vec_h = sp::Vec::with_capacity(#fixed_count #repeated_count_code);
        let mut items_vec_v = sp::Vec::with_capacity(#fixed_count #repeated_count_code);
        #flex_decl
        #(#push_code)*
        let #cells_h_variable = sp::Slice::from_slice(&items_vec_h);
        let #cells_v_variable = sp::Slice::from_slice(&items_vec_v);
        #flex_slice
        #ri_from_slice
        #sub_expression
    } }
}

/// Emit the measure callback shared by `solve_flexbox_layout_with_measure` and
/// `flexbox_layout_info_cross_axis_with_measure` calls, bound to a `measure`
/// local. For each static height-for-width cell, `measure_cells[i]` carries
/// its vertical `LayoutInfo` expression, which reads the `measure_known_w`
/// local. For a height-for-width cell the closure recomputes its height at the width
/// it is given, and hands any other cell straight back.
/// See `FlexboxMeasureFn` in i-slint-core for when it is called and what the
/// sizes mean.
fn generate_flexbox_measure_closure(
    measure_cells: &[llr::FlexboxMeasureCell],
    ctx: &EvaluationContext,
) -> TokenStream {
    let known_w_ident = ident(MEASURE_KNOWN_W_LOCAL);
    let has_repeater =
        measure_cells.iter().any(|item| matches!(item, llr::FlexboxMeasureCell::Repeated(_)));

    // Without a repeater the cell index is known at compile time, so match on
    // it (O(1) dispatch). With a repeater the count is only known at runtime:
    // walk the elements, advancing `cursor` by 1 per static cell and by the
    // repeater's instance count per repeater, until `index`'s range is found.
    let v_body = if !has_repeater {
        let arms = measure_cells.iter().enumerate().filter_map(|(i, item)| {
            let llr::FlexboxMeasureCell::Static { v_info } = item else { return None };
            let idx = proc_macro2::Literal::usize_unsuffixed(i);
            let v = compile_expression(v_info, ctx);
            Some(quote!(#idx => return (w, ({ #v }).preferred_bounded()),))
        });
        quote!(match index { #(#arms)* _ => {} })
    } else {
        let steps = measure_cells.iter().map(|item| match item {
            llr::FlexboxMeasureCell::Static { v_info } => {
                let v = compile_expression(v_info, ctx);
                quote!(
                    if index == cursor { return (w, ({ #v }).preferred_bounded()); }
                    cursor += 1;
                )
            }
            llr::FlexboxMeasureCell::Repeated(repeater) => {
                let repeater_id = format_ident!("repeater{}", usize::from(repeater.repeater_index));
                quote!(
                    {
                        let len = _self.#repeater_id.len();
                        if index >= cursor && index < cursor + len {
                            if let Some(sub_comp) = _self.#repeater_id.instance_at(index - cursor) {
                                return (w, sub_comp
                                    .as_pin_ref()
                                    .flexbox_layout_item_info_at_cross_width(w)
                                    .constraint
                                    .preferred_bounded());
                            }
                            return (w, h);
                        }
                        cursor += len;
                    }
                )
            }
            llr::FlexboxMeasureCell::Fixed => quote!(cursor += 1;),
        });
        // The final `cursor += …` is a dead write; `let _ = cursor;` consumes it
        // to avoid an `unused_assignments` warning in the generated code.
        quote!(let mut cursor = 0usize; #(#steps)* let _ = cursor;)
    };

    quote! {
        let mut measure = |index: usize, w: f32, h: f32| -> (f32, f32) {
            let #known_w_ident = w;
            let _ = #known_w_ident;
            #v_body
            (w, h)
        };
    }
}

/// The field offset of the member `leaf` gives on the sub-component at the end of `path`,
/// starting from `component`. It is usable in a constant, unlike the `+` of field offsets.
fn embedded_file_tokens(path: &SourcePath) -> TokenStream {
    match path {
        SourcePath::File(path) => {
            let path = path.to_string_lossy();
            quote!(::core::include_bytes!(#path))
        }
        // The embedding pass ensured that the file exists
        _ => {
            let literal = proc_macro2::Literal::byte_string(&path.read().unwrap());
            quote!(#literal)
        }
    }
}

fn generate_resources(doc: &Document) -> Vec<TokenStream> {
    #[cfg(feature = "renderer-software")]
    let link_section = std::env::var("SLINT_ASSET_SECTION")
        .ok()
        .map(|section| quote!(#[unsafe(link_section = #section)]));

    doc.embedded_file_resources
        .borrow()
        .iter_enumerated()
        .map(|(resource_id, er)| {
            let resource_id = resource_id.0;
            let symbol = format_ident!("SLINT_EMBEDDED_RESOURCE_{}", resource_id);
            match &er.kind {
                &crate::embedded_resources::EmbeddedResourcesKind::ListOnly => {
                    quote!()
                },
                // Only the slint-sc generator produces these resources.
                #[cfg(feature = "slint-sc")]
                crate::embedded_resources::EmbeddedResourcesKind::StaticPixels { .. } => {
                    unreachable!("slint-sc resources in the Rust generator")
                },
                crate::embedded_resources::EmbeddedResourcesKind::FileData => {
                    let data = embedded_file_tokens(er.path.as_ref().unwrap());
                    quote!(static #symbol: &'static [u8] = #data;)
                }
                crate::embedded_resources::EmbeddedResourcesKind::DataUriPayload(bytes, _) => {
                    let bytes = proc_macro2::Literal::byte_string(bytes);
                    quote!(static #symbol: &'static [u8] = #bytes;)
                }
                #[cfg(feature = "renderer-software")]
                crate::embedded_resources::EmbeddedResourcesKind::TextureData(crate::embedded_resources::Texture {
                    data, textures, size, original_size,
                }) => {
                    let (width, height) = (size.width, size.height);
                    let (unscaled_width, unscaled_height) = (original_size.width, original_size.height);
                    let textures = textures.iter().map(|i_slint_common::pre_rendered::StaticTexture { rect, format, color, index }| {
                        let (r_x, r_y, r_w, r_h) = (rect.origin.x, rect.origin.y, rect.size.width, rect.size.height);
                        let format = format_ident!("{format:?}");
                        quote!(sp::StaticTexture {
                            rect: sp::euclid::rect(#r_x as _, #r_y as _, #r_w as _, #r_h as _),
                            format: sp::TexturePixelFormat::#format,
                            color: #color,
                            index: #index,
                        })
                    });
                    let symbol_data = format_ident!("SLINT_EMBEDDED_RESOURCE_{}_DATA", resource_id);
                    let data_size = data.len();
                    let data = proc_macro2::Literal::byte_string(data);
                    quote!(
                        #link_section
                        // (the second array is to ensure alignment)
                        static #symbol_data : ([u8; #data_size], [u32;0])= (*#data, []);
                        #link_section
                        static #symbol: sp::StaticTextures = sp::StaticTextures{
                            size: sp::IntSize::new(#width as _, #height as _),
                            original_size: sp::IntSize::new(#unscaled_width as _, #unscaled_height as _),
                            data: sp::Slice::from_slice(&#symbol_data.0),
                            textures: sp::Slice::from_slice(&[#(#textures),*])
                        };
                    )
                },
                #[cfg(feature = "renderer-software")]
                crate::embedded_resources::EmbeddedResourcesKind::BitmapFontData(crate::embedded_resources::BitmapFont { family_name, character_map, units_per_em, ascent, descent, x_height, cap_height, glyphs, weight, italic, sdf }) => {

                    let family_name = proc_macro2::Literal::byte_string(family_name);
                    let character_map_size = character_map.len();

                    let glyphs_size = glyphs.len();

                    let glyphs = glyphs.iter().map(|crate::embedded_resources::BitmapGlyphs{pixel_size, glyph_data}| {
                        let glyph_data_size = glyph_data.len();
                        let glyph_data = glyph_data.iter().map(|crate::embedded_resources::BitmapGlyph{x, y, width, height, x_advance, data}|{
                            let data_size = data.len();
                            let data = proc_macro2::Literal::byte_string(data);
                            quote!(
                                sp::BitmapGlyph {
                                    x: #x,
                                    y: #y,
                                    width: #width,
                                    height: #height,
                                    x_advance: #x_advance,
                                    data: sp::Slice::from_slice({
                                        #link_section
                                        static DATA : [u8; #data_size] = *#data;
                                        &DATA
                                    }),
                                }
                            )
                        });

                        quote!(
                            sp::BitmapGlyphs {
                                pixel_size: #pixel_size,
                                glyph_data: sp::Slice::from_slice({
                                    #link_section
                                    static GDATA : [sp::BitmapGlyph; #glyph_data_size] = [#(#glyph_data),*];
                                    &GDATA
                                }),
                            }
                        )
                    });

                    quote!(
                        #link_section
                        static #symbol: sp::BitmapFont = sp::BitmapFont {
                            family_name: sp::Slice::from_slice(#family_name),
                            character_map: sp::Slice::from_slice({
                                #link_section
                                static CM : [char; #character_map_size] = [#(#character_map),*];
                                &CM
                            }),
                            units_per_em: #units_per_em,
                            ascent: #ascent,
                            descent: #descent,
                            x_height: #x_height,
                            cap_height: #cap_height,
                            glyphs: sp::Slice::from_slice({
                                #link_section
                                static GLYPHS : [sp::BitmapGlyphs; #glyphs_size] = [#(#glyphs),*];
                                &GLYPHS
                            }),
                            weight: #weight,
                            italic: #italic,
                            sdf: #sdf,
                        };
                    )
                },
            }
        })
        .collect()
}

fn remove_parenthesis(
    expr: &Expression,
    ctx: &EvaluationContext,
    compile: impl FnOnce(&Expression, &EvaluationContext) -> TokenStream,
) -> TokenStream {
    fn extract_single_group(stream: &TokenStream) -> Option<TokenStream> {
        let mut iter = stream.clone().into_iter();
        let elem = iter.next()?;
        let TokenTree::Group(elem) = elem else { return None };
        if elem.delimiter() != proc_macro2::Delimiter::Parenthesis {
            return None;
        }
        if iter.next().is_some() {
            return None;
        }
        Some(elem.stream())
    }

    let mut stream = compile(expr, ctx);
    if !matches!(expr, Expression::Struct { .. }) {
        while let Some(s) = extract_single_group(&stream) {
            stream = s;
        }
    }
    stream
}

fn compile_expression_no_parenthesis(expr: &Expression, ctx: &EvaluationContext) -> TokenStream {
    remove_parenthesis(expr, ctx, compile_expression)
}

fn compile_expression_to_value_no_parenthesis(
    expr: &Expression,
    ctx: &EvaluationContext,
) -> TokenStream {
    remove_parenthesis(expr, ctx, compile_expression_to_value)
}

#[cfg(feature = "bundle-translations")]
fn generate_translations(
    translations: &crate::translations::Translations,
    compilation_unit: &llr::CompilationUnit,
) -> TokenStream {
    let strings = translations.strings.iter().map(|strings| {
        let array = strings.iter().map(|s| match s.as_ref().map(SmolStr::as_str) {
            Some(s) => quote!(Some(#s)),
            None => quote!(None),
        });
        quote!(&[#(#array),*])
    });
    let plurals = translations.plurals.iter().map(|plurals| {
        let array = plurals.iter().map(|p| match p {
            Some(p) => {
                let p = p.iter().map(SmolStr::as_str);
                quote!(Some(&[#(#p),*]))
            }
            None => quote!(None),
        });
        quote!(&[#(#array),*])
    });

    let ctx = EvaluationContext {
        compilation_unit,
        current_scope: EvaluationScope::Global(0.into()),
        generator_state: RustGeneratorContext {
            global_access: quote!(compile_error!("language rule can't access state")),
        },
        argument_types: &[Type::Int32],
    };
    let rules = translations.plural_rules.iter().map(|rule| {
        let rule = match rule {
            Some(rule) => {
                let rule = compile_expression(rule, &ctx);
                quote!(Some(|arg: i32| { let args = (arg,); (#rule) as usize } ))
            }
            None => quote!(None),
        };
        quote!(#rule)
    });

    let lang = translations.languages.iter().map(|(lang, separator)| {
        let lang = lang.as_str();
        quote!(
            sp::TranslationsBundled {
                language: sp::Slice::from_slice(#lang.as_bytes()),
                decimal_separator: #separator
            }
        )
    });

    quote!(
        const _SLINT_TRANSLATED_STRINGS: &[&[sp::Option<&str>]] = &[#(#strings),*];
        const _SLINT_TRANSLATED_STRINGS_PLURALS: &[&[sp::Option<&[&str]>]] = &[#(#plurals),*];
        const _SLINT_TRANSLATED_PLURAL_RULES: &[sp::Option<fn(i32) -> usize>] = &[#(#rules),*];
        const _SLINT_BUNDLED_TRANSLATIONS: &[sp::TranslationsBundled] = &[#(#lang),*];
    )
}
