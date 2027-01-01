//! `wit/` as the host sees it: the generated types, the traits of the interfaces a plugin imports
//! ([`Imports`]) and its exports ([`Exports`]), over one store type ([`State`]). Nothing here decides what a
//! plugin may do: nori-plugins implements the imports.
//!
//! The store's type is fixed here, not left to nori-plugins, so that the linking and the calls are compiled
//! in this crate, which changes only with `wit/`.

use std::any::Any;

use wasmtime::component::{Component, HasData, Instance, Linker, TypedFunc};
use wasmtime::{Store, StoreLimits};

mod wasi;

wasmtime::component::bindgen!({
    world: "nori:plugin/plugin",
    path: "../../wit",
});

pub use exports::nori::plugin as points;
pub use nori::plugin::types;

/// The exports added since the `plugin` world, each of which a plugin built before lacks: bound one by one,
/// without a world of their own.
mod added {
    wasmtime::component::bindgen!({
        interfaces: "
            export nori:plugin/library-index@10.0.0;
            export nori:plugin/listening@10.0.0;
            export nori:plugin/playback-range@10.0.0;
            export nori:plugin/playlist-rows@10.0.0;
            export nori:plugin/provider-progress@10.0.0;
            export nori:plugin/receiver@10.0.0;
        ",
        path: "../../wit",
        with: { "nori:plugin/types": super::types, "nori:plugin/provider": super::points::provider },
    });
}
pub use added::exports::nori::plugin::{library_index, listening, playback_range, playlist_rows, provider_progress, receiver};

/// The `account` export, which a plugin built before it lacks.
const ACCOUNT: &str = "nori:plugin/account@10.0.0";

/// Declares [`Imports`] from the interfaces' traits.
macro_rules! imports {
    ($($interface:ident)*) => {
        /// What a plugin's calls into the host reach: every interface the `plugin` world imports.
        pub trait Imports: Any + Send $(+ nori::plugin::$interface::Host)* {}
        impl<T: Any + Send $(+ nori::plugin::$interface::Host)*> Imports for T {}
    };
}
imports!(types log store http settings rows notices sockets pipes bluetooth usb_hid usb_reports discovery lan_serve audio_out media cast session subsonic timers sign_in wake cache assets home_filters parts);

/// A plugin store's data: the host behind its imports.
pub struct State(Box<dyn Imports>);

impl State {
    pub fn new(host: impl Imports) -> State {
        State(Box::new(host))
    }

    /// The host it was made of; None when that was of another type.
    pub fn host<H: Imports>(&self) -> Option<&H> {
        (&*self.0 as &dyn Any).downcast_ref()
    }

    pub fn host_mut<H: Imports>(&mut self) -> Option<&mut H> {
        (&mut *self.0 as &mut dyn Any).downcast_mut()
    }
}

struct Imported;

impl HasData for Imported {
    type Data<'a> = &'a mut dyn Imports;
}

/// Links every interface the `plugin` world imports to the store's [`Imports`], and the WASI `component`
/// takes ([`wasi`]).
pub fn link(linker: &mut Linker<State>, component: &Component) -> wasmtime::Result<()> {
    Plugin::add_to_linker::<State, Imported>(linker, |state| &mut *state.0)?;
    wasi::link(linker, component)
}

/// Links only the WASI `component` takes, for an instance that reaches nothing of the host: a receiver.
pub fn link_receiver(linker: &mut Linker<StoreLimits>, component: &Component) -> wasmtime::Result<()> {
    wasi::link(linker, component)
}

/// A plugin's exports: the `plugin` world's, which every plugin of this API has, and those added since,
/// which a plugin built before lacks.
pub struct Exports {
    plugin: Plugin,
    listening: Option<listening::Guest>,
    library: Option<library_index::Guest>,
    playlists: Option<playlist_rows::Guest>,
    progress: Option<provider_progress::Guest>,
    range: Option<playback_range::Guest>,
    account_id: Option<TypedFunc<(), (Option<String>,)>>,
}

/// The export `$interface` of `$instance`, when `$wanted`.
macro_rules! added {
    ($wanted:expr, $interface:ident, $store:expr, $instance:expr) => {
        match $wanted {
            true => Some($interface::GuestIndices::new(&$instance.instance_pre(&*$store))?.load(&mut *$store, &$instance)?),
            false => None,
        }
    };
}

impl Exports {
    /// Instantiates `component`. `extends` says which extension points its manifest names: only those of
    /// the exports added since are looked up, and one named but not exported fails.
    pub fn instantiate(store: &mut Store<State>, component: &Component, linker: &Linker<State>, extends: &dyn Fn(&str) -> bool) -> wasmtime::Result<Exports> {
        let instance = linker.instantiate(&mut *store, component)?;
        Ok(Exports {
            plugin: Plugin::new(&mut *store, &instance)?,
            account_id: if extends("account") { account_id(store, &instance)? } else { None },
            listening: added!(extends("listening"), listening, store, instance),
            playlists: added!(extends("playlist-rows"), playlist_rows, store, instance),
            library: added!(extends("library-index"), library_index, store, instance),
            range: added!(extends("playback-range"), playback_range, store, instance),
            progress: added!(extends("provider-progress"), provider_progress, store, instance),
        })
    }

    pub fn playlist_rows(&self) -> Option<&playlist_rows::Guest> {
        self.playlists.as_ref()
    }

    pub fn library_index(&self) -> Option<&library_index::Guest> {
        self.library.as_ref()
    }

    pub fn playback_range(&self) -> Option<&playback_range::Guest> {
        self.range.as_ref()
    }

    pub fn provider_progress(&self) -> Option<&provider_progress::Guest> {
        self.progress.as_ref()
    }

    /// Saves playback progress on the provider's signed-in instance; None without entering
    /// WebAssembly when the plugin does not extend `provider-progress`.
    pub fn save_progress(&self, store: &mut Store<State>, progress: &provider_progress::Progress) -> wasmtime::Result<Option<Result<(), types::Error>>> {
        self.progress.as_ref().map(|x| x.call_save_progress(store, progress)).transpose()
    }

    /// Asks the provider's signed-in instance for a saved resume position in milliseconds; None
    /// without entering WebAssembly when the plugin does not extend `provider-progress`.
    pub fn resume_position(&self, store: &mut Store<State>, id: &str) -> wasmtime::Result<Option<u64>> {
        let Some(x) = &self.progress else { return Ok(None) };
        x.call_resume(store, id)
    }

    /// The optional history export shares the provider's signed-in instance.
    pub fn recent_plays(&self, store: &mut Store<State>) -> wasmtime::Result<Option<Result<Vec<types::Song>, types::Error>>> {
        self.listening.as_ref().map(|x| x.call_recent_plays(store)).transpose()
    }

    /// The signed-in account's stable identifier (`account.id`); None from a plugin that doesn't extend
    /// `account`, or was built before it.
    pub fn call_account_id(&self, store: &mut Store<State>) -> wasmtime::Result<Option<String>> {
        let Some(f) = &self.account_id else { return Ok(None) };
        Ok(f.call(store, ())?.0)
    }
}

fn account_id(store: &mut Store<State>, instance: &Instance) -> wasmtime::Result<Option<TypedFunc<(), (Option<String>,)>>> {
    let Some(account) = instance.get_export_index(&mut *store, None, ACCOUNT) else { return Ok(None) };
    let Some(id) = instance.get_export_index(&mut *store, Some(&account), "id") else { return Ok(None) };
    instance.get_typed_func(store, id).map(Some)
}

impl std::ops::Deref for Exports {
    type Target = Plugin;

    fn deref(&self) -> &Plugin {
        &self.plugin
    }
}
