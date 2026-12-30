//! Lyrics: the server's and the lyrics services' answers read into one shape (lyrics.rs, formats.rs,
//! json.rs), the services (services.rs, lrclib.rs), asked together and ranked (race.rs,
//! trust.rs, fit.rs, credits.rs, sync.rs), each word put where it is heard (place.rs), impossibly long
//! words mended (stretched.rs), the voices put as they are shown (voices.rs), what is shown for the song heard (follow.rs), and the lyrics page's clock
//! handles (look.rs).

pub mod credits;
pub mod fit;
pub mod formats;
pub mod follow;
pub mod json;
pub mod look;
pub mod lrclib;
pub mod lyrics;
pub mod place;
pub mod race;
pub mod services;
pub mod stretched;
pub mod sync;
pub mod timing;
pub mod trust;
pub mod voices;
