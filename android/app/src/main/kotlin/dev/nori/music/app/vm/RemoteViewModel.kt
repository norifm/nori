package dev.nori.music.app.vm

import android.app.Application
import androidx.lifecycle.viewModelScope
import dev.nori.music.app.ui.say
import dev.nori.music.ffi.RelaySupport
import dev.nori.music.ffi.RemoteDevice
import dev.nori.music.ffi.remote.QrCode
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.flowOn
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.launch
import dev.nori.music.logged
import kotlinx.coroutines.withContext

/**
 * The devices sheet over the core's remote control (Remotes). Everything is the core's: the devices are read
 * again whenever it says something changed, only while a sheet is watching.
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

    private val _pairingLink = MutableStateFlow<String?>(null)
    /** This phone's pairing code; null where this profile doesn't pair, or remote control is off. */
    val pairingLink: StateFlow<String?> = _pairingLink.asStateFlow()
    private val _paired = MutableStateFlow<List<dev.nori.music.ffi.PairedDevice>>(emptyList())
    /** The devices paired with this phone, the nearby ones first. */
    val paired: StateFlow<List<dev.nori.music.ffi.PairedDevice>> = _paired.asStateFlow()
    private val _pairRequest = MutableStateFlow<String?>(null)
    /** A pairing code opened from outside the app (a link, the system camera), waiting for a yes. */
    val pairRequest: StateFlow<String?> = _pairRequest.asStateFlow()

    fun offerPairing(link: String) { _pairRequest.value = link }
    fun dismissPairing() { _pairRequest.value = null }

    /** Pairs with the device whose code [link] is; [then] gets the device paired, or why not. */
    fun pair(link: String, then: (Result<dev.nori.music.ffi.PairedDevice>) -> Unit) = viewModelScope.launch {
        // A refusal or a failure is [then]'s to say.
        val paired = runCatching { remotes.pair(link) }
        if (paired.isSuccess) refresh()
        then(paired)
    }

    /** Forgets paired device [id]. */
    fun forget(id: String) {
        _paired.value = _paired.value.filter { it.id != id }
        remotes.forget(id)
    }

    private val me = dev.nori.music.ffi.RemoteMe(dev.nori.music.remote.Remotes.deviceName(app), dev.nori.music.ffi.remote.DeviceKind.PHONE)
    private val kinds get() = dev.nori.music.app.ui.say.resources.let { r ->
        dev.nori.music.ffi.KindWords(
            r.getString(dev.nori.music.app.R.string.devices_kind_phone), r.getString(dev.nori.music.app.R.string.devices_kind_desktop),
            r.getString(dev.nori.music.app.R.string.devices_kind_terminal),
        )
    }

    /** The device playing while it is not this phone (Remotes.mirror). */
    val mirror: StateFlow<dev.nori.music.ffi.Mirror?> = remotes.mirror
    /** Where the music plays (the core's `destination`): what the devices list lights. */
    val destination: StateFlow<dev.nori.music.ffi.Destination> = combine(remotes.mirror, nori.plugins.cast) { _, c -> logged("destination") { remotes.destination(c) } ?: dev.nori.music.ffi.Destination.Here }
        .flowOn(Dispatchers.Default)
        .stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), dev.nori.music.ffi.Destination.Here)

    /** Whether the server relays: devices elsewhere only then. */
    val relay: StateFlow<RelaySupport> = remotes.relay

    private var watchers = 0

    init {
        remotes.refresh()
        // [refresh] asks on the remote's own thread, which catches what fails.
        viewModelScope.launch { remotes.changes.collect { if (watchers > 0) refresh() } }
    }

    private fun refresh() = remotes.ask({ r ->
        val link = r.pairingLink()
        Shown(r.outputs(), r.devices().let { d -> d to dev.nori.music.ffi.deviceNames(d, me, kinds) }, link, if (link != null) r.paired() else emptyList())
    }) { shown ->
        _outputs.value = shown.outputs
        _devices.value = shown.devices.first
        _names.value = shown.devices.second
        _pairingLink.value = shown.link
        _paired.value = shown.paired
    }

    /** What one read of the remote shows. */
    private class Shown(
        val outputs: List<dev.nori.music.ffi.ReachedOutput>,
        val devices: Pair<List<RemoteDevice>, List<String>>,
        val link: String?,
        val paired: List<dev.nori.music.ffi.PairedDevice>,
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

    /** The music goes to [output], through the device reaching it. */
    fun castOn(output: dev.nori.music.ffi.ReachedOutput) = remotes.castOn(output)

    /** [link] as a QR code, made off the main thread. */
    suspend fun qr(link: String): QrCode? = withContext(Dispatchers.Default) { dev.nori.music.ffi.remote.qrCode(link) }
}
