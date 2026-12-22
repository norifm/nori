//! Links opened with nori on macOS (the `nori` scheme its bundle registers). The system starts the app
//! or finds it running, and sends it the link as an Apple event, where Windows and Linux start a second
//! launch with the link as its argument.

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject};
use objc2::{define_class, msg_send, sel, AnyThread, DefinedClass};
use objc2_foundation::{NSAppleEventDescriptor, NSAppleEventManager, NSNotificationCenter, NSObjectProtocol, NSString};

/// `GURL`, "get URL": both the class and the id of the event that carries a link.
const GET_URL: u32 = u32::from_be_bytes(*b"GURL");
/// `----`: the event's direct parameter, the link.
const DIRECT: u32 = u32::from_be_bytes(*b"----");

struct Ivars {
    taken: Box<dyn Fn(String)>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and this class has no `Drop`.
    #[unsafe(super(NSObject))]
    #[name = "NoriLinks"]
    #[ivars = Ivars]
    struct Links;

    impl Links {
        /// The system's event: its direct parameter is the link.
        #[unsafe(method(link:reply:))]
        fn link(&self, event: &NSAppleEventDescriptor, _reply: &NSAppleEventDescriptor) {
            // SAFETY: a parameter read by its keyword; the method returns a descriptor or nil.
            let said: Option<Retained<NSAppleEventDescriptor>> = unsafe { msg_send![event, paramDescriptorForKeyword: DIRECT] };
            if let Some(link) = said.and_then(|d| d.stringValue()) {
                (self.ivars().taken)(link.to_string());
            }
        }

        /// The app is about to finish launching: AppKit has set up its own handlers by now, and the event
        /// of a launch by a link is not sent yet.
        #[unsafe(method(launching:))]
        fn launching(&self, _notification: &AnyObject) {
            self.handle();
        }
    }

    unsafe impl NSObjectProtocol for Links {}
);

impl Links {
    fn new(taken: Box<dyn Fn(String)>) -> Retained<Links> {
        let this = Links::alloc().set_ivars(Ivars { taken });
        // SAFETY: NSObject's initializer, on the object just allocated.
        unsafe { msg_send![super(this), init] }
    }

    /// Makes this object the handler of links.
    fn handle(&self) {
        // SAFETY: `link:reply:` takes the event and its reply, as the manager calls a handler.
        let _: () = unsafe { msg_send![&*NSAppleEventManager::sharedAppleEventManager(), setEventHandler: self, andSelector: sel!(link:reply:), forEventClass: GET_URL, andEventID: GET_URL] };
    }
}

/// Calls `taken` with each link the system opens with nori, on the main thread, from now on: call it
/// before the event loop runs, so the link of a launch by one is not missed.
pub fn take(taken: impl Fn(String) + 'static) {
    let links = Links::new(Box::new(taken));
    links.handle();
    let name = NSString::from_str("NSApplicationWillFinishLaunchingNotification");
    // SAFETY: `launching:` takes the notification; neither the manager nor the center retains the
    // object, which is leaked below to live as long as the app.
    let _: () = unsafe { msg_send![&*NSNotificationCenter::defaultCenter(), addObserver: &*links, selector: sel!(launching:), name: &*name, object: Option::<&AnyObject>::None] };
    std::mem::forget(links);
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2::ClassType;
    use std::cell::RefCell;
    use std::rc::Rc;

    /// The system's own event, sent through its event manager as a clicked link is.
    #[test]
    fn a_link_event_reaches_the_app() {
        let got = Rc::new(RefCell::new(Vec::new()));
        let heard = got.clone();
        take(move |link| heard.borrow_mut().push(link));
        let link = "nori://jam?s=https%3A%2F%2Fsync.example&k=key&h=host";
        let event = |link: Option<&str>| {
            // SAFETY: the class method that makes an event, with an automatic return id (-1) and any transaction (0).
            let event: Retained<NSAppleEventDescriptor> = unsafe {
                msg_send![NSAppleEventDescriptor::class(), appleEventWithEventClass: GET_URL, eventID: GET_URL, targetDescriptor: Option::<&NSAppleEventDescriptor>::None, returnID: -1i16, transactionID: 0i32]
            };
            if let Some(link) = link {
                let said = NSAppleEventDescriptor::descriptorWithString(&NSString::from_str(link));
                // SAFETY: sets a parameter of an event this test owns.
                let _: () = unsafe { msg_send![&*event, setParamDescriptor: &*said, forKeyword: DIRECT] };
            }
            event
        };
        let send = |event: &NSAppleEventDescriptor| {
            let reply = NSAppleEventDescriptor::nullDescriptor();
            // SAFETY: both descriptors live through the call, and the manager only reads the event.
            let failed: i16 = unsafe {
                let (raw, raw_reply): (*const std::ffi::c_void, *const std::ffi::c_void) = (msg_send![event, aeDesc], msg_send![&*reply, aeDesc]);
                msg_send![&*NSAppleEventManager::sharedAppleEventManager(), dispatchRawAppleEvent: raw, withRawReply: raw_reply.cast_mut(), handlerRefCon: std::ptr::null_mut::<std::ffi::c_void>()]
            };
            assert_eq!(failed, 0, "the manager found the handler");
        };
        send(&event(Some(link)));
        send(&event(None));
        assert_eq!(*got.borrow(), [link], "the link as sent; an event without one brings nothing");
    }
}
