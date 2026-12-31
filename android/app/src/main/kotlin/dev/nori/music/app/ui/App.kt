package dev.nori.music.app.ui

import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester
import androidx.compose.foundation.focusGroup
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.filter
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.onStart
import androidx.lifecycle.repeatOnLifecycle
import androidx.compose.runtime.collectAsState
import android.content.Intent
import android.net.Uri
import androidx.compose.ui.platform.LocalContext
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.Surface
import androidx.compose.material3.SnackbarHostState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.material3.MaterialTheme
import androidx.compose.foundation.background
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.layout.layout
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.constrainHeight
import androidx.compose.ui.unit.constrainWidth
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.Alignment
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.widthIn
import dev.nori.music.look.CoverLook
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.draw.drawWithCache
import kotlinx.coroutines.launch
import androidx.compose.foundation.layout.calculateEndPadding
import androidx.compose.foundation.layout.calculateStartPadding
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.displayCutout
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.draw.drawWithContent
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import androidx.navigation.NavHostController
import androidx.navigation.compose.currentBackStackEntryAsState
import androidx.navigation.compose.rememberNavController
import dev.nori.music.app.vm.ActionsViewModel
import dev.nori.music.app.vm.PlayerViewModel
import dev.nori.music.app.vm.SettingsViewModel
import dev.nori.music.ffi.model.Song
import dev.nori.music.settings.loggedIn
import dev.nori.music.settings.server
import androidx.compose.foundation.layout.windowInsetsPadding

/** Plain screens sit below the status bar; album, artist and playlist pages draw under it. */
@Composable
private fun Inset(content: @Composable () -> Unit) {
    val room = pageRoom
    val density = androidx.compose.ui.platform.LocalDensity.current
    val top = with(density) { room.getTop(this).toDp() }
    val page = MaterialTheme.colorScheme.background
    val outStart = LocalPageStart.current
    val outEnd = LocalPageEnd.current
    // What scrolls up under the status bar ([underStatusBar]) fades out into the page's colour across the bar's
    // room, as a sideways row fades out under the strip beside it; below the room nothing is touched.
    androidx.compose.foundation.layout.Box(
        Modifier.drawWithCache {
            val h = top.toPx()
            val l = outStart.toPx()
            val fade = androidx.compose.ui.graphics.Brush.verticalGradient(
                0f to page, 0.4f to page.copy(alpha = 0.85f), 0.75f to page.copy(alpha = 0.35f), 1f to page.copy(alpha = 0f),
                startY = 0f, endY = h,
            )
            val area = androidx.compose.ui.geometry.Size(size.width + l + outEnd.toPx(), h)
            onDrawWithContent {
                drawContent()
                if (h > 0f) drawRect(fade, topLeft = androidx.compose.ui.geometry.Offset(-l, 0f), size = area)
            }
        }.windowInsetsPadding(room),
    ) { CompositionLocalProvider(LocalStatusRoom provides top) { content() } }
}

/**
 * The open pages' sources, as Android keeps them while the app is closed. A list, as a map comes back as a
 * plain HashMap once the process has ended, whatever it went in as.
 */
internal val PageSources = androidx.compose.runtime.saveable.listSaver<LinkedHashMap<String, String>, String>(
    save = { it.flatMap { (route, source) -> listOf(route, source) } },
    restore = { kept -> kept.chunked(2).associateTo(LinkedHashMap()) { (route, source) -> route to source } },
)

/** What the row that opened a page already knew of it ([Nav]), kept with the pages. */
class NavHints {
    internal val albums = lastFew<dev.nori.music.ffi.model.Album>()
    internal val artists = lastFew<dev.nori.music.ffi.model.Artist>()
    internal val playlists = lastFew<dev.nori.music.ffi.model.Playlist>()
    internal var filteredShelf: dev.nori.music.ffi.model.FeedShelf? = null

    private fun <T> lastFew() = object : LinkedHashMap<String, T>() {
        override fun removeEldestEntry(eldest: MutableMap.MutableEntry<String, T>?) = size > 8
    }
}

/**
 * Navigation as the screens see it; they never touch the NavController. Going anywhere puts the player
 * away first, the way an artist tapped on Apple's player drops it and opens the artist underneath.
 */
class Nav(
    private val c: NavHostController, private val sheet: PlayerSheet, private val pages: Pages,
    section: MutableState<dev.nori.music.ffi.settings.LibrarySection?>,
    /** The profile's source each open page came from, by its route (`ON_DEVICE` for a playlist of nori's own);
     * saved with the pages, which Android restores after a change of theme or font, or once it ended the app. */
    private val sources: LinkedHashMap<String, String> = LinkedHashMap(),
    private val hints: NavHints = NavHints(),
) {
    // Switching tabs pops the detail pages. Keep the library's own choices with the tab controller.
    var libraryTab by section

    /** An address with nothing in one of its places (an artist a server sent no id for) is no page: Compose throws, and nothing opens. */
    fun go(route: String) { if (sheet.isOpen) sheet.close(); dev.nori.music.logged("no page at ${route.substringBefore('/')}") { c.navigate(route) } }

    /**
     * What the row that opened an album already knew about it - name, artist, cover - kept for the page
     * to draw its header from while the album itself is on the way. The page slides in (Pages)
     * the moment it is asked for, and without this it slid in as a bare card and filled in a few frames
     * later; with it the header is there from the first frame and only the songs arrive. The last few
     * are kept, so going back and forward between albums does not lose them.
     */
    private val albums get() = hints.albums
    private val artists get() = hints.artists
    private val playlists get() = hints.playlists
    fun albumHint(id: String): dev.nori.music.ffi.model.Album? = albums[id]
    fun artistHint(id: String): dev.nori.music.ffi.model.Artist? = artists[id]
    fun playlistHint(id: String): dev.nori.music.ffi.model.Playlist? = playlists[id]

    /** The profile's source the page of [route] opens in (null: the profile's own), as it was opened. */
    fun sourceOf(route: String): String? = sources[route]

    private fun from(route: String, source: String?) {
        sources.remove(route)
        if (source != null) sources[route] = source
        while (sources.size > 64) sources.remove(sources.keys.first())
    }

    fun album(id: String, hint: dev.nori.music.ffi.model.Album? = null, source: String? = hint?.source) {
        if (hint != null) albums[id] = hint
        go("album/${Uri.encode(id)}".also { from(it, source) })
    }
    fun downloadedAlbum(id: String, hint: dev.nori.music.ffi.model.Album) {
        albums[id] = hint
        go("downloaded/${Uri.encode(id)}".also { from(it, hint.source) })
    }
    fun downloadedArtist(id: String, hint: dev.nori.music.ffi.model.Artist) {
        val key = id.ifEmpty { hint.name }
        artists[key] = hint
        go("downloaded-artist/${Uri.encode(key)}".also { from(it, hint.source) })
    }
    fun downloadedPlaylist(id: String, hint: dev.nori.music.ffi.model.Playlist) {
        playlists[id] = hint
        go("downloaded-playlist/${Uri.encode(id)}".also { from(it, dev.nori.music.ffi.playlistAt(hint)) })
    }
    fun artist(id: String, hint: dev.nori.music.ffi.model.Artist? = null, source: String? = hint?.source) {
        if (hint != null) artists[id] = hint
        go("artist/${Uri.encode(id)}".also { from(it, source) })
    }
    /** One shelf of an artist's page in full: [group] is its place among the page's shelves. */
    fun artistReleases(id: String, group: String) = go("artist/${Uri.encode(id)}/releases/$group")
    /** The same shelf of a downloaded artist, whose page's key is [key]. */
    fun downloadedReleases(key: String, group: String) = go("downloaded-artist/${Uri.encode(key)}/releases/$group")
    /** Where the playlist of [route] is kept, as it was opened. */
    fun playlistAt(route: String): dev.nori.music.ffi.PlaylistAt = when (val at = sources[route]) {
        ON_DEVICE -> dev.nori.music.ffi.PlaylistAt.Device
        else -> dev.nori.music.ffi.PlaylistAt.Source(at)
    }
    private fun from(route: String, at: dev.nori.music.ffi.PlaylistAt) = from(route, if (at is dev.nori.music.ffi.PlaylistAt.Source) at.source else ON_DEVICE)

    /** Playlist [id], kept where [hint] says (nori's own on this device, else in its source); without one, in [source]. */
    fun playlist(id: String, hint: dev.nori.music.ffi.model.Playlist? = null, source: String? = null) {
        if (hint != null) playlists[id] = hint
        go("playlist/${Uri.encode(id)}".also { from(it, hint?.let { p -> dev.nori.music.ffi.playlistAt(p) } ?: dev.nori.music.ffi.PlaylistAt.Source(source)) })
    }
    fun genre(name: String) = go("genre/${Uri.encode(name)}")
    fun decade(year: Int) = go("decade/$year")
    fun folder(id: String, source: String? = null) {
        go("folder/${Uri.encode(id)}".also { from(it, source) })
    }
    fun smart(id: String) = go("smart/${Uri.encode(id)}")
    fun mix(id: String) = go("mix/${Uri.encode(id)}")
    /** The bigger view of a home row: a [HomeRow] name or `feed-<place>`. */
    val filteredShelf: dev.nori.music.ffi.model.FeedShelf? get() = hints.filteredShelf
    fun homeRow(key: String, filtered: dev.nori.music.ffi.model.FeedShelf? = null) {
        hints.filteredShelf = filtered
        val route = if (filtered == null) key else "$key-filtered"
        go("home/${Uri.encode(route)}")
    }
    fun smartEdit(id: String) = go("smartEdit/${Uri.encode(id.ifEmpty { "new" })}")
    fun stats() = go("stats")
    /** The review of an import from [source]. */
    fun playlistImport(source: dev.nori.music.data.ImportSource) { importAsked = source; go("import") }
    /** The import under way, from its notification; the page already showing stays. */
    fun importShown() { if (sheet.isOpen) sheet.close(); if (c.currentDestination?.route != "import") { importAsked = null; go("import") } }
    /** The import [playlistImport] asked for; gone with the activity, when the import under way already has it. */
    var importAsked: dev.nori.music.data.ImportSource? = null
    /** The download queue. Asked for again while it is showing (the notification tapped), it only puts the player away. */
    fun downloads() { if (c.currentDestination?.route == "downloads") { if (sheet.isOpen) sheet.close() } else go("downloads") }
    /** A settings group, optionally landing on one row of it (from the settings search). */
    fun settingsGroup(id: String, key: String = "") = go("settings/$id?key=${Uri.encode(key)}")
    /** Opens the player, on [panel] if one is asked for. */
    fun player(panel: Panel? = null) { sheet.panelAsked = panel; sheet.open() }
    fun equalizer() = go("equalizer")
    fun plugins() = go("plugins")
    fun support() = go("support")
    /** Back from paying in the browser: the page left there stays, and looks for the payment a while. */
    fun supportReturned() {
        dev.nori.music.app.vm.SupportViewModel.returned = true
        if (c.currentDestination?.route == "support") { if (sheet.isOpen) sheet.close() } else support()
    }
    fun plugin(id: String) = go("plugins/${Uri.encode(id)}")
    fun pluginBrowser() = go("plugin-browser")
    fun pluginRepos() = go("plugin-repos")
    fun homeRows() = go("home-rows")
    /** A section the Library page has a tab for is chosen there; the others are pages of their own. */
    fun librarySection(s: dev.nori.music.ffi.settings.LibrarySection) {
        if (s.onLibraryPage()) { libraryTab = s; tab("library") } else go("library/${s.name}")
    }
    fun back() { if (sheet.isOpen) sheet.close() else pages.back() }
    /**
     * A tab always lands on that tab's own page: nothing above the tab roots survives a tab tap. A saved
     * and restored stack would put an album straight back after Home popped it, and the tab would look dead.
     */
    fun tab(route: String) {
        if (sheet.isOpen) sheet.close()
        // Already there: nothing to go to. Navigating anyway ran the page's arrival again on every tap,
        // so a tab pressed twice redrew the page it was already on.
        if (c.currentBackStackEntry?.destination?.route == route) {
            // Search tapped again on its own page asks for the keyboard; the first tap only shows the page.
            // With launchSingleTop the page is not recomposed, so nothing else would notice the tap.
            if (route == "search") searchTaps.intValue++
            return
        }
        pages.tab()
        c.navigate(route) {
            popUpTo(c.graph.startDestinationId)
            launchSingleTop = true
        }
    }
}

/** What [Nav] keeps as the source of a playlist of nori's own, which no profile's id is. */
private const val ON_DEVICE = "\u0000device"

/** Counts taps on the search tab; the search field takes focus again on each one. */
/** How long the chrome's glyphs take to stand upright after a turn of the phone: about as long as the system's dissolve. */
private const val TURN_MS = 400

private val searchTaps = androidx.compose.runtime.mutableIntStateOf(0)

@Composable
internal fun searchFocusKey(): Int = searchTaps.intValue

val LocalNav = staticCompositionLocalOf<Nav> { error("no nav") }
val LocalSongMenu = staticCompositionLocalOf<(Song) -> Unit> { {} }

/** A playlist row's song menu, with the changes the row offers ([dev.nori.music.app.vm.RowEdits]). */
val LocalSongRowMenu = staticCompositionLocalOf<(Song, dev.nori.music.app.vm.RowEdits) -> Unit> { { _, _ -> } }

/**
 * A page this version does not have: Android restores the pages open when nori was last closed, which another
 * version may have named (a Home row since retired). It gives way to the page below it.
 */
@Composable
private fun UnknownPage(controller: NavHostController, entry: androidx.navigation.NavBackStackEntry) {
    if (controller.currentBackStackEntryAsState().value == entry) LaunchedEffect(entry) { controller.popBackStack() }
}

/** The shelf of releases [entry] names; null for one of an older version, which named its place. */
private fun releaseGroup(entry: androidx.navigation.NavBackStackEntry): dev.nori.music.ffi.library.ReleaseKind? =
    entry.arguments?.getString("group").let { name -> dev.nori.music.ffi.library.ReleaseKind.entries.firstOrNull { it.name == name } }

/** The album or artist page [entry] shows, as the song menu is told it. */
private fun pageOf(entry: androidx.navigation.NavBackStackEntry?): dev.nori.music.ffi.model.PageOrigin? {
    val id = entry?.arguments?.getString("id") ?: return null
    return when (entry.destination.route) {
        "album/{id}" -> dev.nori.music.ffi.model.PageOrigin(dev.nori.music.ffi.model.OriginKind.ALBUM, id)
        "artist/{id}" -> dev.nori.music.ffi.model.PageOrigin(dev.nori.music.ffi.model.OriginKind.ARTIST, id)
        else -> null
    }
}

/** Opens an album's or playlist's card menu: play it, next or at the end of the queue. */
val LocalCardMenu = staticCompositionLocalOf<(dev.nori.music.app.vm.CardItem) -> Unit> { {} }

/** The player's own ⋯: the same song menu, with the playback-wide entries the player needs. */
val LocalPlayerMenu = staticCompositionLocalOf<(Song) -> Unit> { {} }

/** Opens the devices sheet (RemoteScreens.DevicesHost): where the music plays. */
val LocalDevices = staticCompositionLocalOf<() -> Unit> { {} }

/** Opens the devices sheet on the jam: who waits, who is in it and its settings. */
val LocalJam = staticCompositionLocalOf<() -> Unit> { {} }

/** A song's seal tapped: the favorite flipped, on the account or, where it can't keep one, on this phone. */
val LocalSealTap = staticCompositionLocalOf<(dev.nori.music.ffi.model.Song, Boolean) -> Unit> { { _, _ -> } }

/** Says one line in the app's message pill at the top ([ActionsViewModel.tell]). */
val LocalMessages = staticCompositionLocalOf<(String) -> Unit> { {} }

/**
 * What the app offers over the profile in use (the core's `profile_rules`): a jam guest's is the same app
 * over its host's library, read only, where a song played or queued is asked of the host.
 */
val LocalRules = staticCompositionLocalOf { dev.nori.music.ffi.library.profileRules(false) }

/** The member profile whose mark a cover shows, by the source id its item carries; empty where no marks show. */
val LocalSourceMarks = staticCompositionLocalOf<Map<String, dev.nori.music.ffi.settings.SavedServer>> { emptyMap() }

/** What each source of the open profile is called, by the id its items carry (null: its own). */
val LocalSourceNames = staticCompositionLocalOf<Map<String?, String>> { emptyMap() }

/**
 * The songs a jam guest asked for that the host has not decided on yet, by id: their rows say "Asked". Read
 * by the rows, so a request changes them and nothing else.
 */
val LocalAsked = staticCompositionLocalOf<androidx.compose.runtime.State<Set<String>>> { androidx.compose.runtime.mutableStateOf(emptySet()) }

/** Whether the lyrics keep the screen on (LyricsView), so burn-in protection covers them too. */
val LocalLyricsKeepOn = staticCompositionLocalOf<androidx.compose.runtime.MutableState<Boolean>> { androidx.compose.runtime.mutableStateOf(false) }

/** The view models of each session's pages, apart: another profile opened, the last one's go with its pages. */
internal class SessionPages : androidx.lifecycle.ViewModel() {
    private val stores = HashMap<Any, androidx.lifecycle.ViewModelStore>()

    fun of(session: Any) = stores.getOrPut(session) { androidx.lifecycle.ViewModelStore() }

    fun end(session: Any) { stores.remove(session)?.clear() }

    override fun onCleared() = stores.keys.toList().forEach(::end)
}

/** Where [session]'s pages keep their view models: through a change of configuration, and no longer than it shows. */
@Composable
private fun pagesOf(session: Any): androidx.lifecycle.ViewModelStore {
    val pages: SessionPages = viewModel()
    val activity = androidx.activity.compose.LocalActivity.current
    androidx.compose.runtime.DisposableEffect(session) { onDispose { if (activity?.isChangingConfigurations != true) pages.end(session) } }
    return remember(session) { pages.of(session) }
}

/**
 * [launchRoute] is what the activity was asked for from outside - a tap on the download notification, or
 * a launcher shortcut: a screen, or a shuffle to start - set on launch or on a new intent, and cleared
 * here once it has been done.
 */
/**
 * What the app's screens are built for: a new one builds them again. [unopened] is why the profile did not
 * open, shown instead of them.
 */
private data class Session(val loggedIn: Boolean, val profile: String?, val guest: Boolean, val kind: dev.nori.music.ffi.settings.ServerKind, val unopened: String?) {
    // The open pages are kept under this number: [kind]'s own is another in each process, and the pages would
    // not be found again once Android had ended the app.
    override fun hashCode() = java.util.Objects.hash(loggedIn, profile, guest, kind.javaClass.name, unopened)
}

/**
 * The settings the app's root reads, of all there are: any other one changing (a step of an equalizer slider, a
 * switch) leaves the root, and with it every page and the player, as they are.
 */
internal data class RootPrefs(
    val motion: dev.nori.music.ffi.settings.Motion, val season: dev.nori.music.ffi.settings.ThemeSeason, val theme: dev.nori.music.ffi.settings.ThemeMode,
    val activeServerId: String, val server: dev.nori.music.ffi.settings.SavedServer?,
    val hideStatusBar: List<dev.nori.music.ffi.settings.HideBarWhen>, val keepAwake: List<dev.nori.music.ffi.settings.AwakeWhen>,
    val burnInProtection: Boolean, val dimWhenIdle: dev.nori.music.ffi.settings.DimIdle, val dimLevel: dev.nori.music.ffi.settings.DimLevel,
    val controlsSide: dev.nori.music.ffi.settings.ControlsSide, val remoteControl: Boolean,
) {
    constructor(p: dev.nori.music.ffi.settings.StoredPrefs) : this(
        p.motion, p.season, p.theme, p.activeServerId, p.server, p.hideStatusBar, p.keepAwake,
        p.burnInProtection, p.dimWhenIdle, p.dimLevel, p.controlsSide, p.remoteControl,
    )

    val loggedIn get() = server != null
}

@Composable
fun App(launchRoute: androidx.compose.runtime.MutableState<dev.nori.music.app.LaunchRoute?>? = null) {
    val settings: SettingsViewModel = viewModel()
    val prefs by remember(settings) { settings.effective.map(::RootPrefs).distinctUntilChanged() }
        .collectAsStateWithLifecycle(remember(settings) { RootPrefs(settings.effective.value) })
    androidx.compose.runtime.SideEffect {
        AppMotion.reduce = prefs.motion != dev.nori.music.ffi.settings.Motion.FULL
        AppMotion.still = prefs.motion == dev.nori.music.ffi.settings.Motion.EINK
    }
    NoriTheme(prefs.season, prefs.theme, settings::look) {
        dev.nori.music.app.TestLogin(settings)
        // A persistent notice needs its own space above the page title and controls.
        val noticeRoom = remember { androidx.compose.runtime.mutableIntStateOf(0) }
        // A jam guest's profile is the same app over its host's library, started afresh on joining and on leaving.
        val guest = remember(prefs.activeServerId, prefs.server?.apiKey) { prefs.server?.apiKey?.let { dev.nori.music.ffi.remote.isGuestKey(it) } == true }
        val kind = prefs.server?.kind ?: dev.nori.music.ffi.settings.ServerKind.Subsonic
        val unopened by settings.unopened.collectAsStateWithLifecycle()
        // Sign-in fades to the app: the screens are different enough that a direction would invent a
        // relationship they do not have. Each profile starts afresh: its own screens and their view models,
        // as does one that opens after it did not.
        androidx.compose.animation.Crossfade(
            targetState = Session(prefs.loggedIn, prefs.activeServerId, guest, kind, unopened.takeIf { prefs.loggedIn }),
            modifier = if (noticeRoom.intValue == 0) Modifier else Modifier.background(MaterialTheme.colorScheme.background)
                .padding(top = with(LocalDensity.current) { noticeRoom.intValue.toDp() }),
            animationSpec = AppMotion.fadeIn(),
            label = "session",
        ) { session ->
        val (loggedIn, _, guest, kind, unopened) = session
        if (!loggedIn) {
            WelcomePages(settings, launchRoute)
            return@Crossfade
        }
        val wait by settings.profileWait.collectAsStateWithLifecycle()
        wait?.let {
            WaitingProfile(settings, it)
            return@Crossfade
        }
        unopened?.let {
            UnopenedProfile(settings, it)
            return@Crossfade
        }
        // A provider account's name (its `user`) brings its library and hearts.
        val account = prefs.server?.user.orEmpty()
        val reported by settings.reportedRules.collectAsStateWithLifecycle()
        val rules = remember(guest, kind, account, reported) { settings.rules() }
        val home = "home"
        // A guest follows the host while the app is in sight: what plays, the queue, its requests.
        val remote: dev.nori.music.app.vm.RemoteViewModel = viewModel()
        if (guest) androidx.lifecycle.compose.LifecycleResumeEffect(Unit) { remote.watch(true); onPauseOrDispose { remote.watch(false) } }
        val asked = remote.asked.collectAsStateWithLifecycle()

        val pagesKept = pagesOf(session)
        val pageNavigator = remember { PageNavigator() }
        val controller = rememberNavController(pageNavigator)
        val sheetScope = rememberCoroutineScope()
        // Whether the player was open, kept with the rest of the saved state, so an app Android put back
        // together (stopped in the background, or a change of configuration as the phone is unlocked)
        // opens on the player it was left on, from its first frame: opened a frame later, the page under
        // it showed for that frame.
        var playerWasOpen by androidx.compose.runtime.saveable.rememberSaveable { mutableStateOf(false) }
        val sheet = remember { PlayerSheet(sheetScope, startOpen = playerWasOpen) }
        // The player on its way up or down, or a cover in flight between panels, moves what islands draw.
        HoldIslandsWhileMoving(sheet)
        LaunchedEffect(sheet) {
            androidx.compose.runtime.snapshotFlow { sheet.isOpen }.collect { playerWasOpen = it }
        }
        val pages = rememberPages(controller, pageNavigator)
        val chromeFocus = remember { androidx.compose.ui.focus.FocusRequester() }
        val miniFocus = remember { androidx.compose.ui.focus.FocusRequester() }
        val onTv = LocalTv.current
        // The player covers the page, so a field on it (search) lets go of its focus: held under the player,
        // the keyboard came back over it whenever the window got its focus back (from the background, a menu).
        // A remote's or a keyboard's focus moves on to what is shown, the player or the page.
        val focusManager = androidx.compose.ui.platform.LocalFocusManager.current
        val keyboard = androidx.compose.ui.platform.LocalSoftwareKeyboardController.current
        val input = androidx.compose.ui.platform.LocalInputModeManager.current
        LaunchedEffect(sheet) {
            androidx.compose.runtime.snapshotFlow { sheet.isOpen }.collect { open ->
                // In the player it starts on play and pause, the one most pressed; without one, on the first control.
                if (input.inputMode == androidx.compose.ui.input.InputMode.Keyboard) {
                    // On a TV back on the mini player that opened it.
                    if (!open) { if (!onTv || !miniFocus.take()) pages.focus.take() }
                    else if (!sheet.play.take()) sheet.focus.take()
                }
                else if (open) focusManager.clearFocus(force = true)
                if (open) keyboard?.hide()
            }
        }
        val tabs = remember(say) {
            listOf(
                Tab("home", say.home, Iconoir.HomeSimple),
                Tab("library", say.library, Iconoir.AlbumList),
                Tab("settings", say.settings, Iconoir.Settings),
                Tab("search", say.search, Iconoir.Search),
            )
        }
        val libraryTab = androidx.compose.runtime.saveable.rememberSaveable { mutableStateOf<dev.nori.music.ffi.settings.LibrarySection?>(null) }
        val sources = androidx.compose.runtime.saveable.rememberSaveable(saver = PageSources) { LinkedHashMap() }
        val hints by rememberKept { NavHints() }
        val nav = remember(controller) { Nav(controller, sheet, pages, libraryTab, sources, hints) }
        // A jam just joined opens on it: the player, turned to the queue with the jam over it.
        if (guest) {
            var arrived by androidx.compose.runtime.saveable.rememberSaveable { mutableStateOf(false) }
            LaunchedEffect(Unit) { if (!arrived) { arrived = true; nav.player(Panel.QUEUE) } }
        }
        val actions: ActionsViewModel = viewModel()
        val player: PlayerViewModel = viewModel()
        val snackbar = remember { SnackbarHostState() }
        var menuSong by rememberKept<Song?> { null }
        var menuCard by rememberKept<dev.nori.music.app.vm.CardItem?> { null }
        var menuFromPlayer by rememberKept { false }
        var menuPage by rememberKept<dev.nori.music.ffi.model.PageOrigin?> { null }
        var menuEdits by rememberKept<dev.nori.music.app.vm.RowEdits?> { null }
        var devicesOpen by rememberKept { false }
        var devicesOnJam by rememberKept { false }
        // Said on the profile the phone went back to: the guest's page is fading out by then. Taken only
        // while this activity is started: an invite opened from another app's task left a second one
        // stopped behind it, and that one would take the note and show it unseen.
        val lifecycle = androidx.lifecycle.compose.LocalLifecycleOwner.current.lifecycle
        if (!guest) LaunchedEffect(Unit) {
            lifecycle.repeatOnLifecycle(androidx.lifecycle.Lifecycle.State.STARTED) {
                remote.ended.collect { snackbar.showSnackbar(say.jamEnded(it), withDismissAction = true) }
            }
        }
        LaunchedEffect(Unit) {
            // Latest, not in turn: showing a message suspends until it goes away, so a plain collect
            // could not even see the next one until the last had sat out its four seconds - a quick
            // favourite then unfavourite read "Added to favourites" for the whole of that. Cancelling
            // the one that is up takes it off at once and the new one replaces it.
            actions.messages.collectLatest { msg ->
                snackbar.currentSnackbarData?.dismiss()
                snackbar.showSnackbar(msg, withDismissAction = true, duration = androidx.compose.material3.SnackbarDuration.Short)
            }
        }
        // Sync kept one side of a profile: the snackbar's button takes the other.
        LaunchedEffect(Unit) {
            actions.syncOffers.collect { o ->
                val result = snackbar.showSnackbar(o.words, actionLabel = o.action, withDismissAction = true, duration = androidx.compose.material3.SnackbarDuration.Long)
                if (result == androidx.compose.material3.SnackbarResult.ActionPerformed) actions.useOther(o.id)
            }
        }
        // Headphones or a DAC connected with nothing chosen for them: the service decided (see DeviceSound);
        // this only says so - "use its AutoEQ curve?", or "using AutoEQ for X" with an undo.
        // Marked as seen only once it has been on screen; unplugging the device takes it away with it.
        val eqNotice by settings.eqNotice.collectAsStateWithLifecycle()
        LaunchedEffect(eqNotice) {
            val n = eqNotice ?: return@LaunchedEffect
            // An offer waits for an answer; a curve already applied only offers to undo it.
            val offer = n.source is dev.nori.music.ffi.devices.CurveNotice.Offer
            val result = snackbar.showSnackbar(
                n.message, actionLabel = n.action, withDismissAction = offer,
                duration = if (offer) androidx.compose.material3.SnackbarDuration.Long else androidx.compose.material3.SnackbarDuration.Short,
            )
            settings.eqNoticeShown(n)
            if (result == androidx.compose.material3.SnackbarResult.ActionPerformed) settings.eqNoticeAction(n)
        }
        val context = LocalContext.current
        // The crash that ended the app last time: its report, a new issue on GitHub, opens in the browser.
        val crash by actions.crash.collectAsStateWithLifecycle()
        LaunchedEffect(crash) {
            if (crash == null) return@LaunchedEffect
            val result = snackbar.showSnackbar(say.crashClosed, actionLabel = say.crashReport, withDismissAction = true, duration = androidx.compose.material3.SnackbarDuration.Long)
            val link = actions.crashAnswered(result == androidx.compose.material3.SnackbarResult.ActionPerformed) ?: return@LaunchedEffect
            val report = Intent(Intent.ACTION_VIEW, android.net.Uri.parse(link))
            // A browser fills the form in from the link. GitHub's app takes such links too and keeps only the title.
            val inBrowser = Intent(report).apply { selector = Intent(Intent.ACTION_VIEW, android.net.Uri.fromParts("https", "", null)).addCategory(Intent.CATEGORY_BROWSABLE) }
            if (!context.openScreen(inBrowser)) context.openScreen(report)
        }
        LaunchedEffect(Unit) {
            actions.shares.collect { url ->
                context.openScreen(Intent.createChooser(Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT, url), null))
            }
        }

        if (!guest) {
            SignInFlow(settings, kind)
            RefusedLogin(settings)
        }

        // The debug build's test bridge drives the app through this (src/debug TestDriver.kt); every
        // other build has an empty one (src/noTest), so a release carries none of it.
        dev.nori.music.app.TestDriver(controller, nav, sheet, settings, actions, player) { devicesOnJam = false; devicesOpen = true }

        // The perf build's recorder starts a new stretch when the player goes up or away. See PerfHooks.
        dev.nori.music.app.PerfHooks.recorder?.let { r ->
            LaunchedEffect(sheet, r) { androidx.compose.runtime.snapshotFlow { sheet.isOpen }.collect(r::playerOpen) }
        }

        // Read from a snapshot observer, not in composition, so a request does not recompose the app.
        if (launchRoute != null) LaunchedEffect(launchRoute, nav) {
            androidx.compose.runtime.snapshotFlow { launchRoute.value }.collect { route ->
                if (route == null) return@collect
                when (route) {
                    dev.nori.music.app.LaunchRoute.Downloads -> nav.downloads()
                    dev.nori.music.app.LaunchRoute.Import -> nav.importShown()
                    // A tab, as a tap on it: the keyboard comes up with it.
                    dev.nori.music.app.LaunchRoute.Search -> nav.tab("search")
                    dev.nori.music.app.LaunchRoute.Support -> nav.supportReturned()
                    // A widget's song: the player, or the player turned to the lyrics.
                    dev.nori.music.app.LaunchRoute.Player -> nav.player()
                    dev.nori.music.app.LaunchRoute.Lyrics -> nav.player(Panel.LYRICS)
                    dev.nori.music.app.LaunchRoute.ShuffleSongs -> actions.shuffleAll()
                    dev.nori.music.app.LaunchRoute.ShuffleAlbums -> actions.shuffleAlbums()
                    is dev.nori.music.app.LaunchRoute.Page -> nav.go(route.route)
                    is dev.nori.music.app.LaunchRoute.Shared -> if (route.playlist) nav.playlist(route.id, source = route.source) else nav.album(route.id, source = route.source)
                }
                launchRoute.value = null
            }
        }

        val lyricsKeepOn = remember { mutableStateOf(false) }
        val config = androidx.compose.ui.platform.LocalConfiguration.current
        val wide = isWide(config.screenWidthDp, config.screenHeightDp)
        // A phone on its side puts the chrome beside the page; a TV keeps it across, docked (ChromeDock) along the
        // top, where a remote starts and its words read across.
        val tv = LocalTv.current
        val side = wide && !tv
        // The bars the app has put away, set below where they are decided, read by its dialogs' windows.
        val hiddenBars = remember { mutableStateOf(HiddenBars(status = false)) }
        CompositionLocalProvider(
            LocalNav provides nav,
            LocalLyricsKeepOn provides lyricsKeepOn,
            LocalStatusRoomKept provides dev.nori.music.ffi.settings.barRoomKept(prefs.hideStatusBar, wide),
            LocalPages provides pages,
            LocalPlayerSheet provides sheet,
            LocalDownloadMarks provides rememberDownloadMarks(actions),
            LocalSongMenu provides { menuSong = it; menuFromPlayer = false; menuPage = pageOf(controller.currentBackStackEntry); menuEdits = null },
            LocalSongRowMenu provides { s, edits -> menuSong = s; menuFromPlayer = false; menuPage = pageOf(controller.currentBackStackEntry); menuEdits = edits },
            LocalCardMenu provides { menuCard = it },
            LocalPlayerMenu provides { menuSong = it; menuFromPlayer = true; menuEdits = null },
            LocalDevices provides { devicesOnJam = false; devicesOpen = true },
            LocalJam provides { devicesOnJam = true; devicesOpen = true },
            LocalSealTap provides { s, on -> actions.star(s, on) },
            LocalMessages provides actions::tell,
            LocalRules provides rules,
            LocalSourceMarks provides settings.sourceMarks.collectAsStateWithLifecycle().value,
            LocalSourceNames provides settings.sourceNames.collectAsStateWithLifecycle().value,
            LocalAsked provides asked,
            LocalEinkScreen provides (prefs.motion == dev.nori.music.ffi.settings.Motion.EINK),
            LocalHiddenBars provides hiddenBars,
        ) {
            DownloadQuestion(actions)
            ShareSheet(actions)
            RemoveDownloadsQuestion(actions)
            // After an update both may be due: the second waits until the first is answered.
            val pairNotice = remember { mutableStateOf(false) }
            AnalysisOfferQuestion(actions, waits = pairNotice.value)
            val route = controller.currentBackStackEntryAsState().value?.destination?.route
            // The tab the page on screen belongs to, which is the one that stays lit, as Apple's does: a
            // settings group, or an album opened from Home, is still inside that tab. Lit only on the tab
            // roots themselves, the icon went out the moment anything was opened. There is one back stack
            // and a tab tap rebuilds it from the start, so the page's tab is the last root shown.
            var lastTab by androidx.compose.runtime.saveable.rememberSaveable { mutableStateOf(home) }
            val onTab = route?.takeIf { r -> tabs.any { it.route == r } }
            LaunchedEffect(onTab) { if (onTab != null) lastTab = onTab }
            val tabRoute = onTab ?: lastTab
            // The chrome floats over the page rather than ending it: the page fills the window, its colour
            // reaches the bottom edge, and the list scrolls under the mini player the way Apple's does.
            // Screens keep the last row reachable by adding LocalChromeInset to their content padding.
            var chromeHeight by remember { mutableStateOf(0.dp) }
            // On its side the page is kept clear of the camera's punch hole.
            // The status bar put away where the setting says (the core's `status_bar_hidden`) - on its side out of
            // the box, where the screen is short and the page runs to the top edge. A swipe from the edge brings it
            // back for a moment, as in any full screen app.
            val barsView = androidx.compose.ui.platform.LocalView.current
            // The screen kept on where the setting says (the core's `keep_awake`), by the window's own flag, which
            // the lyrics' switch (on the view) neither sets nor clears. The charger is only watched for a setting
            // that asks about it, and only while the app is open: otherwise nothing is registered.
            val charging = rememberCharging(dev.nori.music.ffi.settings.keepAwakeWatchesCharging(prefs.keepAwake))
            val awake = remember(prefs.keepAwake, wide, charging) { dev.nori.music.ffi.settings.keepAwake(prefs.keepAwake, wide, charging) }
            androidx.compose.runtime.DisposableEffect(awake) {
                val window = (barsView.context as? android.app.Activity)?.window
                if (awake) window?.addFlags(android.view.WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
                onDispose { window?.clearFlags(android.view.WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON) }
            }
            // Burn-in protection while nori keeps the screen on: everything drifts a few dp once a minute (the
            // core's `burn_in_drift`) and after a while untouched the screen dims. The status bar can be put away
            // while it is at work (the core's `bar_hidden`).
            val protecting = prefs.burnInProtection && (awake || lyricsKeepOn.value)
            val hideBar = remember(prefs.hideStatusBar, wide, protecting) { dev.nori.music.ffi.settings.barHidden(prefs.hideStatusBar, wide, protecting) }
            val bars = remember(hideBar) { HiddenBars(hideBar) }
            androidx.compose.runtime.SideEffect { hiddenBars.value = bars }
            LaunchedEffect(bars) {
                val window = (barsView.context as? android.app.Activity)?.window ?: return@LaunchedEffect
                bars.applyTo(window, barsView)
            }
            // Read only where the layer and the dimming draw, so a move or a dim redraws and recomposes nothing.
            var drift by remember { mutableStateOf<dev.nori.music.ffi.look.Drift?>(null) }
            LaunchedEffect(protecting) {
                if (!protecting) { drift = null; return@LaunchedEffect }
                val since = System.currentTimeMillis()
                lifecycle.repeatOnLifecycle(androidx.lifecycle.Lifecycle.State.STARTED) {
                    while (true) {
                        val now = System.currentTimeMillis()
                        drift = dev.nori.music.ffi.look.drift(now, since)
                        kotlinx.coroutines.delay(dev.nori.music.ffi.look.nextMoveMs(now))
                    }
                }
            }
            val touches = remember { kotlinx.coroutines.flow.MutableSharedFlow<Unit>(extraBufferCapacity = 1, onBufferOverflow = kotlinx.coroutines.channels.BufferOverflow.DROP_OLDEST) }
            var dim by remember { androidx.compose.runtime.mutableFloatStateOf(0f) }
            LaunchedEffect(protecting, prefs.dimWhenIdle, prefs.dimLevel) {
                dim = 0f
                val after = dev.nori.music.ffi.settings.dimAfterMs(prefs.dimWhenIdle)
                if (!protecting || after == null) return@LaunchedEffect
                val amount = dev.nori.music.ffi.settings.dimAmount(prefs.dimLevel)
                lifecycle.repeatOnLifecycle(androidx.lifecycle.Lifecycle.State.STARTED) {
                    touches.onStart { emit(Unit) }.collectLatest { dim = 0f; kotlinx.coroutines.delay(after); dim = amount }
                }
            }
            // On a car's own screen the controls and the tabs go beside the driver (DriverSide), or on the side
            // chosen in Settings (the core's `controls_on_left`). A phone keeps its layout.
            val car = remember(context) { DriverSide.isCar(context) }
            val driverLeft = remember(context) { DriverSide.onLeft(context) }
            val coverAtEnd = wide && car && dev.nori.music.ffi.settings.controlsOnLeft(prefs.controlsSide, driverLeft)
            // On its side the chrome stands on the edge the phone's bottom turned to (SideChrome): the right one
            // way round, the left the other, or beside a car's driver. The camera is on the opposite side.
            val rotation = remember(config) { barsView.display?.rotation ?: android.view.Surface.ROTATION_0 }
            val chromeLeft = side && (rotation == android.view.Surface.ROTATION_270 || coverAtEnd)
            androidx.compose.runtime.SideEffect {
                sheet.edge = if (!side) SheetEdge.BOTTOM else if (chromeLeft) SheetEdge.LEFT else SheetEdge.RIGHT
            }
            var sideRoom by remember { mutableStateOf(0.dp) }
            val cutout = androidx.compose.foundation.layout.WindowInsets.displayCutout.asPaddingValues()
            // A TV keeps its pages in the dock's column; what runs sideways or bleeds still reaches the screen's edges.
            val dockRoom = if (tv) tvPageRoom(config.screenWidthDp.dp) else 0.dp
            val pageStart = if (tv) dockRoom else if (!side) 0.dp else if (chromeLeft) sideRoom else cutout.calculateStartPadding(androidx.compose.ui.unit.LayoutDirection.Ltr)
            val pageEnd = if (tv) dockRoom else if (!side) 0.dp else if (chromeLeft) cutout.calculateEndPadding(androidx.compose.ui.unit.LayoutDirection.Ltr) else sideRoom
            // A turn of the phone: the system dissolves the old layout into the new (MainActivity), the chrome is
            // laid out again where it already lay, and its glyphs turn upright from where they were.
            val turn = remember { androidx.compose.animation.core.Animatable(0f) }
            val lastRotation = remember { intArrayOf(rotation) }
            LaunchedEffect(rotation) {
                val steps = ((rotation - lastRotation[0]) % 4 + 4) % 4
                lastRotation[0] = rotation
                if (steps == 0) return@LaunchedEffect
                turn.snapTo(when (steps) { 1 -> -90f; 3 -> 90f; else -> 180f })
                if (AppMotion.reduce) turn.snapTo(0f) else turn.animateTo(0f, androidx.compose.animation.core.tween(TURN_MS, easing = androidx.compose.animation.core.FastOutSlowInEasing))
            }
            val density = androidx.compose.ui.platform.LocalDensity.current
            // One look for the chrome, cross-fading once when the page under it changes.
            val chromeLook = rememberChromeLook()
            val backdrop = rememberBackdrop()
            // This replaced a Scaffold when the chrome started floating, and with it went the two things
            // Scaffold quietly provided: something that paints the app's background (every screen was
            // showing the window's default grey, lighter than our own cards) and a content colour for
            // text that does not name one (which left titles rendering almost black).
            Surface(color = MaterialTheme.colorScheme.background, contentColor = MaterialTheme.colorScheme.onBackground) {
            Box(Modifier.fillMaxSize().onGloballyPositioned { sheet.rootSize = it.size }.then(if (protecting) Modifier.burnInProtection(touches, { drift }, { dim }) else Modifier)) {
              // Everything under the player. Once the player covers it completely it is not drawn at all (a
              // layer at zero alpha is skipped), and what ticks on the page stops (LocalPageCovered).
              CompositionLocalProvider(LocalWide provides wide, LocalCoverAtEnd provides coverAtEnd, LocalPageStart provides pageStart, LocalPageEnd provides pageEnd) {
              CoveredByPlayer(sheet) {
              Box(Modifier.fillMaxSize().graphicsLayer { alpha = if (sheet.progress.value >= 1f) 0f else 1f }.fenced { !sheet.isOpen }) {
              // The strips the camera and the chrome stand in are the app's own page; a tinted page paints them over
              // itself (HeroPage), so its colour comes and goes with the page. Painted here in the chrome's
              // colour, which follows a page on a slower fade of its own, they held the album's colour at the
              // screen's edges while the page slid away.
              if (side) {
                  val bg = MaterialTheme.colorScheme.background
                  val strip = Modifier.fillMaxHeight().drawBehind { drawRect(bg) }
                  Box(strip.width(pageStart).align(Alignment.CenterStart))
                  Box(strip.width(pageEnd).align(Alignment.CenterEnd))
              }
              // On a TV the chrome is along the top: the pages keep their room above them (pageRoom), none below.
              CompositionLocalProvider(LocalChromeInset provides if (tv) 0.dp else chromeHeight, LocalTopChrome provides if (tv) chromeHeight else 0.dp) {
              // The pages span the whole width and keep their content off the strips themselves (Page): the stack
              // clips to its own bounds while some of its changes run, and a page's colour and rows run on under the strips.
              Box(
                  Modifier.fillMaxSize()
                      // What the chrome blurs behind itself (Pill).
                      .drawsBackdrop(backdrop),
              ) {
                // One for every plugin page: an install asked for on one is the same install on the others.
                val plugins: dev.nori.music.app.vm.PluginsViewModel = viewModel()
                PageStack(controller, pages, home, pagesKept) {
                    page("home") { HomeScreen(actions, settings) }
                    page("home/{row}") { entry ->
                        val row = entry.arguments!!.getString("row")!!
                        if (row.startsWith("feed-") || dev.nori.music.ffi.settings.HomeRow.entries.any { it.name == row }) HomeRowScreen(row, actions, { UnknownPage(controller, entry) })
                        else UnknownPage(controller, entry)
                    }
                    page("search") { SearchScreen(actions) }
                    page("library") { LibraryScreen(actions) }
                    page("settings") { SettingsScreen(settings) }
                    page("settings/{id}?key={key}") { e ->
                        SettingsGroupScreen(settings, e.arguments!!.getString("id")!!, e.arguments?.getString("key").orEmpty())
                    }
                    page("equalizer") { EqualizerScreen(settings) }
                    page("pair-device") { PairDevice() }
                    page("plugins") { PluginsScreen(plugins, settings, LocalNav.current.pluginPages()) }
                    page("plugin-browser") { PluginBrowser(plugins, LocalNav.current.pluginPages()) }
                    page("plugin-repos") { PluginRepos(plugins) }
                    page("plugins/{id}") { PluginPage(plugins, settings, it.arguments!!.getString("id")!!, LocalNav.current::back) }
                    page("home-rows") { HomeRows(settings) }
                    // The places and smart playlists; a section with a chip is shown on the Library page.
                    page("library/{section}") { entry ->
                        val section = entry.arguments!!.getString("section")!!.let { name -> dev.nori.music.ffi.settings.LibrarySection.entries.firstOrNull { it.name == name } }
                        if (section != null) LibrarySectionScreen(section, actions) else UnknownPage(controller, entry)
                    }
                    page("album/{id}", inset = false) { AlbumScreen(it.arguments!!.getString("id")!!, actions) }
                    page("downloaded/{id}", inset = false) {
                        val id = it.arguments!!.getString("id")!!
                        AlbumScreen(id, actions, viewModel<dev.nori.music.app.vm.DownloadedAlbumViewModel>(), LocalNav.current.sourceOf("downloaded/${Uri.encode(id)}"))
                    }
                    page("downloaded-artist/{id}", inset = false) {
                        val key = it.arguments!!.getString("id")!!
                        val nav = LocalNav.current
                        val hint = nav.artistHint(key)
                        val artistId = hint?.id ?: key
                        val artistName = hint?.name ?: key
                        ArtistScreen(artistId, actions, viewModel<dev.nori.music.app.vm.DownloadedArtistViewModel>(), nav.sourceOf("downloaded-artist/${Uri.encode(key)}"), artistName)
                    }
                    page("downloaded-playlist/{id}", inset = false) {
                        val id = it.arguments!!.getString("id")!!
                        PlaylistScreen(id, actions, viewModel<dev.nori.music.app.vm.DownloadedPlaylistViewModel>(), LocalNav.current.playlistAt("downloaded-playlist/${Uri.encode(id)}"))
                    }
                    page("artist/{id}", inset = false) { ArtistScreen(it.arguments!!.getString("id")!!, actions) }
                    page("artist/{id}/releases/{group}") { entry ->
                        val group = releaseGroup(entry)
                        if (group != null) ArtistReleasesScreen(entry.arguments!!.getString("id")!!, group) else UnknownPage(controller, entry)
                    }
                    page("downloaded-artist/{id}/releases/{group}") { entry ->
                        val group = releaseGroup(entry)
                        if (group != null) DownloadedReleasesScreen(entry.arguments!!.getString("id")!!, group) else UnknownPage(controller, entry)
                    }
                    page("playlist/{id}", inset = false) { PlaylistScreen(it.arguments!!.getString("id")!!, actions) }
                    page("mix/{id}", inset = false) { MixScreen(it.arguments!!.getString("id")!!, actions) }
                    page("genre/{id}", inset = false) { GenreScreen(it.arguments!!.getString("id")!!, actions) }
                    page("folder/{id}") {
                        val id = it.arguments!!.getString("id")!!
                        FolderScreen(id, LocalNav.current.sourceOf("folder/${Uri.encode(id)}"), actions)
                    }
                    page("smart/{id}", inset = false) { SmartScreen(it.arguments!!.getString("id")!!, actions) }
                    page("smartEdit/{id}") { SmartEditScreen(it.arguments!!.getString("id")!!.let { i -> if (i == "new") "" else i }) }
                    page("stats") { StatsScreen(actions) }
                    if (!dev.nori.music.app.BuildConfig.STORE) page("support") { SupportScreen(viewModel()) }
                    page("perf") { dev.nori.music.app.PerfHooks.recorder?.Page() }
                    page("downloads") { DownloadsScreen(actions) }
                    page("import") { ImportScreen(LocalNav.current.importAsked, actions) }
                    page("decade/{year}", inset = false) { entry ->
                        val year = entry.arguments!!.getString("year")!!.toIntOrNull()
                        if (year != null) DecadeScreen(year, actions) else UnknownPage(controller, entry)
                    }
                }
                // A newer release, and its download and install once asked for; under the player, so the
                // player covers it. See UpdateBanner.
                UpdateBanner(settings, Modifier.align(Alignment.TopCenter).padding(start = pageStart, end = pageEnd).coversPage())
                ChangelogDialog(settings)
              }
              }
              // Upright, what runs on under the bar fades into the page's colour across the bar's room, as a row on its
              // side does under the strip the chrome stands in (bleedsToEdges); the page's colour is the chrome's look's.
              if (!side && !tv) Box(
                  Modifier.align(Alignment.BottomCenter).fillMaxWidth().height(chromeHeight + EDGE_REACH).coversPage().drawBehind {
                      val reach = EDGE_REACH.toPx()
                      val fade = edgeFade(chromeLook.color(CoverLook.CHROME_PAGE), size.height - reach, reach)
                      drawRect(androidx.compose.ui.graphics.Brush.verticalGradient(*fade, startY = 0f, endY = size.height))
                  },
              )
              Box(
                  Modifier.align(if (tv) Alignment.TopCenter else Alignment.BottomCenter).padding(start = pageStart, end = pageEnd).coversPage()
                      .onGloballyPositioned { chromeHeight = with(density) { it.size.height.toDp() } }
                      .then(if (side) Modifier else Modifier.keepsTouches())
                      // Up from it goes into the page, whose rows run on under it (down from it, on a TV's top bar);
                      // Back on a tab's own page comes back to it (ChromeBack).
                      .focusProperties { if (tv) down = pages.focus else up = pages.focus }.focusRequester(chromeFocus),
              ) {
                  // The now playing bar has a heart now, and it reads the stars the user has just
                  // changed from here like every other one. Outside this, it saw only the server's
                  // answer, so a tap on it changed nothing until the song came round again.
                  CompositionLocalProvider(LocalBackdrop provides backdrop, LocalGlyphTurn provides { turn.value }, LocalTabFocus provides pages.tab, LocalMiniFocus provides miniFocus) {
                      BottomChrome(player, actions, nav::player, tabRoute, tabs, nav::tab, chromeLook, below = !side)
                  }
              }
              if (side) CompositionLocalProvider(LocalGlyphTurn provides { turn.value }) {
                  SideChrome(
                      player, actions, nav::player, tabRoute, tabs, nav::tab, chromeLook, chromeLeft,
                      Modifier.align(if (chromeLeft) Alignment.CenterStart else Alignment.CenterEnd).coversPage()
                          // A page's rows run on under the chrome, so none lies wholly beside it for a remote to find.
                          .focusProperties { if (chromeLeft) right = pages.focus else left = pages.focus }
                          .onGloballyPositioned { sideRoom = with(density) { it.size.width.toDp() } }.keepsTouches(),
                  )
              }
              }
              }
              PlayerLayer(sheet) { CompositionLocalProvider(LocalDrifting provides protecting) { PlayerScreen(player, actions) } }
              }
              // Top: less in the way of the now-playing bar.
              Column(
                  Modifier.align(Alignment.TopCenter).windowInsetsPadding(pageRoom).padding(top = 8.dp, start = 12.dp, end = 12.dp).coversPage(),
                  verticalArrangement = Arrangement.spacedBy(8.dp), horizontalAlignment = Alignment.CenterHorizontally,
              ) {
              JamCalls(chromeLook)
              // Swipe or the X dismisses.
              SnackbarHost(snackbar) { data ->
                  // Dismiss on release. onDismiss waits for the swipe animation to settle.
                  @Suppress("DEPRECATION")
                  val dismiss = androidx.compose.material3.rememberSwipeToDismissBoxState(
                      confirmValueChange = {
                          if (it != androidx.compose.material3.SwipeToDismissBoxValue.Settled) {
                              data.dismiss()
                              true
                          } else false
                      },
                  )
                  androidx.compose.material3.SwipeToDismissBox(
                      state = dismiss,
                      backgroundContent = {},
                      enableDismissFromStartToEnd = true,
                      enableDismissFromEndToStart = true,
                  ) {
                      val v = data.visuals
                      Box(Modifier.fillMaxWidth(), contentAlignment = Alignment.Center) {
                          MessagePill(
                              v.message, chromeLook, Modifier.widthIn(max = 560.dp), maxLines = 3,
                              action = v.actionLabel, onAction = data::performAction,
                              onDismiss = if (v.withDismissAction) data::dismiss else null,
                          )
                      }
                  }
              }
              }
            }
            EdgeBack(pages, sheet)
            if (tv) {
                ChromeBack(pages, sheet, chromeFocus)
                // A remote starts on the bar along the top: where to go and what plays are a press or two away.
                LaunchedEffect(chromeFocus) { androidx.compose.runtime.withFrameNanos { }; chromeFocus.take() }
            }
            SheetBack(sheet)
            SelectionBack(actions, sheet, controller)
            // The rest of the welcome once a profile is in, then the first run's questions, over the app opening under them.
            if (settings.welcome.collectAsStateWithLifecycle().value.page != dev.nori.music.ffi.WelcomePage.Picking) WelcomePages(settings)
            settings.setup.collectAsStateWithLifecycle().value?.let { SetupPages(settings, it) }
            }
            SongMenu(menuSong, actions, onDismiss = { menuSong = null }, player = player.takeIf { menuFromPlayer }, page = menuPage.takeUnless { menuFromPlayer }, edits = menuEdits.takeUnless { menuFromPlayer })
            CardMenu(menuCard, actions, onDismiss = { menuCard = null })
            DevicesHost(devicesOpen, devicesOnJam) { devicesOpen = false }
            SyncUpgradeHost(settings, pairNotice, waits = actions.analysisOffer.collectAsStateWithLifecycle().value != null) { nav.go("pair-device") }
            // A jam that would not start says so, whichever menu started it.
            if (prefs.remoteControl && rules.remote) JamFailures(actions)
            LaunchedEffect(settings) { settings.profilesUnsaved.collect { actions.tell(it) } }
        }
        }
        PairingHost(settings)
        StandingNotice(settings, noticeRoom)
    }
}

/**
 * nori's data was found damaged at start and repaired (or is kept in memory for the run), or else another
 * device unpaired this one. Keep [room] above the page, including during setup, until dismissed.
 */
@Composable
private fun StandingNotice(settings: SettingsViewModel, room: androidx.compose.runtime.MutableIntState) {
    val repair by settings.repair.collectAsStateWithLifecycle()
    val unpaired by settings.unpaired.collectAsStateWithLifecycle()
    val r = repair
    val by = unpaired
    val notice = when {
        r != null -> say.repaired(r) to settings::repairShown
        by != null -> say.syncEvent(dev.nori.music.ffi.sync.SyncEvent.Unpaired(by)) to settings::unpairedShown
        else -> null
    }
    if (notice == null) {
        room.intValue = 0
        return
    }
    val gap = with(LocalDensity.current) { 8.dp.roundToPx() }
    Box(
        Modifier.fillMaxSize().windowInsetsPadding(statusBarRoom).padding(top = 8.dp, start = 12.dp, end = 12.dp),
        contentAlignment = Alignment.TopCenter,
    ) {
        MessagePill(
            notice.first, rememberChromeLook(),
            Modifier.widthIn(max = 560.dp).onGloballyPositioned { room.intValue = it.size.height + gap }.testTag("standing-notice"),
            maxLines = Int.MAX_VALUE, onDismiss = notice.second,
        )
    }
}

/**
 * The player on its way up or down, or a cover in flight between panels, moves what islands draw. Read in
 * a scope of its own: read where the app is put together, the sheet starting or stopping recomposed all of it,
 * on the first frame of every move.
 */
@Composable
private fun HoldIslandsWhileMoving(sheet: PlayerSheet) {
    val moving by remember(sheet) { androidx.compose.runtime.derivedStateOf { sheet.progress.value > 0f && sheet.progress.value < 1f || sheet.panelFlight } }
    HoldIslands(moving)
}

/** [content] told whether the open player covers it ([LocalPageCovered]), from a scope of its own, as above. */
@Composable
private fun CoveredByPlayer(sheet: PlayerSheet, content: @Composable () -> Unit) {
    val covered by remember(sheet) { androidx.compose.runtime.derivedStateOf { sheet.covers } }
    CompositionLocalProvider(LocalPageCovered provides covered, content = content)
}

/**
 * Back puts the player away while it is up. Registered after the pages' own (EdgeBack), so it goes first; and
 * its own small scope, so the sheet opening and closing recomposes this and not the whole app.
 */
@Composable
private fun SheetBack(sheet: PlayerSheet) {
    // With the back gesture the sheet sinks a little with the finger, the way a page does, and goes
    // on down if the gesture is let go, or back up if it is called off.
    androidx.activity.compose.PredictiveBackHandler(sheet.restsOpen) { events ->
        try {
            dev.nori.music.logged("back failed") { events.collect { sheet.backBy(it.progress) } }
            sheet.close()
        } catch (e: kotlinx.coroutines.CancellationException) {
            sheet.open()
            throw e
        }
    }
}

/**
 * On a TV, Back on a tab's own page takes the remote down to the chrome first, a page's length below; Back
 * from there goes on as it would. Registered after the pages' own (EdgeBack), so it goes first.
 */
@Composable
private fun ChromeBack(pages: Pages, sheet: PlayerSheet, chrome: androidx.compose.ui.focus.FocusRequester) {
    val stack by pages.navigator.backStack.collectAsState()
    val root = stack.lastOrNull()?.destination?.route in Pages.ROOTS
    // On a TV it lands on the page's tab, as up off the page does (the tab is only there on a TV).
    androidx.activity.compose.BackHandler(root && pages.focused && !sheet.restsOpen) {
        if (!pages.tab.take()) chrome.take()
    }
}

/**
 * Back while songs are selected lets go of them and stays on the page; registered after the pages'
 * own, so it goes first. Not while the player is up: back puts the player away first. And any change of
 * page - back, a tap, a tab, a link - ends the selection, so the bar never outlives the list it was for.
 */
@Composable
private fun SelectionBack(actions: ActionsViewModel, sheet: PlayerSheet, controller: NavHostController) {
    val selecting by remember(actions) { actions.selection.map { it.isNotEmpty() }.distinctUntilChanged() }.collectAsState(actions.selection.value.isNotEmpty())
    androidx.activity.compose.BackHandler(selecting && !sheet.restsOpen) { actions.backFromSelection() }
    LaunchedEffect(controller, actions) { controller.currentBackStackEntryFlow.collect { actions.onPage(it.id) } }
}

/**
 * One route of the app. [inset] puts plain screens below the status bar; album, artist and playlist pages
 * draw under it.
 */
private fun androidx.navigation.NavGraphBuilder.page(
    route: String, inset: Boolean = true,
    content: @Composable (androidx.navigation.NavBackStackEntry) -> Unit,
) = addPage(route) { entry -> if (inset) Inset { content(entry) } else content(entry) }

/**
 * A remote's D-pad or a keyboard moves into this part of the screen only while [open]: the player put away
 * is still composed below the window, and the page under an open player is still there.
 */
private fun Modifier.fenced(open: () -> Boolean): Modifier =
    focusProperties { onEnter = { if (!open()) cancelFocusChange() } }.focusGroup()

/**
 * The player overlay over everything else, parked offscreen when closed and at root coordinates while
 * open or moving. The page behind dims softly as the player opens; wash, floating cover, and controls
 * each animate in the draw phase inside [PlayerScreen] so a drag recomposes nothing.
 */
@Composable
private fun PlayerLayer(sheet: PlayerSheet, content: @Composable () -> Unit) {
    val shown by remember { androidx.compose.runtime.derivedStateOf { sheet.shown } }
    // Built once the app's first frame is drawn and the main thread has nothing else to do, and kept:
    // opening the player then only moves it. An open before that builds it.
    val warm = rememberIdle(Unit)
    if (!shown && !warm) return
    if (shown) Box(
        Modifier.fillMaxSize().drawBehind {
            drawRect(androidx.compose.ui.graphics.Color.Black.copy(alpha = 0.45f * sheet.progress.value))
        },
    )
    Box(
        Modifier.fillMaxSize().graphicsLayer {
            // Put away, it is parked a whole screen below the bottom edge: nothing drawn, and nothing to
            // catch a touch meant for the mini player (a transparent layer would still be hit).
            val parked = sheet.progress.value == 0f && sheet.progress.targetValue == 0f
            translationY = if (parked) sheet.rootSize.height * 2f + 1f else 0f
            alpha = if (parked) 0f else 1f
        }
            // The player is a page, not a pane of glass. Only its buttons and gestures listened, so a
            // tap anywhere else on it - between the lyrics, beside the artwork - fell through to what
            // is underneath: the list the player was opened from, playing a song nobody could see.
            // Being hit at all is enough to keep a touch here; nothing is consumed, so every control
            // inside works as before.
            .pointerInput(Unit) { awaitPointerEventScope { while (true) awaitPointerEvent() } }
            .focusRequester(sheet.focus).fenced { sheet.isOpen },
    ) {
        CompositionLocalProvider(LocalChromeInset provides 0.dp, LocalTopChrome provides 0.dp, LocalPlayerShown provides shown) { content() }
    }
}

/**
 * Whether the phone is charging, kept up to date from the system's power broadcasts while [watch] is true;
 * false, and nothing registered, while it is not.
 */
@Composable
private fun rememberCharging(watch: Boolean): Boolean {
    val context = androidx.compose.ui.platform.LocalContext.current
    var charging by remember { mutableStateOf(false) }
    androidx.compose.runtime.DisposableEffect(watch) {
        if (!watch) { charging = false; return@DisposableEffect onDispose {} }
        // The battery's last state is sticky, so it is read on registering; the plug's two broadcasts then move it.
        val now = context.registerReceiver(null, android.content.IntentFilter(android.content.Intent.ACTION_BATTERY_CHANGED))
        charging = (now?.getIntExtra(android.os.BatteryManager.EXTRA_PLUGGED, 0) ?: 0) != 0
        val receiver = object : android.content.BroadcastReceiver() {
            override fun onReceive(c: android.content.Context, intent: android.content.Intent) {
                charging = intent.action == android.content.Intent.ACTION_POWER_CONNECTED
            }
        }
        val filter = android.content.IntentFilter().apply {
            addAction(android.content.Intent.ACTION_POWER_CONNECTED)
            addAction(android.content.Intent.ACTION_POWER_DISCONNECTED)
        }
        androidx.core.content.ContextCompat.registerReceiver(context, receiver, filter, androidx.core.content.ContextCompat.RECEIVER_NOT_EXPORTED)
        onDispose { context.unregisterReceiver(receiver) }
    }
    return charging
}

/** Burn-in protection moves the screen ([burnInProtection]): what runs to its edges reaches past them ([bleed]). */
val LocalDrifting = androidx.compose.runtime.compositionLocalOf { false }

/**
 * Laid out the core's burn-in reach past every side while the screen drifts ([LocalDrifting]), taking the room
 * it would otherwise: something drawn to the screen's edges never leaves one bare as the screen moves.
 */
@Composable
fun Modifier.bleed(): Modifier {
    if (!LocalDrifting.current) return this
    return layout { measurable, constraints ->
        val r = stage.burnInReachDp.dp.roundToPx()
        val grown = constraints.copy(
            minWidth = constraints.minWidth + 2 * r, maxWidth = if (constraints.hasBoundedWidth) constraints.maxWidth + 2 * r else constraints.maxWidth,
            minHeight = constraints.minHeight + 2 * r, maxHeight = if (constraints.hasBoundedHeight) constraints.maxHeight + 2 * r else constraints.maxHeight,
        )
        val p = measurable.measure(grown)
        layout(constraints.constrainWidth(p.width - 2 * r), constraints.constrainHeight(p.height - 2 * r)) { p.place(-r, -r) }
    }
}

/**
 * Burn-in protection over the whole app: what is drawn moves by [drift], a few dp, the app's own background
 * showing at the edge it leaves; [dim] darkens it, and every touch or lift is told to [touches] without
 * being taken from what it lands on.
 */
private fun Modifier.burnInProtection(
    touches: kotlinx.coroutines.flow.MutableSharedFlow<Unit>,
    drift: () -> dev.nori.music.ffi.look.Drift?,
    dim: () -> Float,
): Modifier = this
    .pointerInput(touches) {
        awaitPointerEventScope {
            while (true) {
                val e = awaitPointerEvent(androidx.compose.ui.input.pointer.PointerEventPass.Initial)
                if (e.type == androidx.compose.ui.input.pointer.PointerEventType.Press || e.type == androidx.compose.ui.input.pointer.PointerEventType.Release) touches.tryEmit(Unit)
            }
        }
    }
    .drawWithContent {
        drawContent()
        val d = dim()
        if (d > 0f) drawRect(Color.Black, alpha = d)
    }
    .graphicsLayer {
        val d = drift() ?: return@graphicsLayer
        translationX = d.xDp.dp.toPx()
        translationY = d.yDp.dp.toPx()
    }

/** Downloads go only after a yes: they would have to be fetched again. */
@Composable
private fun RemoveDownloadsQuestion(actions: ActionsViewModel) {
    val ids by actions.removal.collectAsStateWithLifecycle()
    NoriDialog(ids, { actions.removeAsked(false) }) { asked ->
        AlertCard(
            title = { androidx.compose.material3.Text(say.removeDownloadsTitle(asked.size)) },
            text = { androidx.compose.material3.Text(say.removeDownloadsText(asked.size)) },
            confirmButton = { TextAction(say.remove, { actions.removeAsked(true) }, destructive = true) },
            dismissButton = { TextAction(say.cancel, { actions.removeAsked(false) }) },
        )
    }
}

/**
 * Downloaded songs offered an analysis: why, then how long it takes and what it costs as two facts on a
 * plate a step up from the card, its corners concentric with the card's.
 */
@Composable
private fun AnalysisOfferQuestion(actions: ActionsViewModel, waits: Boolean) {
    val offer by actions.analysisOffer.collectAsStateWithLifecycle()
    NoriDialog(offer.takeUnless { waits }, { actions.answerAnalysis(false) }) { o ->
        val scheme = androidx.compose.material3.MaterialTheme.colorScheme
        AlertCard(
            title = { androidx.compose.material3.Text(say.analysisOfferTitle(o.songs.toInt())) },
            text = {
                androidx.compose.foundation.layout.Column {
                    androidx.compose.material3.Text(say.analysisOfferWhy(o.reason))
                    androidx.compose.material3.Surface(
                        Modifier.padding(top = 16.dp).fillMaxWidth(),
                        shape = androidx.compose.foundation.shape.RoundedCornerShape(Radius.sheet - 20.dp),
                        color = scheme.surfaceContainerHigh, contentColor = scheme.onSurface, border = hairlineBorder(),
                    ) {
                        androidx.compose.foundation.layout.Column {
                            GroupRow(say.analysisOfferTime, value = say.analysisOfferMinutes(o.minutes.toInt()), minHeight = 44.dp, divider = o.heavy)
                            if (o.heavy) GroupRow(say.analysisOfferBattery, subtitle = say.analysisOfferCharging, value = say.analysisOfferBatteryCost, minHeight = 44.dp, divider = false)
                        }
                    }
                }
            },
            confirmButton = { TextAction(say.analysisOfferYes, { actions.answerAnalysis(true) }) },
            dismissButton = { TextAction(say.analysisOfferNo, { actions.answerAnalysis(false) }) },
        )
    }
}

/** Songs asked for that are many, big, or would come over mobile data download only after a yes. */
@Composable
private fun DownloadQuestion(actions: ActionsViewModel) {
    val asked by actions.downloadQuestion.collectAsStateWithLifecycle()
    NoriDialog(asked, { actions.downloadAnswered(false) }) { q ->
        AlertCard(
            title = {
                androidx.compose.material3.Text(
                    q.ask?.let { say.downloadAskTitle(it.songs.toInt()) } ?: words(dev.nori.music.app.R.string.download_mobile_title),
                )
            },
            text = { androidx.compose.material3.Text(say.downloadAskText(q.ask, q.mobile)) },
            confirmButton = { TextAction(words(dev.nori.music.app.R.string.download_mobile_yes), { actions.downloadAnswered(true) }, Modifier.testTag("download-ask-yes")) },
            dismissButton = { TextAction(words(dev.nori.music.app.R.string.cancel), { actions.downloadAnswered(false) }) },
        )
    }
}
