//! The app's four themes, one per season, each a small palette of traditional Japanese colors in light
//! and dark, and the rule that follows the calendar from one to the next.

use crate::color::{blue, calculate_contrast, from_floats, green, hsl_of, luminance, red, rgb_of, Oklab, BLACK};
use crate::compose::{blend, veil};
use crate::dress::ink_on;

/// A theme, named for the season it is drawn from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum Season {
    Spring,
    Summer,
    Autumn,
    Winter,
}

/// The seasons in the calendar's order.
pub const SEASONS: [Season; 4] = [Season::Spring, Season::Summer, Season::Autumn, Season::Winter];

/// What a theme is made of: the page, a raised surface (sheets, menus), the ink, the accent for the
/// one thing that is "you, now" (the current tab, a favorite, what is playing) and the color of a
/// switch that is on. ARGB.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct Palette {
    pub page: u32,
    pub surface: u32,
    pub ink: u32,
    pub accent: u32,
    pub on: u32,
}

const fn p(page: u32, surface: u32, ink: u32, accent: u32, on: u32) -> Palette {
    Palette { page, surface, ink, accent, on }
}

impl Season {
    /// Light and dark. Spring (春): nyūhaku / sumi paper, nakabeni / nadeshiko pink, heki / sora teal.
    /// Summer (夏): pale mist / deep indigo-night, kakitsubata / fuji-nezu violet-blue, kō / kariyasu firefly gold.
    /// Autumn (秋): kinari / shironeri, kabairo / kaki persimmon, tokiwa / wakamidori green.
    /// Winter (冬): pale moon mist / shikkoku lacquer, fukafuji-nezumi / fujishiro wisteria, romu / nuruishi stone.
    pub fn palette(self, dark: bool) -> Palette {
        match (self, dark) {
            (Season::Spring, false) => p(0xFFF3_F3F3, 0xFFFF_FFFC, 0xFF1C_1C1C, 0xFFC9_3756, 0xFF2A_6C6F),
            (Season::Spring, true) => p(0xFF0F_0F0F, 0xFF1C_1C1C, 0xFFEB_EBEB, 0xFFF2_9BB3, 0xFF7E_C7D8),
            (Season::Summer, false) => p(0xFFEF_EFF5, 0xFFFF_FFFC, 0xFF18_1B2A, 0xFF3E_62AD, 0xFFA1_6D3F),
            (Season::Summer, true) => p(0xFF09_0A11, 0xFF16_1828, 0xFFED_EFFB, 0xFFAD_ACD4, 0xFFE2_C044),
            (Season::Autumn, false) => p(0xFFF6_F2E6, 0xFFFD_FBF6, 0xFF24_2119, 0xFFBD_4A1D, 0xFF2E_5C3F),
            (Season::Autumn, true) => p(0xFF0D_0D0D, 0xFF17_1412, 0xFFF1_EEE5, 0xFFE0_6030, 0xFF7D_BE7A),
            (Season::Winter, false) => p(0xFFF1_EFF3, 0xFFF8_F6FA, 0xFF24_1F27, 0xFF46_4050, 0xFF78_6B67),
            (Season::Winter, true) => p(0xFF0C_0C0C, 0xFF17_171D, 0xFFEB_EBEB, 0xFFD8_D0E8, 0xFFA0_9890),
        }
    }

    /// The day of a 365-day year (0 for 1 January) it begins on: the old calendar's risshun, rikka,
    /// risshū and rittō.
    fn starts(self) -> u32 {
        match self {
            Season::Spring => 34,
            Season::Summer => 124,
            Season::Autumn => 218,
            Season::Winter => 310,
        }
    }

    fn before(self) -> Season {
        SEASONS[(self as usize + 3) % 4]
    }

    fn after(self) -> Season {
        SEASONS[(self as usize + 1) % 4]
    }
}

/// How many days a season takes to come in, blending from the one before: the week before it starts and
/// the week after.
const BLEND_DAYS: u32 = 14;

/// AMOLED: a dark palette on black, its surface brought a third of the way down with it.
fn on_black(p: Palette) -> Palette {
    Palette { page: BLACK, surface: blend(p.surface, BLACK, 0.35), ..p }
}

fn mixed(a: Palette, b: Palette, t: f32) -> Palette {
    Palette {
        page: blend(a.page, b.page, t),
        surface: blend(a.surface, b.surface, t),
        ink: blend(a.ink, b.ink, t),
        accent: blend(a.accent, b.accent, t),
        on: blend(a.on, b.on, t),
    }
}

const MONTHS: [u32; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];

/// `month` (1-12) and `day` as the day of a 365-day year, so a season starts on the same date every
/// year (29 February counts as the 28th).
fn day_of_year(month: u32, day: u32) -> u32 {
    let m = month.clamp(1, 12) as usize - 1;
    MONTHS[..m].iter().sum::<u32>() + day.clamp(1, MONTHS[m]) - 1
}

fn date_of(day: u32) -> (u32, u32) {
    let mut left = day % 365;
    for (i, n) in MONTHS.iter().enumerate() {
        if left < *n {
            return (i as u32 + 1, left + 1);
        }
        left -= n;
    }
    unreachable!("the months make 365 days")
}

/// The UTC month and day of a time in seconds since 1970, for a client with no time zone to hand.
pub fn utc_date(unix_s: i64) -> (u32, u32) {
    let (_, month, day) = utc_calendar(unix_s);
    (month, day)
}

/// Calendar year, month and day of a time in seconds since 1970.
pub fn utc_calendar(unix_s: i64) -> (i64, u32, u32) {
    // Howard Hinnant's days-to-civil.
    let z = unix_s.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = era * 400 + yoe + i64::from(month <= 2);
    (year, month as u32, day as u32)
}

/// Where the calendar is on a date: the season, and the next one with the date it starts on.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct SeasonNow {
    pub season: Season,
    pub next: Season,
    pub next_month: u32,
    pub next_day: u32,
}

/// The day of the 365-day year the calendar is on. South of the equator it is half a year round.
fn calendar_day(month: u32, day: u32, southern: bool) -> u32 {
    (day_of_year(month, day) + if southern { 182 } else { 0 }) % 365
}

/// The season on a date.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn season_now(month: u32, day: u32, southern: bool) -> SeasonNow {
    let shift = if southern { 182 } else { 0 };
    let today = calendar_day(month, day, southern);
    let season = SEASONS.iter().rev().copied().find(|s| today >= s.starts()).unwrap_or(Season::Winter);
    let next = season.after();
    let (next_month, next_day) = date_of(next.starts() + 365 - shift);
    SeasonNow { season, next, next_month, next_day }
}

/// The season blending in on `today` and how far it has come, from a week before it starts (1/14) to a
/// week after (all of it); none between blends.
fn coming_in(today: u32) -> Option<(Season, f32)> {
    SEASONS.iter().find_map(|s| {
        let since = (today + 365 + BLEND_DAYS / 2 - s.starts()) % 365;
        (since < BLEND_DAYS).then(|| (*s, (since + 1) as f32 / BLEND_DAYS as f32))
    })
}

/// The palette the app wears: `season`'s, or with none the calendar's on that date, each season blended
/// in around its start.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn palette(season: Option<Season>, month: u32, day: u32, southern: bool, dark: bool, amoled: bool) -> Palette {
    let of = |s: Season| {
        let p = s.palette(dark);
        if dark && amoled { on_black(p) } else { p }
    };
    match season {
        Some(s) => of(s),
        None => match coming_in(calendar_day(month, day, southern)) {
            Some((s, t)) if t < 1.0 => mixed(of(s.before()), of(s), t),
            _ => of(season_now(month, day, southern).season),
        },
    }
}

/// Whether a palette reads: its ink on its page and surface, its accent and the color of what is on
/// against its page.
pub fn readable(p: &Palette) -> bool {
    let at_least = |fg: u32, bg: u32, ratio: f64| calculate_contrast(fg | 0xFF00_0000, bg | 0xFF00_0000) >= ratio;
    at_least(p.ink, p.page, 4.5) && at_least(p.ink, p.surface, 4.5) && at_least(p.accent, p.page, 3.0) && at_least(p.on, p.page, 3.0)
}

/// Whether a time zone (an IANA id, "Australia/Sydney") lies south of the equator.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn southern(zone: &str) -> bool {
    const SOUTH: &[&str] = &[
        "Australia/", "Antarctica/", "Pacific/Auckland", "Pacific/Chatham", "Pacific/Fiji", "Pacific/Tongatapu", "Pacific/Apia",
        "Pacific/Noumea", "Pacific/Efate", "Pacific/Port_Moresby", "Pacific/Tahiti", "Pacific/Rarotonga", "Pacific/Easter",
        "America/Argentina/", "America/Buenos_Aires", "America/Santiago", "America/Punta_Arenas", "America/Montevideo",
        "America/Asuncion", "America/Sao_Paulo", "America/Rio_Branco", "America/Porto_Velho", "America/Cuiaba",
        "America/Campo_Grande", "America/Maceio", "America/Recife", "America/Bahia", "America/Araguaina", "America/Lima",
        "America/La_Paz", "Africa/Johannesburg", "Africa/Maputo", "Africa/Harare", "Africa/Lusaka", "Africa/Windhoek",
        "Africa/Gaborone", "Africa/Maseru", "Africa/Mbabane", "Africa/Blantyre", "Africa/Lubumbashi", "Africa/Luanda",
        "Africa/Dar_es_Salaam", "Indian/Antananarivo", "Indian/Mauritius", "Indian/Reunion", "Asia/Jakarta", "Asia/Makassar",
        "Asia/Jayapura", "Asia/Dili", "Asia/Pontianak", "Atlantic/Stanley", "Atlantic/South_Georgia", "Atlantic/St_Helena",
        "Pacific/Norfolk", "Pacific/Pitcairn", "Pacific/Gambier", "Pacific/Marquesas", "Pacific/Pago_Pago", "Pacific/Guadalcanal",
        "Pacific/Wallis", "Pacific/Funafuti", "Pacific/Galapagos", "Indian/Kerguelen", "Indian/Mayotte", "Indian/Comoro",
        "Indian/Chagos", "America/Manaus", "America/Belem", "America/Fortaleza", "America/Noronha", "America/Santarem",
        "America/Guayaquil", "Africa/Kinshasa", "Africa/Brazzaville", "Africa/Kigali", "Africa/Bujumbura", "Africa/Nairobi",
    ];
    SOUTH.iter().any(|s| zone.starts_with(s))
}

/// What tells a storage bar's parts apart: the worn season's accent and `on` color for the two audio
/// buckets, then three stepped shares of its ink over its surface for caches and metadata.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn usage_accents(season: Option<Season>, month: u32, day: u32, southern: bool, dark: bool) -> Vec<u32> {
    let p = palette(season, month, day, southern, dark, false);
    vec![p.accent, p.on, veil(p.ink, 0.55, p.surface), veil(p.ink, 0.36, p.surface), veil(p.ink, 0.22, p.surface)]
}

/// The accents of `season`'s palette (the calendar's on a date with none) for a pale page and a dark one,
/// which [`accent_on`] picks from.
pub fn accents(season: Option<Season>, month: u32, day: u32, southern: bool) -> (u32, u32) {
    let accent = |dark| palette(season, month, day, southern, dark, false).accent;
    (accent(false), accent(true))
}

/// The theme's accent on a page of any color (a cover's): `light` on a pale page, `dark` on a dark one,
/// moved in its own hue until it reads there as text, else the page's `ink`.
pub fn accent_on(page: u32, ink: u32, light: u32, dark: u32) -> u32 {
    let accent = if luminance(page) < crate::cover::DARK_PAGE { dark } else { light };
    crate::cover::text_either_way(accent, page, ink)
}

/// How much of a cover's toned color the paper of its page takes.
const DYE: f32 = 0.6;
/// Below this contrast on a dyed page the season's ink gives way to
/// [`NEAR_WHITE`] or [`NEAR_BLACK`].
const INK_CONTRAST: f64 = 9.0;
const NEAR_WHITE: u32 = 0xFFF5_F3F0;
const NEAR_BLACK: u32 = 0xFF14_1210;

/// The season's paper dyed with a cover's color: the page of a cover (an album, an artist, a playlist,
/// the player) or of a mix's card. The paper keeps the theme's depth and takes the cover's hue; ink and
/// accent stay the season's.
pub struct Dye {
    palette: Palette,
    /// The theme's page, which is dyed.
    paper: u32,
    dark: bool,
    quiet: u32,
    ok: Oklab,
}

impl Dye {
    /// The dye of a cover whose sleeve ends in `end`, in the season's `light` and `dark` palettes as the
    /// app wears them ([`palette`]; with AMOLED the dark one is black-based), the theme `dark_theme`.
    /// The page's surface is halfway to the season's, its ink the season's where it reads at
    /// [`INK_CONTRAST`], and its accent moved until it reads ([`accent_on`]).
    pub fn new(end: u32, light: Palette, dark: Palette, dark_theme: bool) -> Dye {
        let season = if dark_theme { dark } else { light };
        let ok = Oklab::new();
        let page = dyed(end, season.page, dark_theme, &ok);
        let ink = if calculate_contrast(season.ink, page) >= INK_CONTRAST {
            season.ink
        } else if luminance(page) < 0.3 {
            NEAR_WHITE
        } else {
            NEAR_BLACK
        };
        let accent = accent_on(page, ink, light.accent, dark.accent);
        let palette = Palette { page, surface: blend(page, season.surface, 0.5), ink, accent, on: season.on };
        Dye { palette, paper: season.page, dark: dark_theme, quiet: quiet_text(ink, page), ok }
    }

    /// The page's palette.
    pub fn palette(&self) -> Palette {
        self.palette
    }

    /// A color of the cover's wash dyed as the page is ([`dyed`]).
    pub fn wash(&self, c: u32) -> u32 {
        to_color(self.wash_of(channels(c)))
    }

    /// The cover's wash ([`crate::cover::WASH_OUT`] pixels a side) dyed as the page is, in place. It is
    /// dyed on the wash's own grid at full precision and dithered once: rounded pixel by pixel, the dye
    /// falls into bands, and the wash's dither turns a near grey's hue into speckles.
    pub fn dye_wash(&self, wash: &mut [u32]) {
        let grid: Vec<[f32; 3]> = crate::cover::grid_of(wash)
            .into_iter()
            .map(|c| self.wash_of(c.map(|v| v / 255.0)).map(|v| v * 255.0))
            .collect();
        wash.copy_from_slice(&crate::cover::smooth(&grid));
    }

    /// [`Dye::wash`] of channels 0..1: where the page's quiet text would not read on it, moved towards the
    /// page just as far as it must, so the wash eases into the page instead of breaking into patches of it.
    fn wash_of(&self, c: [f32; 3]) -> [f32; 3] {
        let w = dyed_of(c, self.paper, self.dark, &self.ok);
        let page = channels(self.palette.page);
        let towards = |t: f32| -> [f32; 3] { std::array::from_fn(|i| w[i] + (page[i] - w[i]) * t) };
        let reads = |t: f32| calculate_contrast(self.quiet, to_color(towards(t))) >= 4.5;
        if reads(0.0) {
            return w;
        }
        let (mut short, mut far) = (0f32, 1f32);
        for _ in 0..12 {
            let t = (short + far) / 2.0;
            if reads(t) { far = t } else { short = t }
        }
        towards(far)
    }
}

/// An opaque color's channels, 0..1.
fn channels(c: u32) -> [f32; 3] {
    [red(c), green(c), blue(c)].map(|v| v as f32 / 255.0)
}

fn to_color([r, g, b]: [f32; 3]) -> u32 {
    from_floats(r, g, b)
}

/// `c` brought to the depth of the `paper` (`dark` or light), keeping its hue and some of its saturation,
/// and mixed into it.
fn dyed(c: u32, paper: u32, dark: bool, ok: &Oklab) -> u32 {
    to_color(dyed_of(channels(c), paper, dark, ok))
}

/// [`dyed`] of channels 0..1. A grey's hue is noise, so it gives no saturation ([`crate::cover::own_tint`]).
fn dyed_of(c: [f32; 3], paper: u32, dark: bool, ok: &Oklab) -> [f32; 3] {
    let [h, s, _] = hsl_of(c);
    let own = crate::cover::own_tint(ok.lightness_chroma_of(c).1);
    let toned = rgb_of(if dark { [h, (s * own).min(0.45), 0.11] } else { [h, (s * own).clamp(0.2 * own, 0.5), 0.86] });
    let paper = channels(paper);
    std::array::from_fn(|i| paper[i] + (toned[i] - paper[i]) * DYE)
}

/// The faintest 8-bit share of ink that reads on this page, up to full ink.
fn quiet_ink(ink: u32, page: u32, target: f64) -> u32 {
    let color = |share: u8| blend(page, ink, f32::from(share) / 255.0);
    let (mut low, mut high) = (0, 255);
    while low < high {
        let mid = u8::midpoint(low, high);
        if calculate_contrast(color(mid), page) < target {
            low = mid + 1;
        } else {
            high = mid;
        }
    }
    color(high)
}

pub(crate) fn quiet_text(ink: u32, page: u32) -> u32 {
    quiet_ink(ink, page, 4.6)
}

/// An idle control without a text label.
pub fn idle_icon(ink: u32, page: u32) -> u32 {
    quiet_ink(ink, page, 3.3)
}

/// A palette as a Material scheme's roles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct Roles {
    pub background: u32,
    pub on_background: u32,
    pub on_surface_variant: u32,
    pub primary: u32,
    pub on_primary: u32,
    pub primary_container: u32,
    pub on_primary_container: u32,
    pub secondary: u32,
    pub on_secondary: u32,
    pub secondary_container: u32,
    pub surface_variant: u32,
    pub outline: u32,
    pub outline_variant: u32,
    pub container_lowest: u32,
    pub container_low: u32,
    pub container: u32,
    pub container_high: u32,
    pub container_highest: u32,
}

/// The palette as a Material scheme's roles: the page under everything, sheets and menus on the surface
/// and lifted from it by the ink, the accent as the primary and the switch color as the secondary.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn roles(p: Palette) -> Roles {
    Roles {
        background: p.page,
        on_background: p.ink,
        on_surface_variant: quiet_text(p.ink, p.page),
        primary: p.accent,
        on_primary: ink_on(p.accent),
        primary_container: veil(p.accent, 0.18, p.page),
        on_primary_container: p.ink,
        secondary: p.on,
        on_secondary: ink_on(p.on),
        secondary_container: veil(p.ink, 0.12, p.surface),
        surface_variant: veil(p.ink, 0.08, p.page),
        outline: veil(p.ink, 0.36, p.page),
        outline_variant: veil(p.ink, 0.14, p.page),
        container_lowest: p.page,
        container_low: p.surface,
        container: p.surface,
        container_high: veil(p.ink, 0.05, p.surface),
        container_highest: veil(p.ink, 0.09, p.surface),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_season_reads_and_a_faint_one_does_not() {
        for s in super::SEASONS {
            for dark in [false, true] {
                assert!(super::readable(&s.palette(dark)), "{s:?} dark {dark}");
                assert!(super::readable(&super::palette(Some(s), 1, 1, false, dark, true)), "{s:?} on black");
            }
        }
        let mut faint = super::Season::Spring.palette(false);
        faint.ink = 0xFFC0_C0C0;
        assert!(!super::readable(&faint));
    }

    use super::*;
    use crate::color::{calculate_contrast, WHITE};

    #[test]
    fn storage_parts_stay_within_the_worn_season() {
        for dark in [false, true] {
            let p = Season::Summer.palette(dark);
            let chosen = usage_accents(Some(Season::Summer), 1, 1, false, dark);
            assert_eq!(chosen, [p.accent, p.on, veil(p.ink, 0.55, p.surface), veil(p.ink, 0.36, p.surface), veil(p.ink, 0.22, p.surface)]);
            // Following the calendar: mid-October is autumn's.
            let autumn = palette(None, 10, 19, false, dark, false);
            let followed = usage_accents(None, 10, 19, false, dark);
            assert_eq!(followed[..2], [autumn.accent, autumn.on]);
            assert_eq!(followed.len(), 5);
        }
    }

    #[test]
    fn zones_south_of_the_equator() {
        for (zone, south) in [
            ("Australia/Sydney", true),
            ("Atlantic/Stanley", true),
            ("Pacific/Norfolk", true),
            ("Pacific/Pago_Pago", true),
            ("Indian/Mayotte", true),
            ("America/Manaus", true),
            ("America/Guayaquil", true),
            ("Africa/Nairobi", true),
            ("Asia/Pontianak", true),
            ("Europe/Berlin", false),
            ("America/New_York", false),
            ("Asia/Tokyo", false),
        ] {
            assert_eq!(southern(zone), south, "{zone}");
        }
    }

    #[test]
    fn every_palette_reads() {
        let fixed = SEASONS.map(Some);
        for season in fixed.into_iter().chain([None]) {
            for day in if season.is_some() { 0..1 } else { 0..365 } {
                let (m, d) = date_of(day);
                for (dark, amoled) in [(false, false), (true, false), (true, true)] {
                    let p = palette(season, m, d, false, dark, amoled);
                    let r = roles(p);
                    let at = format!("{season:?} {d}/{m} dark {dark} amoled {amoled}");
                    for (what, fg) in [("accent", p.accent), ("quiet ink", r.on_surface_variant)] {
                        let c = calculate_contrast(fg, p.page);
                        assert!(c >= 4.5, "{at}: {what} reads at {c:.2}");
                    }
                    assert!(calculate_contrast(p.ink, p.page) >= 12.0, "{at}: ink");
                    assert!(calculate_contrast(p.on, p.page) >= 3.0, "{at}: on");
                    assert!(calculate_contrast(r.on_primary, r.primary) >= 3.0, "{at}: on primary");
                    assert!(calculate_contrast(r.on_secondary, r.secondary) >= 3.0, "{at}: on secondary");
                    assert_eq!(luminance(p.page) < 0.5, dark);
                }
            }
        }
    }

    #[test]
    fn amoled_is_black_with_the_dark_colours() {
        let (dark, black) = (Season::Autumn.palette(true), palette(Some(Season::Autumn), 1, 1, false, true, true));
        assert_eq!((black.page, black.accent, black.ink), (BLACK, dark.accent, dark.ink));
        assert!(luminance(black.surface) < luminance(dark.surface) && black.surface != BLACK);
        assert_eq!(palette(Some(Season::Autumn), 1, 1, false, false, true), Season::Autumn.palette(false), "AMOLED is a dark theme's");
    }

    #[test]
    fn the_calendar_turns_on_the_first_days_of_the_seasons() {
        for (m, d, season) in [
            (2, 3, Season::Winter), (2, 4, Season::Spring), (5, 4, Season::Spring), (5, 5, Season::Summer), (8, 6, Season::Summer),
            (8, 7, Season::Autumn), (11, 6, Season::Autumn), (11, 7, Season::Winter), (1, 1, Season::Winter), (12, 31, Season::Winter),
        ] {
            assert_eq!(season_now(m, d, false).season, season, "{d}/{m}");
        }
        let autumn = season_now(10, 18, false);
        assert_eq!((autumn.next, autumn.next_month, autumn.next_day), (Season::Winter, 11, 7));
        let winter = season_now(12, 1, false);
        assert_eq!((winter.next, winter.next_month, winter.next_day), (Season::Spring, 2, 4));
        // South of the equator October is spring, and summer comes in at the start of November.
        let south = season_now(10, 18, true);
        assert_eq!((south.season, south.next, south.next_month, south.next_day), (Season::Spring, Season::Summer, 11, 4));
    }

    #[test]
    fn a_season_blends_from_a_week_before_it_starts_to_a_week_after() {
        let follow = |m, d| palette(None, m, d, false, true, false);
        let (autumn, winter) = (Season::Autumn.palette(true), Season::Winter.palette(true));
        assert_eq!(follow(10, 30), autumn);
        assert_eq!(follow(10, 31), mixed(autumn, winter, 1.0 / 14.0));
        assert_eq!(follow(11, 7), mixed(autumn, winter, 8.0 / 14.0));
        assert_eq!(follow(11, 13), winter);
        assert_eq!(follow(11, 20), winter);
        // The blend is the same across New Year (winter to spring is early February) and south of the equator.
        let spring = Season::Spring.palette(true);
        assert_eq!(follow(1, 28), mixed(winter, spring, 1.0 / 14.0));
        assert_eq!(palette(None, 5, 9, true, true, false), mixed(autumn, winter, 8.0 / 14.0));
    }

    #[test]
    fn the_accent_reads_as_text_on_any_page() {
        let (light, dark) = (0xFFB6_4D1D, 0xFFE8_743B);
        for page in [0xFF10_1010u32, 0xFF62_8040, 0xFF20_3A60, 0xFF80_8080, 0xFFE8_7040, WHITE] {
            let ink = if luminance(page) < 0.5 { WHITE } else { 0xFF11_1111 };
            let a = accent_on(page, ink, light, dark);
            // Where no shade of it reads, the page's own ink, which reads as well as anything can.
            assert!(calculate_contrast(a, page) >= 4.5f64.min(calculate_contrast(ink, page)), "{a:08x} on {page:08x}");
        }
        assert_eq!(accent_on(0xFF10_1010, WHITE, light, dark), dark);
        assert_eq!(accent_on(WHITE, 0xFF11_1111, light, dark), light);
    }

    #[test]
    fn a_dyed_wash_stays_smooth() {
        use crate::color::{blue, green, red, rgb};
        use crate::cover::{derive, WASH_OUT};
        let side = 96;
        let cover = |f: &dyn Fn(f32, f32) -> [f32; 3]| -> Vec<u32> {
            (0..side * side)
                .map(|i| {
                    let [r, g, b] = f((i % side) as f32 / side as f32, (i / side) as f32 / side as f32);
                    rgb(r as i32, g as i32, b as i32)
                })
                .collect()
        };
        let mix = |a: [f32; 3], b: [f32; 3], t: f32| std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t);
        // Whether the dyed wash is all gradient, where a pixel matching its neighbours is a band.
        let covers = [
            // A muted pink running into beige across the cover.
            ("gradient", true, cover(&|x, _| mix([180.0, 150.0, 165.0], [196.0, 160.0, 140.0], x))),
            // A soft grey figure on black, which the dither on the wash leaves a few levels off black.
            ("figure", false, cover(&|x, y| {
                let d = ((x - 0.5).powi(2) + (y - 0.5).powi(2)).sqrt();
                [(1.0 - d * 3.0).max(0.0) * 140.0; 3]
            })),
        ];
        let n = WASH_OUT;
        for (name, graded, pixels) in covers {
            let c = derive(&pixels, side, side, false);
            for season in SEASONS {
                for dark in [false, true] {
                    let mut w = c.wash.clone().expect("a wash");
                    Dye::new(c.edge, season.palette(false), season.palette(true), dark).dye_wash(&mut w);
                    let at = format!("{name}, {season:?} dark {dark}");
                    // No speckles: neighbours are never further apart than the dither and the slope.
                    for f in [red, green, blue] {
                        for y in 0..n {
                            for x in 1..n {
                                let step = (f(w[y * n + x]) - f(w[y * n + x - 1])).abs();
                                assert!(step <= 2, "{at}: a step of {step} at {x}, {y}");
                            }
                        }
                    }
                    // No bands: dithered, few pixels match both the next one and the one below (over half
                    // did when each pixel was rounded on its own).
                    if graded {
                        let flat = (0..(n - 1) * (n - 1))
                            .map(|i| (i % (n - 1), i / (n - 1)))
                            .filter(|&(x, y)| w[y * n + x] == w[y * n + x + 1] && w[y * n + x] == w[(y + 1) * n + x])
                            .count();
                        let share = flat as f32 / ((n - 1) * (n - 1)) as f32;
                        assert!(share < 0.2, "{at}: {:.0} % of the wash is flat", share * 100.0);
                    }
                }
            }
        }
    }

    #[test]
    fn utc_dates() {
        assert_eq!(utc_date(0), (1, 1));
        assert_eq!(utc_date(1_792_281_600), (10, 18)); // 2026-10-18
        assert_eq!(utc_date(1_709_164_800), (2, 29)); // 2024-02-29
        assert_eq!(utc_date(-1), (12, 31));
        assert_eq!(utc_calendar(-1), (1969, 12, 31));
        assert_eq!(utc_calendar(0), (1970, 1, 1));
        assert_eq!(utc_calendar(1_709_164_800), (2024, 2, 29));
        assert_eq!(utc_calendar(1_792_281_600), (2026, 10, 18));
    }

    #[test]
    fn southern_zones() {
        assert!(southern("Australia/Sydney") && southern("America/Argentina/Cordoba") && southern("Pacific/Auckland"));
        assert!(!southern("Europe/Warsaw") && !southern("Asia/Tokyo") && !southern("America/New_York") && !southern(""));
    }
}
