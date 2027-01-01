//! The output picker. Keep only the keys between discoveries, never an index into an old snapshot.
use crate::destination::Destination;
use crate::remote::{ReachedOutput, RemoteDevice};
use crate::order::Arrange;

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
    /// Its song. For the local device, only while music plays here, which the client knows.
    Playing,
    /// The local device, while another one is controlled: picking it moves the music here.
    Bring,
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
}

#[cfg(feature = "plugins")]
impl PlaceList {
    pub fn outputs(mut self, cast: Option<&nori_plugins::Cast>, targets: &[nori_plugins::CastTarget]) -> Self {
        self.cast = cast.map(|c| PlaceInput { name: c.device.clone(), plugin: c.plugin.clone(), ..Default::default() });
        self.targets = targets.iter().map(Into::into).collect();
        self
    }
}

/// The first row opens the output picker locally or brings playback back from a remote.
/// New arrivals follow the survivors of their group,
/// including the ones still behind More. The owning sheet drops the order when dismissed.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn places(destination: Destination, list: PlaceList, previous: Vec<String>, expanded: bool) -> Places {
    use PlaceKind::*;
    use PlaceDetail as Detail;
    // A guest can choose local speakers but cannot move the Jam or pair a device.
    let guest = destination == Destination::Guest;
    let list = if guest { PlaceList::default() } else { list };
    let here = guest || matches!(destination, Destination::Here { .. });
    let local = PlaceInput::default();
    let mut entries = vec![(Here, 0, &local, here)];
    // Plugin controls are independent of the output picker, even when the headphones are playing.
    let headphones = here && list.headphones.is_some();
    if headphones {
        entries.push((Headphones, 0, &local, false));
    }
    if let Some(c) = &list.cast {
        entries.push((Cast, 0, c, matches!(destination, Destination::Cast { .. })));
    }
    entries.extend(list.devices.iter().enumerate().map(|(i, d)| (Device, i, d, list.active.as_ref() == Some(&d.id))));
    entries.extend(list.reached.iter().enumerate().map(|(i, r)| (Reached, i, r, false)));
    entries.extend(list.targets.iter().enumerate().map(|(i, t)| (Target, i, t, false)));
    let mut rows: Vec<_> = entries.iter().map(|&(kind, index, input, active)| {
        let detail = match kind {
            Device if input.refused => Detail::Refused,
            Device if input.offline => Detail::Offline,
            Device if input.playing => Detail::Playing,
            // With music on two devices, each says its own.
            Here if !guest && active && list.devices.iter().any(|d| d.playing) => Detail::Playing,
            Here if !active && list.devices.iter().any(|d| d.playing && list.active.as_ref() == Some(&d.id)) => Detail::Bring,
            Reached => Detail::Through,
            Cast | Target if entries.iter().filter(|e| e.2.name == input.name).nth(1).is_some() => Detail::Plugin,
            _ => Detail::None,
        };
        // The playing cast replaces its discovery result, which is hidden by the plugin host.
        // A cast reports a name but no discovery ID. Never conflate namesakes on the same plugin.
        let key = match kind {
            Here => "Here".into(),
            Headphones => "Headphones".into(),
            Cast | Target if entries.iter().filter(|(k, _, d, _)| {
                matches!(k, Cast | Target) && d.plugin == input.plugin && d.name == input.name
            }).nth(1).is_none() => format!("Speaker:{}:{}:{}", input.plugin.len(), input.plugin, input.name),
            _ => format!("{kind:?}:{}:{}:{}", input.plugin.len(), input.plugin, input.id),
        };
        PlaceRow { kind, index: index as u32, key, active, detail }
    }).collect();
    rows.arrange_by_key(|r| {
        let group = match r.kind {
            Here => 0,
            Headphones => 1,
            Device => 2,
            _ => 3,
        };
        (group, previous.iter().position(|k| k == &r.key).unwrap_or(usize::MAX))
    });
    let order = rows.iter().map(|r| r.key.clone()).collect();
    let pair = !guest && !list.linked && rows.iter().all(|r| matches!(r.kind, Here | Headphones));
    let more = if expanded || rows.iter().skip(6).any(|r| r.active) { 0 } else { rows.len().saturating_sub(6) };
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
        assert_eq!((p.rows[0].kind, p.rows[2].index, p.more), (Here, 1, 2));
        assert!(p.rows[2].active);
        let p = places(dest, list(&["New","B","Mac","A","PC","C"]), p.order, true);
        assert_eq!(p.rows.iter().map(|r| r.index).collect::<Vec<_>>(), [0,4,2,3,1,5,0,0,1]);
        assert_eq!(p.more, 0);
    }
    #[test]
    fn hosts_can_move_the_jam_and_see_refusals_but_guests_cannot() {
        let list = || PlaceList {
            cast: Some(input("TV")), targets: vec![input("TV"), input("Stereo")],
            devices: vec![input("Mac"), PlaceInput { playing: true, ..input("PC") }, PlaceInput { playing: true, refused: true, ..input("Phone") }],
            reached: vec![input("Bedroom")], ..Default::default()
        };
        let dest = Destination::Cast { device: "TV".into(), sink: true };
        let p = places(dest, list(), vec![], false);
        assert_eq!(p.rows.iter().map(|r| r.detail).collect::<Vec<_>>(), [None,None,Playing,Refused,Plugin,Through]);
        let p = places(Destination::Here { hosting: true }, list(), vec![], true);
        assert_eq!(p.rows.iter().map(|r| r.kind).collect::<Vec<_>>(), [Here,Device,Device,Device,Cast,Reached,Target,Target]);
        assert_eq!(p.rows[3].detail, Refused);
        let guest = places(Destination::Guest, list(), vec![], true);
        assert_eq!(guest.rows.iter().map(|r| (r.kind, r.active)).collect::<Vec<_>>(), [(Here, true)], "a guest has its own speakers, no other place");
        assert!(!guest.pair);
    }
    #[test]
    fn transfer_marks_the_same_row_even_beyond_the_fold() {
        let devices = || (0..8).map(|id| input(&id.to_string())).collect();
        let p = places(Destination::Here { hosting: false }, PlaceList { devices: devices(), ..Default::default() }, vec![], false);
        assert_eq!(p.more, 3);
        let dest = Destination::Mirroring { device: "7".into() };
        let remote = places(dest, PlaceList { active: Some("7".into()), devices: devices(), ..Default::default() }, p.order.clone(), false);
        assert_eq!(remote.order, p.order);
        assert!(remote.rows[8].active);
        assert!(!remote.rows[0].active);
    }
    #[test]
    fn a_cast_takes_its_discovery_rows_place() {
        let list = PlaceList { targets: vec![input("A"), input("B"), input("C")], ..Default::default() };
        let idle = places(Destination::Here { hosting: false }, list, vec![], false);
        let casting = PlaceList { cast: Some(input("B")), targets: vec![input("C"), input("A")], ..Default::default() };
        let p = places(Destination::Cast { device: "B".into(), sink: true }, casting, idle.order.clone(), false);
        assert_eq!(p.order, idle.order);
        assert_eq!(p.rows[2].kind, Cast);
        assert!(p.rows[2].active);
        let twin = PlaceInput { name: "B".into(), ..input("other") };
        let duplicates = PlaceList { targets: vec![input("B"), twin], ..Default::default() };
        let p = places(Destination::Here { hosting: false }, duplicates, vec![], false);
        assert_ne!(p.rows[1].key, p.rows[2].key);
    }
    #[test]
    fn pair_only_when_alone() {
        for linked in [true,false] {
            let p = places(Destination::Here { hosting: false }, PlaceList { linked, headphones: Some("Buds".into()), ..Default::default() }, vec![], false);
            assert_eq!(p.rows.iter().map(|r| (r.kind, r.active)).collect::<Vec<_>>(), [(Here, true), (Headphones, false)]);
            assert_ne!(p.rows[0].key, p.rows[1].key);
            assert_eq!(p.pair, !linked);
        }
    }
}
