package dev.nori.music.app

import android.Manifest
import android.content.Intent
import android.os.Build
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.viewModels
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.ui.platform.createLifecycleAwareWindowRecomposer
import androidx.activity.result.contract.ActivityResultContracts
import dev.nori.music.Nori
import dev.nori.music.downloads.ACTION_OPEN_DOWNLOADS
import androidx.lifecycle.lifecycleScope
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.map
import androidx.lifecycle.repeatOnLifecycle
import dev.nori.music.app.ui.App
import dev.nori.music.app.vm.SharedLinks
import dev.nori.music.playback.PlaybackService
import dev.nori.music.app.ui.LaunchMotion
import dev.nori.music.app.ui.DriverSide
import dev.nori.music.settings.loggedIn

/** What the activity was asked for from outside (the download notification, a launcher shortcut, a widget); App carries it out. */
sealed interface LaunchRoute {
    data object Downloads : LaunchRoute
    /** The playlist import under way, from its notification. */
    data object Import : LaunchRoute
    data object Search : LaunchRoute
    /** Back from the browser after a Support payment. */
    data object Support : LaunchRoute
    data object Player : LaunchRoute
    data object Lyrics : LaunchRoute
    data object ShuffleSongs : LaunchRoute
    data object ShuffleAlbums : LaunchRoute
    /** A page, by its route. */
    data class Page(val route: String) : LaunchRoute
    /** What a nori link names, where the library has it: playlist [id] of [source], else album [id]. */
    data class Shared(val playlist: Boolean, val id: String, val source: String?) : LaunchRoute

    companion object {
        /** A widget's [MainActivity.EXTRA_ROUTE]: "player", "lyrics" or a page's route. */
        fun ofWidget(route: String): LaunchRoute = when (route) {
            "player" -> Player
            "lyrics" -> Lyrics
            else -> Page(route)
        }
    }
}

/** A newer destination takes precedence over a share still waiting for the screen to resume. */
internal fun MutableState<LaunchRoute?>.request(route: LaunchRoute, shares: SharedLinks) {
    shares.supersede()
    value = route
}

class MainActivity : ComponentActivity() {
    /** What holds the first frame until the page it opens on is whole. */
    private val first = dev.nori.music.app.ui.FirstFrame()
    private var launchMotion: LaunchMotion? = null
    companion object {
        // A service can keep the process alive after the last activity is finished.
        private var firstActivity = true

        /** A home-screen widget's tap: [EXTRA_ROUTE] is where it goes (App's launch routes), none for the app as it was. */
        const val ACTION_WIDGET = "dev.nori.music.WIDGET"
        const val EXTRA_ROUTE = "route"
        private const val UI_ID = "nori.ui"
    }

    private var started = false

    /** This screen's id among the saved state: the one made in its place asks for its view models by it ([KeptUi]). */
    private var uiId = java.util.UUID.randomUUID().toString()
    /** The view models of the screen this one takes the place of; none on a fresh start. */
    private var kept: androidx.lifecycle.ViewModelStore? = null
    /** Being let go of while hidden (LetGo.kt): to the pages, as a change of configuration, for they come back. */
    private var lettingGo = false
    private var hidden: kotlinx.coroutines.Job? = null

    override val viewModelStore: androidx.lifecycle.ViewModelStore get() = kept ?: super.viewModelStore

    override fun isChangingConfigurations(): Boolean = lettingGo || super.isChangingConfigurations()

    override fun onSaveInstanceState(outState: Bundle) {
        super.onSaveInstanceState(outState)
        outState.putString(UI_ID, uiId)
    }

    override fun onDestroy() {
        val comesBack = lettingGo && !isFinishing
        if (comesBack) KeptUi.keep(uiId, viewModelStore) else lettingGo = false
        super.onDestroy()
        if (comesBack) {
            dev.nori.music.NoriLog.i("the screen was let go of")
            Tidy.screenGone(this)
        }
    }

    /** Out of sight: after [HIDDEN_MS] the screen is let go of, once the service keeps the process. The wait wakes nothing. */
    private fun letGoLater() {
        hidden = lifecycleScope.launch(dev.nori.music.caught) {
            kotlinx.coroutines.delay(HIDDEN_MS)
            PlaybackService.held.first { it }
            if (!letsGo(standing(serviceHolds = true))) return@launch
            lettingGo = true
            // False when Android would not: it stays as it is.
            lettingGo = releaseInstance()
        }
    }

    /**
     * Android draws the splash before the app runs, so it is told the app's own choice of light or dark, which it
     * keeps: a splash in the phone's would flash where the two differ.
     */
    private fun nightAsSet() {
        if (Build.VERSION.SDK_INT < 31) return
        lifecycleScope.launch(dev.nori.music.caught) {
            Nori.get(this@MainActivity).settings.prefs.map { it.theme }.distinctUntilChanged().collect { theme ->
                val night = when (theme) {
                    dev.nori.music.ffi.settings.ThemeMode.SYSTEM -> android.app.UiModeManager.MODE_NIGHT_AUTO
                    dev.nori.music.ffi.settings.ThemeMode.LIGHT -> android.app.UiModeManager.MODE_NIGHT_NO
                    dev.nori.music.ffi.settings.ThemeMode.DARK, dev.nori.music.ffi.settings.ThemeMode.MIDNIGHT -> android.app.UiModeManager.MODE_NIGHT_YES
                }
                dev.nori.music.logged("night") { getSystemService(android.app.UiModeManager::class.java).setApplicationNightMode(night) }
            }
        }
    }

    /** The same one App's messages come from: one per activity. */
    private val actions: dev.nori.music.app.vm.ActionsViewModel by viewModels()
    private val sharedLinks: SharedLinks by viewModels()
    private val remote: dev.nori.music.app.vm.RemoteViewModel by viewModels()
    private val askNotifications = registerForActivityResult(ActivityResultContracts.RequestPermission()) {}
    /** Refused, paired devices talk through the sync server (sync/LocalNetwork.kt). */
    private val askLocalNetwork = registerForActivityResult(ActivityResultContracts.RequestPermission()) {}
    /** What was asked for from outside; App does it and clears this. */
    private val launchRoute = androidx.compose.runtime.mutableStateOf<LaunchRoute?>(null)

    override fun onCreate(savedInstanceState: Bundle?) {
        // Before anything asks for a view model.
        val from = savedInstanceState?.getString(UI_ID)
        kept = KeptUi.take(from)
        // One opened in another app's task hands its link on to the screen that was let go of.
        if (kept == null && !inOthersTask()) KeptUi.drop()
        if (from != null) uiId = from
        if (kept != null) first.returns()
        Tidy.screenBack()
        super.onCreate(savedInstanceState)
        if (savedInstanceState == null && inOthersTask()) {
            // Gone first, or the link would be handed back to this one.
            finish()
            startActivity(Intent(intent).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP))
            return
        }
        val cold = firstActivity
        firstActivity = false
        // No system scrim behind the navigation buttons: the page already fades into its own color there, and the
        // icons follow it (SystemBarIcons).
        val bare = android.graphics.Color.TRANSPARENT
        enableEdgeToEdge(navigationBarStyle = androidx.activity.SystemBarStyle.light(bare, bare))
        // A turn of the phone dissolves the old layout into the new one rather than spinning a picture of the
        // whole screen round, bar and all. Seamless, as this
        // was, is not honoured with the status bar shown, and the system cut to black instead.
        window.attributes = window.attributes.apply { rotationAnimation = android.view.WindowManager.LayoutParams.ROTATION_ANIMATION_CROSSFADE }
        // Asked once there is music to tell of; the first run asks as it ends (SetupPages).
        if (Build.VERSION.SDK_INT >= 33 && savedInstanceState == null && Nori.get(this).settings.value.loggedIn) askNotifications.launch(Manifest.permission.POST_NOTIFICATIONS)
        // The local network, once this phone is paired; a pairing screen asks when it opens.
        if (savedInstanceState == null) lifecycleScope.launch(dev.nori.music.caught) {
            Nori.get(this@MainActivity).sync.paired.first { it }
            if (dev.nori.music.sync.LocalNetwork.wanted(this@MainActivity)) askLocalNetwork.launch(dev.nori.music.sync.LocalNetwork.PERMISSION)
        }
        // The composition runs under the app's own animation speed, not Android's: see AppMotion.
        @OptIn(androidx.compose.ui.InternalComposeUiApi::class)
        val recomposer = window.decorView.createLifecycleAwareWindowRecomposer(dev.nori.music.app.ui.AppMotion, lifecycle)
        // Only a fresh launch: a recreated activity (rotation) already went where its intent asked.
        if (savedInstanceState == null) routeOf(intent)?.let { launchRoute.request(it, sharedLinks) }
        if (savedInstanceState == null) linkOpened(intent)
        val islands = dev.nori.music.app.ui.Islands(this)
        val depth = dev.nori.music.app.ui.SheetDepth(requireNotNull(findViewById(android.R.id.content)))
        // Whether this is a TV, once for the activity's life: the screens adapt to it (LocalTv).
        val tv = dev.nori.music.isTv(this)
        if (cold && savedInstanceState == null && intent.action == Intent.ACTION_MAIN &&
            intent.flags and Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY == 0 && !DriverSide.isCar(this)) {
            launchMotion = LaunchMotion(this, tv).also { it.prepare() }
        }
        setContent(recomposer) {
            val prefs by Nori.get(this).settings.prefs.collectAsState()
            // Compose's own, a new one on every change the activity takes itself (a turn): what the localized
            // configuration is made from, so the layout follows the phone as well as the language.
            val config = androidx.compose.ui.platform.LocalConfiguration.current
            val localized = androidx.compose.runtime.remember(prefs.language, config) {
                dev.nori.music.AppLanguage.localized(this, config, prefs.language).also {
                    dev.nori.music.app.ui.Say.use(it.resources)
                    dev.nori.music.net.Failures.use(it.resources)
                }
            }
            // Keep LocalContext as MainActivity so Activity/ActivityResultRegistryOwner lookups never break;
            // override only LocalResources and LocalConfiguration for live locale switching.
            androidx.compose.runtime.CompositionLocalProvider(
                androidx.compose.ui.platform.LocalResources provides localized.resources,
                androidx.compose.ui.platform.LocalConfiguration provides localized.resources.configuration,
                dev.nori.music.app.ui.LocalIslands provides islands,
                dev.nori.music.app.ui.LocalSheetDepth provides depth,
                dev.nori.music.app.ui.LocalFirstFrame provides first,
                dev.nori.music.app.ui.LocalTv provides tv,
            ) {
                App(launchRoute)
                androidx.compose.runtime.SideEffect { first.composed() }
            }
        }
        // The first frame waits for the page it opens on to have what the device keeps for it (FirstFrame): read
        // from the device alone, never the network, so the page comes whole rather than filling in.
        window.decorView.viewTreeObserver.addOnPreDrawListener(object : android.view.ViewTreeObserver.OnPreDrawListener {
            override fun onPreDraw(): Boolean {
                if (!first.drawing()) return false
                window.decorView.viewTreeObserver.removeOnPreDrawListener(this)
                launchMotion?.firstFrame()
                return true
            }
        })
        addContentView(islands, android.widget.FrameLayout.LayoutParams(android.widget.FrameLayout.LayoutParams.MATCH_PARENT, android.widget.FrameLayout.LayoutParams.MATCH_PARENT))
        lifecycleScope.launch(dev.nori.music.caught) {
            repeatOnLifecycle(androidx.lifecycle.Lifecycle.State.RESUMED) {
                sharedLinks.deliver(::showShared)
            }
        }
        shownSignedIn()
        afterNextDraw { nightAsSet() }
    }

    /**
     * Whether another app opened a link in its own task, where singleTop doesn't reach the nori already running:
     * two would show, each with its own pages. The link goes on to nori's task.
     */
    private fun inOthersTask(): Boolean = intent.action == Intent.ACTION_VIEW && !isTaskRoot

    /** The app already running: singleTop hands the notification's intent here instead of to a new activity. */
    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        routeOf(intent)?.let { launchRoute.request(it, sharedLinks) }
        linkOpened(intent)
    }

    /**
     * A link opened from outside. A jam invite: this phone joins as a guest, and the app shows the host's
     * playback (App, LocalRules). A nori link to a song, album or playlist: its page where the open profile's
     * library has it, else what the public link it carries plays, else that link in the browser.
     */
    private fun linkOpened(intent: Intent?) {
        val link = intent?.takeIf { it.action == Intent.ACTION_VIEW }?.dataString ?: return
        if (dev.nori.music.ffi.isShareLink(link)) {
            sharedLinks.open(Nori.get(this), link)
            return
        }
        // A pairing code opened (the system camera's scan, a link): Pair a device takes it.
        if (dev.nori.music.ffi.sync.isPairingCode(link)) {
            Nori.get(this).sync.offered.value = link
            launchRoute.request(LaunchRoute.Page("pair-device"), sharedLinks)
            return
        }
        val uri = intent.data
        // The page after a Support payment. It only opens Support, which asks the service what was paid: the link
        // itself proves nothing.
        if (uri?.scheme == "nori" && uri.host == "support") {
            val offered = !BuildConfig.STORE && dev.nori.music.ffi.supportOffered() && Nori.get(this).settings.value.loggedIn
            if (offered) launchRoute.request(LaunchRoute.Support, sharedLinks)
            return
        }
        val nativeInvite = uri?.scheme == "nori" && uri.host == "jam"
        if (!nativeInvite && !dev.nori.music.ffi.remote.isInvite(link)) return
        sharedLinks.supersede()
        remote.join(link) { it?.let(actions::tell) }
    }

    private fun showShared(at: dev.nori.music.ffi.SharedAt) {
        when (at) {
            is dev.nori.music.ffi.SharedAt.Here -> launchRoute.value = LaunchRoute.Shared(at.kind == dev.nori.music.ffi.ShareKind.PLAYLIST, at.id, at.source)
            is dev.nori.music.ffi.SharedAt.Elsewhere -> {
                val shown = at.`public`?.let { runCatching { startActivity(Intent(Intent.ACTION_VIEW, android.net.Uri.parse(it)).addCategory(Intent.CATEGORY_BROWSABLE)) }.isSuccess } == true
                actions.tell(if (shown) dev.nori.music.app.ui.say.sharedInBrowser(at.name) else dev.nori.music.app.ui.say.sharedElsewhere(at.name))
            }
        }
    }

    /** What an intent from outside asks for: the download or import notification's screen, a launcher shortcut's (res/xml/shortcuts.xml) or a widget's. */
    private fun routeOf(intent: Intent?): LaunchRoute? = when (intent?.action) {
        ACTION_OPEN_DOWNLOADS -> LaunchRoute.Downloads
        dev.nori.music.data.ACTION_OPEN_IMPORT -> LaunchRoute.Import
        "dev.nori.music.SHORTCUT_SEARCH" -> LaunchRoute.Search
        "dev.nori.music.SHORTCUT_SHUFFLE_SONGS" -> LaunchRoute.ShuffleSongs
        "dev.nori.music.SHORTCUT_SHUFFLE_ALBUMS" -> LaunchRoute.ShuffleAlbums
        ACTION_WIDGET -> intent.getStringExtra(EXTRA_ROUTE)?.let(LaunchRoute::ofWidget)
        else -> null
    }

    /** The app in front follows the network, so its requests go over the one in use without asking per request (see Http.watch). */
    private val inFront = object : dev.nori.music.net.NetworkWatch.Follower<android.net.Network, android.net.NetworkCapabilities> {}

    override fun onStart() {
        hidden?.cancel()
        lettingGo = false
        // On screen: the controller the page connects is held until it leaves (onStop).
        Nori.get(this).player.shown(true)
        // Before the screen draws again: the song may have changed while it was away (see catchUp), and the
        // first frame is to show the song playing now. Until that frame is out, Android shows the last one
        // drawn before the app went; from it, the page cross-fades to the new song as it would on screen.
        Nori.get(this).player.catchUp()
        // Back from Android's "install unknown apps" page: an update waiting for it goes on.
        Nori.get(this).updates.resumed()
        super.onStart()
        Nori.get(this).remotes.appShown(true)
        Nori.get(this).http.watch.follow(inFront)
        Nori.get(this).sync.shown(true)
        Nori.get(this).downloads.shown()
        // A profile that did not open is tried again: what kept it from opening may have cleared meanwhile.
        Nori.get(this).retryOpen()
        Nori.get(this).syncWhenDue()
        afterNextDraw { startedPlugins() }
        started = true
    }

    /**
     * The bind builds the service's player on this thread, so it waits for the next frame; not for the main
     * thread to go idle, which a page's arriving items put off for most of a second.
     */
    private fun shownSignedIn() = lifecycleScope.launch(dev.nori.music.caught) {
        repeatOnLifecycle(androidx.lifecycle.Lifecycle.State.STARTED) {
            Nori.get(this@MainActivity).settings.prefs.map { it.loggedIn }.distinctUntilChanged().collect { signedIn ->
                if (signedIn) afterNextDraw { if (started && Nori.get(this@MainActivity).settings.value.loggedIn) { Nori.get(this@MainActivity).player.connect(); pickAddress(); updatePlugins(); actions.shown() } }
            }
        }
    }

    /** Runs [then] on this thread once the next frame is drawn; a first frame held for its page ([first]) once it goes out. */
    private fun afterNextDraw(then: () -> Unit) {
        val view = window.decorView
        view.viewTreeObserver.addOnPreDrawListener(object : android.view.ViewTreeObserver.OnPreDrawListener {
            override fun onPreDraw(): Boolean {
                if (first.open) {
                    view.viewTreeObserver.removeOnPreDrawListener(this)
                    view.post { dev.nori.music.surviving("after the first frame", then) }
                }
                return true
            }
        })
        view.invalidate()
    }

    /** Coming to the foreground is when the network may have changed (home Wi-Fi vs. outside). */
    private fun pickAddress() = lifecycleScope.launch(dev.nori.music.caught) { runCatching { Nori.get(this@MainActivity).chooseAddress() } }

    /** The first frame is out: a crash from here on is no startup crash for safe mode. */
    private fun startedPlugins() = lifecycleScope.launch(dev.nori.music.caught) {
        dev.nori.music.logged("plugins started") {
            val plugins = Nori.get(this@MainActivity).plugins
            plugins.started()
            plugins.appShown(true)
        }
    }

    /** Plugins update from their repos when the app comes to the front, if it is time to ask: never on a timer. */
    private fun updatePlugins() = lifecycleScope.launch(dev.nori.music.caught) { runCatching { Nori.get(this@MainActivity).plugins.updateIfDue() } }

    override fun onStop() {
        launchMotion?.stop()
        launchMotion = null
        super.onStop()
        started = false
        letGoLater()
        Nori.get(this).remotes.appShown(false)
        Nori.get(this).http.watch.leave(inFront)
        Nori.get(this).sync.shown(false)
        lifecycleScope.launch(dev.nori.music.caught) { dev.nori.music.logged("plugins: app hidden") { Nori.get(this@MainActivity).plugins.appShown(false) } }
        // The service keeps playing on its own; a controller held while hidden would keep it bound, up
        // with no card once the music stops.
        Nori.get(this).player.shown(false)
        // Leaving the app is going to the home screen: its "For you" widget shows the mixes as they are now.
        dev.nori.music.app.widget.MixesWidget.refresh(this)
        // What was written goes into the database's file (on the core's write thread).
        Nori.get(this).settings.core.checkpoint()
    }
}
