package dev.nori.music.app.ui

import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.ui.draw.drawBehind
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.material3.ColorScheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.toArgb
import dev.nori.music.ffi.look.Palette
import dev.nori.music.ffi.settings.ThemeSeason
import dev.nori.music.ffi.settings.StoredPrefs
import dev.nori.music.ffi.settings.ThemeMode

/**
 * The season's theme (nori_look::theme): its palette in light, dark or Midnight black, the calendar's on the
 * day when it follows the seasons. The date is read again each time the app comes back to the front, so a
 * season comes in on its own day without anything waiting for midnight. A plugin may give a season of
 * its own ([look], asked off the main thread; null keeps the season's).
 */
@Composable
fun NoriTheme(season: ThemeSeason, theme: ThemeMode, look: suspend (Palette, Boolean) -> Palette? = { _, _ -> null }, content: @Composable () -> Unit) {
    val system = isSystemInDarkTheme()
    // Light, dark or the phone's: the core's rule (nori_look::theme::is_dark), the same for every screen.
    val dark = remember(theme, system) { dev.nori.music.ffi.settings.themeIsDark(theme, system) }
    var today by remember { mutableStateOf(Today.now()) }
    androidx.lifecycle.compose.LifecycleResumeEffect(Unit) {
        Today.now().let { if (it != today) today = it }
        onPauseOrDispose {}
    }
    var worn by rememberKept<Palette?>(dark, season, theme, today) { null }
    LaunchedEffect(dark, season, theme, today) { worn = look(paletteOf(season, theme, dark, today), dark) }
    val scheme = remember(dark, season, theme, today, worn) { schemeOf(season, theme, dark, today, worn) }
    val papers = remember(season, theme, dark, today) {
        Papers(paletteOf(season, theme, false, today), paletteOf(season, theme, true, today), dark, dev.nori.music.ffi.settings.coversTintPages(theme))
    }
    // Everything dressed in the theme's own colors - the plates behind the buttons, the chrome, the
    // status bar - worked out once per scheme in Rust (nori_look::dress) and only looked up after.
    val dressed = remember(scheme) { FixedLook(plainLook(scheme)) }
    val systemDensity = androidx.compose.ui.platform.LocalDensity.current
    // The shorter side, not the width: the same in both orientations, so text keeps its size on a turn.
    val widthDp = androidx.compose.ui.platform.LocalConfiguration.current.smallestScreenWidthDp
    // dp and sp both follow the scale, so every size keeps its proportion to the screen; Android's font
    // scale is left as it is, that one is the reader's.
    val density = remember(systemDensity, widthDp) {
        val scale = uiScale(widthDp)
        if (scale == 1f) systemDensity else androidx.compose.ui.unit.Density(systemDensity.density * scale, systemDensity.fontScale)
    }
    val statusBar = remember { StatusBarLooks() }
    androidx.compose.runtime.SideEffect { statusBar.app = dressed }
    androidx.compose.runtime.CompositionLocalProvider(
        androidx.compose.ui.platform.LocalDensity provides density, LocalLook provides dressed, LocalPapers provides papers,
        LocalStatusBarLooks provides statusBar,
        androidx.compose.material3.LocalRippleConfiguration provides FocusShown,
    ) {
        // The status bar's icons follow the theme, not the system's dark mode the window was started in.
        StatusBarIconsFollow(statusBar)
        MaterialTheme(colorScheme = scheme, typography = NoriTypography, content = content)
    }
}

/**
 * What a remote's D-pad or a keyboard has focused is washed in ink strongly enough to find from a sofa;
 * Material's own wash is a tenth. A touch focuses nothing, so a phone draws as before: the other strengths
 * are Material's.
 */
private val FocusShown = ripple(FOCUS_WASH)

/** For controls that draw a remote's focus themselves (the player's transport on a TV): no focus wash of Material's. */
val FocusDrawnApart = ripple(0f)

// Keep the exact focus opacity for TV remotes, including zero on controls that draw their own.
@OptIn(androidx.compose.material3.ExperimentalMaterial3Api::class)
@Suppress("DEPRECATION")
private fun ripple(focused: Float) = androidx.compose.material3.RippleConfiguration(
    rippleAlpha = androidx.compose.material.ripple.RippleAlpha(draggedAlpha = 0.16f, focusedAlpha = focused, hoveredAlpha = 0.08f, pressedAlpha = 0.10f),
)

private const val FOCUS_WASH = 0.26f

/** The same wash for a control that draws its own press and so takes no ripple (a tab): under its content, inside its clip. */
@Composable
fun androidx.compose.ui.Modifier.focusShown(source: androidx.compose.foundation.interaction.InteractionSource, ink: androidx.compose.ui.graphics.Color): androidx.compose.ui.Modifier {
    val focused by source.collectIsFocusedAsState()
    return if (focused) drawBehind { drawRect(ink, alpha = FOCUS_WASH) } else this
}

/** The day the theme is worn on, and which half of the world it is in (the seasons are the other way round in the south). */
data class Today(val month: Int, val day: Int, val southern: Boolean) {
    companion object {
        fun now(): Today {
            val d = java.time.LocalDate.now()
            return Today(d.monthValue, d.dayOfMonth, dev.nori.music.ffi.look.southern(java.util.TimeZone.getDefault().id))
        }
    }
}

/** The season's palette on [today], the calendar's when following (the core's `season_palette`). */
internal fun paletteOf(season: ThemeSeason, theme: ThemeMode, dark: Boolean, today: Today): Palette =
    dev.nori.music.ffi.settings.seasonPalette(season, theme, dark, today.month.toUInt(), today.day.toUInt(), today.southern)

/** The theme's accent for a light page and for a dark one, for the widgets' covers (nori_look::dress::accented). */
@androidx.compose.runtime.Immutable
data class Accents(val light: Int, val dark: Int)

/** The season's light and dark papers and whether the theme is dark: what a cover's page is dyed on (`Dye`). */
@androidx.compose.runtime.Immutable
data class Papers(val light: Palette, val dark: Palette, val darkTheme: Boolean, val coversTint: Boolean) {
    /** Light then dark, each page, surface, ink, accent, on: how `CoverLook.dyed` takes them. */
    val table = intArrayOf(
        light.page.toInt(), light.surface.toInt(), light.ink.toInt(), light.accent.toInt(), light.on.toInt(),
        dark.page.toInt(), dark.surface.toInt(), dark.ink.toInt(), dark.accent.toInt(), dark.on.toInt(),
    )
}

val LocalPapers = staticCompositionLocalOf<Papers> { error("no NoriTheme") }

fun accentsOf(prefs: StoredPrefs, today: Today = Today.now()): Accents =
    Accents(paletteOf(prefs.season, prefs.theme, false, today).accent.toInt(), paletteOf(prefs.season, prefs.theme, true, today).accent.toInt())

/** The scheme the app wears, from the season's palette or [worn] in its place. Outside composition too, for the home-screen widgets. */
fun schemeOf(season: ThemeSeason, theme: ThemeMode, dark: Boolean, today: Today = Today.now(), worn: Palette? = null): ColorScheme {
    val r = dev.nori.music.ffi.look.roles(worn ?: paletteOf(season, theme, dark, today))
    fun c(v: UInt) = Color(v.toInt())
    val bg = c(r.background)
    val ink = c(r.onBackground)
    val base = if (dark) darkColorScheme() else lightColorScheme()
    return base.copy(
        background = bg, onBackground = ink, surface = bg, onSurface = ink, onSurfaceVariant = c(r.onSurfaceVariant),
        primary = c(r.primary), onPrimary = c(r.onPrimary), primaryContainer = c(r.primaryContainer), onPrimaryContainer = c(r.onPrimaryContainer),
        secondary = c(r.secondary), onSecondary = c(r.onSecondary), secondaryContainer = c(r.secondaryContainer), onSecondaryContainer = ink,
        tertiary = c(r.primary), onTertiary = c(r.onPrimary), inversePrimary = c(r.primary),
        surfaceVariant = c(r.surfaceVariant), outline = c(r.outline), outlineVariant = c(r.outlineVariant),
        surfaceDim = bg, surfaceBright = c(r.container), inverseSurface = ink, inverseOnSurface = bg,
        surfaceContainerLowest = c(r.containerLowest), surfaceContainerLow = c(r.containerLow), surfaceContainer = c(r.container),
        surfaceContainerHigh = c(r.containerHigh), surfaceContainerHighest = c(r.containerHighest), surfaceTint = Color.Transparent,
    )
}

/** Everything dressed in [scheme]'s own colours (nori_look::dress), as the core lays a look out. */
fun plainLook(scheme: ColorScheme): IntArray = dev.nori.music.look.CoverLook.plain(
    intArrayOf(
        scheme.background.toArgb(), scheme.onSurface.toArgb(), scheme.onSurfaceVariant.toArgb(), scheme.primary.toArgb(),
        scheme.onPrimary.toArgb(), scheme.surfaceVariant.toArgb(), scheme.surfaceContainer.toArgb(),
        scheme.surfaceContainerHigh.toArgb(), scheme.secondaryContainer.toArgb(), scheme.outlineVariant.toArgb(),
    ),
)

/** Every size in the app was measured as a share of the width of a phone this many dp wide. */
private const val REFERENCE_WIDTH_DP = 411f

/**
 * How big the interface is drawn: laid out as if the screen were at least [REFERENCE_WIDTH_DP] wide, so a
 * phone set to a large display size (one measured at 358 dp draws everything a seventh larger) keeps the
 * proportions; it only ever shrinks, never below three quarters. A phone's rule, about Android's display
 * size: a desktop window has no such setting to undo.
 */
fun uiScale(screenWidthDp: Int): Float =
    if (screenWidthDp <= 0) 1f else (screenWidthDp / REFERENCE_WIDTH_DP).coerceIn(0.75f, 1f)
