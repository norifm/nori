//! Jellyfin accepts one parent per query. Page within each music library,
//! merging only when several are selected. Artist ids can occur in more than one.

use std::cmp::Ordering;
use std::collections::HashSet;
use nori_jellyfin::{Item, Items};
use super::{invalid, Client, Jellyfin, MusicFolder, NetResult};

/// MediaSources includes the streams and original byte size. Asking for
/// MediaStreams as well would repeat every stream in every response.
pub(super) const AUDIO: &str = "DateCreated,Genres,Path,MediaSources,ProviderIds,SortName";
const ALBUM: &str = "DateCreated,Genres,ProviderIds,ChildCount,SortName";
pub(super) const ARTIST: &str = "ItemCounts,ProviderIds,SortName";

pub(super) struct Query {
    path: String,
    params: Vec<(&'static str, String)>,
    order: &'static str,
    desc: bool,
}

impl Query {
    fn new(path: &str, fields: &str) -> Self {
        Self { path: path.into(), params: vec![("fields", fields.into())], order: "SortName", desc: false }
    }

    pub(super) fn songs() -> Self {
        Self::items("Audio", AUDIO)
    }

    pub(super) fn albums() -> Self {
        Self::items("MusicAlbum", ALBUM)
    }

    pub(super) fn playlists() -> Self {
        Self::items("Playlist", "ChildCount,Overview,SortName").with("mediaTypes", "Audio")
    }

    fn items(kind: &str, fields: &str) -> Self {
        Self::new("Items", fields).with("recursive", "true").with("includeItemTypes", kind)
    }

    pub(super) fn artists() -> Self {
        // /Items?includeItemTypes=MusicArtist may include artists in other libraries.
        Self::new("Artists", ARTIST).with("includeItemTypes", "Audio,MusicAlbum")
    }

    pub(super) fn genres() -> Self {
        Self::new("Genres", "ItemCounts").with("includeItemTypes", "Audio,MusicAlbum")
    }

    pub(super) fn children(id: &str) -> Self {
        Self::new("Items", AUDIO).with("recursive", "false").with("parentId", id)
    }

    pub(super) fn entries(path: &str) -> Self {
        Self::new(path, AUDIO).order("", false)
    }

    pub(super) fn latest() -> Self {
        Self::items("Audio", "Etag").order("DateCreated", true)
    }

    pub(super) fn with(mut self, key: &'static str, value: impl Into<String>) -> Self {
        self.params.push((key, value.into()));
        self
    }

    pub(super) fn order(mut self, by: &'static str, desc: bool) -> Self {
        self.order = by;
        self.desc = desc;
        self
    }

    fn compare(&self, a: &Item, b: &Item) -> Ordering {
        let user = |i: &Item| i.user_data.as_ref().map_or(0, |u| u.play_count);
        let order = match self.order {
            "DateCreated" => a.date_created.cmp(&b.date_created),
            "DatePlayed" => a.user_data.as_ref().and_then(|u| u.last_played_date.as_ref()).cmp(&b.user_data.as_ref().and_then(|u| u.last_played_date.as_ref())),
            "PlayCount" => user(a).cmp(&user(b)),
            "PremiereDate" => a.premiere_date.cmp(&b.premiere_date),
            "ProductionYear" => a.production_year.cmp(&b.production_year),
            "AlbumArtist" => a.album_artist.cmp(&b.album_artist),
            _ => Ordering::Equal,
        };
        let order = if self.desc { order.reverse() } else { order };
        order.then_with(|| a.sort_name.as_ref().unwrap_or(&a.name).cmp(b.sort_name.as_ref().unwrap_or(&b.name)))
    }
}

impl Jellyfin {
    pub(super) async fn music_folders(&self, client: &Client, refresh: bool) -> NetResult<Vec<MusicFolder>> {
        let mut views = self.views.lock().await;
        if !refresh {
            if let Some(known) = views.as_ref() {
                return Ok(known.clone());
            }
        }
        // A state check may fail before the full walk. That walk must not
        // silently use the previous view list in place of a failed refresh.
        *views = None;
        let page: Items = self.get(client, "UserViews", &[("userId", self.user_id()?), ("includeExternalContent", "false".into())]).await?;
        let mut ids = HashSet::new();
        if page.items.len() != page.total_record_count as usize || page.start_index.unwrap_or_default() != 0
            || page.items.iter().any(|i| i.id.is_empty() || !ids.insert(&i.id)) {
            return Err(invalid("incomplete library list"));
        }
        let folders: Vec<_> = page.items.into_iter()
            .filter(|item| item.collection_type.as_deref() == Some("music"))
            .map(|item| MusicFolder { id: item.id, name: item.name }).collect();
        *views = Some(folders.clone());
        Ok(folders)
    }

    pub(super) async fn selected(&self, client: &Client, refresh: bool) -> NetResult<Vec<MusicFolder>> {
        let mut folders = self.music_folders(client, refresh).await?;
        let profile = client.profile.read();
        if !profile.music_folder_ids.is_empty() {
            folders.retain(|f| profile.music_folder_ids.contains(&f.id));
            if profile.music_folder_ids.iter().any(|id| !folders.iter().any(|f| f.id == *id)) {
                return Err(invalid("selected Jellyfin library unavailable"));
            }
        }
        Ok(folders)
    }

    pub(super) async fn page_of(&self, client: &Client, q: &Query, parent: Option<&str>, offset: u32, limit: u32) -> NetResult<Items> {
        let mut params = q.params.clone();
        params.extend([("userId", self.user_id()?), ("startIndex", offset.to_string()), ("limit", limit.to_string())]);
        if let Some(parent) = parent {
            params.push(("parentId", parent.into()));
        }
        if !q.order.is_empty() {
            params.push(("sortBy", q.order.into()));
            params.push(("sortOrder", if q.desc { "Descending" } else { "Ascending" }.into()));
        }
        let response: Items = self.get(client, &q.path, &params).await?;
        let count = response.items.len() as u32;
        if response.start_index.is_some_and(|start| start != offset)
            || count > limit || (count == 0 && offset < response.total_record_count)
            || count > response.total_record_count.saturating_sub(offset)
            || response.items.iter().any(|i| i.id.is_empty() || crate::is_provider_id(&i.id)) {
            return Err(invalid("invalid item page"));
        }
        Ok(response)
    }

    /// A page of a list or the whole list. Follow the actual count on
    /// short pages. Playlists are ordered and may name the same song twice.
    pub(super) async fn list<'a>(&self, client: &Client, q: Query, parents: impl ExactSizeIterator<Item = Option<&'a str>> + Send, offset: i32, count: i32) -> NetResult<Vec<Item>> {
        let (offset, count) = (offset.max(0) as u32, count.max(0) as u32);
        let merge = parents.len() > 1;
        let start = if merge { 0 } else { offset };
        let until = offset + count;
        let mut items = Vec::new();
        let mut libraries = Vec::new();
        for parent in parents {
            let mut at = start;
            let mut total = None;
            while at < until {
                // Paging a random draw would repeat songs.
                let limit = if q.order == "Random" { until - at } else { crate::browse::library_sizes().sync_page.min(until - at) };
                let page = self.page_of(client, &q, parent, at, limit).await?;
                if total.is_some_and(|count| count != page.total_record_count) {
                    return Err(invalid("item count changed between pages"));
                }
                total = Some(page.total_record_count);
                at += page.items.len() as u32;
                items.extend(page.items);
                if at >= page.total_record_count || q.order == "Random" {
                    break;
                }
            }
            if merge && q.order != "Random" {
                libraries.push(std::mem::take(&mut items).into_iter());
            }
        }
        if merge {
            if q.order == "Random" {
                // A draw large enough to fill the page from the first library
                // still has to give the other libraries a chance.
                nori_player::queue::shuffle(&mut items, crate::autofill::seed_now());
                items.drain(..(offset as usize).min(items.len()));
                items.truncate(count as usize);
            } else {
                // Compare only the heads. Re-sorting a longer prefix can move a
                // newly fetched tie ahead of an item already shown on the last page.
                let merged = std::iter::from_fn(|| {
                    let (next, _) = libraries.iter().enumerate()
                        .filter_map(|(i, library)| Some((i, library.as_slice().first()?)))
                        .min_by(|(_, a), (_, b)| q.compare(a, b))?;
                    libraries[next].next()
                });
                let mut seen = HashSet::new();
                items = merged.filter(|i| q.path != "Artists" || seen.insert(i.id.clone()))
                    .skip(offset as usize).take(count as usize).collect();
            }
        }
        Ok(items)
    }

    pub(super) async fn unscoped(&self, client: &Client, q: Query) -> NetResult<Vec<Item>> {
        self.list(client, q, std::iter::once(None), 0, i32::MAX).await
    }
}
