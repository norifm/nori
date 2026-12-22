//! Paired indexes and detail pages. The original host reads still name what
//! is wanted. A selection lets the owner divide a long result at row boundaries.

use nori_remote::wire::{CatalogCursor, CatalogSelection, HostPage, HostRead, OverviewOrder};

use super::{nowhere, selected};
use crate::client::{Client, NetResult};

/// Keep one version for the whole read. An older owner ignores the selection and
/// answers with a single ordinary page, which has no cursor.
pub(super) async fn entries(client: &Client, request: HostRead, rows: &[i64], order: Option<OverviewOrder>) -> NetResult<HostPage> {
    'attempt: for _ in 0..2 {
        let mut after: Option<CatalogCursor> = None;
        let mut result = None;
        loop {
            let selection = CatalogSelection::Entries { after, rows: rows.to_vec(), order: order.clone() };
            let mut page = selected(client, request.clone(), Some(selection)).await?;
            let (count, next) = match (&request, &mut page) {
                (HostRead::Artists, HostPage::Artists { artists, next }) => (artists.len(), next.take()),
                (HostRead::Genres, HostPage::Genres { genres, next }) => (genres.len(), next.take()),
                (HostRead::Album { id }, HostPage::Album { album, songs, next }) if *id == album.id => (songs.len(), next.take()),
                (HostRead::Artist { id }, HostPage::Artist { artist, albums, top_songs, next }) if *id == artist.id => {
                    (albums.len() + top_songs.len(), next.take())
                }
                (HostRead::Playlists, HostPage::Playlists { playlists, next, .. }) => (playlists.len(), next.take()),
                (_, HostPage::CatalogChanged) => continue 'attempt,
                _ => return Err(nowhere("library index")),
            };
            let offset = after.map_or(0, |p| p.offset as usize);
            if next.is_some_and(|p| count == 0 || p.offset as usize != offset.saturating_add(count) || after.is_some_and(|a| a.revision != p.revision)) {
                return Err(nowhere("library page order"));
            }
            if let Some(first) = &mut result {
                append(first, page)?;
            } else {
                result = Some(page);
            }
            if next.is_none() { return result.ok_or_else(|| nowhere("library index")) }
            after = next;
        }
    }
    Err(nowhere("consistent library index"))
}

fn append(first: &mut HostPage, page: HostPage) -> NetResult<()> {
    use HostPage::*;
    match (first, page) {
        (Artists { artists: all, .. }, Artists { artists, .. }) => all.extend(artists),
        (Genres { genres: all, .. }, Genres { genres, .. }) => all.extend(genres),
        (Album { songs: all, .. }, Album { songs, .. }) => all.extend(songs),
        (Artist { albums: releases, top_songs: songs, .. }, Artist { albums, top_songs, .. }) => {
            releases.extend(albums);
            songs.extend(top_songs);
        }
        (Playlists { playlists: all, held: masks, .. }, Playlists { playlists, held, .. }) => {
            match (masks, held) {
                (Some(masks), Some(bits)) if bits.len() == playlists.len() => masks.extend(bits),
                (None, None) => {}
                _ => return Err(nowhere("playlist selection")),
            }
            all.extend(playlists);
        }
        _ => return Err(nowhere("library page type")),
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) async fn answer(client: &Client, request: HostRead, rows: Vec<i64>, order: Option<OverviewOrder>, after: Option<CatalogCursor>, limit: usize) -> NetResult<HostPage> {
    use crate::cache_policy::{Page, Read};
    use crate::providers::local::reads;
    use crate::{AlbumDetail, ArtistDetail};
    use base64::{engine::general_purpose::STANDARD, Engine};

    if order.is_some() && !matches!(request, HostRead::Artists) { return Err(nowhere("library shelf")) }
    if matches!(request, HostRead::Playlists) {
        if rows.len() > super::PICKER_PAGE { return Err(nowhere("playlist selection")) }
        let Some(index) = reads::playlist_index(&client.core.db.lock(), &rows, after, limit)? else { return Ok(HostPage::CatalogChanged) };
        let held = (!rows.is_empty()).then(|| index.held.into_iter().map(|b| STANDARD.encode(b)).collect());
        return Ok(HostPage::Playlists { playlists: index.lists, held, next: index.next });
    }
    if !rows.is_empty() { return Err(nowhere("unexpected playlist selection")) }
    let read = match request {
        HostRead::Artists => Read::ArtistIndex,
        HostRead::Genres => Read::GenreList,
        HostRead::Album { id } => Read::AlbumById { id },
        HostRead::Artist { id } => Read::ArtistById { id },
        _ => return Err(nowhere("library index")),
    };
    let start = after.map_or(0, |p| p.offset as usize);
    let end = start.saturating_add(limit);
    let select = |page: &Page, revision| {
        if after.is_some_and(|p| p.revision != revision) { return None }
        let range = |n: usize| start.min(n)..end.min(n);
        let (part, count) = match page {
            Page::Artists { v } => (Page::Artists { v: v[range(v.len())].to_vec() }, v.len()),
            Page::Genres { v } => (Page::Genres { v: v[range(v.len())].to_vec() }, v.len()),
            Page::AlbumPage { v } => {
                let songs = v.songs[range(v.songs.len())].to_vec();
                (Page::AlbumPage { v: AlbumDetail::new(v.album.clone(), songs, Vec::new()) }, v.songs.len())
            }
            Page::ArtistPage { v } => {
                // Releases, followed by songs on other artists' albums.
                let n = v.albums.len();
                let albums = v.albums[range(n)].to_vec();
                let at = range(n + v.songs.len());
                let songs = v.songs[at.start.saturating_sub(n)..at.end.saturating_sub(n)].to_vec();
                (Page::ArtistPage { v: ArtistDetail::new(v.artist.clone(), albums, songs) }, n + v.songs.len())
            }
            _ => return None,
        };
        let next = (end < count).then_some(CatalogCursor { offset: end as u32, revision });
        (start <= count).then_some((part, next))
    };
    let part = if let Some(order) = order {
        let sort = crate::browse::LibrarySort::of_name(&order.sort).ok_or_else(|| nowhere("library order"))?;
        let Some(Page::Artists { v }) = client.cached_or_fetched(Read::ArtistIndex).await? else { return Err(nowhere("artists")) };
        let page = crate::overview::artist_shelf(v, sort, order.reversed, order.seed.unwrap_or_default());
        select(&page, crate::cache_policy::page_digest(&page))
    } else {
        client.catalog_part(&read, select).await?
    };
    let Some((part, cursor)) = part else { return Ok(HostPage::CatalogChanged) };
    // Only the chosen records go through the ordinary paired-page conversion.
    // It removes local paths and listening history and supplies opaque artwork IDs.
    let mut page = super::host_page(client, client.overlaid(&read, part), true)?;
    match &mut page {
        HostPage::Artists { next, .. } | HostPage::Genres { next, .. } |
        HostPage::Album { next, .. } | HostPage::Artist { next, .. } => *next = cursor,
        _ => return Err(nowhere("library index")),
    }
    Ok(page)
}
