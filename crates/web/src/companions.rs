//! What the page's plugins add to Home and Search ([`Companions`]). The page runs them: it says what each
//! running one fills (`Nori::plugin_slots`); a call goes to it as `pluginAsk`, answered by
//! `Nori::plugin_items`, and one given up as `pluginAskOver`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use futures_channel::oneshot;
use nori_core::companions::{Companions, Kind, Named, SearchEntry, ShelfEntry};
use nori_core::deciders::Later;
use nori_tasks::OneThread;
use serde_json::{json, Value};
use wasm_bindgen::JsValue;

/// The plugins as the page has them, in their order.
#[derive(Default, serde::Deserialize)]
pub struct Slots {
    /// The ids of all of them, running or not.
    installed: Vec<String>,
    running: Vec<Filling>,
}

/// What a running plugin fills, from its manifest.
#[derive(serde::Deserialize)]
struct Filling {
    plugin: String,
    name: String,
    shelves: Vec<nori_plugin_index::WebShelf>,
    search: bool,
    /// It may call the Subsonic API.
    subsonic: bool,
}

struct State {
    tell: js_sys::Function,
    slots: Slots,
    home_rev: u64,
    next: u32,
    /// The calls the page has not answered.
    asked: HashMap<u32, oneshot::Sender<Named>>,
}

#[derive(Clone)]
pub struct PagePlugins(OneThread<Rc<RefCell<State>>>);

impl PagePlugins {
    pub fn new(tell: js_sys::Function) -> PagePlugins {
        // Not from 0: an answer to the worker before this one must find none of this one's calls.
        let next = (js_sys::Math::random() * f64::from(u32::MAX)) as u32;
        PagePlugins(OneThread(Rc::new(RefCell::new(State { tell, slots: Slots::default(), home_rev: 0, next, asked: HashMap::new() }))))
    }

    /// The page's plugins are `slots` now, or a row of one that fills Home was set.
    pub fn fill(&self, slots: Slots) {
        let mut s = self.0.borrow_mut();
        s.slots = slots;
        s.home_rev += 1;
    }

    /// The page's answer to call `id`; nobody's once it was given up.
    pub fn found(&self, id: u32, items: Named) {
        let asked = self.0.borrow_mut().asked.remove(&id);
        if let Some(asked) = asked {
            let _ = asked.send(items);
        }
    }

    fn tell(&self, v: Value) {
        let tell = self.0.borrow().tell.clone();
        let _ = tell.call1(&JsValue::NULL, &JsValue::from_str(&v.to_string()));
    }

    fn ask(&self, plugin: &str, call: &str, arg: &str) -> Later<Named> {
        let (answer, answered) = oneshot::channel();
        let id = {
            let mut s = self.0.borrow_mut();
            s.next = s.next.wrapping_add(1);
            let id = s.next;
            s.asked.insert(id, answer);
            id
        };
        self.tell(json!({ "kind": "pluginAsk", "id": id, "plugin": plugin, "call": call, "arg": arg }));
        let asked = Asked { plugins: self.clone(), id };
        Box::pin(async move {
            let found = answered.await.ok().flatten();
            drop(asked);
            found
        })
    }
}

/// A call under way: dropped unanswered, the page is told that nobody waits for it.
struct Asked {
    plugins: PagePlugins,
    id: u32,
}

impl Drop for Asked {
    fn drop(&mut self) {
        let waited = self.plugins.0.borrow_mut().asked.remove(&self.id);
        if waited.is_some() {
            self.plugins.tell(json!({ "kind": "pluginAskOver", "id": self.id }));
        }
    }
}

impl Companions for PagePlugins {
    /// A plugin's words are kept in English alone here.
    fn shelf_entries(&self, _lang: &str) -> Vec<ShelfEntry> {
        let s = self.0.borrow();
        let of = |f: &Filling| f.shelves.iter().map(|w| ShelfEntry { plugin: f.plugin.clone(), id: w.id.clone(), title: w.title.clone(), subsonic: f.subsonic }).collect::<Vec<_>>();
        s.slots.running.iter().flat_map(of).collect()
    }

    fn search_entries(&self, _lang: &str) -> Vec<SearchEntry> {
        let s = self.0.borrow();
        s.slots.running.iter().filter(|f| f.search).map(|f| SearchEntry { plugin: f.plugin.clone(), name: f.name.clone(), subsonic: f.subsonic }).collect()
    }

    fn installed(&self) -> Vec<String> {
        self.0.borrow().slots.installed.clone()
    }

    fn home_rev(&self) -> u64 {
        self.0.borrow().home_rev
    }

    fn shelf(&self, plugin: &str, id: &str) -> Later<Named> {
        self.ask(plugin, "shelf", id)
    }

    fn search(&self, plugin: &str, query: &str) -> Later<Named> {
        self.ask(plugin, "search", query)
    }
}

/// The items of the page's answer: `[[kind, id]]`, null for none.
pub fn items(json: &str) -> Result<Named, serde_json::Error> {
    serde_json::from_str::<Option<Vec<(Kind, String)>>>(json)
}
