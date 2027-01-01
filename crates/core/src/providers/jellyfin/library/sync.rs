//! Walk complete, paged collections. A failed or shifting page can't authorize
//! pruning; a song never needs to be opened to index it.

use std::collections::HashSet;
use crate::providers::{LibraryState, SYNCED_AT, local::{SyncProgress, SyncUnit}};
use crate::IngestStats;
use crate::order::Arrange;
use super::{invalid, Client, Jellyfin, NetResult, query::Query, records};

impl Jellyfin {
    pub(in super::super) async fn state(&self, client: &Client) -> NetResult<Option<LibraryState>> {
        let mut folders = self.selected(client, true).await?;
        folders.arrange_by(|a, b| a.id.cmp(&b.id));
        let mut songs = 0u32;
        let mut newest = Vec::new();
        for folder in folders {
            let page = self.page_of(client, &Query::latest(), Some(&folder.id), 0, 1).await?;
            songs = songs.saturating_add(page.total_record_count);
            if let Some(first) = page.items.first() {
                newest.push(format!("{}:{}:{}:{}", folder.id, page.total_record_count, first.id, first.etag.as_deref().unwrap_or_default()));
            }
        }
        // The shared metered-network check reads the first number. Jellyfin
        // does not expose a scan timestamp to ordinary user accounts.
        Ok(Some(LibraryState::At { holds: format!("{songs} {}", newest.join(" ")), scanned: String::new() }))
    }

    pub(in super::super) async fn library_sync(&self, client: &Client) -> NetResult<IngestStats> {
        let folders = self.selected(client, false).await?;
        let populated = client.core.index_size()?.songs > 0;
        if folders.is_empty() && populated {
            return Err(invalid("missing music libraries"));
        }
        // Pages commit separately. Keep the summary for the metered-network check,
        // but only a complete walk can restore the timestamp used to skip a retry.
        crate::db::kv_delete(&client.core.db.lock(), SYNCED_AT)?;
        let limit = crate::browse::library_sizes().sync_page;
        let mut kept = HashSet::new();
        let mut read = 0u32;
        *self.progress.lock() = Some(SyncProgress { read, of: None, unit: SyncUnit::Songs });
        for folder in &folders {
            let mut here = HashSet::new();
            for (query, kind) in [(Query::artists(), "MusicArtist"), (Query::albums(), "MusicAlbum"), (Query::songs(), "Audio")] {
                let mut at = 0;
                let mut total = None;
                loop {
                    let page = self.page_of(client, &query, Some(&folder.id), at, limit).await?;
                    let count = page.total_record_count;
                    let returned = page.items.len();
                    at += returned as u32;
                    if total.is_some_and(|t| t != count) || page.items.iter().any(|i| i.kind != kind) {
                        return Err(invalid("library changed during sync"));
                    }
                    // Confirm a newly empty library with a single-item read.
                    // A valid empty library can still replace the old index.
                    if kind == "Audio" && count == 0 && populated
                        && self.page_of(client, &Query::latest(), Some(&folder.id), 0, 1).await?.total_record_count != 0 {
                        return Err(invalid("inconsistent empty library"));
                    }
                    total = Some(count);
                    let mut artists = Vec::new();
                    let mut albums = Vec::new();
                    let mut songs = Vec::new();
                    for item in page.items {
                        match item.kind.as_str() {
                            "MusicArtist" => artists.push(records::artist(item)),
                            "MusicAlbum" => albums.push(records::album(item)),
                            _ => songs.push(records::song(item)),
                        }
                    }
                    let rows = client.core.index_page(&mut client.core.db.lock(), &artists, &albums, &songs)?;
                    let before = here.len();
                    here.extend(rows);
                    if here.len() - before != returned {
                        return Err(invalid("repeated items during library sync"));
                    }
                    if kind == "Audio" {
                        read = read.saturating_add(returned as u32);
                        let of = (folders.len() == 1).then_some(count);
                        *self.progress.lock() = Some(SyncProgress { read, of, unit: SyncUnit::Songs });
                    }
                    if at == count {
                        break;
                    }
                }
            }
            // An artist may be listed in several libraries.
            kept.extend(here);
        }
        client.core.prune_index(&kept)?;
        Ok(client.core.index_size()?)
    }
}
