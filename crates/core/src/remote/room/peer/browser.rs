//! RTCPeerConnection is available on Window, not in the player worker. Only this
//! port carries the bytes between them. The room never sees channel data.
use super::{Event, FRAME};
use futures_channel::mpsc::Sender;
use js_sys::{Array, Object, Reflect, Uint8Array};
use nori_tasks::OneThread;
use wasm_bindgen::{prelude::*, JsCast};
use web_sys::{DedicatedWorkerGlobalScope, MessageChannel, MessageEvent, MessagePort};

pub(super) struct Link {
    port: OneThread<MessagePort>,
    _heard: OneThread<Closure<dyn FnMut(MessageEvent)>>,
}

impl Link {
    pub fn start(offer: Option<String>, mut events: Sender<Event>, stun: &str) -> Option<Self> {
        let scope = js_sys::global().dyn_into::<DedicatedWorkerGlobalScope>().ok()?;
        let channel = MessageChannel::new().ok()?;
        let port = channel.port1();
        let heard = Closure::wrap(Box::new(move |message: MessageEvent| {
            let value = message.data();
            let event = if let Some(sdp) = value.as_string() {
                Event::Description(sdp)
            } else if value.is_truthy() && value.as_bool() == Some(true) {
                Event::Ready
            } else if let Some(bytes) = value.dyn_ref::<Uint8Array>().filter(|b| b.length() as usize <= FRAME) {
                Event::Data(bytes.to_vec())
            } else {
                return events.close_channel();
            };
            if events.try_send(event).is_err() { events.close_channel(); }
        }) as Box<dyn FnMut(MessageEvent)>);
        port.set_onmessage(Some(heard.as_ref().unchecked_ref()));
        let msg = Object::new();
        Reflect::set(&msg, &"jamPeer".into(), &channel.port2()).ok()?;
        Reflect::set(&msg, &"offer".into(), &offer.into()).ok()?;
        Reflect::set(&msg, &"stun".into(), &stun.into()).ok()?;
        scope.post_message_with_transfer(&msg, &Array::of1(&channel.port2())).ok()?;
        Some(Self { port: OneThread(port), _heard: OneThread(heard) })
    }

    pub fn answer(&self, sdp: String) -> Option<()> {
        self.port.post_message(&sdp.into()).ok()
    }

    pub fn send(&self, bytes: Vec<u8>) -> Option<()> {
        self.port.post_message(&Uint8Array::from(bytes.as_slice())).ok()
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.port.set_onmessage(None);
        let _ = self.port.post_message(&JsValue::NULL);
        self.port.close();
    }
}
