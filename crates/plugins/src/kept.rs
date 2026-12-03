//! The plugins as a backup keeps them, and putting them back: each reinstalled from its repo, its
//! store written again (its rows, overrides and secrets), its place, being on and being held kept.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{store, Plugins, Refusal};

/// The installed plugins, in their order, and the repos the user added with their names.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct KeptPlugins {
    #[serde(default)]
    pub plugins: Vec<KeptPlugin>,
    #[serde(flatten)]
    pub repos: crate::AddedRepos,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeptPlugin {
    pub id: String,
    pub version: String,
    /// None when it was installed from a file, which no restore can fetch again.
    #[serde(default)]
    pub repo: Option<String>,
    pub enabled: bool,
    #[serde(default)]
    pub held: bool,
    /// Its author's pinned key (hex): a restore installs only a version signed by it.
    #[serde(default)]
    pub key: Option<String>,
    /// The package backed up: an unsigned plugin's store goes back only to that package, or to one from
    /// the same repo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<crate::PackageId>,
    /// Every value in its store, by key, as base64.
    #[serde(default, with = "base64_values")]
    pub store: BTreeMap<String, Vec<u8>>,
}

mod base64_values {
    use std::collections::BTreeMap;

    use base64::{engine::general_purpose::STANDARD, Engine};
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(m: &BTreeMap<String, Vec<u8>>, s: S) -> Result<S::Ok, S::Error> {
        m.iter().map(|(k, v)| (k, STANDARD.encode(v))).collect::<BTreeMap<_, _>>().serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<BTreeMap<String, Vec<u8>>, D::Error> {
        BTreeMap::<String, String>::deserialize(d)?.into_iter().map(|(k, v)| STANDARD.decode(v).map(|b| (k, b)).map_err(serde::de::Error::custom)).collect()
    }
}

/// How a backed-up plugin came back.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum PluginReturn {
    /// At the version backed up.
    AsKept,
    /// At another version: its repo no longer lists the one backed up.
    Other { version: String },
    /// Not here: it was installed from a file.
    FromFile,
    /// Not here: its repo doesn't list it now, or couldn't be read.
    Unavailable { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct PluginRestored {
    pub id: String,
    pub version: String,
    pub outcome: PluginReturn,
}

impl KeptPlugin {
    /// Whether installed package `i` is by the author this plugin was kept from: signed by the key kept, or,
    /// both unsigned, the very package kept or one from the same repo.
    pub(crate) fn by_author_of(&self, i: &crate::package::Identity) -> bool {
        i.package.key == self.key && (self.key.is_some() || self.package.as_ref() == Some(&i.package) || (self.repo.is_some() && i.repo == self.repo))
    }
}

/// What a restore installs over: kept plugin `kept`'s package by its author, only while the one installed
/// is still `before` (None: none is).
pub(crate) struct Over<'a> {
    pub(crate) kept: &'a KeptPlugin,
    pub(crate) before: Option<&'a crate::package::Identity>,
}

impl Plugins {
    /// The installed plugins as a backup keeps them.
    pub fn kept(&self) -> KeptPlugins {
        let plugins = self
            .installed()
            .into_iter()
            .map(|i| {
                let id = i.manifest.id.clone();
                let folder = self.folder(&id);
                // Read together, the plugins folder held: the store is labeled with the package that holds it.
                let read = || (self.identity(&id), store::Store::new(&folder).values(""));
                let (identity, store) = crate::package::holding(&self.dir, read).unwrap_or_else(|_| read());
                let (identity, store) = match identity {
                    Ok(identity) => (identity, store),
                    Err(e) => {
                        nori_model::alog::info(&format!("backup: plugin {id}: {e}; kept without its store"));
                        (None, BTreeMap::new())
                    }
                };
                let (key, repo, package) = match identity {
                    Some(i) => (i.package.key.clone(), i.repo, Some(i.package)),
                    None => (None, i.repo, None),
                };
                KeptPlugin { id, version: i.manifest.version.clone(), repo, enabled: i.enabled, held: i.held, key, package, store }
            })
            .collect();
        KeptPlugins { plugins, repos: self.added_repos() }
    }

    /// Puts back the plugins `kept` holds: each fetched from its repo at its version signed by the key
    /// it pinned (else the newest so signed, else the one installed here) and off, its store
    /// back, then the order (theirs first, the others after), being on and being held as kept. Plugins
    /// installed here and not in the backup stay as they are, and so does one installed here by another
    /// author, read from its folder before anything is fetched: nothing is put in its place.
    pub async fn restore(&self, kept: KeptPlugins) -> Vec<PluginRestored> {
        // The settings restored before it may turn every plugin off.
        self.switched();
        self.change_repos(|here| here.take_in(kept.repos));
        let shelf = if kept.plugins.is_empty() { None } else { Some(self.offers().await) };
        let (mut out, mut back) = (Vec::new(), Vec::new());
        for k in &kept.plugins {
            let outcome = match self.identity(&k.id) {
                Err(e) => PluginReturn::Unavailable { reason: e.to_string() },
                Ok(Some(here)) if !k.by_author_of(&here) => {
                    nori_model::alog::info(&format!("restore: plugin {}: another author's package, left as it is", k.id));
                    PluginReturn::Unavailable { reason: Refusal::OtherKey.to_string() }
                }
                Ok(before) => self.restore_one(k, before, shelf.as_ref(), &mut back).await,
            };
            out.push(PluginRestored { id: k.id.clone(), version: k.version.clone(), outcome });
        }
        // Each as kept only while the install its store went back into is still in place.
        let applied = crate::package::holding(&self.dir, || {
            let still: Vec<&KeptPlugin> = back.iter().filter(|(k, i)| self.identity(&k.id).ok().flatten().as_ref() == Some(i)).map(|(k, _)| *k).collect();
            {
                let mut list = self.installed.lock().expect("not poisoned");
                let (mut ordered, rest): (Vec<_>, Vec<_>) = list.drain(..).partition(|i| still.iter().any(|k| k.id == i.manifest.id));
                ordered.sort_by_key(|i| still.iter().position(|k| k.id == i.manifest.id));
                *list = ordered.into_iter().chain(rest).collect();
                self.keep(&list);
            }
            // As the user would: each held or not, then turned on or off, which lays it over the settings
            // again and starts its lifecycle.
            for k in still {
                self.hold(k.id.clone(), k.held);
                self.turn(k.id.clone(), k.enabled);
            }
        });
        if let Err(e) = applied {
            nori_model::alog::info(&format!("restore: plugins left off: {e}"));
        }
        out
    }

    /// Kept plugin `k`, its package here (`before`) by its author or none: fetched as kept unless here at
    /// that version, installed only over `before`, then its store put back. How it came back; the
    /// install its store went back into is pushed onto `back`.
    async fn restore_one<'k>(&self, k: &'k KeptPlugin, before: Option<crate::package::Identity>, shelf: Option<&crate::Offers>, back: &mut Vec<(&'k KeptPlugin, crate::package::Identity)>) -> PluginReturn {
        let here = self.installed().into_iter().find(|i| i.manifest.id == k.id).map(|i| i.manifest.version.clone());
        let listed = k.repo.as_ref().and_then(|repo| shelf?.offers.iter().find(|o| o.id == k.id && o.repo.url == *repo));
        let mut unavailable = None;
        // Signed by the key it was backed up with, or unsigned as it was.
        let signed = |v: &&crate::Version| v.key == k.key;
        let wanted = listed.and_then(|o| o.versions.iter().filter(signed).find(|v| v.version == k.version).or(o.versions.iter().find(signed)));
        let (now, fetched) = match wanted {
            _ if here.as_deref() == Some(k.version.as_str()) => (here, false),
            Some(v) if here.as_deref() == Some(v.version.as_str()) => (here, false),
            Some(v) => match self.fetch_and_install(v.clone(), crate::Turned::Off, Some(Over { kept: k, before: before.as_ref() })).await {
                Ok(_) => (self.installed().into_iter().find(|i| i.manifest.id == k.id).map(|i| i.manifest.version.clone()), true),
                Err(e) => {
                    nori_model::alog::info(&format!("restore: plugin {}: {e}", k.id));
                    unavailable = Some(e.to_string());
                    (here, false)
                }
            },
            None => (here, false),
        };
        let outcome = match &now {
            Some(v) if *v == k.version => PluginReturn::AsKept,
            Some(v) => PluginReturn::Other { version: v.clone() },
            None if k.repo.is_none() => return PluginReturn::FromFile,
            None => {
                return PluginReturn::Unavailable {
                    reason: unavailable
                        .or_else(|| shelf?.failed.iter().find(|f| Some(&f.repo.url) == k.repo.as_ref()).map(|f| f.problem.to_string()))
                        .unwrap_or_else(|| {
                            if listed.is_some() {
                                "The repository lists no version signed by the saved author key".into()
                            } else {
                                "The repository lists no compatible version of this plugin".into()
                            }
                        }),
                }
            }
        };
        // Put back only into the install checked: the one here before, or the one this restore put in place.
        let expected = if fetched { None } else { before.as_ref() };
        match self.put_back(k, expected) {
            Ok(identity) => {
                back.push((k, identity));
                outcome
            }
            Err(e) => {
                nori_model::alog::info(&format!("restore: plugin {}: {e}", k.id));
                PluginReturn::Unavailable { reason: e.to_string() }
            }
        }
    }

    /// Kept plugin `k`'s store, put back, the plugins folder held, into the package installed as its id
    /// while it is by the author it was kept from, and, given `expected`, that very install: none put in
    /// its place since takes it. The install it went into.
    fn put_back(&self, k: &KeptPlugin, expected: Option<&crate::package::Identity>) -> Result<crate::package::Identity, Refusal> {
        // Off until it is turned as kept: nothing starts it over the store it had.
        if self.installed().iter().any(|i| i.manifest.id == k.id && i.enabled) {
            self.turn(k.id.clone(), false);
        }
        self.stop(&k.id);
        let identity = crate::package::holding(&self.dir, || {
            let identity = self.identity(&k.id)?.filter(|i| k.by_author_of(i) && expected.is_none_or(|e| e == i)).ok_or(Refusal::OtherKey)?;
            store::Store::new(&self.folder(&k.id)).replace(&k.store).map_err(|e| Refusal::Unreadable(format!("Could not write the plugin's store: {e}")))?;
            Ok::<_, Refusal>(identity)
        })??;
        Ok(identity)
    }
}
