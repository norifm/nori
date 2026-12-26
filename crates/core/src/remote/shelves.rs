//! The local files of this device's other profiles: a paired device with one of those profiles open browses
//! and plays them here while this device has another open. Each is opened when it is first asked for, on a
//! core of its own as a group's member is, and closes with the remote.

use std::collections::HashMap;
use std::sync::Arc;

use nori_remote::wire::GroupSaid;

use super::{Out, Remote};
use crate::settings::ServerKind;
#[cfg(not(target_arch = "wasm32"))]
use crate::{client::Client, settings::SavedServer, Core};

/// Another profile here whose libraries this device holds: the catalogs it answers for there, as
/// [`GroupSaid::Here`] names them, each with the local-files profile it is.
pub(super) struct Beside {
    pub(super) profile: String,
    catalogs: Vec<(Option<String>, String)>,
}

/// A local-files profile opened for paired devices. A browser holds no files to serve.
#[cfg(not(target_arch = "wasm32"))]
struct Shelf {
    saved: SavedServer,
    client: Arc<Client>,
    /// Its files were looked through since it opened.
    scanned: Arc<nori_tasks::Notify>,
    ready: Arc<std::sync::atomic::AtomicBool>,
}

/// What a reader was told last: the profile it has open, the catalogs and where they are read.
type Told = (String, Vec<Option<String>>, Vec<String>);

#[derive(Default)]
pub(super) struct Shelves {
    #[cfg(not(target_arch = "wasm32"))]
    open: HashMap<String, Shelf>,
    /// By the reader's group id.
    told: HashMap<String, Told>,
}

impl Shelves {
    pub(super) fn left(&mut self, device: &str) {
        self.told.remove(device);
    }

    /// Every reader is new to this device once it is back in the room.
    pub(super) fn disconnected(&mut self) {
        self.told.clear();
    }
}

impl Remote {
    /// The profiles besides the open one whose libraries this device holds.
    pub(super) fn beside(&self) -> Vec<Beside> {
        let Some(group) = self.group.as_ref().filter(|_| self.me.kind != nori_remote::wire::DeviceKind::Guest) else { return Vec::new() };
        let own = group.own_libraries();
        if own.is_empty() {
            return Vec::new();
        }
        let saved = self.client.core.session.settings.with_prefs(|p| p.servers.clone()).unwrap_or_default();
        saved.into_iter().filter(|s| s.id != self.profile).filter_map(|s| {
            let catalogs: Vec<_> = match s.kind {
                ServerKind::Local if own.contains(&s.id) => vec![(None, s.id.clone())],
                ServerKind::Group => group.remote_sources(&s.id, s.members.iter().filter(|m| own.contains(m)).cloned()).into_iter()
                    .map(|(local, shared)| (Some(shared), local)).collect(),
                _ => Vec::new(),
            };
            (!catalogs.is_empty()).then_some(Beside { profile: s.id, catalogs })
        }).collect()
    }

    /// The library a device with `profile` open asks for as `member`, opened if need be; None for one this
    /// device does not hold. Blocks on the database.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn beside_owner(self: &Arc<Self>, profile: &str, member: &Option<String>) -> Option<Arc<Client>> {
        let beside = self.beside().into_iter().find(|b| b.profile == profile)?;
        let (_, local) = beside.catalogs.into_iter().find(|(shared, _)| shared == member)?;
        // Open here already, as the profile in use or a member of its group.
        let open = if local == self.profile { Some(self.client.clone()) } else { self.client.core.source(&local) };
        if let Some(client) = open.filter(|c| c.core.owns_local_files()) {
            return Some(client);
        }
        let core = &self.client.core;
        let saved = core.session.settings.with_prefs(|p| p.servers.iter().find(|s| s.id == local).cloned()).flatten()?;
        let mut shelves = self.shelves.lock();
        if let Some(shelf) = shelves.open.get(&local).filter(|s| s.saved == saved) {
            return Some(shelf.client.clone());
        }
        let path = core.db.lock().path().unwrap_or_default().to_string();
        let opened = Core::new(path, crate::settings::server_db_id(&local), Arc::new(nori_queue::Session::new(core.session.settings.clone()))).and_then(|own| {
            *own.kinds.write() = core.kinds.read().clone();
            own.configure_profile(saved.clone())?;
            Ok(own)
        });
        let own = opened.map_err(|e| crate::alog::info(&format!("remote: a library asked for did not open: {e}"))).ok()?;
        if !own.owns_local_files() || self.inner.lock().stopped {
            return None;
        }
        let client = Client::new(own, self.client.transport.clone(), crate::covers::CoverNet::new());
        let (scanned, ready) = (Arc::new(nori_tasks::Notify::default()), Arc::new(std::sync::atomic::AtomicBool::new(false)));
        shelves.open.insert(local, Shelf { saved, client: client.clone(), scanned: scanned.clone(), ready: ready.clone() });
        drop(shelves);
        // As opening the profile here does: files that came or went since are found.
        let scan = client.clone();
        self.spawn(async move {
            if let Err(e) = scan.sync_library().await {
                crate::alog::info(&format!("remote: a library asked for was not looked through: {e}"));
            }
            ready.store(true, std::sync::atomic::Ordering::Release);
            scanned.notify();
        });
        Some(client)
    }

    /// The first look through a library opened for a reader, while it runs and there are no songs yet:
    /// answered before its end, the library would read as empty.
    #[cfg(not(target_arch = "wasm32"))]
    fn first_look(&self, owner: &Arc<Client>) -> Option<(Arc<nori_tasks::Notify>, Arc<std::sync::atomic::AtomicBool>)> {
        let (scanned, ready) = self.shelves.lock().open.values().find(|s| Arc::ptr_eq(&s.client, owner)).map(|s| (s.scanned.clone(), s.ready.clone()))?;
        let runs = !ready.load(std::sync::atomic::Ordering::Acquire) && owner.core.index_size().is_ok_and(|held| held.songs == 0);
        runs.then_some((scanned, ready))
    }

    /// Whether [`Remote::beside_scanned`] would wait.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn beside_waits(&self, owner: &Arc<Client>) -> bool {
        self.first_look(owner).is_some()
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) async fn beside_scanned(&self, owner: &Arc<Client>) {
        if let Some((scanned, ready)) = self.first_look(owner) {
            scanned.until(|| ready.load(std::sync::atomic::Ordering::Acquire) || self.inner.lock().stopped).await;
        }
    }

    /// Tells each device that has one of these profiles open what of it is read here, when it was not told
    /// so already. Nothing is worked out without local files of this device's own.
    pub(super) fn tell_readers(self: &Arc<Self>) {
        let Some(group) = &self.group else { return };
        // One at a time from what is so now to what is told of it: an older look finishing last would take
        // back what the newer one told, and nothing would tell it again.
        let _turn = self.telling.lock();
        let beside = if self.inner.lock().serving { self.beside() } else { Vec::new() };
        if beside.is_empty() && self.shelves.lock().told.is_empty() {
            return;
        }
        let profiles: Vec<String> = beside.iter().map(|b| b.profile.clone()).collect();
        let doors = self.beside_doors(&profiles);
        let now: HashMap<String, Told> = group.remote_readers(&profiles).into_iter().filter_map(|(device, profile)| {
            let catalogs = beside.iter().find(|b| b.profile == profile)?.catalogs.iter().map(|(shared, _)| shared.clone()).collect();
            Some((device, (profile, catalogs, doors.clone())))
        }).collect();
        let mut shelves = self.shelves.lock();
        let say = |device: &String, profile: &String, catalogs: Vec<Option<String>>, doors: Vec<String>| {
            self.out(Out::Beside { profile: profile.clone(), to: device.clone(), said: Box::new(GroupSaid::Library { id: self.id.clone(), instance: self.instance, catalogs, doors }) });
        };
        for (device, (profile, ..)) in shelves.told.iter().filter(|(d, _)| !now.contains_key(*d)) {
            say(device, profile, Vec::new(), Vec::new());
        }
        for (device, told) in now.iter().filter(|(d, told)| shelves.told.get(*d) != Some(told)) {
            say(device, &told.0, told.1.clone(), told.2.clone());
        }
        shelves.told = now;
    }

    /// Where `profiles`' libraries are read on this network: this device's door, which admits their readers
    /// from now on.
    #[cfg(not(target_arch = "wasm32"))]
    fn beside_doors(self: &Arc<Self>, profiles: &[String]) -> Vec<String> {
        let Some(group) = &self.group else { return Vec::new() };
        let i = self.inner.lock();
        let Some(door) = i.door.as_ref() else { return Vec::new() };
        door.library_readers(profiles.iter().filter_map(|p| Some(group.library_access(p)?.0)).collect());
        if profiles.is_empty() {
            return Vec::new();
        }
        super::door_ips().into_iter().map(|ip| std::net::SocketAddr::new(ip, door.port()).to_string()).collect()
    }

    #[cfg(target_arch = "wasm32")]
    fn beside_doors(self: &Arc<Self>, _: &[String]) -> Vec<String> {
        Vec::new()
    }

    /// Device `device`, with profile `profile` open, asked `said` of a library this device holds.
    pub(super) fn asked(self: &Arc<Self>, profile: String, device: String, said: GroupSaid) {
        match said {
            GroupSaid::CatalogRead { id, member, read, select } => self.serve_catalog(Some(profile), device, id, member, read, select),
            GroupSaid::CatalogWrite { id, member, write } => self.serve_write(Some(profile), device, id, member, write),
            _ => {}
        }
    }
}
