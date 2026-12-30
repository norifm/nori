package dev.nori.music

import android.content.Context
import android.net.Network
import android.net.NetworkCapabilities
import androidx.annotation.OptIn
import androidx.media3.common.util.UnstableApi
import dev.nori.music.data.Library
import dev.nori.music.downloads.Downloads
import dev.nori.music.ffi.Client
import dev.nori.music.ffi.Core
import dev.nori.music.ffi.CoverNet
import dev.nori.music.ffi.CurrentClient
import dev.nori.music.ffi.queue.Session
import dev.nori.music.ffi.net.NetProfile
import dev.nori.music.net.Http
import dev.nori.music.net.NetworkWatch
import dev.nori.music.net.lifted
import dev.nori.music.playback.BitPerfect
import dev.nori.music.playback.Outputs
import dev.nori.music.playback.MediaSources
import dev.nori.music.playback.PlayerConnection
import dev.nori.music.ffi.settings.SavedServer
import dev.nori.music.ffi.settings.ServerKind
import dev.nori.music.ffi.settings.ServerList
import dev.nori.music.settings.Settings
import dev.nori.music.settings.editedProfile
import dev.nori.music.settings.serverList
import dev.nori.music.settings.withServers
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.update
import java.io.File
import dev.nori.music.settings.server
import dev.nori.music.settings.loggedIn

/** A sign-in profile sync refused: to [profile], whose synced account is called [syncsWith] (empty when unknown). */
data class OtherAccount(val profile: String, val syncsWith: String?)

/**
 * The object graph, built by hand: there are a dozen long-lived objects and a DI
 * framework would cost more at startup than it saves. The UI reaches everything
 * through here; nothing in this module knows a UI exists.
 */
@OptIn(UnstableApi::class)
class Nori private constructor(private val context: Context) {
    val settings = Settings(context)
    /** Words said outside a screen (notifications, the car, widgets, a jam's) in the app's language. */
    val language = AppLanguage(context) { settings.value.language }

    /** The app's queue: the list, its songs, its rules. Every profile's core works over it. */
    val session = Session(settings.core)

    /** [session] as the JNI doors take it, for the process's life. */
    val sessionHandle = session.uniffiCloneHandle()

    // Everything below is built on first use. The application warms it up from a background thread, so by the
    // time anything needs the core it is normally there; the UI thread itself only ever needs [settings] and
    // the cheap shells ([library], [downloads], [player]) to draw its first frame.
    private val lock = Any()
    // The next client must not restore its queue while the previous client is registering songs.
    private val queueRegistration = Any()
    /**
     * The active profile's core and the client over it, opened together. [key] is the active server id as
     * the settings hold it, [id] whose rows those are (the core's `server_db`: "default" before any).
     */
    private class Opened(
        val key: String, val id: String, val core: Core, val client: Client, val profile: SavedServer?,
        val providers: Set<String>, val members: Map<String, Client>,
    ) {
        fun clientFor(profile: String): Client? = if (key == profile) client else members[profile]
    }
    @Volatile private var opened: Opened? = null

    /** The profile in use did not open: its key as the settings hold it, and what the core said. */
    class Unopened(val key: String, val error: Exception)
    private val _unopened = kotlinx.coroutines.flow.MutableStateFlow<Unopened?>(null)

    /**
     * The profile in use as it last opened, by its key, with its core: the playback service saves the queue
     * it plays on that core, and restores that profile's queue as it opens (at start, after a switch, after
     * Try again).
     */
    private val _openedCore = kotlinx.coroutines.flow.MutableStateFlow<Pair<String, Core>?>(null)
    val openedCore: kotlinx.coroutines.flow.StateFlow<Pair<String, Core>?> = _openedCore

    /**
     * Set while the profile in use can't open (its rows can't be read: the database busy, the disk full).
     * [core] and [client] throw what the core said until it opens: [retryOpen] tries again, and so does each
     * start from outside the app ([coreOnStart]).
     */
    val unopened: kotlinx.coroutines.flow.StateFlow<Unopened?> = _unopened

    // Before every field whose init may open the core (downloads reads it on a thread at once).
    private val rulesLock = Any()
    private var reporting: dev.nori.music.ffi.RulesShown? = null
    private val _reportedRules = kotlinx.coroutines.flow.MutableStateFlow<Pair<String, dev.nori.music.ffi.library.ProfileRules>?>(null)

    /** The rules the open profile's core last reported, by profile key: they change with the account. */
    val reportedRules: kotlinx.coroutines.flow.StateFlow<Pair<String, dev.nori.music.ffi.library.ProfileRules>?> = _reportedRules

    /**
     * The profile in use, by its key and its core, each time it opens: a group once its members are open
     * with it ([rules] are then its own), and again after a member is added or removed. Collecting it opens
     * the profile when nothing has yet.
     */
    val opens: kotlinx.coroutines.flow.Flow<Pair<String, Core>> =
        openings(settings.prefs.map { it.activeServerId }, openedCore) { withContext(Dispatchers.IO) { runCatching { core } } }
    private val lazyHttp = lazy {
        Http(context) { group -> dev.nori.music.ffi.settings.groupMembers(settings.value.servers, group) }.also {
            it.configure(settings.value.server)
            // Share the existing watch. A listen may still be waiting after playback stops, and sync's
            // connection waits out a drop whether or not anything plays.
            it.watch.hear(object : NetworkWatch.Follower<Network, NetworkCapabilities> {
                private var metered: Boolean? = null
                // No network since: the one that comes is looked at as a free one after a metered one is.
                private var without = context.getSystemService(android.net.ConnectivityManager::class.java)?.activeNetwork == null
                override fun lost(network: Network) { without = true }
                override fun available(network: Network) = back()
                override fun unblocked(network: Network) = back()
                // A changed library waits for a network that costs nothing: on it now.
                override fun capabilities(network: Network, caps: NetworkCapabilities) {
                    val was = metered
                    metered = !caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED)
                    if ((was == true || without) && metered == false) {
                        syncWhenDue()
                        pluginScope.launch { logged("plugins: a free network") { plugins.networkChanged() } }
                    }
                    without = false
                }
                private fun back() {
                    retryPending()
                    sync.networkBack()
                }
            })
        }
    }

    private fun retryPending() {
        mainScope.launch(Dispatchers.IO) { logged("replaying pending writes") { clientNow?.flushPending() } }
    }

    private val lazySources = lazy { MediaSources(context, ::client, http, settings) }

    /**
     * What the core's cover loader ([dev.nori.music.data.CoverLoader]) fetches through, and keys covers by:
     * [transport] once it is built, so covers ride the API's connection, and each profile's addresses.
     */
    val coverNet by lazy { CoverNet() }

    /** The client of the profile in use, for what outlives a profile: the player and AutoMix's measuring. */
    val currentClient by lazy { CurrentClient() }

    /** AutoMix's analyses over [currentClient] (crates/android measure.rs), for the player, the measurer and the downloads. */
    val analyses: Long by lazy { dev.nori.music.playback.MeasureJni.analyses(currentClient.uniffiCloneHandle(), sessionHandle) }

    /** The plugin host, under `<filesDir>/plugins`: its kinds are every core's. Opened off the main thread ([warmUp]). */
    val plugins = dev.nori.music.plugins.PluginHost(context, File(context.filesDir, "plugins"), settings, { transport }, { c -> player.plugin(c) }) { press ->
        // A cast's device's button is a media button: what it does is the core's, deciders and all.
        when (session.mediaButton(press)) {
            dev.nori.music.ffi.model.ButtonAct.PLAY_PAUSE -> player.plugin(if (player.state.value.playing) dev.nori.music.ffi.plugins.Control.Pause else dev.nori.music.ffi.plugins.Control.Play)
            dev.nori.music.ffi.model.ButtonAct.NEXT -> player.plugin(dev.nori.music.ffi.plugins.Control.Next)
            dev.nori.music.ffi.model.ButtonAct.PREVIOUS -> player.plugin(dev.nori.music.ffi.plugins.Control.Previous)
            dev.nori.music.ffi.model.ButtonAct.NOTHING -> {}
        }
    }

    /** The core's one door to the network; built with [http]. Plugins' HTTP goes through it too. */
    private val transport by lazy { http.transport { library.onServerChanged() }.also { coverNet.setTransport(it) } }

    /**
     * The profile in use, opened by whoever asks first. One that did not open stays [unopened]: asking again
     * throws what the core said at once, and only [retry] opens it again.
     */
    private fun active(retry: Boolean = false): Opened {
        // Compared as the settings hold it, so the core is only asked whose rows those are on a switch.
        settings.value.activeServerId.let { key -> opened?.takeIf { it.key == key }?.let { return it } }
        return synchronized(lock) {
            // One reading of the settings: the rows opened and the profile configured on them are the same
            // profile's, even when a switch lands meanwhile.
            val now = settings.value
            val key = now.activeServerId
            opened?.takeIf { it.key == key }?.let { return it }
            if (!retry) _unopened.value?.takeIf { it.key == key }?.let { throw it.error }
            try {
                open(now).also {
                    synchronized(queueRegistration) { opened = it }
                    _unopened.value = null
                    downloads.opened()
                    _openedCore.value = key to it.core
                    followCached(it.core)
                }
            } catch (e: Exception) {
                NoriLog.w("profile $key not opened", e)
                _unopened.value = Unopened(key, e)
                throw e
            }
        }
    }

    private val _cachedVersion = kotlinx.coroutines.flow.MutableStateFlow(0)
    /** Moves when a song is whole in the stream cache, and when that cache is emptied. */
    val cachedVersion: kotlinx.coroutines.flow.StateFlow<Int> = _cachedVersion

    /** [core] follows which songs the stream cache holds whole. Listing the cache is not for the opening to wait for. */
    private fun followCached(core: Core) {
        pluginScope.launch {
            logged("reading the cached songs") {
                // Listed first: a cache still loading reports every song it already has.
                core.streamCacheOpened(sources.cachedSongs)
                sources.onCached = { key ->
                    pluginScope.launch {
                        logged("noting a cached song") { coreNow?.streamCached(key) }
                        cachedChanged()
                    }
                }
            }
            cachedChanged()
        }
    }

    /** What the stream cache holds changed. */
    fun cachedChanged() = _cachedVersion.update { it + 1 }

    /** The profile in use in [prefs], opened on its rows. */
    private fun open(prefs: dev.nori.music.ffi.settings.StoredPrefs): Opened {
        val key = prefs.activeServerId
        val p = prefs.server
        val id = dev.nori.music.ffi.settings.serverDb(key)
        val core = openCore(id, p)
        // The account can change under the profile (its source ends the session): the core says so.
        // An older opening can finish loading the plugin after a new opening of the same key.
        val observer = object : dev.nori.music.ffi.RulesShown {
            override fun rules(rules: dev.nori.music.ffi.library.ProfileRules) {
                synchronized(rulesLock) { if (reporting === this) _reportedRules.value = key to rules }
            }
        }
        synchronized(rulesLock) { reporting = observer }
        core.watchRules(observer)
        observer.rules(core.rules())
        // A group's members, browsed as one library; one that can't open here (its plugin off) is
        // left out until the group opens again.
        val providers = mutableSetOf<String>()
        val members = mutableMapOf<String, Client>()
        p?.let { profile ->
            val db = File(context.filesDir, dev.nori.music.ffi.db.dbFileName()).path
            if (!dev.nori.music.ffi.remote.isGuestKey(profile.apiKey)) (profile.kind as? ServerKind.Plugin)?.let { providers.add(it.id) }
            dev.nori.music.ffi.settings.groupMembers(prefs.servers, profile).forEach { source ->
                (source.kind as? ServerKind.Plugin)?.let { providers.add(it.id) }
                runCatching { core.openSource(db, source, http.transportOf(source) { library.onServerChanged() }, coverNet) }
                    .onSuccess { members[source.id] = it }
                    .onFailure { NoriLog.w("source ${source.id} not opened: ${it.message}") }
            }
        }
        // Its downloads, its members' among them, their files' names settled before anything looks one up.
        downloads.settleNames(core)
        downloads.use(core)
        val client = Client(core, transport, coverNet).also { c -> p?.let { c.setProfile(it.net()) }; currentClient.set(c); plugins.openClient(c) }
        if (p != null && !dev.nori.music.ffi.remote.isGuestKey(p.apiKey)) sync.post { client.identifySyncedAccounts(it) }
        // A plugin still compiling (just installed or updated) gave no rules in time, and offers no Home or
        // library until it does: watched above, the pages are made again with them.
        pluginScope.launch { logged("settling the profile's rules") { client.rulesSettled() } }
        return Opened(key, id, core, client, p, providers, members)
    }

    /**
     * The index of the active server profile; every profile has its own rows in the app's database. Opens
     * it when it is not open, so never asked on the main thread ([coreNow]); throws while it is [unopened].
     */
    val core: Core get() = active().core

    /**
     * The profile in use, opened as [core] is, with the key it was opened for: the two from one opening, so
     * a switch meanwhile never pairs one profile's key with another's core. Never on the main thread.
     */
    fun openedNow(): Pair<String, Core> = active().let { it.key to it.core }

    /** The Subsonic client of the active server profile: addresses, stored reads, offline writes. As [core]. */
    val client: Client get() = active().client

    /**
     * [core] for something started from outside the app with the profile [unopened] (a media button, a
     * Bluetooth device's play, the widget, the car connecting, a resume): it is tried again first, once per
     * such start, as when the app comes to the front. Never on the main thread.
     */
    fun coreOnStart(): Core = active(retry = true).core

    /** [client] as [coreOnStart]. */
    fun clientOnStart(): Client = active(retry = true).client

    /** [core] when the profile in use is open, null otherwise: it neither opens nor waits, for the main thread. */
    val coreNow: Core? get() = opened?.takeIf { it.key == settings.value.activeServerId }?.core

    /** [client] as [coreNow]. */
    val clientNow: Client? get() = opened?.takeIf { it.key == settings.value.activeServerId }?.client

    /** Off the main thread. The queue's records are shared across profile changes, even for the same key. */
    internal fun registerQueued(owner: Client, songs: List<dev.nori.music.ffi.model.Song>): Boolean = synchronized(queueRegistration) {
        if (clientNow !== owner) return false
        session.queueRegister(songs)
        true
    }

    /**
     * Opens the profile in use again after it did not open, off the main thread: asked for by the user, and
     * as the app comes to the front. [unopened] clears when it opens.
     */
    fun retryOpen() {
        if (_unopened.value == null) return
        pluginScope.launch {
            logged("opening the profile") { active(retry = true) } ?: return@launch
            if (settings.value.loggedIn) player.showSaved()
            remotes.refresh()
            syncWhenDue()
        }
    }

    val http: Http by lazyHttp
    val sources: MediaSources by lazySources

    /**
     * Applies "Space for streamed music" now; the player otherwise picks it up at the next track.
     * Off the main thread: shrinking the cache touches the disk. Never builds the graph itself.
     */
    fun applyCacheLimit() {
        if (lazySources.isInitialized()) sources.setStreamLimitMb(settings.effective.value.cacheMb)
    }

    val library = Library(::core, ::client, { coreNow }, { clientNow }, { remotes.favoriteCalls }) { owner, change ->
        opened?.takeIf { it.client === owner }?.let { downloads.kept(it.core, change) }
    }
    /** The playlist import under way, which goes on while the app is away. */
    val imports = dev.nori.music.data.Imports(context, language, ::client)
    val downloads = Downloads(context, language, ::core, ::client, { coreNow }, { analyses }, lazySources, settings) { http.watch }
    val dac = BitPerfect(context, language)
    private val pluginScope = kotlinx.coroutines.CoroutineScope(kotlinx.coroutines.SupervisorJob() + kotlinx.coroutines.Dispatchers.IO + caught)
    /** Where the profiles' changes a caller doesn't wait for go on, on the main thread as the UI's do. */
    private val mainScope = kotlinx.coroutines.CoroutineScope(kotlinx.coroutines.SupervisorJob() + kotlinx.coroutines.Dispatchers.Main + caught)
    val outputs = Outputs(context, settings.core, { name, connected -> pluginScope.launch { logged("plugins: output $name") { plugins.device(name, connected) } } }) { plugins.hears(dev.nori.music.ffi.plugins.Hook.DEVICE_CONNECTED) }
    val widgets = dev.nori.music.playback.PlacedWidgets(context)
    /** A player for a plugin's looping sleeve; the screen's view model makes one when it first shows one. [onFailed] gets an HTTP status. */
    fun motionPlayer(onFailed: (Int) -> Unit) = dev.nori.music.playback.MotionPlayer(context, http, sources, onFailed)
    /** Each output device's own sound; built when the playback service first sees a device. */
    val deviceSound by lazy { dev.nori.music.playback.DeviceSound(settings, { core }, { client }, { http.metered }) }
    /** The playing device's own equalizer, once the playback service or the equalizer needs it. */
    val onboard by lazy { dev.nori.music.playback.OnboardEqualizer(mainScope, plugins, settings, outputs.current) }
    /** Remote control and jams; nothing runs unless they are switched on (or this is a jam guest). */
    val remotes = dev.nori.music.remote.Remotes(context, this)

    /** Pairing and profile sync; nothing runs unless this phone is paired with sync on. */
    val sync = dev.nori.music.sync.Sync(this, context)

    /**
     * What the app offers over the profile in use: as its core has them once it is open (an account whose
     * session ended offers what a signed-out one does), else the core's `rules_of` over the saved profile.
     * A jam guest's browses its host's library and asks for songs, and does none of the account's work.
     */
    val rules: dev.nori.music.ffi.library.ProfileRules get() =
        _reportedRules.value?.takeIf { it.first == settings.value.activeServerId }?.second
            ?: plugins.rulesOf(settings.value.server ?: dev.nori.music.settings.newServer(""), remotes.isGuest())
    val player = PlayerConnection(context, this)

    /**
     * Joins the jam an invite [link] names (the core's `jam_join`, which knows this phone's own invites):
     * once joined, the guest profile it gives is the one in use, and leaving drops it again (the profile
     * in use before takes over). What it came to.
     */
    suspend fun joinJam(link: String): dev.nori.music.ffi.JamJoin = withContext(Dispatchers.IO) {
        val joined = lifted { dev.nori.music.ffi.jamJoin(transport, settings.core, remotes.peek(), link, dev.nori.music.remote.Remotes.deviceName(context)) }
        if (joined is dev.nori.music.ffi.JamJoin.Joined) {
            val guest = dev.nori.music.ffi.jamProfile(joined.pass, settings.value.server, dev.nori.music.ffi.settings.newServerId(), language.words.getString(dev.nori.music.core.R.string.jam_profile))
            dev.nori.music.ffi.jamJoining(settings.core)
            withContext(Dispatchers.Main) { activateProfile(guest, save = true) }
        }
        joined
    }

    /**
     * Where nori link [link] leads (the core's `shared_at`); null for no such link. With no profile in use a
     * visitor's is put in use for it (the core's `visitor_profile`), which goes again where the link plays
     * nothing here, as another is signed in to, and as the app starts.
     */
    suspend fun sharedAt(link: String): dev.nori.music.ffi.SharedAt? {
        visitorGone?.join()
        val visitor = if (settings.value.loggedIn) null else dev.nori.music.ffi.visitorProfile(link)
        if (visitor != null) withContext(Dispatchers.Main) { activateProfile(visitor, save = true) }
        val at = library.sharedAt(link, settings.value.loggedIn)
        if (visitor != null && at !is dev.nori.music.ffi.SharedAt.Here) removeServer(visitor.id)
        return at
    }

    /**
     * Leaves the jam, at once: its music stops, and a jam guest profile goes and the one in use before it
     * opens again. The relay is told on the way (the core's `jam_leave`). A device of the host's own
     * account following along has no guest profile: its own stays. Main thread.
     */
    fun leaveJam() {
        if (remotes.isGuest()) leaveGuestProfile() else remotes.leave()
    }

    /** The jam this guest profile was in ended (the core's `jam_ended`): left as on Leave. Main thread. */
    fun jamEnded() {
        if (remotes.isGuest()) leaveGuestProfile()
    }

    /**
     * Opens the profile in use before the jam again, which drops the guest profile and tells the relay
     * ([activate]); which one that is is the core's (`jam_return`). With none left, the guest profile just goes.
     */
    private fun leaveGuestProfile() {
        val list = dev.nori.music.ffi.jamReturn(settings.core, settings.value.serverList())
        val back = list.servers.firstOrNull { it.id == list.activeServerId }
        if (back != null) activate(back) else { remotes.leave(); settings.value.server?.let { removeLater(it.id) } }
    }

    /** The app's own updates from its GitHub releases; nothing is asked until the app starts it. */
    val updates = dev.nori.music.update.Updates(context, { http }, { client })

    private fun openCore(id: String, profile: SavedServer?): Core =
        opener(File(context.filesDir, dev.nori.music.ffi.db.dbFileName()).path, id, session).also { c ->
            settings.repairAsked()
            c.useKinds(plugins.kinds)
            // A profile of a plugin's kind opens only while that plugin is installed and on; its rows that
            // can't be read don't open at all.
            profile?.let { p ->
                runCatching { c.configureProfile(p) }.onFailure {
                    // A missing provider leaves a fresh core configured for Subsonic. Publishing
                    // that core under the plugin's key would make Home use it until a switch.
                    if (it is dev.nori.music.ffi.model.CoreException.NoProvider ||
                        it is dev.nori.music.ffi.model.CoreException.Db || it is dev.nori.music.ffi.model.CoreException.Repairing) throw it
                    NoriLog.w("profile ${p.id} not opened: ${it.message}")
                }
            }
        }

    private fun SavedServer.net() = NetProfile(url, altUrl, musicFolderIds, altMaxBitRate.coerceAtLeast(0).toUInt())

    /** The phone's settings changed: plugins' titles on Home and in Search follow its language. */
    fun configurationChanged(config: android.content.res.Configuration) {
        if (AppLanguage.systemTag(config) != plugins.systemLocale.value) pluginScope.launch { logged("plugins: language") { plugins.systemLocaleChanged() } }
    }

    /** Called off the main thread at process start. */
    fun warmUp() {
        val t = android.os.SystemClock.elapsedRealtime()
        logged("plugins") { kotlinx.coroutines.runBlocking { plugins.refresh() } }
        val open = logged("opening the profile") { core } != null
        http; sources
        sync.start()
        if (open && settings.value.loggedIn) player.showSaved()
        dev.nori.music.NoriLog.i("core ready in ${android.os.SystemClock.elapsedRealtime() - t} ms")
    }

    /**
     * The AutoEQ headphone list kept on the device. The core decides whether it is due (switched on, an
     * unmetered network, missing or a month old) and does nothing otherwise, so this is called when the app
     * starts and when the network turns unmetered, never on a timer. How many headphones it now offers,
     * or null when nothing was fetched.
     */
    suspend fun keepAutoEqList(): UInt? = withContext(Dispatchers.IO) {
        runCatching { client.autoeqUpdate(false, http.metered) }
            .onFailure { dev.nori.music.NoriLog.w("autoeq list: ${it.message}") }
            .getOrNull()
    }

    /**
     * A profile with two addresses: the core asks the first one briefly and uses the second if it does not
     * answer. Runs when the app comes to the foreground and after a request failed, never on a timer.
     * Returns true when the address in use changed.
     */
    suspend fun chooseAddress(): Boolean = withContext(Dispatchers.IO) {
        if (settings.value.server == null) return@withContext false
        client.chooseAddress()
    }

    /**
     * Checks the profile with its provider before keeping it (the core's `check_login`): a server is
     * tried through its second address and, without token auth (error 41), with legacy auth, which is
     * then remembered.
     */
    suspend fun login(form: SavedServer, how: dev.nori.music.ffi.settings.SignIn): SavedServer = withContext(Dispatchers.IO) {
        // A server and user already saved is that profile logged in to again, not a copy with an empty
        // library and no downloads (the core's `server_for_login`).
        val draft = plugins.kinds.loginProfile(settings.value.serverList(), form)
        val old = settings.value.server
        val checked = try {
            http.configure(draft)
            lifted { plugins.kinds.checkLogin(transport, settings.core, draft) }
        } catch (e: Exception) {
            http.configure(old)
            throw e
        }
        if (how == dev.nori.music.ffi.settings.SignIn.ADDED && !checked.playbackProvider) {
            val accepted = dev.nori.music.ffi.settings.checkedProfileLooks(settings.value.servers, checked)
            activateProfile(accepted, save = true)
            return@withContext accepted
        }
        // Saved, or a group's new member: what is in use stays in use (the core's `servers_signed_in`), and
        // opens again, playing on, where the change reaches it (`in_use_holds`).
        // The picture can change while the provider checks the sign-in or while this edit retries.
        var accepted = checked
        settings.update { p ->
            accepted = dev.nori.music.ffi.settings.checkedProfileLooks(p.servers, checked)
            p.withServers(dev.nori.music.ffi.settings.serversSignedIn(p.serverList(), accepted, how))
        }
        val inUse = settings.value.server
        if (inUse != null && dev.nori.music.ffi.settings.inUseHolds(settings.value.serverList(), accepted.id)) activate(inUse) else http.configure(inUse)
        accepted
    }

    /**
     * Select a saved profile by ID. Its settings may have changed since the user saw the row.
     */
    fun activate(profile: SavedServer) = activateProfile(profile, save = false)

    /** Only a successful sign-in or a jam creates or replaces a saved profile. */
    private fun activateProfile(profile: SavedServer, save: Boolean) {
        if (!save && settings.value.servers.none { it.id == profile.id }) return
        // Each profile's downloads run only while it is in use, through its own connections.
        downloads.switching()
        // An import's matches are this profile's songs: it ends.
        imports.close()
        val left = settings.value.server?.takeIf { dev.nori.music.ffi.remote.isPassingKey(it.apiKey) && it.id != profile.id }
        if (left != null && dev.nori.music.ffi.remote.isGuestKey(left.apiKey)) remotes.leave()
        // The playback service saves the queue it plays to the profile it was, and takes up this one's.
        // The old core is dropped, not closed: a request may still be using it, and the cleaner frees it.
        synchronized(lock) { opened = null; _unopened.value = null }
        settings.update { p ->
            val selected = if (save) profile else p.servers.firstOrNull { it.id == profile.id } ?: return@update p
            p.withServers(dev.nori.music.ffi.settings.serversActivated(p.serverList(), selected))
        }
        http.configure(settings.value.server)
        library.onServerChanged()
        library.onProfileChanged()
        remotes.refresh()
        left?.let { removeLater(it.id) }
        syncWhenDue()
    }

    /**
     * Syncs the offline index when the core says it is due (`Client::sync_due`): a library of files is read
     * again, a server's when its library changed since the last sync. As the app comes to the front, as a
     * profile opens, and after a song would not play. Only files new or changed are read; nothing polls.
     */
    fun syncWhenDue() {
        if (settings.value.loggedIn) pluginScope.launch { logged("index sync") { library.syncIfDue(asked = false) } }
    }

    /** [syncWhenDue] as the user asks for what is new: the servers are asked now, on any network. */
    fun syncAsked() {
        if (settings.value.loggedIn) pluginScope.launch { logged("index sync") { library.syncIfDue(asked = true) } }
    }

    /**
     * Apply [change] to the latest profiles. Reopen the profile in use if its sources changed.
     */
    fun sourcesChanged(change: (ServerList) -> ServerList) {
        val before = settings.value.serverList()
        settings.update { p -> p.withServers(change(p.serverList())) }
        reopenIfRemade(before)
    }

    /**
     * Saved profile [id] moved in or out of a group, and the groups it leaves without members, those in
     * [agreed], removed with it (the core's `servers_profile_placed`), written before what the groups kept is
     * forgotten; whether it moved. The profile in use as the move leaves it (the core's `in_use_after`): a group in use among
     * those gives way to the next profile; one whose members changed opens again. Throws the core's
     * CoreException when the move couldn't be saved: nothing moved.
     */
    suspend fun profilePlaced(id: String, to: dev.nori.music.ffi.settings.ProfilePlace, agreed: List<String>): Boolean {
        val before = withContext(Dispatchers.IO) { settings.profilePlaced(id, to, agreed) } ?: return false
        when (dev.nori.music.ffi.settings.inUseAfter(before, settings.value.serverList(), id, agreed)) {
            dev.nori.music.ffi.settings.InUseAfter.WENT -> profilesGone(before, agreed)
            dev.nori.music.ffi.settings.InUseAfter.SAME -> agreed.forEach(::forgetServer)
            dev.nori.music.ffi.settings.InUseAfter.JOINED, dev.nori.music.ffi.settings.InUseAfter.REOPENS -> {
                agreed.forEach(::forgetServer)
                settings.value.server?.let(::activate)
            }
        }
        return true
    }

    /**
     * Playback-only profile [id] plays for library or group [target] from now on; a library in no group gets
     * a new one called [name], in use at once where the library was. Whether it was paired; throws the core's
     * CoreException when it couldn't be saved.
     */
    suspend fun playbackPaired(id: String, target: String, name: String): Boolean {
        withContext(Dispatchers.Main.immediate) {
            if (settings.value.server?.kind != ServerKind.Group) {
                dev.nori.music.playback.PlaybackService.keepBeforePairing?.invoke(target)
            }
        }
        val before = withContext(Dispatchers.IO) { settings.playbackPaired(id, target, name) } ?: return false
        profilesGone(before, emptyList())
        return true
    }

    /**
     * The saved profiles changed from [before], written, and [gone] went: the session open closes when
     * another profile is in use now (its own went, lost its last library, or was grouped), what those gone
     * kept is forgotten, and the profile in use opens again where it plays from other profiles now.
     */
    private fun profilesGone(before: dev.nori.music.ffi.settings.ServerList, gone: List<String>) {
        val switched = before.activeServerId != settings.value.activeServerId || before.activeServerId in gone
        if (switched) { downloads.switching(); synchronized(lock) { opened = null; _unopened.value = null } }
        gone.forEach(::forgetServer)
        if (switched) {
            http.configure(settings.value.server)
            library.onServerChanged()
            library.onProfileChanged()
            remotes.refresh()
            syncWhenDue()
        }
        else reopenIfRemade(before)
    }

    /**
     * Opens the profile in use again when the saved profiles, [before] this change, leave it playing from
     * other profiles: a group whose members changed (the core's `in_use_remade`).
     */
    private fun reopenIfRemade(before: dev.nori.music.ffi.settings.ServerList) {
        val now = settings.value.server ?: return
        if (dev.nori.music.ffi.settings.inUseRemade(before, settings.value.serverList())) activate(now)
    }

    /** Settings that do not need the server asked again: headers, Wi-Fi only, music folder, name. */
    fun updateServer(id: String, edit: (SavedServer) -> SavedServer) {
        editProfile(id, edit)
        serverUpdated(id)
    }

    /** Apply the connection settings already saved by the core. */
    fun serverUpdated(id: String) {
        val active = settings.value.server ?: return
        if (id == active.id) {
            http.configure(active)
            opened?.takeIf { it.key == id }?.client?.setProfile(active.net())
            library.onServerChanged()
        } else if (id in active.members) {
            // A member of the group in use: its requests go through its clients, made anew.
            http.configure(active)
        }
    }

    /** A profile's [icon] chosen: only what its circle shows changes; any icon but a picture lets its picture go. */
    fun setProfileIcon(profile: SavedServer, icon: dev.nori.music.ffi.settings.ProfileIcon) =
        editProfile(profile.id) { dev.nori.music.ffi.settings.profileWithIcon(it, icon) }

    /** A profile's circle showing picture [name], kept by the core's `profile_picture_kept`. */
    fun setProfilePicture(profile: SavedServer, name: String) = editProfile(profile.id) { dev.nori.music.ffi.settings.profileWithPicture(it, name) }

    /** A profile renamed; blank, it is called after its provider again. */
    fun renameProfile(profile: SavedServer, name: String) = editProfile(profile.id) { it.copy(name = name.trim()) }

    /** Group [profile] with its items showing the member each comes from, or not. */
    fun showSources(profile: SavedServer, on: Boolean) = editProfile(profile.id) { dev.nori.music.ffi.settings.profileSourcesShown(it, on) }

    /** Signs in to the scrobbling account [form] describes (the core's `Client::sign_in_scrobbler`). */
    suspend fun signInScrobbler(form: dev.nori.music.ffi.ScrobblerForm): dev.nori.music.ffi.settings.SavedScrobbler = client.signInScrobbler(form)
    suspend fun scrobblerApproval(form: dev.nori.music.ffi.ScrobblerForm): dev.nori.music.ffi.ScrobblerApproval = client.scrobblerApproval(form)

    /** Change the saved profile without reopening its connection. */
    fun editProfile(id: String, edit: (SavedServer) -> SavedServer) {
        settings.update { p -> p.withServers(p.serverList().editedProfile(id, edit)) }
    }

    /**
     * Removes saved profile [id], written before what it kept is forgotten. Which one takes over when the one
     * in use goes is the core's (`settings::servers_removed`); a member of the group in use: the group opens
     * again without it. Throws the core's CoreException when the removal couldn't be saved: nothing changed.
     */
    suspend fun removeServer(id: String) {
        val before = withContext(Dispatchers.IO) { settings.profileRemoved(id) } ?: return
        profilesGone(before, listOf(id))
    }

    suspend fun logout() = settings.value.server?.let { removeServer(it.id) }

    /** [removeServer] from where nothing waits for it, on the main thread; a failure is logged. */
    private fun removeLater(id: String) = mainScope.launch { logged("removing a profile") { removeServer(id) } }

    /**
     * Removed profile [id]'s rows in the app's database, and its downloads with their files; a whole library
     * is a lot of rows, so not on this thread.
     */
    private fun forgetServer(id: String) {
        val db = File(context.filesDir, dev.nori.music.ffi.db.dbFileName()).path
        Thread({
            logged("forgetting a removed profile") {
                val names = dev.nori.music.ffi.transfers.profileDownloadNames(db, id)
                if (downloads.forget(names)) dev.nori.music.ffi.transfers.profileForget(db, id)
            }
        }, "nori-forget").start()
    }

    private val _syncs = MutableStateFlow(0)
    /** How often sync changed the saved profiles: a picture alone leaves each as it was. */
    val syncs: StateFlow<Int> = _syncs

    /**
     * Sync changed the saved profiles, which the core already keeps (the core's `ProfilesSynced`): the
     * settings here follow, a removed profile's rows go, and the profile in use opens again when it
     * changed or another took its place. Main thread.
     */
    fun profilesSynced(synced: dev.nori.music.ffi.sync.ProfilesSynced) {
        // The pairing screen may already have reloaded settings. Compare with the profile actually opened.
        val previous = opened?.profile
        settings.reload()
        _syncs.value++
        synced.removed.forEach(::forgetServer)
        when (synced.active) {
            dev.nori.music.ffi.sync.ActiveProfile.SAME -> {}
            dev.nori.music.ffi.sync.ActiveProfile.EDITED -> settings.value.server?.let { p ->
                // A plugin reads its sign-in when the profile opens, independently of HTTP.
                val accountChanged = p.kind is ServerKind.Plugin && (previous?.kind != p.kind ||
                    previous.user != p.user || previous.apiKey != p.apiKey || previous.password != p.password || previous.url != p.url)
                if (p.kind == ServerKind.Group || accountChanged) activate(p)
                else {
                    http.configure(p)
                    opened?.takeIf { it.key == p.id }?.client?.setProfile(p.net())
                    library.onServerChanged()
                    syncWhenDue()
                }
            }
            dev.nori.music.ffi.sync.ActiveProfile.SWITCHED -> {
                player.clear()
                imports.close()
                // A collector may already have opened the new key and claimed its downloads.
                synchronized(lock) {
                    if (opened?.key != settings.value.activeServerId) {
                        downloads.switching()
                        opened = null
                    }
                    if (_unopened.value?.key != settings.value.activeServerId) _unopened.value = null
                }
                http.configure(settings.value.server)
                library.onServerChanged()
                library.onProfileChanged()
                remotes.refresh()
                // Its library was never read here.
                syncWhenDue()
            }
        }
    }

    /** The account being edited. A group member already has a client using its own connections. */
    @Volatile private var apart: Pair<String, Client?>? = null

    /**
     * The account calls below act on [profile]'s account from now on, through a client of its own over its own
     * connections (its proxy) when it is not the profile in use, so editing it opens nothing else; null goes
     * back to the one in use.
     */
    fun lookAtAccountOf(profile: SavedServer?) {
        val active = settings.value.server
        if (profile == null || profile.id == active?.id) {
            apart = null
            return
        }
        apart = profile.id to null
        val member = opened?.takeIf { it.key == active?.id }?.members?.get(profile.id)
        apart = profile.id to (member ?: run {
            val own = http.transportOf(profile)
            Client(openCore(dev.nori.music.ffi.settings.serverDb(profile.id), profile), own, CoverNet().also { it.setTransport(own) }).also { it.setProfile(profile.net()) }
        })
    }

    /** Follow a reopened member, but keep the ID and client of a call together until it finishes. */
    private fun accountNow(editing: Pair<String, Client?>? = apart): Pair<String, Client>? {
        val active = settings.value.activeServerId
        val current = opened?.takeIf { it.key == active }
        return viewedAccount(active, current?.client, current?.members.orEmpty(), editing)
    }

    private suspend fun accountTarget(): Pair<String, Client> {
        val editing = apart
        accountNow(editing)?.let { return it }
        val id = editing?.first ?: settings.value.activeServerId
        val target = withContext(Dispatchers.IO) { active() }
        return id to checkNotNull(target.clientFor(id))
    }

    private fun accountChanged(target: Pair<String, Client>) {
        val (id, client) = target
        val profile = settings.value.server ?: return
        if (id != profile.id && id !in profile.members) return
        val showing = opened?.takeIf { it.key == profile.id } ?: return
        // Pairing can have reopened this account while the provider was signing it in.
        if (showing.clientFor(id) !== client) return activate(profile)
        if (id == profile.id) return library.onAccountChanged()
        mainScope.launch {
            // A second signed-in member may leave the group's combined rules unchanged.
            // Update which sources feed its mixes before Home asks for them again.
            logged("group account rules") { withContext(Dispatchers.IO) { showing.client.rulesSettled() } }
            if (opened === showing) library.onAccountChanged()
        }
    }

    /** The proxy of the profile whose account is looked at, which its sign-in page goes through. */
    fun accountProxy(): dev.nori.music.ffi.settings.SavedProxy? {
        val id = apart?.first ?: settings.value.activeServerId
        return settings.value.servers.firstOrNull { it.id == id }?.proxy
    }

    /**
     * Signs the account looked at in with [answer] (the core's `Client::sign_in`, its provider's): signed
     * in, the profile keeps the account's name, which brings its library and hearts.
     */
    suspend fun signIn(answer: String): dev.nori.music.ffi.SignInResult {
        val target = accountTarget()
        val r = withContext(Dispatchers.IO) { target.second.signIn(answer) }
        signedIn(target, r)
        return r
    }

    /**
     * How a sign-in went, whichever way it went (a page, pasting, a code). Main thread. Profile sync
     * accepts a sign-in only to the account the profile syncs with, and signs another one out again (the
     * core's `Client::synced_sign_in`): the profile keeps what it was called.
     */
    private fun signedIn(target: Pair<String, Client>, r: dev.nori.music.ffi.SignInResult) {
        if (r !is dev.nori.music.ffi.SignInResult.SignedIn) return
        val (id, client) = target
        _otherAccount.value = null
        pluginScope.launch {
            val check = client.syncedSignIn(sync.call { it }, id, r.name)
            val other = check as? dev.nori.music.ffi.sync.SignInCheck.OtherAccount
            withContext(Dispatchers.Main) {
                if (other != null) {
                    _otherAccount.value = OtherAccount(id, other.name)
                } else {
                    updateServer(id) { it.copy(user = r.name) }
                }
                accountChanged(target)
            }
            if (other == null) {
                // A code can finish after the first index check, while the profile was still signed out.
                val active = settings.value.server
                if (active != null && (id == active.id || id in active.members)) syncWhenDue()
                logged("account picture") { keepAccountPicture(target, new = true) }
            }
        }
    }

    private val _otherAccount = MutableStateFlow<OtherAccount?>(null)

    /** The last sign-in profile sync refused, being to another account than the profile's. */
    val otherAccount: StateFlow<OtherAccount?> = _otherAccount

    /**
     * Signs the profile in use's account in with a code allowed in a browser (the core's
     * `Client::sign_in_with_code`), on a thread of its own: [heard] is told the code, then how it went
     * (finished with [signedIn]). It checks until it comes to something or is stopped. Main thread: null
     * while the account's profile is not open.
     */
    fun signInWithCode(heard: (dev.nori.music.ffi.SignInEvent) -> Unit): dev.nori.music.ffi.CodeSignIn? {
        val target = accountNow() ?: return null
        return target.second.signInWithCode(object : dev.nori.music.ffi.CodeHeard {
            override fun heard(event: dev.nori.music.ffi.SignInEvent) {
                if (event is dev.nori.music.ffi.SignInEvent.Answered) mainScope.launch { signedIn(target, event.result) }
                heard(event)
            }
        })
    }

    /** Signing in to the account looked at offered, and why (the core's `sign_in_offer`). */
    suspend fun signInOffer(): dev.nori.music.ffi.SignInEvent = accountTarget().second.let { withContext(Dispatchers.IO) { it.signInOffer() } }

    /** What the offer's sign-in opens: the provider's code or its page (the core's `sign_in_open`). */
    suspend fun signInOpen(): dev.nori.music.ffi.SignInEvent? = accountTarget().second.let { withContext(Dispatchers.IO) { it.signInOpen() } }

    /** Signs the account looked at out here. From the main thread. */
    suspend fun signOut() {
        val target = accountTarget()
        withContext(Dispatchers.IO) { target.second.signOut() }
        updateServer(target.first) { it.copy(user = "", picture = null) }
        accountChanged(target)
    }

    /**
     * Keeps the picture of the account looked at as it acts now on its profile, for its circle (the core's
     * `Client::account_picture`). With none to be had (signed out here, or away from the network) the one
     * kept stays: it may be another device's, and it syncs.
     */
    suspend fun keepAccountPicture() = keepAccountPicture(accountTarget(), new = false)

    /** Of a [new] account, one without a picture leaves none. */
    private suspend fun keepAccountPicture(target: Pair<String, Client>, new: Boolean) {
        val (id, client) = target
        val picture = withContext(Dispatchers.IO) { client.accountPicture() }
        if (picture == null && !new) return
        withContext(Dispatchers.Main) {
            editProfile(id) { it.copy(picture = picture) }
        }
    }

    suspend fun account(): dev.nori.music.ffi.AccountState = accountTarget().second.let { withContext(Dispatchers.IO) { it.account() } }

    /** Those the signed-in account may act as, the account's own first (the core's `Client::identities`). */
    suspend fun identities(): List<dev.nori.music.ffi.Identity> = accountTarget().second.let { withContext(Dispatchers.IO) { lifted { it.identities() } } }

    /** Acts as [identities]' entry [index] from now on: the library's lists and hearts are read again as its. */
    suspend fun chooseIdentity(index: Int) {
        val target = accountTarget()
        withContext(Dispatchers.IO) { lifted { target.second.chooseIdentity(index.toUInt()) } }
        accountChanged(target)
        keepAccountPicture(target, new = true)
    }

    /**
     * What to show about the account now (the core's `Client::sign_in_due`): [added] says how a profile
     * just opened was added; otherwise signing in again is offered when its session ended.
     */
    suspend fun signInDue(added: dev.nori.music.ffi.AfterAdding?): dev.nori.music.ffi.SignInEvent? = withContext(Dispatchers.IO) { client.signInDue(added) }

    suspend fun stopReminding() = withContext(Dispatchers.IO) { client.stopReminding() }

    init {
        pluginScope.launch {
            plugins.restarted.collect { restarted ->
                // A successfully opened profile (including a group missing one member) still
                // points at the previous worker. A failed open is handled by readyProfiles below.
                val old = synchronized(lock) { opened } ?: return@collect
                if (old.providers.none { it in restarted }) return@collect
                withContext(Dispatchers.Main) {
                    if (opened === old && settings.value.activeServerId == old.key) settings.value.server?.let(::activate)
                }
            }
        }
        pluginScope.launch {
            readyProfiles(
                settings.prefs.map { prefs -> prefs.server?.let { p -> (p.kind as? ServerKind.Plugin)?.let { p.id to it.id } } }.distinctUntilChanged(),
                unopened.map { it?.takeIf { u -> u.error is dev.nori.music.ffi.model.CoreException.NoProvider }?.key },
                plugins.providers.map { providers -> providers.mapNotNull { (it.kind as? ServerKind.Plugin)?.id }.toSet() },
            ).collect { key ->
                if (settings.value.activeServerId == key && unopened.value?.key == key) retryOpen()
            }
        }
    }

    /**
     * The removal of a visitor's profile left from the last run: it lasts while the app runs. Down here because
     * removing one uses the fields above.
     */
    private val visitorGone = settings.value.server?.takeIf { dev.nori.music.ffi.remote.isVisitorKey(it.apiKey) }?.let { removeLater(it.id) }

    // Last: the downloads thread opens the core, whose plugins may call back into any field above.
    init { downloads.start() }

    companion object {
        /** Opens a profile's core (the core's `Core::new`). A debug build's check swaps it to fail an open. */
        @Volatile var opener: (String, String, Session) -> Core = ::Core

        @Volatile private var instance: Nori? = null
        fun get(context: Context): Nori = instance ?: synchronized(this) { instance ?: Nori(context.applicationContext).also { instance = it } }
    }
}
