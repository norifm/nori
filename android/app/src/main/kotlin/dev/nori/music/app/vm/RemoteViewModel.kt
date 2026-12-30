package dev.nori.music.app.vm

import android.app.Application
import dev.nori.music.app.ui.say
import dev.nori.music.ffi.JamView
import dev.nori.music.ffi.RemoteDevice
import dev.nori.music.ffi.remote.Op
import dev.nori.music.settings.server
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.flowOn
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.launch
import dev.nori.music.logged
import kotlinx.coroutines.withContext

/** What the kinds of device are called, to tell devices of one name apart. */
internal fun kindWords() = dev.nori.music.app.ui.say.resources.let { r ->
    dev.nori.music.ffi.KindWords(
        r.getString(dev.nori.music.app.R.string.devices_kind_phone), r.getString(dev.nori.music.app.R.string.devices_kind_desktop),
        r.getString(dev.nori.music.app.R.string.devices_kind_terminal), r.getString(dev.nori.music.app.R.string.devices_kind_guest),
        r.getString(dev.nori.music.app.R.string.devices_kind_tv), r.getString(dev.nori.music.app.R.string.devices_kind_browser),
    )
}

/**
 * The devices sheet and the jam (the invite, the people, who and what waits) over the
 * core's remote control (Remotes). Everything is the core's: the jam is read again whenever the core says
 * something changed, and the devices only while a sheet is watching.
 */
class RemoteViewModel(app: Application) : NoriViewModel(app) {
    private val remotes = nori.remotes

    private val _devices = MutableStateFlow<List<RemoteDevice>>(emptyList())
    /** The account's other devices with their states, nearby ones first. */
    val devices: StateFlow<List<RemoteDevice>> = _devices.asStateFlow()

    private val _names = MutableStateFlow<List<String>>(emptyList())
    /** [devices]' names as the picker lists them, told apart where two share one (the core's `device_names`). */
    val names: StateFlow<List<String>> = _names.asStateFlow()

    private val _outputs = MutableStateFlow<List<dev.nori.music.ffi.ReachedOutput>>(emptyList())
    /** What other devices can cast to and this phone cannot, each once. */
    val outputs: StateFlow<List<dev.nori.music.ffi.ReachedOutput>> = _outputs.asStateFlow()

    /** The jam this phone hosts or is a guest in. */
    val jam: StateFlow<JamView?> = remotes.jam

    /** The jam this phone was a guest in ended, by its host's name if seen; the phone's own profile is open again. */
    val ended = remotes.ended

    /** The device playing while it is not this phone (Remotes.mirror). */
    val mirror: StateFlow<dev.nori.music.ffi.Mirror?> = remotes.mirror
    /** Where the music plays (the core's `destination`): what the devices list lights. */
    val destination: StateFlow<dev.nori.music.ffi.Destination> = combine(remotes.mirror, remotes.jam, nori.plugins.cast) { _, _, c -> logged("destination") { remotes.destination(c) } ?: dev.nori.music.ffi.Destination.Here(false) }
        .flowOn(Dispatchers.Default)
        .stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), dev.nori.music.ffi.Destination.Here(false))

    /** Where starting a jam here stands (the core's `jam_start`): offered, being started, or hosted. */
    val jamRoute = remotes.jamRoute
    val jamStarting: StateFlow<dev.nori.music.ffi.JamStart> = remotes.jamStart

    /** Whether a jam here offers "Allow remote songs": the profile's server is octo-fiesta. */
    val remoteSongsOffered: StateFlow<Boolean> = remotes.jamRemoteSongsOffered

    /** The jams the user's other devices host, and those shown to people nearby while they are looked for ([lookForJams]). */
    val nearbyJams: StateFlow<List<dev.nori.music.ffi.sync.NearbyJam>> = nori.sync.nearbyJams

    /** The devices sheet opened or closed: while open, the jams shown nearby are listed too. */
    fun lookForJams(on: Boolean) = nori.sync.lookForJams(on)

    /** Whether a jam can be started here; song, album and playlist menus offer "Start a Jam" only then. */
    val canStartJam: StateFlow<Boolean> = remotes.jamStart.map { it == dev.nori.music.ffi.JamStart.OFFERED }
        .stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), false)

    /** The songs this guest asked for that the host has not decided on yet, by id. */
    val asked: StateFlow<Set<String>> = remotes.jam.map { j -> j?.takeIf { !it.hosting }?.let { v -> v.pending.filter { it.from == v.you }.map { it.song.id }.toSet() }.orEmpty() }
        .stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), emptySet())

    private val _jamFailed = MutableSharedFlow<String>(extraBufferCapacity = 1)
    /** A jam asked for here did not start. */
    val jamFailed: SharedFlow<String> = _jamFailed

    private var watchers = 0

    init {
        remotes.refresh()
        // [refresh] asks on the remote's own thread, which catches what fails.
        viewModelScope.launch { remotes.changes.collect { if (watchers > 0) refresh() } }
    }

    private fun refresh() = remotes.ask({ r ->
        Shown(r.outputs(), r.devices().let { d -> d to dev.nori.music.ffi.deviceNames(d, r.me(), kindWords()) })
    }) { shown ->
        _outputs.value = shown.outputs
        _devices.value = shown.devices.first
        _names.value = shown.devices.second
    }

    /** What one read of the remote shows. */
    private class Shown(
        val outputs: List<dev.nori.music.ffi.ReachedOutput>,
        val devices: Pair<List<RemoteDevice>, List<String>>,
    )

    /** A sheet that shows devices is on screen (true) or gone (false): other devices are followed while it is. */
    fun watch(on: Boolean) {
        watchers = (watchers + if (on) 1 else -1).coerceAtLeast(0)
        remotes.watch(watchers > 0)
        if (on) refresh()
    }

    override fun onCleared() {
        if (watchers > 0) remotes.watch(false)
    }

    /** Moves the playback to [device], or to this phone (null). */
    fun pick(device: String?) = remotes.pick(device)

    /** Leaves the device controlled here playing, and shows this phone's own player again. */
    fun disconnect(device: String) = remotes.disconnect(device)

    /** Controls [device] without replacing what it plays. */
    fun connect(device: String) = remotes.connect(device)

    /** The music goes to [output], through the device reaching it. */
    fun castOn(output: dev.nori.music.ffi.ReachedOutput) = remotes.castOn(output)

    /** A jam's settings as the start sheet sets them, before it starts. */
    data class JamChoice(val askFirst: Boolean = false, val along: Boolean = true, val remoteSongs: Boolean = false, val nearby: Boolean = false)

    /** Starts hosting a jam around what plays, with [choice]; a failure comes out of [jamFailed]. */
    fun jamStart(choice: JamChoice = JamChoice()) = viewModelScope.launch {
        try {
            // Nobody has the invite before it is shown: the settings are in place before anyone can join.
            if (remotes.jamOpen(choice.along, choice.askFirst) != null) {
                val started = JamChoice()
                if (choice.remoteSongs != started.remoteSongs) remotes.jamRemoteSongs(choice.remoteSongs)
                if (choice.nearby != started.nearby) remotes.jamNearby(choice.nearby)
            }
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            dev.nori.music.NoriLog.w("could not start the jam", e)
            _jamFailed.emit(say.jamFailure(e, joining = false))
        }
    }

    fun jamEnd() = remotes.ask({ it.jamClose() })

    /** Joins the jam invite [link] names as a guest; [then] gets what to say when it didn't join, or null once joined. */
    fun join(link: String, then: (String?) -> Unit) = viewModelScope.launch {
        val said = try {
            say.jamJoin(nori.joinJam(link))
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            dev.nori.music.NoriLog.w("could not join the jam", e)
            say.jamFailure(e, joining = true)
        }
        then(said)
    }

    /** Plays the jam this phone is a guest in here, in step with its host, or only shows it. */
    fun listen(on: Boolean) = remotes.listen(on)

    /** Lets the hosted jam's guests listen along, or not. */
    fun jamAlong(on: Boolean) = remotes.jamAlong(on)
    fun jamPeerAnswer(allow: Boolean) = remotes.jamPeerAnswer(allow)
    fun jamRemoteSongs(on: Boolean) = remotes.jamRemoteSongs(on)
    fun jamAskFirst(on: Boolean) = remotes.jamAskFirst(on)

    /** Shows the hosted jam to people nearby, or stops. */
    fun jamNearby(on: Boolean) = remotes.jamNearby(on)

    /** Lets [member], who knocks under Ask me first, into the jam, or turns them away. */
    fun admit(member: String, yes: Boolean) = jamAct(Op.Admit(member, yes))

    /** The answer to [call]: lets them in or accepts the song, or not. */
    fun answer(call: dev.nori.music.ffi.JamCall, yes: Boolean) {
        val op = when (call) {
            is dev.nori.music.ffi.JamCall.Knock -> Op.Admit(call.member, yes)
            is dev.nori.music.ffi.JamCall.Song -> Op.Decide(call.request, yes)
        }
        remotes.ask({ it.jamAnswer(op) })
    }

    /** Everyone who waits was listed on screen: not asked about again. */
    fun jamSeen() = remotes.ask({ it.jamSeen() })

    fun jamAutoAccept(on: Boolean) = remotes.jamAutoAccept(on)

    /** A jam op from here: the host's own, or a guest's sent to the host. */
    fun jamAct(op: Op) = remotes.ask({ it.jamAct(op) })

    fun accept(request: ULong, yes: Boolean) = jamAct(Op.Decide(request, yes))

    /** Makes member [id] an admin, or a guest again. */
    fun promote(id: String, admin: Boolean) = jamAct(Op.Promote(id, admin))

    /** Sends member [id] out of the jam. */
    fun remove(id: String) = jamAct(Op.Kick(id))

    fun leave() = nori.leaveJam()

    /** The server's address when an invite to it works only on a home network (the core's `is_home_only`). */
    fun homeOnly(): String? = nori.settings.value.server?.url?.takeIf { dev.nori.music.ffi.remote.isHomeOnly(it) }
}
