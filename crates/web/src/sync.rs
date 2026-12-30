//! The web client's sync: the browser's WebSocket in this worker, read as binary, with the text `ping` as
//! its keep-alive (a browser sends no WebSocket ping). A browser is reached while its tab runs, as a
//! computer is. What sync tells the page goes out as `{ said: { kind: "sync", … } }`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, Weak};

use nori_core::remote::wire::DeviceKind;
use nori_core::settings_store::Settings;
use nori_core::sync::{Ended, Here, PairingView, ProfilesSynced, Reach, SocketId, Sockets, SyncClient, SyncEvent, SyncState, Syncing};
use nori_tasks::{Local, OneThread, Tasks};
use serde_json::{json, Value};
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{BinaryType, CloseEvent, MessageEvent, WebSocket};

/// An open socket and the handlers it calls, kept while it lives.
struct Open {
    socket: WebSocket,
    _message: Closure<dyn FnMut(MessageEvent)>,
    _close: Closure<dyn FnMut(CloseEvent)>,
}

#[derive(Default)]
struct Inner {
    open: RefCell<HashMap<SocketId, Open>>,
    sync: RefCell<Weak<Syncing>>,
}

/// The worker's WebSockets. The module runs on one thread, so `OneThread` makes them `Send`.
#[derive(Clone)]
struct BrowserSockets(OneThread<std::rc::Rc<Inner>>);

impl BrowserSockets {
    fn new() -> BrowserSockets {
        BrowserSockets(OneThread(std::rc::Rc::default()))
    }

    fn ended(inner: &Inner, id: SocketId, how: Ended) {
        if inner.open.borrow_mut().remove(&id).is_some() {
            if let Some(s) = inner.sync.borrow().upgrade() {
                s.ended(id, how);
            }
        }
    }
}

impl Sockets for BrowserSockets {
    fn open(&self, id: SocketId, url: String) {
        let inner = self.0.0.clone();
        let Ok(socket) = WebSocket::new(&url) else {
            // An address the browser refuses: told once the call has returned, as sync asks.
            let later = OneThread(inner);
            wasm_bindgen_futures::spawn_local(async move {
                if let Some(s) = later.0.sync.borrow().upgrade() {
                    s.ended(id, Ended::Dropped);
                }
            });
            return;
        };
        socket.set_binary_type(BinaryType::Arraybuffer);
        let heard = std::rc::Rc::downgrade(&inner);
        let message = Closure::<dyn FnMut(MessageEvent)>::new(move |e: MessageEvent| {
            // A text frame is the keep-alive's `pong`.
            let Some(inner) = heard.upgrade() else { return };
            let sync = inner.sync.borrow().upgrade();
            if let Some(s) = sync.filter(|_| inner.open.borrow().contains_key(&id)) {
                let data = e.data();
                if let Some(buf) = data.dyn_ref::<js_sys::ArrayBuffer>() {
                    s.frame(id, js_sys::Uint8Array::new(buf).to_vec());
                } else if data.as_string().as_deref() == Some("pong") {
                    s.pong(id);
                }
            }
        });
        let gone = std::rc::Rc::downgrade(&inner);
        let close = Closure::<dyn FnMut(CloseEvent)>::new(move |e: CloseEvent| {
            let Some(inner) = gone.upgrade() else { return };
            // 1006: no close frame came, the network dropped it or it never opened.
            let how = if e.code() == 1006 { Ended::Dropped } else { Ended::Closed { code: e.code() } };
            BrowserSockets::ended(&inner, id, how);
        });
        socket.set_onmessage(Some(message.as_ref().unchecked_ref()));
        socket.set_onclose(Some(close.as_ref().unchecked_ref()));
        inner.open.borrow_mut().insert(id, Open { socket, _message: message, _close: close });
    }

    fn send(&self, id: SocketId, frame: Vec<u8>) {
        if let Some(o) = self.0.0.open.borrow().get(&id) {
            let _ = o.socket.send_with_u8_array(&frame);
        }
    }

    fn ping(&self, id: SocketId) {
        if let Some(o) = self.0.0.open.borrow().get(&id) {
            let _ = o.socket.send_with_str("ping");
        }
    }

    fn close(&self, id: SocketId) {
        if let Some(o) = self.0.0.open.borrow_mut().remove(&id) {
            o.socket.set_onmessage(None);
            o.socket.set_onclose(None);
            let _ = o.socket.close_with_code(1000);
        }
    }
}

/// What sync tells the page.
struct Told {
    tell: OneThread<js_sys::Function>,
}

impl Told {
    fn say(&self, v: Value) {
        let _ = self.tell.call1(&JsValue::NULL, &JsValue::from_str(&v.to_string()));
    }
}

impl SyncClient for Told {
    fn here(&self) -> Here {
        nori_core::providers::Kinds::builtin().sync_here(DeviceKind::Browser)
    }

    /// The page opens the profile in use again when it changed; the rows of removed ones go here.
    fn profiles(&self, synced: ProfilesSynced) {
        for id in &synced.removed {
            let _ = nori_core::db::db_forget_server(crate::db(), id.clone());
        }
        self.say(json!({ "kind": "sync", "profiles": format!("{:?}", synced.active) }));
    }

    /// `event`: `{ kind, ... }`, `kind` the `SyncEvent` by name and its fields beside it.
    fn event(&self, event: SyncEvent) {
        let said = match &event {
            SyncEvent::NewDevice { name } => json!({ "kind": "NewDevice", "name": name }),
            SyncEvent::DeviceLeft { name } => json!({ "kind": "DeviceLeft", "name": name }),
            SyncEvent::Unpaired { name } => json!({ "kind": "Unpaired", "name": name }),
            SyncEvent::UpdateThis => json!({ "kind": "UpdateThis" }),
            SyncEvent::UpdateOther { name } => json!({ "kind": "UpdateOther", "name": name }),
            SyncEvent::Refused { reason } => json!({ "kind": "Refused", "refused": format!("{reason:?}") }),
            SyncEvent::Conflict { id, profile, kept, other } => json!({ "kind": "Conflict", "id": id, "profile": profile, "kept": kept, "other": other }),
            SyncEvent::RemovedWhileChanged { id, profile, removed, changed } => json!({ "kind": "RemovedWhileChanged", "id": id, "profile": profile, "removed": removed, "changed": changed }),
            SyncEvent::CertificateDropped { profile } => json!({ "kind": "CertificateDropped", "profile": profile }),
            SyncEvent::CopyTooLarge => json!({ "kind": "CopyTooLarge" }),
        };
        self.say(json!({ "kind": "sync", "event": said }));
    }

    fn changed(&self) {
        self.say(json!({ "kind": "sync", "changed": true }));
    }
}

/// The worker's sync over `settings`, telling the page through `tell`.
pub(crate) fn syncing(settings: Arc<Settings>, tell: js_sys::Function) -> Arc<Syncing> {
    let sockets = BrowserSockets::new();
    let net = Arc::new(sockets.clone());
    let client = Arc::new(Told { tell: OneThread(tell) });
    let tasks = Box::new(|| Arc::new(Local) as Arc<dyn Tasks>);
    let syncing = if cfg!(feature = "engine") {
        Syncing::new(settings, net, client, Reach::Computer, tasks)
    } else {
        Syncing::before_player(settings, net, client, tasks)
    };
    *sockets.0.0.sync.borrow_mut() = Arc::downgrade(&syncing);
    // A browser says when it has a network again. A socket that still looks open is checked then, not
    // at its next keep-alive. The listener lives as long as the worker, as its one sync does.
    let back = OneThread(Arc::downgrade(&syncing));
    let online = Closure::<dyn FnMut()>::new(move || {
        if let Some(s) = back.0.upgrade() {
            s.network_back();
        }
    });
    let scope: web_sys::WorkerGlobalScope = js_sys::global().unchecked_into();
    let _ = scope.add_event_listener_with_callback("online", online.as_ref().unchecked_ref());
    online.forget();
    syncing
}

/// The page's words for the kinds of device, from its JSON.
pub(crate) fn kind_words(json: &str) -> nori_core::remote::KindWords {
    let k: Kinds = serde_json::from_str(json).unwrap_or_default();
    nori_core::remote::KindWords { phone: k.phone, desktop: k.desktop, terminal: k.terminal, guest: k.guest, tv: k.tv, browser: k.browser }
}

#[derive(serde::Deserialize, Default)]
#[serde(default)]
struct Kinds {
    phone: String,
    desktop: String,
    terminal: String,
    guest: String,
    tv: String,
    browser: String,
}

/// Where sync stands, as the page reads it: `{ paired, on, ownServer, serverFixed, authKey, state, refused?, retryMs?, pairing,
/// code?, short?, words?, confirm?, reason?, serverRefused?, syncServer?, opens, name,
/// me: { device, ownName, chosenName }?, devices: [{ device, name, ownName, chosenName, kind, online, lastMs }], keepsCopy, offers:
/// [{ a, b }], synced: [id], jams: [{ host, link }] }`. `opens` is the side a pairing screen opens on (`pair_side`); `me` this
/// browser in its group, null while sync is off or it is not paired; `chosenName` null for a device called by its own name; `short` the
/// code to type beside `code`; a refused pairing's `reason` is a `PairingRefused` by name,
/// `serverRefused` the server's `Refusal` with it, `syncServer` the server a typed code found nobody on.
pub(crate) fn state(sync: &Syncing, settings: &Settings, kinds: nori_core::remote::KindWords) -> String {
    let prefs = settings.current().unwrap_or_default();
    let paired = nori_core::sync::paired(settings);
    let pairing = sync.pairing();
    let this = sync.this_device();
    let name = this.as_ref().map_or_else(crate::device_name, |d| d.name.clone());
    let me = nori_core::remote::RemoteMe { name: name.clone(), kind: DeviceKind::Browser };
    let server = sync.server_in_use();
    let mut v = json!({
        "paired": paired,
        "on": prefs.sync,
        "ownServer": server.own,
        "serverFixed": server.fixed,
        "authKey": sync.auth_key(),
        "opens": format!("{:?}", nori_core::sync::pair_side(pairing.clone(), paired, prefs.servers.len() as u32)),
        "name": name,
        "me": this.map(|d| json!({ "device": d.device, "ownName": d.own_name, "chosenName": d.chosen_name })),
        "devices": nori_core::remote::group_devices(sync.devices(), me, kinds)
            .iter()
            .map(|d| json!({ "device": d.device, "name": d.name, "ownName": d.own_name, "chosenName": d.chosen_name, "kind": format!("{:?}", d.kind), "online": d.online, "lastMs": d.last_ms }))
            .collect::<Vec<_>>(),
        "keepsCopy": sync.keeps_copy(),
        "offers": sync.offers().iter().map(|o| json!({ "a": o.a, "b": o.b })).collect::<Vec<_>>(),
        "synced": prefs.servers.iter().map(|p| p.id.clone()).filter(|id| sync.synced(id.clone())).collect::<Vec<_>>(),
        // The jams the group's other devices host; a browser finds none on its network itself.
        "jams": sync.nearby_jams().iter().map(|j| json!({ "host": j.host, "link": j.link })).collect::<Vec<_>>(),
        // The device that unpaired this browser, until the notice is closed or it pairs again.
        "unpairedBy": sync.unpaired_by(),
    });
    match sync.state() {
        SyncState::Offline { retry_ms } => {
            v["state"] = "Offline".into();
            v["retryMs"] = retry_ms.into();
        }
        SyncState::Refused { refused, retry_ms } => {
            v["state"] = "Refused".into();
            v["refused"] = format!("{refused:?}").into();
            v["retryMs"] = retry_ms.into();
        }
        SyncState::Stopped { refused } => {
            v["state"] = "Stopped".into();
            v["refused"] = format!("{refused:?}").into();
        }
        other => v["state"] = format!("{other:?}").into(),
    }
    match pairing {
        PairingView::Code { link, short } => {
            v["pairing"] = "Code".into();
            v["code"] = link.into();
            v["short"] = short.into();
        }
        PairingView::Merge { name, words, .. } => {
            v["pairing"] = "Join".into();
            v["join"] = json!({ "name": name, "words": words, "merge": true });
        }
        PairingView::Join { name, words } => {
            v["pairing"] = "Join".into();
            v["join"] = json!({ "name": name, "words": words });
        }
        PairingView::Merging { .. } => v["pairing"] = "Merging".into(),
        PairingView::Waiting { name, .. } => {
            v["pairing"] = "Waiting".into();
            v["waiting"] = name.into();
        }
        PairingView::Confirm { confirmation: c } => {
            v["pairing"] = "Confirm".into();
            v["confirm"] = json!({ "name": c.name, "profiles": c.profiles, "leaves": c.leaves, "words": c.words, "asksKeepCopy": c.asks_keep_copy });
        }
        PairingView::Refused { reason } => {
            v["pairing"] = "Refused".into();
            match reason {
                nori_core::sync::PairingRefused::Server { reason } => {
                    v["reason"] = "Server".into();
                    v["serverRefused"] = format!("{reason:?}").into();
                }
                nori_core::sync::PairingRefused::MissingKey { name } => {
                    v["reason"] = "MissingKey".into();
                    v["missingDevice"] = name.into();
                }
                nori_core::sync::PairingRefused::NoDevice { server } => {
                    v["reason"] = "NoDevice".into();
                    v["syncServer"] = server.into();
                }
                reason => v["reason"] = format!("{reason:?}").into(),
            }
        }
        other => v["pairing"] = format!("{other:?}").into(),
    }
    v.to_string()
}
