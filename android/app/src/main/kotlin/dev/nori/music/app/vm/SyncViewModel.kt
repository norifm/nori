package dev.nori.music.app.vm

import android.app.Application
import androidx.lifecycle.viewModelScope
import dev.nori.music.ffi.settings.SavedServer
import dev.nori.music.ffi.sync.Came
import dev.nori.music.ffi.sync.Confirmation
import dev.nori.music.ffi.sync.MergeOffer
import dev.nori.music.ffi.sync.NearbyDevice
import dev.nori.music.ffi.sync.NeededPlugin
import dev.nori.music.ffi.sync.PairingRefused
import dev.nori.music.ffi.sync.PairSide
import dev.nori.music.ffi.sync.PairingView
import dev.nori.music.ffi.sync.ResetNotice
import dev.nori.music.ffi.sync.Seen
import dev.nori.music.ffi.sync.ServerTyped
import dev.nori.music.ffi.sync.SyncEvent
import dev.nori.music.ffi.sync.SyncState
import dev.nori.music.ffi.sync.Syncing
import dev.nori.music.remote.Remotes
import dev.nori.music.settings.label
import dev.nori.music.logged
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch

/** Where this device's sync stands, as the core says, read off the main thread. */
data class SyncView(
    /** The core answered: before, nothing here is known. */
    val read: Boolean = false,
    /** The `sync` setting. */
    val on: Boolean = true,
    /** The user's own sync server in use; null for nori's. */
    val ownServer: String? = null,
    /** The group's other devices meet on that server: it stays until this phone is unpaired. */
    val serverFixed: Boolean = false,
    /** The auth key this phone holds for the server the settings name; empty when none. */
    val authKey: String = "",
    val state: SyncState = SyncState.Idle,
    /** The core has this phone in a group, while sync runs. */
    val inGroup: Boolean = false,
    val pairing: PairingView = PairingView.Idle,
    /** This device as its group lists it; null while not paired. */
    val me: Seen? = null,
    /** The group's other devices, in the core's order: those in the room first, then the most recently seen. */
    val devices: List<Seen> = emptyList(),
    /** An encrypted copy is kept on the server: by the group, or by the one this phone would start. */
    val keepsCopy: Boolean = true,
    /** Saved profiles that may be one account. */
    val offers: List<MergeOffer> = emptyList(),
    /** The saved profiles that sync: removing one removes it from every paired device. */
    val synced: Set<String> = emptySet(),
    /** The plugins synced profiles play from that this phone lacks (the core's `needed_plugins`). */
    val needed: List<NeededPlugin> = emptyList(),
    /** Install is under way. */
    val installing: Boolean = false,
) {
    val paired: Boolean get() = on && inGroup
}

/** Which side of a pairing this device is on: the new device showing its code, or the one taking another's. */
enum class PairRole { SHOWS, TAKES }

/** What the pairing screen shows now. */
sealed interface PairStep {
    data object Idle : PairStep
    data object Starting : PairStep
    /** The code to show, [short] the code to type beside it; [note] is a refusal the new device goes on waiting after. */
    data class Code(val link: String, val short: String? = null, val note: PairingRefused? = null) : PairStep
    /** The other device took this one's code: join its group, after comparing the words? */
    data class Join(val name: String, val words: List<String>, val mergeGroups: Boolean = false) : PairStep
    /** This side said yes; [name] has yet to. */
    data class Waiting(val name: String) : PairStep
    data object Merging : PairStep
    /** The code shown here ran out: a new one is a tap away. */
    data object RanOut : PairStep
    data class Confirm(val confirmation: Confirmation) : PairStep
    /** This device joined the group. */
    data object Paired : PairStep
    /** The key went to the new device. */
    data object Sent : PairStep
    data class Refused(val reason: PairingRefused) : PairStep
}

/**
 * The pairing screen's step for the core's [view], on [role]'s side, the code shown last being [shown]:
 * the new device keeps showing its code after a refusal it waits on, and its code running out is
 * worded as that, with a new code offered.
 */
fun pairStep(view: PairingView, role: PairRole?, shown: PairingView.Code?): PairStep = when (view) {
    PairingView.Idle -> PairStep.Idle
    PairingView.Starting -> PairStep.Starting
    is PairingView.Code -> PairStep.Code(view.link, view.short)
    is PairingView.Merge -> PairStep.Join(view.name, view.words, mergeGroups = true)
    is PairingView.Join -> PairStep.Join(view.name, view.words)
    is PairingView.Merging -> PairStep.Merging
    is PairingView.Waiting -> PairStep.Waiting(view.name)
    is PairingView.Confirm -> PairStep.Confirm(view.confirmation)
    PairingView.Paired -> PairStep.Paired
    PairingView.Sent -> PairStep.Sent
    is PairingView.Refused -> when {
        role != PairRole.SHOWS -> PairStep.Refused(view.reason)
        view.reason == PairingRefused.Expired -> PairStep.RanOut
        shown != null && (view.reason == PairingRefused.Tampered || view.reason == PairingRefused.Spent) -> PairStep.Code(shown.link, shown.short, view.reason)
        else -> PairStep.Refused(view.reason)
    }
}

/** The side of a pairing the core has under way, which a screen opened later takes up; null for none. */
fun pairRole(view: PairingView): PairRole? = when (view) {
    is PairingView.Code, is PairingView.Join -> PairRole.SHOWS
    is PairingView.Merging -> if (view.side == PairSide.SHOW) PairRole.SHOWS else PairRole.TAKES
    is PairingView.Merge -> if (view.side == PairSide.SHOW) PairRole.SHOWS else PairRole.TAKES
    is PairingView.Waiting -> if (view.side == PairSide.SHOW) PairRole.SHOWS else PairRole.TAKES
    is PairingView.Confirm -> PairRole.TAKES
    else -> null
}

/** A device without profiles opens on its own code. It can still scan another device. */
fun showsCodeAtOnce(view: SyncView, profiles: Int): Boolean = view.on && (!view.paired || profiles == 0)

/** Whether turning Sync this profile off asks about the other devices: only for a profile that syncs. */
fun syncOffAsks(profile: String, view: SyncView): Boolean = view.paired && profile in view.synced

/** Whether Install has anything to fetch: a plugin installed from a file on the other device has no repo. */
fun installOffered(needed: List<NeededPlugin>): Boolean = needed.any { it.repo != null }

/**
 * The events the app tells as its usual notice; a refusal shows where sync stands instead, and being unpaired
 * stands until closed (`SettingsViewModel.unpaired`).
 */
fun told(event: SyncEvent): Boolean = event !is SyncEvent.Refused && event !is SyncEvent.Unpaired

/**
 * Pairing and profile sync for the screens: Your devices, Pair a device, a profile's Sync this profile and
 * the merge offers. Every call reaches the core off the main thread (`Sync.call`); what it says comes back
 * as [view], read again whenever sync says something changed or the profiles did.
 */
class SyncViewModel(app: Application) : NoriViewModel(app) {
    private val sync = nori.sync

    /** This device's name, as pairing gives it to the others. */
    val name: String = Remotes.deviceName(app)
    val kind = Remotes.deviceKind(app)

    private val _view = MutableStateFlow(SyncView())
    val view: StateFlow<SyncView> = _view.asStateFlow()

    private val _role = MutableStateFlow<PairRole?>(null)

    /** The side of the pairing this screen started, if it started one. */
    val role: StateFlow<PairRole?> = _role.asStateFlow()
    private var shown: PairingView.Code? = null
    private val _step = MutableStateFlow<PairStep>(PairStep.Idle)
    val step: StateFlow<PairStep> = _step.asStateFlow()

    private val _moved = MutableStateFlow(false)

    /** The app is to ask, once after the update that made devices pair, to pair this one. */
    val moved: StateFlow<Boolean> = _moved.asStateFlow()

    /** Devices waiting nearby with their pairing screen open. */
    val nearby: StateFlow<List<NearbyDevice>> = sync.nearby

    init {
        val profiles = nori.settings.prefs.map { it.servers }.distinctUntilChanged()
        val setting = nori.settings.prefs.map { it.sync to it.syncServer.orEmpty() }.distinctUntilChanged()
        // A plugin installed or removed changes the plugins the profiles need.
        viewModelScope.launch { combine(sync.changes, profiles, setting, nori.plugins.cards) { _, _, _, _ -> }.collect { read() } }
    }

    /** Reads where sync stands again: on a change, and when a screen comes back. */
    fun read() {
        viewModelScope.launch {
            val p = nori.settings.value
            val next = sync.call { s ->
                val server = s.serverInUse()
                val me = s.thisDevice()
                SyncView(
                    read = true, on = p.sync, ownServer = server.own, serverFixed = server.fixed, authKey = s.authKey(), inGroup = s.inGroup(), state = s.state(), pairing = s.pairing(), me = me,
                    devices = dev.nori.music.ffi.groupDevices(s.devices(), dev.nori.music.ffi.RemoteMe(me?.name ?: name, kind), kindWords()),
                    keepsCopy = s.keepsCopy(), offers = s.offers(), synced = p.servers.map { it.id }.filter(s::synced).toSet(),
                    needed = s.neededPlugins(), installing = _view.value.installing,
                )
            }
            _view.value = next
            (next.pairing as? PairingView.Code)?.let { shown = it }
            _step.value = pairStep(next.pairing, _role.value, shown)
        }
    }

    private var checkedUpgrade = false

    fun askMoved() {
        if (checkedUpgrade) return
        checkedUpgrade = true
        viewModelScope.launch(Dispatchers.IO) {
            _moved.value = logged("sync upgrade notice") { client().movedNotice() } == true
        }
    }

    /** The user answered: the notice does not come back. Rotation or closing the app alone must not dismiss it. */
    fun movedSeen() {
        _moved.value = false
        viewModelScope.launch(Dispatchers.IO) {
            logged("sync upgrade notice seen") { client().movedNoticeSeen() }
        }
    }

    /** Install: the plugins synced profiles need, each from its repo (the core's `Kinds::install_needed`). */
    fun installNeeded(needed: List<NeededPlugin>) {
        // Sync may have added another plugin while the user was deciding.
        if (view.value.installing || view.value.needed != needed || !installOffered(needed)) return
        _view.value = _view.value.copy(installing = true)
        viewModelScope.launch {
            nori.plugins.installNeeded(needed)
            _view.value = _view.value.copy(installing = false)
            read()
        }
    }

    /**
     * The pairing screen opened: it takes up a pairing under way or a code opened from outside the app,
     * or a device in no group shows its code at once, once the core has said where it stands.
     */
    suspend fun opened() {
        val v = view.first { it.read }
        var first = true
        sync.offered.collect { link ->
            if (link != null) {
                if (sync.offered.compareAndSet(link, null)) take(link, Came.LINK)
            } else if (first && _role.value == null) {
                val current = pairRole(v.pairing)
                if (current == null && showsCodeAtOnce(v, nori.settings.value.servers.size)) showCode()
                else {
                    _role.value = current ?: PairRole.TAKES
                    read()
                }
            }
            first = false
        }
    }

    fun closePairing() {
        _role.value = null
        shown = null
        _step.value = PairStep.Idle
        sync.post { it.pairCancel() }
    }

    /** The `sync` setting: off, nothing connects; on, sync starts again if this device is paired. */
    fun setOn(on: Boolean) {
        nori.settings.update { it.copy(sync = on) }
        sync.settingsChanged()
    }

    /**
     * Uses the user's own sync server at [own], as typed, with its auth key [key], from now on; null for nori's.
     * What was typed and doesn't read changes nothing.
     */
    suspend fun useServer(own: String?, key: String): ServerTyped {
        val typed = sync.call { s -> if (own == null) ServerTyped(s.useServer(""), true) else s.useOwnServer(own, key, name) }
        // The core changed its own settings: the app's copy is read again before the next edit writes it back.
        nori.settings.reload()
        read()
        return typed
    }

    /** As [useServer], for a screen that goes. */
    fun leaveServer(own: String?, key: String) {
        viewModelScope.launch { useServer(own, key) }
    }

    fun keepCopy(on: Boolean) = act {
        it.keepCopy(on)
        nori.settings.reload()
    }

    /** Shows this device's code, to join a group. */
    fun showCode() {
        _role.value = PairRole.SHOWS
        shown = null
        act { it.pairShow(name) }
    }

    /** Takes another device's code: scanned, pasted, or a nearby device's. A code that does not read is refused at once. */
    fun take(text: String, came: Came) {
        _step.value = PairStep.Starting
        _role.value = PairRole.TAKES
        act { it.pairTake(text.trim(), came, name) }
    }

    fun take(waiting: NearbyDevice) = take(waiting.link, Came.NEARBY)

    /** The pairing screen opened or closed: while open, devices waiting nearby are listed. */
    fun look(on: Boolean) = sync.look(on)

    /** Yes to the confirmation; [keepCopy] answers the first pairing's question. */
    fun confirm(displayed: Confirmation, keepCopy: Boolean) = act {
        it.pairConfirmDisplayed(displayed, keepCopy)
        nori.settings.reload()
    }

    /** Yes to joining the group whose device took this one's code. */
    fun join() = act { it.pairJoin() }

    fun mergeGroups(words: List<String>) = act { it.pairMerge(words.joinToString(" ")) }

    /** Return to the tab that opened the question. A canceled code cannot be reused. */
    fun cancelQuestion() {
        if (_role.value != PairRole.SHOWS) return cancelPairing()
        shown = null
        act { it.pairCancel(); it.pairShow(name) }
    }

    /** Stops the pairing under way, or forgets how the last one ended. */
    fun cancelPairing() {
        _role.value = PairRole.TAKES
        shown = null
        act { it.pairCancel() }
    }

    /** What Reset pairing does, for its confirmation; null while not paired. */
    suspend fun resetNotice(): ResetNotice? = logged("reset notice") { sync.call { it.resetNotice() } }

    /** Calls the group's device [id], this one too, [name] on all of them; blank, it goes by its own name again. */
    fun renameDevice(id: String, name: String) = act { it.renameDevice(id, name) }

    suspend fun removeDevice(id: String): Boolean = logged("remove a device") { sync.call { it.removeDevice(id) } } ?: false

    fun reset() = act { it.reset() }

    /** Merges the two profiles of [offer] on every device; the core keeps the one in use. */
    fun merge(offer: MergeOffer) = act { it.merge(offer) }

    fun keepApart(offer: MergeOffer) = act { it.keepApart(offer.a, offer.b) }

    /** Saves [form] through [save], or hands it to [ask] first when the other devices do not have its address (the core's `asks_address`). */
    fun addressed(form: SavedServer, ask: (SavedServer) -> Unit, save: (SavedServer) -> Unit) {
        viewModelScope.launch { if (sync.call { it.asksAddress(form) }) ask(form) else save(form) }
    }

    /** Sync this profile on or off; off with [elsewhere], the other devices remove it too. */
    fun syncProfile(profile: SavedServer, on: Boolean, elsewhere: Boolean = false) {
        viewModelScope.launch {
            if (!on) sync.call { it.syncOff(profile.id, elsewhere) }
            nori.updateServer(profile.id) { it.copy(syncOff = !on) }
        }
    }

    private fun act(call: (Syncing) -> Unit) {
        viewModelScope.launch {
            sync.call(call)
            read()
        }
    }

    /** A pairing this screen started ends with it. */
    override fun onCleared() {
        if (_role.value != null) sync.post { it.pairCancel() }
    }
}
