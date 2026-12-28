//! The library as the app shows it, over the app's database: play history and taste (history.rs), mixes
//! (mixes.rs), smart playlists (smart.rs), M3U (m3u.rs), public Spotify playlists and albums
//! (spotify.rs), browsing and search (browse.rs, search.rs, relevance.rs), session stars (stars.rs), page layout
//! (pages.rs, rows.rs), what a page shows while it reads (sketch.rs), lists read a page at a time
//! (paged.rs), song menus (menus.rs), the car's browse tree (car.rs), one library over several sources
//! (merged.rs) and small shared decisions (library.rs).

pub mod browse;
pub mod car;
pub mod history;
pub mod imported;
pub mod library;
pub mod m3u;
pub mod offer;
pub mod overview;
pub mod menus;
pub mod merged;
pub mod mixes;
pub mod paged;
pub mod pages;
mod relevance;
pub mod rows;
pub mod search;
pub mod sketch;
pub mod smart;
pub mod spotify;
pub mod stars;
