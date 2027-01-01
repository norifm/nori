//! `#[derive(Settings)]` on nori-settings' `StoredPrefs` generates its `Default` and the `ROWS` table
//! (`codec::Row`) from one attribute per field:
//!
//! ```text
//! #[setting("storedKey", CODEC, default = EXPR [, name = "name" | hidden] [, show = K::...] [, effect = BITS] [, lookups] [, read = EXPR])]
//! ```
//!
//! - `"storedKey"`: the stored key, also the name for changes by name unless `name` overrides it or
//!   `hidden` removes it;
//! - `CODEC`: a `codec::Codec` for the field's type;
//! - `show`: what a client offers (`codec::K`); omitted when not offered; `switch` reads a bool and `level` uses
//!   the range the codec holds it in;
//! - `effect`: `settings_store` effect bits;
//! - `lookups`: reads off while the master switch is off, and turning it on enables the master switch;
//! - `read`: whether a switch reads on, from the settings `p`, when more than its own field decides;
//! - `sound` (`sound = other_name`): part of `SoundSettings`, `effects`: of its `SoundEffects`, for the
//!   generated `sound`, `with_sound`, `effects` and `SoundEffects::held`.
//!
//! The struct stays written out because uniffi's bindgen reads it from source.

use proc_macro::TokenStream;
use quote::quote;
use syn::parse::{Parse, ParseStream};
use syn::{parse_macro_input, Data, DeriveInput, Expr, Fields, Ident, LitStr, Token};

fn assigned<T: Parse>(input: ParseStream) -> syn::Result<T> {
    input.parse::<Token![=]>()?;
    input.parse()
}

#[proc_macro_derive(Settings, attributes(setting))]
pub fn derive_settings(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    match expand(&input) {
        Ok(t) => t.into(),
        Err(e) => e.to_compile_error().into(),
    }
}

/// `#[derive(Choice)]` on a fieldless enum: `codec::Choice` with its variants in order, named in
/// SCREAMING_SNAKE_CASE as Kotlin's bindings are (`PlayNext` is "PLAY_NEXT").
#[proc_macro_derive(Choice)]
pub fn derive_choice(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    let ty = &input.ident;
    let Data::Enum(data) = &input.data else { return syn::Error::new_spanned(ty, "a choice is an enum").to_compile_error().into() };
    let variants: Vec<&Ident> = data.variants.iter().map(|v| &v.ident).collect();
    let names = variants.iter().map(|v| {
        let mut s = String::new();
        for (i, c) in v.to_string().chars().enumerate() {
            if c.is_uppercase() && i > 0 {
                s.push('_');
            }
            s.push(c.to_ascii_uppercase());
        }
        s
    });
    quote! {
        impl crate::codec::Choice for #ty {
            const ALL: &'static [Self] = &[#(#ty::#variants,)*];
            const NAMES: &'static [&'static str] = &[#(#names,)*];
        }
    }
    .into()
}

fn expand(input: &DeriveInput) -> syn::Result<proc_macro2::TokenStream> {
    let ty = &input.ident;
    let Data::Struct(data) = &input.data else { return Err(syn::Error::new_spanned(ty, "settings are a struct")) };
    let Fields::Named(fields) = &data.fields else { return Err(syn::Error::new_spanned(ty, "settings have named fields")) };
    let (mut defaults, mut loaded, mut rows) = (Vec::new(), Vec::new(), Vec::new());
    let (mut sound, mut to_sound, mut effects, mut to_effects, mut held) = (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for f in &fields.named {
        let field = f.ident.as_ref().unwrap();
        let fty = &f.ty;
        let attr = f
            .attrs
            .iter()
            .find(|a| a.path().is_ident("setting"))
            .ok_or_else(|| syn::Error::new_spanned(field, "every setting needs its #[setting(...)] line"))?;
        let row = attr.parse_args_with(|input: ParseStream| {
            let key: LitStr = input.parse()?;
            input.parse::<Token![,]>()?;
            let codec: Expr = input.parse()?;
            let mut name = Some(key.clone());
            let mut default = None::<Expr>;
            let mut show = None;
            let mut effect = None::<Expr>;
            let mut lookups = false;
            let mut read = None::<Expr>;
            while !input.is_empty() {
                input.parse::<Token![,]>()?;
                if input.is_empty() {
                    break;
                }
                let word: Ident = input.parse()?;
                match word.to_string().as_str() {
                    "hidden" => name = None,
                    "name" => name = Some(assigned(input)?),
                    "default" => default = Some(assigned(input)?),
                    "effect" => effect = Some(assigned(input)?),
                    "show" => show = Some(assigned(input)?),
                    "lookups" => lookups = true,
                    "read" => read = Some(assigned(input)?),
                    "sound" => {
                        let part = if input.peek(Token![=]) { assigned(input)? } else { field.clone() };
                        sound.push(quote! { #part: self.#field.clone() });
                        to_sound.push(quote! { #field: s.#part });
                    }
                    "effects" => {
                        effects.push(quote! { #field: self.#field.clone() });
                        to_effects.push(quote! { #field: s.effects.#field });
                        held.push(quote! { #field: crate::codec::Codec::<#fty>::hold(&#codec, self.#field) });
                    }
                    other => return Err(syn::Error::new(word.span(), format!("unknown setting part `{other}`"))),
                }
            }
            let default = default.ok_or_else(|| syn::Error::new_spanned(attr, "a setting needs its `default`"))?;
            defaults.push(quote! { #field: #default });
            loaded.push(quote! { #field: crate::codec::Codec::<#fty>::load(&#codec, raw, #key, #default) });
            let name = name.map_or_else(|| quote! { None }, |n| quote! { Some(#n) });
            let derived = lookups || read.is_some();
            let read = match read {
                Some(read) => quote! { #read },
                None if lookups => quote! { p.third_party_lookups && p.#field },
                None => quote! { p.#field },
            };
            let show = match show {
                None => quote! { None },
                Some(Expr::Path(p)) if p.path.is_ident("switch") => quote! { Some(crate::codec::K::Switch(|p| #read)) },
                Some(Expr::Path(p)) if p.path.is_ident("level") => quote! { Some(crate::codec::K::level(#codec, |p| #read)) },
                Some(e) => quote! { Some(#e) },
            };
            let effect = effect.map_or_else(|| quote! { 0 }, |e| quote! { #e });
            let enable = lookups.then(|| quote! { p.third_party_lookups |= p.#field; });
            let value = if derived {
                quote! { (#read).to_string() }
            } else {
                quote! { crate::codec::Codec::<#fty>::show(&#codec, &p.#field) }
            };
            Ok(quote! {
                crate::codec::Row {
                    key: #key,
                    name: #name,
                    spec: #show,
                    effect: #effect,
                    save: |p, out| crate::codec::Codec::<#fty>::save(&#codec, &p.#field, #key, out),
                    set: |p, v| {
                        p.#field = crate::codec::Codec::<#fty>::set(&#codec, v, &p.#field)?;
                        #enable
                        Some(())
                    },
                    show: |p| #value,
                    changed: |a, b| a.#field != b.#field,
                }
            })
        })?;
        rows.push(row);
    }
    Ok(quote! {
        impl Default for #ty {
            fn default() -> Self {
                #ty { #(#defaults,)* }
            }
        }

        /// Every setting, in declaration order.
        pub(crate) static ROWS: &[crate::codec::Row] = &[#(#rows,)*];

        #[allow(clippy::clone_on_copy)]
        impl #ty {
            fn loaded(raw: &crate::codec::Raw) -> Self {
                Self { #(#loaded,)* }
            }

            /// The part of the settings a sound profile remembers.
            pub fn sound(&self) -> crate::settings::SoundSettings {
                crate::settings::SoundSettings { #(#sound,)* effects: self.effects() }
            }

            /// These settings with the sound profile part replaced by `s`.
            pub fn with_sound(self, s: crate::settings::SoundSettings) -> Self {
                #ty { #(#to_sound,)* #(#to_effects,)* ..self }
            }

            pub fn effects(&self) -> crate::settings::SoundEffects {
                crate::settings::SoundEffects { #(#effects,)* }
            }
        }

        impl crate::settings::SoundEffects {
            /// Every effect held in its setting's declared range.
            pub(crate) fn held(self) -> Self {
                crate::settings::SoundEffects { #(#held,)* }
            }
        }
    })
}
