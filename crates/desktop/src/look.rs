//! The app's colors: the season's palette from nori_look, dressed into the roles the `Theme` global holds,
//! for a plain page and for a page that wears a cover. No color is chosen here.

use nori_core::settings::{season_of, StoredPrefs, ThemeMode};
use nori_look::compose::with_alpha;
use nori_look::cover::CoverColours;
use nori_look::dress::{self, Scheme, LEN};
use nori_look::theme::{self, Dye, Palette, Season};

use crate::{Palette as WidgetPalette, Theme};
use slint::language::ColorScheme;

pub use nori_host::desktop::Today;

/// What the app wears: the colors of a page, plus the few the theme keeps whatever the page.
#[derive(Clone, PartialEq, Debug)]
pub struct Look {
    table: [u32; LEN],
    on: u32,
    on_on: u32,
    danger: u32,
    /// Each season's page and accent, for the season tiles.
    seasons: [(u32, u32); 4],
    /// A storage bar's first parts' colors (the core's `usage_accents`).
    usage: Vec<u32>,
}

/// Material's baseline error, light and dark: the palette has none of its own.
const DANGER_LIGHT: u32 = 0xFFB3_261E;
const DANGER_DARK: u32 = 0xFFF2_B8B5;

/// Whether the app is dark: its setting, or the system's.
pub fn is_dark(prefs: &StoredPrefs, system_dark: bool) -> bool {
    prefs.theme.is_dark(system_dark)
}

/// The palette the settings and the calendar ask for.
pub fn palette(prefs: &StoredPrefs, system_dark: bool, today: Today) -> Palette {
    theme::palette(season_of(prefs.season), today.month, today.day, today.southern, is_dark(prefs, system_dark), prefs.theme == ThemeMode::Midnight)
}

/// A page with no cover: the palette's own, or a plugin's season (`Session::look`).
pub fn plain(shared: &nori_core::queue::Session, prefs: &StoredPrefs, system_dark: bool, today: Today) -> Look {
    let p = shared.look(palette(prefs, system_dark, today), None, is_dark(prefs, system_dark));
    let r = theme::roles(p);
    let dark = is_dark(prefs, system_dark);
    // A tile wears its season's dark palette rather than black: on black every tile would be the same.
    let seasons = [Season::Spring, Season::Summer, Season::Autumn, Season::Winter].map(|s| {
        let p = theme::palette(Some(s), 1, 1, false, dark, false);
        (p.page, p.accent)
    });
    let usage = theme::usage_accents(season_of(prefs.season), today.month, today.day, today.southern, dark);
    Look { table: dress::plain(&Scheme::from(r)), on: p.on, on_on: r.on_secondary, danger: if dark { DANGER_DARK } else { DANGER_LIGHT }, seasons, usage }
}

/// The season's light and dark palettes as the app wears them, and whether it is dark: the paper a cover's
/// page and a mix's card are dyed on.
#[derive(Clone, PartialEq, Debug)]
pub struct Papers {
    pub light: Palette,
    pub dark: Palette,
    pub dark_theme: bool,
}

pub fn papers(prefs: &StoredPrefs, system_dark: bool, today: Today) -> Papers {
    let of = |dark| nori_core::settings::season_palette(prefs.season, prefs.theme, dark, today.month, today.day, today.southern);
    Papers { light: of(false), dark: of(true), dark_theme: is_dark(prefs, system_dark) }
}

/// The dye of a cover's page on the season's paper; none where pages wear no cover (Midnight).
pub fn dye(prefs: &StoredPrefs, system_dark: bool, today: Today, c: &CoverColours) -> Option<Dye> {
    let p = papers(prefs, system_dark, today);
    prefs.theme.covers_tint_pages().then(|| Dye::new(c.edge, p.light, p.dark, p.dark_theme))
}

/// A page about a cover: the season's paper dyed with the cover, its roles laid out as the theme's are.
pub fn cover(shared: &nori_core::queue::Session, prefs: &StoredPrefs, system_dark: bool, today: Today, c: &CoverColours) -> Look {
    let base = plain(shared, prefs, system_dark, today);
    let Some(dye) = dye(prefs, system_dark, today, c) else { return base };
    let page = dress::page(c.edge, c.background, c.on, c.accent, c.wash_edge);
    Look { table: dress::dyed(&page, &dye), ..base }
}

/// On an artist page the portrait itself is the paper. Keep its original
/// contrast pair, even for a night photograph opened in the day theme.
pub fn artist(shared: &nori_core::queue::Session, prefs: &StoredPrefs, system_dark: bool, today: Today, edge: u32, accent: u32) -> Look {
    let base = plain(shared, prefs, system_dark, today);
    let (page, ink, accent) = nori_look::cover::artist_paper(edge, accent);
    let table = dress::page(edge, page, ink, accent, page);
    let danger = if nori_look::color::luminance(page) < 0.5 { DANGER_DARK } else { DANGER_LIGHT };
    Look { table, danger, ..base }
}

impl Look {
    /// `self` a fraction `t` of the way to `other`: the page's colors cross-fade as one.
    pub fn towards(&self, other: &Look, t: f32) -> Look {
        let mut table = [0; LEN];
        dress::mix(&self.table, &other.table, t, &mut table);
        Look { table, ..other.clone() }
    }

    pub fn page(&self) -> u32 {
        self.table[dress::BACKGROUND]
    }

    #[cfg(target_os = "macos")]
    pub fn table(&self) -> &[u32; LEN] {
        &self.table
    }

    pub fn pill_idle_icon(&self) -> u32 {
        self.table[dress::ON_VARIANT]
    }

    /// The floating bars share the subtitle ink with Android's mini player. The
    /// usual idle ink has little contrast to spare even on an opaque page.
    pub fn paint_pill<W>(&self, window: &W)
    where
        W: slint::ComponentHandle,
        for<'a> Theme<'a>: slint::Global<'a, W>,
        for<'a> WidgetPalette<'a>: slint::Global<'a, W>,
        for<'a> crate::Chrome<'a>: slint::Global<'a, W>,
    {
        self.paint(window);
        window.global::<Theme>().set_idle_icon(slint::Color::from_argb_encoded(self.pill_idle_icon()));
        window.global::<crate::Chrome>().set_tint(crate::compositor::PILL_TINT);
    }

    #[cfg(test)]
    pub fn ink(&self) -> u32 {
        self.table[dress::ON]
    }

    #[cfg(test)]
    pub fn accent(&self) -> u32 {
        self.table[dress::ACCENT]
    }

    /// Sets the roles on a window's `Theme`, and its std widgets' palette to the same light or dark.
    pub fn paint<W>(&self, window: &W)
    where
        W: slint::ComponentHandle,
        for<'a> Theme<'a>: slint::Global<'a, W>,
        for<'a> WidgetPalette<'a>: slint::Global<'a, W>,
    {
        let theme = window.global::<Theme>();
        let t = &self.table;
        let c = |argb| slint::Color::from_argb_encoded(argb);
        theme.set_ground(c(t[dress::BACKGROUND]));
        theme.set_panel(c(t[dress::SURFACE_CONTAINER]));
        theme.set_text(c(t[dress::ON]));
        theme.set_dim(c(t[dress::ON_VARIANT]));
        theme.set_idle_icon(c(t[dress::IDLE_ICON]));
        theme.set_faint(c(t[dress::ON_35]));
        theme.set_hairline(c(t[dress::OUTLINE_VARIANT]));
        theme.set_hover(c(with_alpha(t[dress::ON], 0.06)));
        theme.set_press(c(with_alpha(t[dress::ON], 0.14)));
        theme.set_chosen(c(with_alpha(t[dress::ON], 0.10)));
        theme.set_fill(c(t[dress::FIELD]));
        theme.set_sketch(c(t[dress::SKETCH]));
        theme.set_sheen(c(t[dress::SKETCH_SHEEN]));
        theme.set_raised(c(t[dress::SURFACE_CONTAINER_HIGH]));
        theme.set_accent(c(t[dress::ACCENT]));
        theme.set_on_accent(c(t[dress::ON_PRIMARY]));
        theme.set_pill(c(t[dress::PILL]));
        theme.set_pill_ink(c(t[dress::PILL_INK]));
        theme.set_plate(c(t[dress::PILL_PLATE]));
        theme.set_plate_ink(c(t[dress::TINT_INK]));
        theme.set_outline(c(t[dress::CHROME_OUTLINE]));
        theme.set_on(c(self.on));
        theme.set_on_on(c(self.on_on));
        theme.set_danger(c(self.danger));
        theme.set_edge(c(t[dress::EDGE]));
        let dark = nori_look::color::luminance(t[dress::BACKGROUND]) < 0.5;
        theme.set_dark(dark);
        window.global::<WidgetPalette>().set_color_scheme(if dark { ColorScheme::Dark } else { ColorScheme::Light });
        let colors = |pick: fn(&(u32, u32)) -> u32| slint::ModelRc::new(slint::VecModel::from(self.seasons.iter().map(|s| c(pick(s))).collect::<Vec<_>>()));
        theme.set_season_pages(colors(|s| s.0));
        theme.set_season_accents(colors(|s| s.1));
        theme.set_usage_accents(slint::ModelRc::new(slint::VecModel::from(self.usage.iter().map(|&u| c(u)).collect::<Vec<_>>())));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nori_core::settings::ThemeSeason;
    use nori_look::theme::Season;

    const OCTOBER: Today = Today { month: 10, day: 19, southern: false };

    fn prefs(season: ThemeSeason, theme: ThemeMode) -> StoredPrefs {
        StoredPrefs { season, theme, ..Default::default() }
    }

    #[test]
    fn the_setting_or_the_system_decides_dark() {
        let of = |theme, system| is_dark(&prefs(ThemeSeason::Follow, theme), system);
        assert!(of(ThemeMode::Dark, false) && of(ThemeMode::Midnight, false) && !of(ThemeMode::Light, true));
        assert!(of(ThemeMode::System, true) && !of(ThemeMode::System, false));
    }

    #[test]
    fn following_wears_the_calendars_season_and_a_fixed_one_its_own() {
        let follow = palette(&prefs(ThemeSeason::Follow, ThemeMode::Dark), false, OCTOBER);
        assert_eq!(follow, Season::Autumn.palette(true));
        let winter = palette(&prefs(ThemeSeason::Winter, ThemeMode::Light), true, OCTOBER);
        assert_eq!(winter, Season::Winter.palette(false));
        // South of the equator October is spring.
        let south = palette(&prefs(ThemeSeason::Follow, ThemeMode::Dark), false, Today { southern: true, ..OCTOBER });
        assert_eq!(south, Season::Spring.palette(true));
    }

    #[test]
    fn midnight_is_a_black_page() {
        let black = plain(&Default::default(), &prefs(ThemeSeason::Autumn, ThemeMode::Midnight), false, OCTOBER);
        assert_eq!(black.page(), nori_look::color::BLACK);
        let night = plain(&Default::default(), &prefs(ThemeSeason::Autumn, ThemeMode::Dark), false, OCTOBER);
        assert_eq!(night.page(), Season::Autumn.palette(true).page);
    }

    #[test]
    fn a_plain_page_is_the_palettes() {
        let p = Season::Spring.palette(true);
        let look = plain(&Default::default(), &prefs(ThemeSeason::Spring, ThemeMode::Dark), false, OCTOBER);
        assert_eq!((look.page(), look.ink(), look.accent()), (p.page, p.ink, p.accent));
        assert_eq!(look.on, p.on);
    }

    #[test]
    fn a_cover_page_is_the_seasons_paper_dyed_with_the_cover() {
        let calculate_contrast = |a: u32, b: u32| {
            let (a, b) = (nori_look::color::luminance(a) as f64 + 0.05, nori_look::color::luminance(b) as f64 + 0.05);
            a.max(b) / a.min(b)
        };
        let prefs = prefs(ThemeSeason::Autumn, ThemeMode::Dark);
        let cover_colours = nori_look::cover::derive(&[0xFF20_5030], 1, 1, false);
        let look = cover(&Default::default(), &prefs, false, OCTOBER, &cover_colours);
        let dyed = Dye::new(cover_colours.edge, Season::Autumn.palette(false), Season::Autumn.palette(true), true).palette();
        assert_eq!((look.page(), look.ink()), (dyed.page, dyed.ink));
        assert_ne!(look.page(), Season::Autumn.palette(true).page, "the paper takes the cover's colour");
        assert_ne!(look.accent(), cover_colours.accent, "the cover's own accent is not worn");
        let reads = calculate_contrast(look.accent(), look.page());
        assert!(reads >= 4.5f64.min(calculate_contrast(look.ink(), look.page())), "accent reads at {reads:.2}");
    }

    #[test]
    fn another_appearance_or_season_is_another_paper() {
        let of = |season, theme, system_dark| papers(&prefs(season, theme), system_dark, OCTOBER);
        let day = of(ThemeSeason::Autumn, ThemeMode::Light, false);
        for (what, other) in [
            ("night", of(ThemeSeason::Autumn, ThemeMode::Dark, false)),
            ("midnight", of(ThemeSeason::Autumn, ThemeMode::Midnight, false)),
            ("the system gone dark", of(ThemeSeason::Autumn, ThemeMode::System, true)),
            ("winter", of(ThemeSeason::Winter, ThemeMode::Light, false)),
        ] {
            assert_ne!(day, other, "{what}");
        }
        assert_ne!(of(ThemeSeason::Autumn, ThemeMode::Dark, false), of(ThemeSeason::Autumn, ThemeMode::Midnight, false));
        assert_eq!(day, of(ThemeSeason::Autumn, ThemeMode::System, false), "the system's day is the app's");
    }

    #[test]
    fn midnight_wears_no_cover_colors() {
        let cover_colours = nori_look::cover::derive(&[0xFF20_5030], 1, 1, false);
        let midnight = prefs(ThemeSeason::Autumn, ThemeMode::Midnight);
        assert_eq!(cover(&Default::default(), &midnight, false, OCTOBER, &cover_colours), plain(&Default::default(), &midnight, false, OCTOBER));
    }

    #[test]
    fn a_fade_runs_from_one_page_to_the_other() {
        let light = plain(&Default::default(), &prefs(ThemeSeason::Winter, ThemeMode::Light), false, OCTOBER);
        let dark = plain(&Default::default(), &prefs(ThemeSeason::Winter, ThemeMode::Dark), false, OCTOBER);
        assert_eq!(light.towards(&dark, 0.0).page(), light.page());
        assert_eq!(light.towards(&dark, 1.0), dark);
        let half = light.towards(&dark, 0.5).page();
        assert!(nori_look::color::luminance(half) < nori_look::color::luminance(light.page()));
        assert!(nori_look::color::luminance(half) > nori_look::color::luminance(dark.page()));
    }
}
