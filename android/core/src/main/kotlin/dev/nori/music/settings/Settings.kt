package dev.nori.music.settings

import android.content.Context
import kotlinx.coroutines.flow.MutableStateFlow
import dev.nori.music.ffi.model.EqKind
import dev.nori.music.ffi.settings.BandChannel
import dev.nori.music.ffi.settings.EqLevel
import dev.nori.music.ffi.settings.SavedQuality
import dev.nori.music.ffi.settings.SavedServer
import dev.nori.music.ffi.settings.ServerKind
import dev.nori.music.ffi.settings.SettingChange
import dev.nori.music.ffi.settings.SoundTool
import dev.nori.music.ffi.settings.ServerList
import dev.nori.music.ffi.settings.SoundBand
import dev.nori.music.ffi.settings.SoundSettings
import dev.nori.music.ffi.settings.StoredPrefs
import dev.nori.music.ffi.settings.serverLabel
import dev.nori.music.ffi.db.dbFileName
import dev.nori.music.ffi.settings.prefsSound
import dev.nori.music.ffi.settings.prefsWithSound
import dev.nori.music.ffi.settings.eqModelGet
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.update

// The settings are the core's `StoredPrefs` (settings.rs), its enums included: what each setting is,
// its default and its range are said there once. Here are only a few conveniences over them.

/** Whether each band kind has a gain and a slope, and the equalizer's ranges: the core's (`settings::eq_model`), asked once. */
val EQ by lazy { eqModelGet() }

/** Whether the band kind has a gain to set (the core's `EqModel`, in `EqKind`'s order). */
val EqKind.usesGain: Boolean get() = EQ.bandKinds[ordinal].usesGain

/** Whether the band kind's width is a slope rather than a Q. */
val EqKind.slope: Boolean get() = EQ.bandKinds[ordinal].slope

/** A new server profile: only its id, everything else empty. */
fun newServer(id: String) = SavedServer(
    id = id, kind = ServerKind.Subsonic, name = "", url = "", altUrl = "", user = "", password = "", apiKey = "", legacyAuth = false, headers = emptyMap(),
    allowSelfSigned = false, clientCert = "", clientCertPassword = "", proxy = null, wifiOnly = false, musicFolderIds = emptyList(), altMaxBitRate = 0,
    icon = dev.nori.music.ffi.settings.ProfileIcon.LETTER, picture = null, scrobbleOff = false, scrobblers = emptyList(), folders = emptyList(),
)

/** Its name, or else the host of its address (the core's `settings::label`). */
val SavedServer.label: String get() = serverLabel(name, url)

/** The server in use. */
val StoredPrefs.server: SavedServer? get() = servers.firstOrNull { it.id == activeServerId }
val StoredPrefs.loggedIn get() = server != null
val StoredPrefs.serverUrl get() = server?.url.orEmpty()
val StoredPrefs.user get() = server?.user.orEmpty()

private object Preamp {
    var of: StoredPrefs? = null
    var db = 0f
}

/**
 * The pre-amp in effect: the one set, or the automatic one (the core's `SoundSettings::effective_preamp_db`),
 * worked out once per settings record. Over plain JNI: a band's drag makes new settings on every step, and
 * the screen shows this for each.
 */
val StoredPrefs.effectivePreampDb: Float
    get() = synchronized(Preamp) {
        if (Preamp.of !== this) {
            Preamp.db = dev.nori.music.playback.Dsp.effectivePreampDb(
                eqEnabled, eqPreampDb ?: 0f, eqPreampDb == null, eqMode == dev.nori.music.ffi.settings.EqMode.GRAPHIC,
                IntArray(eqBands.size) { eqBands[it].kind.ordinal }, FloatArray(eqBands.size) { eqBands[it].gainDb }, eqGraphic.toFloatArray(),
            )
            Preamp.of = this
        }
        Preamp.db
    }

/** The part of the settings a sound profile remembers; its JSON is read and written by the core (`settings.rs`). */
typealias Sound = SoundSettings

fun StoredPrefs.sound(): Sound = prefsSound(this)

fun StoredPrefs.withSound(s: Sound): StoredPrefs = prefsWithSound(this, s)

/** The saved servers and the one in use, as the core edits them (`settings::servers_*`). */
fun StoredPrefs.serverList() = ServerList(servers, activeServerId)

fun StoredPrefs.withServers(list: ServerList) = copy(servers = list.servers, activeServerId = list.activeServerId)

/** A dialog can outlive the row that opened it. Apply only its edit to the saved profile. */
internal fun ServerList.editedProfile(id: String, edit: (SavedServer) -> SavedServer) =
    copy(servers = servers.map { if (it.id == id) edit(it) else it })

/**
 * The settings are the core's (`settings_store.rs`): it reads them once, keeps them and writes them to
 * the app's database whenever they change. The playback service needs them synchronously on start,
 * and this is a few rows read once.
 */
class Settings(private val context: Context) {
    /** The core's live settings, which the queue session and the player read. */
    val core = dev.nori.music.ffi.settings.Settings()

    /** [core] as the equalizer's doors take it ([SoundEdit]), for the process's life. */
    internal val handle = core.uniffiCloneHandle()

    private val _repair = MutableStateFlow<dev.nori.music.ffi.db.Repair?>(null)
    /** What repairing the app's damaged data did, until the user has closed it ([repairSaid]); null when nothing was repaired. */
    val repair: StateFlow<dev.nori.music.ffi.db.Repair?> = _repair

    private val state = MutableStateFlow(load())

    /** The settings as the user set them, which the settings screens show and edits start from. */
    val prefs: StateFlow<StoredPrefs> = state
    val value get() = state.value

    /** Whether enabled plugins override some settings now ([asked]); while not, [effective] is [prefs]. */
    @Volatile private var overridden = false
    private val inEffect = MutableStateFlow(state.value)

    /** The settings in effect: [prefs] with what enabled plugins override laid over them. What the app does reads these. */
    val effective: StateFlow<StoredPrefs> = inEffect

    /** [state] changed by [change], and [inEffect] with it. */
    private fun set(change: (StoredPrefs) -> StoredPrefs) {
        state.update(change)
        laidAgain()
    }

    private fun laidAgain() {
        val p = state.value
        inEffect.value = if (overridden) core.effective() ?: p else p
        receivers(inEffect.value)
    }

    /** Whether [dev.nori.music.playback.PlayOnBluetooth] was last turned on here; null before the first look. */
    private var playsOnBluetooth: Boolean? = null

    /**
     * The manifest receivers the settings in effect turn on, changed only when that setting does. Looked at
     * once on start too: settings restored with the app's data (a new phone) bring the setting back but not
     * the receiver's state.
     */
    @Synchronized
    @androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)
    private fun receivers(p: StoredPrefs) {
        if (p.playOnBluetooth == playsOnBluetooth) return
        playsOnBluetooth = p.playOnBluetooth
        dev.nori.music.playback.PlayOnBluetooth.enable(context, p.playOnBluetooth)
    }

    init {
        receivers(inEffect.value)
    }

    /**
     * What each change asks of the player, as the core says (settings_store.rs: APPLY_AUDIO 1,
     * APPLY_GAIN 2, REPLAN 4, SOUND 8); nothing for a change only screens care about.
     */
    private val _effects = kotlinx.coroutines.flow.MutableSharedFlow<Int>(extraBufferCapacity = 16)
    val effects: kotlinx.coroutines.flow.SharedFlow<Int> = _effects

    /** The change can run again if sync updated the profiles before the screen caught up. */
    @Synchronized
    fun update(change: (StoredPrefs) -> StoredPrefs) {
        var before = state.value
        while (true) {
            val next = change(before)
            if (next == before) {
                if (before !== state.value) reload()
                return
            }
            val edited = next.activeServerId != before.activeServerId || next.servers != before.servers
            val effect = core.putIfProfiles(next, if (edited) before.serverList() else null)
            if (effect == null) {
                before = core.current() ?: return
                continue
            }
            // The core first: anything reacting to the new value reads it from there.
            set { next }
            if (effect != 0u) _effects.tryEmit(effect.toInt())
            return
        }
    }

    /** Where a band crosses to the core and back; one for the settings, taken in turn. */
    private val band = FloatArray(5)

    /**
     * One equalizer band changed, on every step of a slider: edited in the core where the settings are
     * kept, which holds it in range, and only that band replaced here. Building and comparing the whole
     * settings record for each step was most of what a drag cost.
     */
    fun setBand(index: Int, b: SoundBand) {
        val effect: Int
        val kept: SoundBand
        synchronized(band) {
            band[0] = b.kind.ordinal.toFloat(); band[1] = b.freq; band[2] = b.gainDb; band[3] = b.q; band[4] = b.channel.ordinal.toFloat()
            effect = SoundEdit.setBand(handle, index, band)
            if (effect < 0) return
            kept = SoundBand(EqKind.entries[band[0].toInt()], band[1], band[2], band[3], BandChannel.entries[band[4].toInt()])
        }
        set { p -> if (index in p.eqBands.indices) p.copy(eqBands = p.eqBands.toMutableList().also { it[index] = kept }) else p }
        if (effect != 0) _effects.tryEmit(effect)
    }

    /** Pre-amp, balance, limiter ceiling or volume boost moved; edited in the core like a band, which holds and snaps it. */
    fun setLevel(level: EqLevel, value: Float) {
        val r = SoundEdit.setLevel(handle, level.ordinal, value)
        if (r == -1L) return
        val kept = java.lang.Float.intBitsToFloat((r ushr 32).toInt())
        set { p ->
            when (level) {
                EqLevel.PREAMP -> p.copy(eqPreampDb = kept)
                EqLevel.BALANCE -> p.copy(balance = kept)
                EqLevel.LIMITER -> p.copy(limiterThresholdDb = kept)
                EqLevel.VOLUME_BOOST -> p.copy(volumeBoostDb = kept)
            }
        }
        val effect = r.toInt()
        if (effect != 0) _effects.tryEmit(effect)
    }

    /** One graphic equalizer slider moved; edited in the core like a band, which holds it in range. */
    fun setGraphic(index: Int, value: Float) {
        val r = SoundEdit.setGraphic(handle, index, value)
        if (r == -1L) return
        val kept = java.lang.Float.intBitsToFloat((r ushr 32).toInt())
        // Moved by hand, the sliders are no longer a headphone correction (the core forgets it too).
        set { p -> if (index in p.eqGraphic.indices) p.copy(eqGraphic = p.eqGraphic.toMutableList().also { it[index] = kept }, eqGraphicTarget = emptyList()) else p }
        val effect = r.toInt()
        if (effect != 0) _effects.tryEmit(effect)
    }

    /**
     * A change by name the core has already kept (`setting_set`): taken in here, and nothing sent back.
     */
    @Synchronized
    fun took(change: SettingChange) {
        val next = change.prefs
        val before = state.value
        // A sync notification can overtake a change returned from a background thread.
        val current = if (before.servers != next.servers || before.activeServerId != next.activeServerId) core.current() ?: next else next
        set { current }
        if (change.effect != 0u) _effects.tryEmit(change.effect.toInt())
    }

    /** What a plugin's layer changed of the settings in effect; its effect is told as a change's is. */
    fun asked(effect: UInt) {
        overridden = core.overridden()
        laidAgain()
        if (effect != 0u) _effects.tryEmit(effect.toInt())
    }

    /**
     * One of the equalizer screen's tools, used where the core keeps the settings; only the sound part
     * comes back. Returns how many bands there are now. Throws, saying why, for an import with no filters.
     */
    fun soundTool(tool: SoundTool): Int {
        val c = core.soundTool(tool) ?: return state.value.eqBands.size
        set { it.withSound(c.sound) }
        if (c.effect != 0u) _effects.tryEmit(c.effect.toInt())
        return c.sound.eqBands.size
    }

    /**
     * Saved profile [id] moved to [to], removing the groups it empties, [agreed]: written at once by the core
     * over the profiles in the database (`Settings::profile_place`) and taken in here. The profiles it started
     * from, or null when it moves nowhere there. Throws the core's CoreException when the write failed, and
     * nothing changed. Not on the main thread: it waits for the database.
     */
    fun profilePlaced(id: String, to: dev.nori.music.ffi.settings.ProfilePlace, agreed: List<String>): ServerList? =
        core.profilePlace(id, to, agreed)?.let { took(it.change); it.before }

    /** Playback-only profile [id] paired with library or group [target] (the core's `pair_playback`), as [profilePlaced] writes a move. */
    fun playbackPaired(id: String, target: String, name: String): ServerList? =
        dev.nori.music.ffi.pairPlayback(core, id, target, name)?.let { took(it.change); it.before }

    /** Saved profile [id] removed (`Settings::profile_remove`), as [profilePlaced] writes a move. */
    fun profileRemoved(id: String): ServerList? = core.profileRemove(id)?.let { took(it.change); it.before }

    /** The settings the core changed itself (the profiles sync brought): taken in here, nothing sent back. */
    @Synchronized
    fun reload() {
        core.current()?.let { kept -> set { kept } }
    }

    /**
     * The settings as kept. The client certificates and profile pictures no saved profile uses go now, before
     * a form can import one or a picker keep one.
     */
    private fun load(): StoredPrefs = core.open(java.io.File(context.filesDir, dbFileName()).path).also {
        core.savedServers()?.let { servers ->
            dev.nori.music.ffi.cert.forgetUnusedClientCerts(context.filesDir.path, servers)
            dev.nori.music.ffi.settings.forgetUnusedPictures(context.filesDir.path, servers)
        }
        repairAsked()
    }

    /** Reads [repair] again: a profile's core that opened can have had the database repaired. Not on the main thread. */
    fun repairAsked() {
        _repair.value = core.repair()
    }

    /** The user closed what [repair] said: it is not said again. Not on the main thread. */
    fun repairSaid() {
        _repair.value = null
        core.repairSaid()
    }
}
