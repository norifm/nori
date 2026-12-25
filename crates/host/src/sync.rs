//! What every host client (the desktop, the terminal, the iPhone) does with what sync, nori-sync's
//! `Syncing`, brings. The desktop and the terminal make their sync with [`computer`]; the iPhone makes
//! its own over the app's Bonjour.

use std::path::Path;
use std::sync::Arc;
use nori_core::settings_store::Settings;

use nori_core::sync::ProfilesSynced;

/// After sync changed the saved profiles: the rows and downloads of those it removed go, off this
/// thread, as on removing one by hand. Opening the profile in use again is the client's.
pub fn profiles_synced(data: &Path, settings: &Arc<Settings>, synced: &ProfilesSynced) {
    // Finish before the client reopens the active profile and reads its download names.
    for merge in &synced.merged {
        if let Err(e) = nori_core::transfers::profile_merge(&crate::db_path(data), &merge.from, &merge.into) {
            nori_core::alog::info(&format!("merging profile data: {e}"));
        }
    }
    for id in &synced.removed {
        crate::forget_profile_later(data, id.clone(), settings.clone());
    }
}

/// A computer's sync over `settings`, telling `client`: nori-http's WebSockets, and the nearby way of
/// pairing over mdns-sd.
#[cfg(feature = "desktop")]
pub fn computer(settings: std::sync::Arc<nori_core::settings_store::Settings>, client: std::sync::Arc<dyn nori_core::sync::SyncClient>, reach: nori_core::sync::Reach) -> std::sync::Arc<nori_core::sync::Syncing> {
    let sockets = nori_http::WebSockets::new();
    let sync = nori_core::sync::Syncing::native(settings, sockets.clone(), client, reach);
    sockets.tell(&sync);
    NearbyMdns::serve(&sync);
    // A phone's system says when its network changed. A computer's is asked: a connection that died
    // with the old network, or while the computer slept, is found out now and not at its next keep-alive.
    let changed = std::sync::Arc::downgrade(&sync);
    crate::netwatch::on_change(move || changed.upgrade().map(|sync| sync.network_back()).is_some());
    sync
}

/// The nearby way of pairing and nearby jams over mdns-sd (`nori_sync::Nearby`), for the desktop and
/// the terminal. Its daemon starts when a pairing screen or a shown jam announces, or a pairing screen or
/// Join a Jam looks, and stops when none does, so a client that never opens them runs none.
#[cfg(feature = "desktop")]
struct NearbyMdns {
    sync: std::sync::Weak<nori_core::sync::Syncing>,
    state: parking_lot::Mutex<MdnsState>,
}

#[cfg(feature = "desktop")]
#[derive(Default)]
struct MdnsState {
    daemon: Option<mdns_sd::ServiceDaemon>,
    /// The full names of what is announced, by service.
    announced: std::collections::HashMap<&'static str, String>,
    /// The services looked for.
    browsing: Vec<&'static str>,
}

/// `service`'s mDNS type as mdns-sd writes it.
#[cfg(feature = "desktop")]
fn service_type(service: nori_core::sync::NearbyService) -> String {
    format!("{}.local.", service.service_type())
}

#[cfg(feature = "desktop")]
impl NearbyMdns {
    /// Hands `sync` its nearby way of pairing and jams.
    fn serve(sync: &std::sync::Arc<nori_core::sync::Syncing>) {
        sync.nearby_with(std::sync::Arc::new(NearbyMdns { sync: std::sync::Arc::downgrade(sync), state: Default::default() }));
    }
}

#[cfg(feature = "desktop")]
impl MdnsState {
    fn daemon(&mut self) -> Option<&mdns_sd::ServiceDaemon> {
        if self.daemon.is_none() {
            self.daemon = crate::remote::mdns_daemon();
            // A pairing door listens on IPv4, as remote control's does.
            if let Some(d) = &self.daemon {
                let _ = d.disable_interface(mdns_sd::IfKind::IPv6);
            }
        }
        self.daemon.as_ref()
    }

    /// Stops the daemon when nothing is announced or looked for.
    fn settle(&mut self) {
        if self.announced.is_empty() && self.browsing.is_empty() {
            if let Some(d) = self.daemon.take() {
                let _ = d.shutdown();
            }
        }
    }
}

#[cfg(feature = "desktop")]
impl nori_core::sync::Nearby for NearbyMdns {
    fn announce(&self, service: nori_core::sync::NearbyService, what: Option<nori_core::sync::NearbyAnnouncement>) {
        let mut s = self.state.lock();
        let key = service.service_type();
        if let (Some(old), Some(d)) = (s.announced.remove(key), s.daemon.as_ref()) {
            let _ = d.unregister(&old);
        }
        if let Some(w) = what {
            let txt: std::collections::HashMap<String, String> = w.txt.into_iter().map(|t| (t.key, t.value)).collect();
            let info = mdns_sd::ServiceInfo::new(&service_type(service), &w.name, &format!("{}.local.", w.name), "", w.port, txt).map(mdns_sd::ServiceInfo::enable_addr_auto);
            if let (Ok(info), Some(d)) = (info, s.daemon()) {
                let name = info.get_fullname().to_string();
                if d.register(info).is_ok() {
                    s.announced.insert(key, name);
                }
            }
        }
        s.settle();
    }

    fn browse(&self, service: nori_core::sync::NearbyService, on: bool) {
        let mut s = self.state.lock();
        let (key, ty) = (service.service_type(), service_type(service));
        if !on {
            s.browsing.retain(|b| *b != key);
            if let Some(d) = s.daemon.as_ref() {
                let _ = d.stop_browse(&ty);
            }
            return s.settle();
        }
        if s.browsing.contains(&key) {
            return;
        }
        let Some(events) = s.daemon().and_then(|d| d.browse(&ty).ok()) else { return };
        s.browsing.push(key);
        let sync = self.sync.clone();
        crate::spawn("nori-nearby-mdns", move || {
            while let Ok(e) = events.recv() {
                let Some(sync) = sync.upgrade() else { return };
                match e {
                    mdns_sd::ServiceEvent::ServiceResolved(found) => {
                        let txt = found.txt_properties.iter().map(|p| nori_core::sync::NearbyTxt { key: p.key().to_string(), value: p.val_str().to_string() }).collect();
                        let hosts = found.addresses.iter().map(|a| a.to_ip_addr().to_string()).collect();
                        sync.nearby_found(service, found.fullname.clone(), txt, hosts, found.port);
                    }
                    mdns_sd::ServiceEvent::ServiceRemoved(_, name) => sync.nearby_lost(service, name),
                    mdns_sd::ServiceEvent::SearchStopped(_) => return,
                    _ => {}
                }
            }
        });
    }
}
