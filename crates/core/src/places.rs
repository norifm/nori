//! The output picker. Keep only the keys between discoveries, never an index into an old snapshot.
use crate::destination::Destination;
use crate::remote::{ReachedOutput, RemoteDevice};

#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum PlaceKind {
    Here,
    Headphones,
    Device,
    Cast,
    Target,
    Reached,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum PlaceDetail {
    None,
    Refused,
    Offline,
    Playing,
    Through,
    Plugin,
}

/// Small enough for clients to pass back without copying queues or artwork.
#[derive(Default, Clone, Debug)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct PlaceInput {
    pub id: String,
    pub name: String,
    pub plugin: String,
    pub playing: bool,
    pub refused: bool,
    pub offline: bool,
}

impl From<&RemoteDevice> for PlaceInput {
    fn from(d: &RemoteDevice) -> Self {
        Self {
            id: d.id.clone(), name: d.name.clone(), refused: d.refused.is_some(),
            playing: d.state.as_ref().is_some_and(|s| s.playing) && d.now.as_ref().is_some_and(|e| !e.title.is_empty()),
            offline: d.state.is_none() && !d.elsewhere,
            ..Default::default()
        }
    }
}

impl From<&ReachedOutput> for PlaceInput {
    fn from(r: &ReachedOutput) -> Self {
        Self { id: r.output.id.clone(), name: r.output.name.clone(), plugin: r.output.plugin.clone(), ..Default::default() }
    }
}

#[cfg(feature = "plugins")]
impl From<&nori_plugins::CastTarget> for PlaceInput {
    fn from(t: &nori_plugins::CastTarget) -> Self {
        Self { id: t.id.clone(), name: t.name.clone(), plugin: t.plugin.clone(), ..Default::default() }
    }
}

#[derive(Clone, Debug, serde::Serialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct PlaceRow {
    pub kind: PlaceKind,
    pub index: u32,
    pub key: String,
    pub active: bool,
    pub detail: PlaceDetail,
}

#[derive(Debug, serde::Serialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct Places {
    pub rows: Vec<PlaceRow>,
    pub more: u32,
    pub order: Vec<String>,
    pub pair: bool,
}

#[derive(Default)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct PlaceList {
    pub active: Option<String>,
    pub headphones: Option<String>,
    pub cast: Option<PlaceInput>,
    pub devices: Vec<PlaceInput>,
    pub targets: Vec<PlaceInput>,
    pub reached: Vec<PlaceInput>,
    pub linked: bool,
    pub hosting: bool,
}

#[cfg(feature = "plugins")]
impl PlaceList {
    pub fn outputs(mut self, cast: Option<&nori_plugins::Cast>, targets: &[nori_plugins::CastTarget]) -> Self {
        self.cast = cast.map(|c| PlaceInput { name: c.device.clone(), plugin: c.plugin.clone(), ..Default::default() });
        self.targets = targets.iter().map(Into::into).collect();
        self
    }
}

/// The first row is the current destination. New arrivals follow the survivors of their group,
/// including the ones still behind More. The owning sheet drops the order when dismissed.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn places(destination: Destination, list: PlaceList, previous: Vec<String>, expanded: bool) -> Places {
    use PlaceKind::*;
    use PlaceDetail as Detail;
    if destination == Destination::Guest {
        return Places { rows: vec![], order: vec![], more: 0, pair: false };
    }
    let here = matches!(destination, Destination::Here { .. });
    let local = PlaceInput { name: list.headphones.clone().unwrap_or_default(), ..Default::default() };
    let mut entries = vec![(if here && list.headphones.is_some() { Headphones } else { Here }, 0, &local, here)];
    if let Some(c) = &list.cast {
        entries.push((Cast, 0, c, matches!(destination, Destination::Cast { .. })));
    }
    // A hosted jam cannot move to another player yet, even if this host is casting.
    let movable = !list.hosting && !matches!(destination, Destination::Here { hosting: true });
    if movable {
        entries.extend(list.devices.iter().enumerate().map(|(i, d)| (Device, i, d, list.active.as_ref() == Some(&d.id))));
        entries.extend(list.reached.iter().enumerate().map(|(i, r)| (Reached, i, r, false)));
    }
    entries.extend(list.targets.iter().enumerate().map(|(i, t)| (Target, i, t, false)));
    let mut rows: Vec<_> = entries.iter().map(|&(kind, index, input, active)| {
        let detail = match kind {
            Device if input.refused => Detail::Refused,
            Device if input.offline => Detail::Offline,
            Device if !active && input.playing => Detail::Playing,
            Reached => Detail::Through,
            Cast | Target if entries.iter().filter(|e| e.2.name == input.name).nth(1).is_some() => Detail::Plugin,
            _ => Detail::None,
        };
        let key = format!("{kind:?}:{}:{}:{}", input.plugin.len(), input.plugin, input.id);
        PlaceRow { kind, index: index as u32, key, active, detail }
    }).collect();
    rows.sort_by_key(|r| {
        let group = match r.kind {
            _ if r.active => 0,
            Here | Headphones => 1,
            Device => 2,
            _ => 3,
        };
        (group, previous.iter().position(|k| k == &r.key).unwrap_or(usize::MAX))
    });
    let order = rows.iter().map(|r| r.key.clone()).collect();
    let pair = !list.linked && rows.len() == 1 && list.devices.is_empty() && list.reached.is_empty();
    let more = if expanded { 0 } else { rows.len().saturating_sub(6) };
    rows.truncate(rows.len() - more);
    Places { rows, order, more: more as u32, pair }
}

#[cfg(test)]
mod tests {
    use super::*;
    use PlaceDetail::*;
    use PlaceKind::*;
    fn input(id: &str) -> PlaceInput {
        PlaceInput { id: id.into(), name: id.into(), ..Default::default() }
    }
    #[test]
    fn arrivals_follow_their_group_even_below_the_fold() {
        let list = |ids: &[&str]| PlaceList {
            active: Some("Mac".into()), devices: ids.iter().map(|id| input(id)).collect(),
            targets: vec![input("TV"), input("Kitchen")], ..Default::default()
        };
        let dest = Destination::Mirroring { device: "Mac".into() };
        let p = places(dest.clone(), list(&["PC","Mac","A","B","C"]), vec![], false);
        assert_eq!((p.rows[0].index, p.rows[1].kind, p.more), (1, Here, 2));
        let p = places(dest, list(&["New","B","Mac","A","PC","C"]), p.order, true);
        assert_eq!(p.rows.iter().map(|r| r.index).collect::<Vec<_>>(), [2,0,4,3,1,5,0,0,1]);
        assert_eq!(p.more, 0);
    }
    #[test]
    fn only_useful_details_and_no_handoff_for_jams() {
        let list = || PlaceList {
            cast: Some(input("TV")), targets: vec![input("TV"), input("Stereo")],
            devices: vec![input("Mac"), PlaceInput { playing: true, ..input("PC") }, PlaceInput { playing: true, refused: true, ..input("Phone") }],
            reached: vec![input("Bedroom")], ..Default::default()
        };
        let dest = Destination::Cast { device: "TV".into(), sink: true };
        let p = places(dest.clone(), list(), vec![], false);
        assert_eq!(p.rows.iter().map(|r| r.detail).collect::<Vec<_>>(), [Plugin,None,None,Playing,Refused,Through]);
        let p = places(dest, PlaceList { hosting: true, ..list() }, vec![], true);
        assert_eq!(p.rows.iter().map(|r| r.kind).collect::<Vec<_>>(), [Cast,Here,Target,Target]);
        assert!(places(Destination::Guest, list(), vec![], true).rows.is_empty());
    }
    #[test]
    fn pair_only_when_alone() {
        for linked in [true,false] {
            let p = places(Destination::Here { hosting: false }, PlaceList { linked, headphones: Some("Buds".into()), ..Default::default() }, vec![], false);
            assert_eq!(p.rows[0].kind, Headphones);
            assert_eq!(p.pair, !linked);
        }
    }
}
