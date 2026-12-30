package dev.nori.music.plugins

import dev.nori.music.NoriLog
import dev.nori.music.ffi.Kinds
import dev.nori.music.ffi.ProviderInfo
import dev.nori.music.ffi.settings.ServerKind
import dev.nori.music.settings.Settings
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.withContext
import dev.nori.music.ffi.plugins.Cast
import dev.nori.music.ffi.plugins.CastTarget
import dev.nori.music.ffi.plugins.CastButton
import dev.nori.music.ffi.plugins.Client
import dev.nori.music.ffi.plugins.PluginCard
import dev.nori.music.ffi.plugins.Updated
import dev.nori.music.ffi.plugins.Version
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.SharedFlow
import dev.nori.music.ffi.plugins.Offer
import dev.nori.music.ffi.plugins.Offers
import dev.nori.music.ffi.plugins.ReadmeBlock
import dev.nori.music.ffi.plugins.InfoGroup
import dev.nori.music.ffi.plugins.Artwork
import dev.nori.music.ffi.plugins.ItemKind
import dev.nori.music.ffi.plugins.Items
import dev.nori.music.ffi.plugins.MenuEntry
import dev.nori.music.ffi.plugins.PluginPreview
import dev.nori.music.ffi.model.Song
import dev.nori.music.ffi.plugins.Repo
import dev.nori.music.ffi.plugins.RepoAdd
import dev.nori.music.ffi.plugins.LastExit
import dev.nori.music.ffi.plugins.SafeStart
import dev.nori.music.ffi.plugins.Value
import dev.nori.music.ffi.plugins.ControlledDevice
import dev.nori.music.ffi.plugins.Noise
import dev.nori.music.ffi.plugins.openPlugins
import dev.nori.music.ffi.plugins.AssetLine
import dev.nori.music.ffi.plugins.AssetState
import dev.nori.music.ffi.plugins.Command
import dev.nori.music.ffi.plugins.Control
import dev.nori.music.ffi.plugins.Hook
import dev.nori.music.ffi.plugins.Moment
import dev.nori.music.ffi.plugins.Press
import dev.nori.music.ffi.plugins.WakeEvent
import java.io.File
import java.util.Locale

interface PluginUsbProvider {
    fun pluginUsb(context: android.content.Context): dev.nori.music.ffi.plugins.UsbHid?
}

/** A plugin's row, as what plugins say while they run is keyed. */
data class RowRef(val plugin: String, val row: String)

/** Whether a row shows, and whether it can be changed, as its plugin last said. */
data class RowShown(val shown: Boolean, val enabled: Boolean)

/** A line a plugin showed, in its own words. */
data class PluginNotice(val plugin: String, val problem: Boolean, val line: String)

private const val ICON_PX = 256

/**
 * The plugin host (crates/plugins), opened once for the process over the app's settings, under [dir]:
 * the kinds of profile every core opens ([kinds]), the cards and offers Settings › Plugins draws, and
 * what the plugins say while they run. Plugins' HTTP goes through [transport], the cores' own, and their
 * Bluetooth through [PluginBluetooth], watched only while an enabled plugin reaches devices, and their USB
 * through [PluginUsbProvider], which looks only when one asks. Built off the
 * main thread; every call into it is made off it too.
 */
class PluginHost(
    private val context: android.content.Context,
    private val dir: File,
    private val settings: Settings,
    private val transport: () -> dev.nori.music.ffi.net.Transport,
    /** Does what a plugin asked of the player, as a press of the app's own would (PlayerConnection's). */
    private val control: (Control) -> Unit,
    /** A cast's device's button, as a media button's press. */
    private val pressed: (dev.nori.music.ffi.model.Press) -> Unit,
) {
    private val _cards = MutableStateFlow<List<PluginCard>>(emptyList())
    /** The installed plugins in their order, in the user's language; empty until [refresh]. */
    val cards: StateFlow<List<PluginCard>> = _cards

    private val _homeVersion = MutableStateFlow(0uL)
    /** What plugins put on Home, as the core counts its changes (`Plugins::home_rev`): Home is built again as it moves. */
    val homeVersion: StateFlow<ULong> = _homeVersion

    private val _systemLocale = MutableStateFlow(dev.nori.music.AppLanguage.systemTag(context.resources.configuration))
    /** The phone's language, as the core words plugins' titles on Home and in Search for it. */
    val systemLocale: StateFlow<String> = _systemLocale

    private val _providers = MutableStateFlow<List<ProviderInfo>>(emptyList())
    /** The kinds of profile that can be added (the core's `Kinds::providers`), in the order offered. */
    val providers: StateFlow<List<ProviderInfo>> = _providers

    // An open core retains a handle to the old worker even when the new one offers identical fields.
    private val _restarted = MutableSharedFlow<Set<String>>()
    internal val restarted: SharedFlow<Set<String>> = _restarted

    private val _names = MutableStateFlow<Map<String, String>>(emptyMap())
    /** Installed plugins' names by id (the core's `Kinds::plugin_name`), for naming a plugin kind of profile. */
    val names: StateFlow<Map<String, String>> = _names

    private val _repos = MutableStateFlow<List<Repo>>(emptyList())
    /** Where plugins are offered from, nori's own first. */
    val repos: StateFlow<List<Repo>> = _repos

    private val _menus = MutableStateFlow<Map<ItemKind, List<MenuEntry>>>(emptyMap())
    /** The actions plugins add to the menus of each item kind, read with the cards so a menu has them as it opens. */
    val menus: StateFlow<Map<ItemKind, List<MenuEntry>>> = _menus

    private val _deviceCards = MutableStateFlow<List<PluginCard>>(emptyList())
    /** The plugins whose rows show on the devices sheet too. */
    val deviceCards: StateFlow<List<PluginCard>> = _deviceCards

    private val _controlled = MutableStateFlow<List<ControlledDevice>>(emptyList())
    /** The connected devices plugins control, as they last reported them. */
    val controlled: StateFlow<List<ControlledDevice>> = _controlled

    private val bluetooth = PluginBluetooth(context.applicationContext) { plugins }
    private val _notices = MutableSharedFlow<PluginNotice>(extraBufferCapacity = 8)
    /** Each line a plugin shows, as it shows it. */
    val notices: SharedFlow<PluginNotice> = _notices

    private val _status = MutableStateFlow<Map<RowRef, String>>(emptyMap())
    /** Status rows' lines, as their plugins last set them. */
    val status: StateFlow<Map<RowRef, String>> = _status

    private val _shown = MutableStateFlow<Map<RowRef, RowShown>>(emptyMap())
    val shown: StateFlow<Map<RowRef, RowShown>> = _shown

    private val _notice = MutableStateFlow<PluginNotice?>(null)
    /** The last line a plugin showed. */
    val notice: StateFlow<PluginNotice?> = _notice

    private val _signIns = MutableSharedFlow<Pair<String, String>>(extraBufferCapacity = 1)
    /** A provider's plugin asks for its sign-in page: the profile whose account it signs in, and the page's address. */
    val signIns: SharedFlow<Pair<String, String>> = _signIns

    private val _assets = MutableStateFlow<Map<String, List<AssetLine>>>(emptyMap())
    /** Each plugin's assets and where they stand, by plugin; read with the cards, then as they change. */
    val assets: StateFlow<Map<String, List<AssetLine>>> = _assets

    private val lang get() = dev.nori.music.ffi.settings.resolveLanguage(settings.value.language, Locale.getDefault().toLanguageTag())

    private val _cast = MutableStateFlow<Cast?>(null)
    /** A plugin's cast while one runs: the devices sheet shows it, the playback service plays along. */
    val cast: StateFlow<Cast?> = _cast

    private val _decidesButtons = MutableStateFlow(false)
    /** Whether a plugin decides the notification's buttons: only then does the playback service ask for them. */
    val decidesButtons: StateFlow<Boolean> = _decidesButtons

    private val _buttonsChanged = MutableSharedFlow<Unit>(extraBufferCapacity = 1)
    /** A plugin's notification buttons would answer otherwise now. */
    val buttonsChanged: SharedFlow<Unit> = _buttonsChanged

    private val lan: LanGlue = LanGlue(context) { plugins }
    @Volatile private var opened = false

    // Opened at first use, which is off the main thread: the cheap flows above are read before it is.
    private val plugins: dev.nori.music.ffi.plugins.Plugins by lazy {
        openPlugins(dir.path, settings.core, client).also { p ->
            // The transport is the plugins' own, whichever Kinds over them sets it.
            Kinds.withPlugins(p).setTransport(transport())
            p.useBluetooth(bluetooth, false)
            (context.applicationContext as? PluginUsbProvider)?.pluginUsb(context.applicationContext)?.let { p.useUsb(it) }
            opened = true
        }
    }

    /** The screen's on and off while a plugin's timer needs them (registered only then). */
    private val screen = object : android.content.BroadcastReceiver() {
        override fun onReceive(c: android.content.Context, intent: android.content.Intent) {
            dev.nori.music.logged("plugins: screen") { plugins.screen(intent.action == android.content.Intent.ACTION_SCREEN_ON) }
        }
    }

    private val client = object : Client {
        // A plugin's overrides or rows changed what it lays over the settings: the player applies what that asks.
        override fun layerChanged(effect: UInt) = settings.asked(effect)
        override fun status(id: String, row: String, words: String, args: List<String>) {
            val line = said(id, words, args)
            _status.update { it + (RowRef(id, row) to line) }
        }
        override fun shown(id: String, row: String, shown: Boolean, enabled: Boolean) {
            _shown.update { it + (RowRef(id, row) to RowShown(shown, enabled)) }
        }
        override fun notice(id: String, problem: Boolean, words: String, args: List<String>) {
            val line = said(id, words, args)
            NoriLog.i("plugin $id: $line")
            PluginNotice(id, problem, line).let { _notice.value = it; _notices.tryEmit(it) }
        }
        // On a plugin's own thread, never the main one.
        override fun devicesChanged() {
            _controlled.value = plugins.controlled(lang)
            _castTargets.value = plugins.castTargets()
        }
        override fun browse(kind: String, on: Boolean) = lan.browse(kind, on)
        override fun multicast(on: Boolean) = lan.multicast(on)
        override fun cast(cast: Cast?) {
            lan.cast(cast)
            _cast.value = cast
            _castTargets.value = plugins.castTargets()
        }
        override fun control(control: Control) = this@PluginHost.control(control)
        override fun streaming(on: Boolean) = lan.streaming(on)
        override fun pressed(press: dev.nori.music.ffi.model.Press) = this@PluginHost.pressed(press)
        override fun signIn(id: String, profile: String, url: String): Boolean = _signIns.tryEmit(profile to url)
        override fun wake(events: List<WakeEvent>) = PluginReceivers.wake(context, events)
        override fun commands(commands: List<Command>) = PluginReceivers.commands(context, commands.isNotEmpty())
        override fun watchScreen(on: Boolean) {
            if (on) {
                val filter = android.content.IntentFilter(android.content.Intent.ACTION_SCREEN_ON).apply { addAction(android.content.Intent.ACTION_SCREEN_OFF) }
                androidx.core.content.ContextCompat.registerReceiver(context, screen, filter, androidx.core.content.ContextCompat.RECEIVER_NOT_EXPORTED)
                plugins.screen(context.getSystemService(android.os.PowerManager::class.java).isInteractive)
            } else {
                runCatching { context.unregisterReceiver(screen) }
            }
        }
        override fun buttonsChanged() { _buttonsChanged.tryEmit(Unit) }
        override fun lastExit(): LastExit = previousExit(context)
        override fun asksBeforeUpdates(): Boolean = context.resources.getBoolean(dev.nori.music.core.R.bool.store_build)
        override fun asset(id: String, name: String, state: AssetState) {
            _assets.update { all -> all + (id to all[id].orEmpty().map { a -> if (a.name == name) a.copy(state = state) else a }) }
        }
    }

    /** A plugin's cast takes [player]'s audio while it runs (crates/android's `castTo`). */
    internal fun castTo(player: dev.nori.music.playback.EnginePlayer) = player.castTo(plugins)

    private val _castTargets = MutableStateFlow<List<CastTarget>>(emptyList())

    /** The devices plugins can cast to now, rows of the devices sheet. */
    val castTargets: StateFlow<List<CastTarget>> = _castTargets

    private val _findsOutputs = MutableStateFlow(false)

    /** A plugin looks for devices while the sheet is open, so it opens even with nothing else on it. */
    val findsOutputs: StateFlow<Boolean> = _findsOutputs

    /** Reads the active player's current moment so casters see the playing song on the first cast. */
    @Volatile
    var currentMoment: (suspend () -> Moment)? = null

    /** Casts to [target], as the plugin offering it does. */
    suspend fun castTo(target: CastTarget) {
        currentMoment?.invoke()?.let { moment -> withContext(Dispatchers.IO) { plugins.played(moment) } }
        withContext(Dispatchers.IO) { plugins.castTo(target) }
    }

    /** The cast's volume, of 100, from the session's player: whether a cast took it. */
    fun castVolumeTook(percent: Int): Boolean = opened && plugins.castVolume(percent.coerceIn(0, 100).toUByte())

    /** The volume keys or the devices sheet, for the cast running. */
    suspend fun castButton(button: CastButton) = withContext(Dispatchers.IO) { plugins.castButton(button) }

    /** [button] for the cast running, from the session's player: whether the cast took it. It only hands the plugin an event. */
    fun castTook(button: CastButton): Boolean = opened && plugins.castButton(button)

    /** Whether a plugin follows the player: only then does the service say what plays ([played]). Never opens the host. */
    fun follows(): Boolean = opened && plugins.follows()

    /** Whether a plugin hears [hook]; false while the host isn't open. */
    fun hears(hook: Hook): Boolean = opened && plugins.hears(hook)

    /** What plays now, while [follows]. */
    suspend fun played(moment: Moment) = withContext(Dispatchers.IO) { plugins.played(moment) }

    /** The app came to the front or left it: back, a device another app was holding may be free. */
    suspend fun appShown(shown: Boolean) = withContext(Dispatchers.IO) { if (opened) plugins.appShown(shown) }

    suspend fun heardPress(press: Press) = withContext(Dispatchers.IO) { plugins.heardPress(press) }

    /** An output device [name] connected or went, while a plugin [hears] it. */
    suspend fun device(name: String, connected: Boolean) = withContext(Dispatchers.IO) { plugins.device(name, connected) }

    /** A network came, or costs nothing now: what plugins wait to fetch for free is fetched. */
    suspend fun networkChanged() = withContext(Dispatchers.IO) { if (opened) plugins.networkChanged() }

    /** The player screen shows (its seek bar's timer runs) or not; nothing while the host isn't open. */
    fun playerShown(shown: Boolean) { if (opened) plugins.playerShown(shown) }

    /** The devices sheet opened or closed: plugins that hear it look for devices only meanwhile. Nothing while the host isn't open. */
    fun outputPicker(open: Boolean) { if (opened) plugins.outputPicker(open) }

    suspend fun woke(event: WakeEvent) = withContext(Dispatchers.IO) { plugins.woke(event) }

    suspend fun command(command: Command) = withContext(Dispatchers.IO) { plugins.command(command) }

    /** The user lets plugin [id] fetch its assets on mobile data. */
    suspend fun allowMobileAssets(id: String) = withContext(Dispatchers.IO) { plugins.allowMobileAssets(id) }

    /** [client]'s profile is the one open: plugins' sessions reach it, and it makes songs' URLs for a plugin casting them. */
    fun openClient(client: dev.nori.music.ffi.Client) = kinds.openClient(client)

    /** nori's own kinds and the enabled plugins' providers, for every core and the add form. Opens the plugins: never on the main thread. */
    val kinds: Kinds get() = lazyKinds.value
    private val lazyKinds = lazy {
        Kinds.withPlugins(plugins).also {
            it.setDeviceMusic(dev.nori.music.data.MediaLibrary(context))
            it.setSystemLocale(_systemLocale.value)
        }
    }
    private val builtin by lazy { Kinds.builtin() }

    /**
     * What the app offers over saved [profile] (the core's `Kinds::rules_of`), for the main thread: by [kinds]
     * once the plugins are open, by nori's own kinds until then, so a plugin's profile offers what a server's
     * does for that moment rather than the screen waiting for the plugins to open.
     */
    fun rulesOf(profile: dev.nori.music.ffi.settings.SavedServer, guest: Boolean): dev.nori.music.ffi.library.ProfileRules =
        (if (lazyKinds.isInitialized()) kinds else builtin).rulesOf(profile, guest)

    /** The phone's language changed: the core has it before [systemLocale] says so. */
    suspend fun systemLocaleChanged() = withContext(Dispatchers.IO) {
        val tag = dev.nori.music.AppLanguage.systemTag(context.resources.configuration)
        kinds.setSystemLocale(tag)
        _systemLocale.value = tag
    }

    /** Plugin [id]'s word [key] with [args] in its `{0}`, `{1}`. */
    private fun said(id: String, key: String, args: List<String>): String =
        args.foldIndexed(plugins.word(id, key, lang) ?: key) { i, line, a -> line.replace("{$i}", a) }

    /** Reads the cards and the kinds again. */
    suspend fun refresh(replaced: Set<String> = emptySet()) = withContext(Dispatchers.IO) {
        _homeVersion.value = plugins.homeRev()
        _cards.value = plugins.cards(lang)
        _repos.value = plugins.repos()
        val offered = kinds.providers()
        if (replaced.isNotEmpty()) {
            val running = offered.mapNotNull { (it.kind as? ServerKind.Plugin)?.id }.toSet()
            val restarted = running.intersect(replaced)
            if (restarted.isNotEmpty()) _restarted.emit(restarted)
        }
        _providers.value = offered
        _names.value = _cards.value.associate { c -> c.id to (kinds.pluginName(ServerKind.Plugin(c.id), lang) ?: c.id) }
        _menus.value = ItemKind.entries.associateWith { plugins.menuEntries(it, lang) }
        _deviceCards.value = plugins.deviceCards(lang)
        _controlled.value = plugins.controlled(lang)
        _castTargets.value = plugins.castTargets()
        _findsOutputs.value = plugins.findsOutputs()
        _assets.value = _cards.value.associate { c -> c.id to plugins.assets(c.id) }
        _decidesButtons.value = plugins.decidesButtons()
    }

    /** Reads again whether the devices sheet looks for devices: nori's own casting was switched on or off. */
    suspend fun findsOutputsAgain() = withContext(Dispatchers.IO) { _findsOutputs.value = plugins.findsOutputs() }

    /** The notification's buttons while queued song [song] plays, given nori's own: the deciding plugin's, its labels in the app's language. */
    suspend fun notificationButtons(song: dev.nori.music.ffi.model.ItemKey?, own: dev.nori.music.ffi.model.SessionButtons, repeat: dev.nori.music.ffi.plugins.Repeat): List<dev.nori.music.ffi.plugins.NotificationButton> =
        withContext(Dispatchers.IO) { plugins.notificationButtons(song, own, repeat, lang) }

    /** Plugin [plugin]'s own notification button was pressed: its [action] runs. */
    suspend fun notificationPress(plugin: String, action: String) = withContext(Dispatchers.IO) { plugins.notificationPress(plugin, action) }

    /** Whether an installed plugin reaches Bluetooth devices, so the permission is asked for. */
    suspend fun reachesBluetooth(): Boolean = withContext(Dispatchers.IO) { plugins.reachesBluetooth() }

    /** The Bluetooth permission was granted: the devices connected are read again. */
    suspend fun bluetoothGranted() = withContext(Dispatchers.IO) { plugins.useBluetooth(bluetooth, false) }

    /** Whether a device plugin [id] speaks to over USB is attached without Android's permission. */
    suspend fun usbWaits(id: String): Boolean = withContext(Dispatchers.IO) { plugins.usbWaiting(id).isNotEmpty() }

    /** The playing device's own equalizer, through the plugin speaking for it; [listener] hears each change. Opens the plugins: never on the main thread. */
    fun onboardEq(listener: dev.nori.music.ffi.devices.OnboardListener): dev.nori.music.ffi.devices.OnboardEq = plugins.onboardEq(settings.core, listener)

    /** Android asks for each such device; whether all may be opened now. */
    suspend fun askUsb(id: String): Boolean = withContext(Dispatchers.IO) { plugins.askUsb(id) }

    suspend fun setNoise(device: String, noise: Noise) = withContext(Dispatchers.IO) { plugins.setNoise(device, noise) }

    /** The package at [path] as its install sheet shows it; nothing is installed. Throws [dev.nori.music.ffi.plugins.Refusal]. */
    suspend fun previewFile(path: String): PluginPreview = withContext(Dispatchers.IO) { plugins.previewFile(path, lang) }

    /** [version] of an offer, fetched and checked, as its install sheet shows it. Throws [dev.nori.music.ffi.plugins.Refusal]. */
    suspend fun previewVersion(version: Version): PluginPreview = withContext(Dispatchers.IO) { plugins.previewVersion(version, lang) }

    /** Installs what [preview] showed, off when new; its id. Throws [dev.nori.music.ffi.plugins.Refusal]. */
    suspend fun installPreview(preview: PluginPreview): String = withContext(Dispatchers.IO) { plugins.installPreview(preview).also { refresh(setOf(it)) } }

    /** Lets [card]'s plugin connect to any website, as the sheet asking for it showed it. Throws [dev.nori.music.ffi.plugins.Refusal]. */
    suspend fun allowAnyHost(card: PluginCard) = withContext(Dispatchers.IO) {
        card.packageId?.let { plugins.allowAnyHost(card.id, it) }
        refresh(setOf(card.id))
    }

    /** Fetches and installs [version], on when new, with no sheet: pipes it names wait to be allowed. Its id. Throws [dev.nori.music.ffi.plugins.Refusal]. */
    suspend fun installVersion(version: Version): String = withContext(Dispatchers.IO) { plugins.installVersion(version).also { refresh(setOf(it)) } }

    /** Installs the plugins synced profiles need (the core's `Kinds::install_needed`): one waiting for its plugin opens. */
    suspend fun installNeeded(needed: List<dev.nori.music.ffi.sync.NeededPlugin>) = withContext(Dispatchers.IO) { refresh(kinds.installNeeded(needed).toSet()) }

    suspend fun turn(id: String, on: Boolean) = withContext(Dispatchers.IO) { plugins.turn(id, on); refresh(if (on) setOf(id) else emptySet()) }

    suspend fun place(id: String, index: Int) = withContext(Dispatchers.IO) { plugins.place(id, index.toUInt()); refresh() }

    suspend fun uninstall(id: String) = withContext(Dispatchers.IO) { plugins.uninstall(id); refresh() }

    /** Sets row [row] of plugin [id]; the card takes the value without reading every card again. */
    suspend fun set(id: String, row: String, value: Value) = withContext(Dispatchers.IO) {
        plugins.set(id, row, value)
        _homeVersion.value = plugins.homeRev()
        lay(id, row, value)
    }

    /** Switches option [at] of the flags row [row] of plugin [id]; the card takes the value the core stored. */
    suspend fun switchFlag(id: String, row: String, at: UInt) = withContext(Dispatchers.IO) {
        plugins.switchFlag(id, row, at)?.let { lay(id, row, it) }
        _homeVersion.value = plugins.homeRev()
    }

    private fun lay(id: String, row: String, value: Value) {
        val laid = { cards: List<PluginCard> -> cards.map { c -> if (c.id != id) c else c.copy(rows = c.rows.map { r -> if (r.id == row) r.copy(value = value) else r }) } }
        _cards.update(laid)
        _deviceCards.update(laid)
    }

    /** Adds the repo [typed] names (a GitHub `user/repo` or an index's address), or says why not. */
    suspend fun addRepo(typed: String): RepoAdd = withContext(Dispatchers.IO) { plugins.addRepo(typed).also { _repos.value = plugins.repos() } }

    /** Names repo [url] [name]; an empty name gives it back its own. */
    suspend fun renameRepo(url: String, name: String) = withContext(Dispatchers.IO) { plugins.renameRepo(url, name); _repos.value = plugins.repos() }

    suspend fun removeRepo(url: String) = withContext(Dispatchers.IO) { plugins.removeRepo(url); _repos.value = plugins.repos() }

    private val _offers = MutableStateFlow<Offers?>(null)
    /** What the repos last offered, shared by every plugin page; null before [offers]. */
    val offersRead: StateFlow<Offers?> = _offers

    /** Asks each repo what it offers, and which couldn't be read, into [offersRead]. */
    suspend fun offers() = withContext(Dispatchers.IO) {
        _offers.value = plugins.offers()
        // A repo with no name yet took its index's.
        _repos.value = plugins.repos()
    }

    /** Plugin [id]'s README: its package's, else what [offer] points at. */
    suspend fun readme(id: String, offer: Offer?): List<ReadmeBlock> = withContext(Dispatchers.IO) { plugins.readme(id, offer) }

    private val icons = java.util.concurrent.ConcurrentHashMap<String, java.util.Optional<android.graphics.Bitmap>>()

    /** Plugin [id]'s icon as last read, if it was; the inner value is null for none. */
    fun iconRead(id: String): java.util.Optional<android.graphics.Bitmap>? = icons[id]

    /** Plugin [id]'s icon, read once. */
    suspend fun icon(id: String, offer: Offer?): android.graphics.Bitmap? = withContext(Dispatchers.IO) {
        icons.getOrPut(id) { java.util.Optional.ofNullable(plugins.icon(id, offer)?.let(::decoded)) }.orElse(null)
    }

    /** A repo's PNG at no more than the size a tile draws it. */
    private fun decoded(png: ByteArray): android.graphics.Bitmap? {
        val size = android.graphics.BitmapFactory.Options().apply { inJustDecodeBounds = true }
        android.graphics.BitmapFactory.decodeByteArray(png, 0, png.size, size)
        var sample = 1
        while (maxOf(size.outWidth, size.outHeight) / sample > ICON_PX) sample *= 2
        return android.graphics.BitmapFactory.decodeByteArray(png, 0, png.size, android.graphics.BitmapFactory.Options().apply { inSampleSize = sample })
    }

    /** Plugin [id] keeps the version it has ([held]) or updates from its repo. */
    suspend fun hold(id: String, held: Boolean) = withContext(Dispatchers.IO) { plugins.hold(id, held); refresh() }

    private val _updated = MutableSharedFlow<List<Pair<String, Updated>>>(extraBufferCapacity = 1)
    /** Plugins updated from their repos, each with its name. */
    val updated: SharedFlow<List<Pair<String, Updated>>> = _updated

    private val _waiting = MutableSharedFlow<List<String>>(extraBufferCapacity = 1)
    /** The names of plugins whose updates wait for the user: in a build a store installed. */
    val waiting: SharedFlow<List<String>> = _waiting

    /** Looks for plugin updates in their repos, if it is time to ask them, and installs those that don't wait for the user. Called as the app comes to the front. */
    suspend fun updateIfDue() = withContext(Dispatchers.IO) {
        val now = System.currentTimeMillis()
        if (!plugins.updatesDue(now)) return@withContext
        val looked = plugins.update(now)
        if (looked.updated.isNotEmpty()) {
            refresh(looked.updated.map { it.id }.toSet())
            _updated.tryEmit(looked.updated.map { u -> (_names.value[u.id] ?: u.id) to u })
        }
        if (looked.waiting.isNotEmpty()) _waiting.tryEmit(looked.waiting.map { u -> _names.value[u.id] ?: u.id })
    }

    /** Why plugins are off at this start, with the names of those that stopped nori; null after the first ask. */
    suspend fun takeSafeStart(): Pair<SafeStart, List<String>>? = withContext(Dispatchers.IO) {
        val safe = plugins.takeSafeStart() ?: return@withContext null
        val names = plugins.cards(lang).associate { it.id to it.name }
        safe to ((safe as? SafeStart.Crashed)?.plugins.orEmpty().map { names[it] ?: it })
    }

    /** The app has started (a screen is up, or the player): a crash from now on is no startup crash. */
    suspend fun started() = withContext(Dispatchers.IO) { plugins.started() }

    /** The switch over every plugin changed: the host reads again what runs, then the cards. */
    suspend fun switched() = withContext(Dispatchers.IO) { plugins.switched(); refresh(_cards.value.map { it.id }.toSet()) }

    /** The plugins on, and what they override, for a report of a problem (English). */
    fun report(): String = plugins.report()

    suspend fun act(id: String, row: String) = withContext(Dispatchers.IO) { plugins.act(id, row) }

    /** Runs a plugin's menu action on [items]. */
    suspend fun runMenu(entry: MenuEntry, items: Items) = withContext(Dispatchers.IO) { plugins.runMenu(entry, items) }

    /** The lines plugins add to [song]'s info. */
    suspend fun songInfo(song: Song): List<InfoGroup> = withContext(Dispatchers.IO) { plugins.songInfo(song, lang) }

    /** The sleeve a plugin gives [song], or null for nori's own cover. */
    suspend fun artwork(song: Song): Artwork? = withContext(Dispatchers.IO) { plugins.artwork(song) }

    /** [artwork]'s address answered HTTP [status]: its plugin may look it up again. */
    suspend fun artworkFailed(artwork: Artwork, song: Song, status: Int) = withContext(Dispatchers.IO) { plugins.artworkFailed(artwork, song, status.toUShort()) }

    /** A backup of the settings, sound profiles and plugins, sealed with [password] (nori-backup). Throws its `BackupError`. */
    suspend fun backup(password: String): ByteArray = withContext(Dispatchers.IO) { dev.nori.music.ffi.backup.backupMake(settings.core, plugins, password) }

    /**
     * Restores the backup [file] with [password]: the settings come back in the core (the caller takes in
     * the change it returns), the plugins from their repos. Throws its `BackupError`; nothing changes then.
     */
    suspend fun restore(file: ByteArray, password: String, restorePlugins: Boolean): dev.nori.music.ffi.backup.Restored = withContext(Dispatchers.IO) {
        dev.nori.music.ffi.backup.backupRestore(settings.core, plugins, file, password, restorePlugins).also { refresh() }
    }

    /** The lines plugins say under the player's output row. */
    suspend fun playerStatus(): List<String> = withContext(Dispatchers.IO) { plugins.playerStatus() }
}

/**
 * How the app's process before this one ended ([dev.nori.music.Report.previousExit]): a force stop, low
 * memory or an update is no crash, so safe mode leaves the plugins it was calling on.
 */
private fun previousExit(context: android.content.Context): LastExit {
    val last = dev.nori.music.Report.previousExit(context) ?: return LastExit.UNKNOWN
    return when (last.reason) {
        android.app.ApplicationExitInfo.REASON_CRASH,
        android.app.ApplicationExitInfo.REASON_CRASH_NATIVE,
        android.app.ApplicationExitInfo.REASON_ANR,
        android.app.ApplicationExitInfo.REASON_INITIALIZATION_FAILURE,
        android.app.ApplicationExitInfo.REASON_EXCESSIVE_RESOURCE_USAGE,
        android.app.ApplicationExitInfo.REASON_UNKNOWN -> LastExit.UNKNOWN
        else -> LastExit.KILLED
    }
}
