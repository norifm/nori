package dev.nori.music.playback

import android.Manifest
import android.annotation.SuppressLint
import android.bluetooth.BluetoothDevice
import android.bluetooth.BluetoothManager
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.media.AudioDeviceCallback
import android.media.AudioDeviceInfo
import android.media.AudioManager
import android.media.AudioTrack
import android.os.Build
import androidx.core.content.ContextCompat
import dev.nori.music.SafeHandler
import dev.nori.music.caught
import dev.nori.music.ffi.devices.OutputLook
import dev.nori.music.ffi.devices.PairedDevice
import dev.nori.music.ffi.devices.outputLook
import dev.nori.music.ffi.devices.outputsForget
import dev.nori.music.ffi.devices.outputsKnown
import dev.nori.music.ffi.devices.outputsLabels
import dev.nori.music.ffi.devices.outputsRefresh
import dev.nori.music.ffi.devices.outputsRelabel
import dev.nori.music.logged
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch

/**
 * Which output the music is going to, as a stable key a sound profile can be bound to: the speaker,
 * wired headphones, each Bluetooth device by name, each USB DAC by name. The naming, the ranking and
 * the list are nori-player's (crates/player/src/outputs.rs), and the core keeps the list in the app's
 * database with the settings; this lists what the audio system has. The callback only fires when something is plugged in or paired, so this costs
 * nothing while music plays.
 */
class Outputs(
    private val context: Context,
    private val settings: dev.nori.music.ffi.settings.Settings,
    /** An output device connected or went, by its name; told only what a plugin hears ([hears]). */
    private val heard: (String, Boolean) -> Unit = { _, _ -> },
    private val hears: () -> Boolean = { false },
) {
    private val audio = context.getSystemService(AudioManager::class.java)
    private val _current = MutableStateFlow(SPEAKER)
    val current: StateFlow<String> = _current
    /**
     * Every output ever seen, so a device can be given its own sound while it is unplugged. Kept across
     * restarts by the core; read on first use, not at startup.
     */
    private val _known by lazy { MutableStateFlow(outputsKnown(settings)) }
    val known: StateFlow<List<String>> get() = _known

    private val _labels by lazy { MutableStateFlow(outputsLabels(settings)) }
    /** What the user renamed Bluetooth outputs to in Android's settings, by output key. Only to be shown: see [look]. */
    val labels: StateFlow<Map<String, String>> get() = _labels

    /** Reads names one at a time: each asks the Bluetooth service, which the main thread never waits for. */
    private val naming = CoroutineScope(SupervisorJob() + Dispatchers.IO.limitedParallelism(1) + caught)

    /** Whether Android tells the names the user gave Bluetooth devices. */
    fun namesAllowed(): Boolean = Build.VERSION.SDK_INT < 31 ||
        ContextCompat.checkSelfPermission(context, Manifest.permission.BLUETOOTH_CONNECT) == PackageManager.PERMISSION_GRANTED

    /** Brings [labels] up to date; called when a name may have changed, or the permission to read it came. */
    fun readNames() {
        naming.launch {
            logged("bluetooth names") {
                outputsRelabel(settings, _labels.value, _known.value, paired())?.let { _labels.value = it }
            }
        }
    }

    /**
     * The paired devices with both their names; none before Android 11, which has no way to ask, with
     * Bluetooth off or without the permission. An output carries the name the device gives itself, so an
     * attached one is matched by address and the rest by that name.
     */
    @SuppressLint("MissingPermission")
    private fun paired(): List<PairedDevice> {
        if (Build.VERSION.SDK_INT < 30 || !namesAllowed()) return emptyList()
        val adapter = context.getSystemService(BluetoothManager::class.java)?.adapter ?: return emptyList()
        val attached = audio.getDevices(AudioManager.GET_DEVICES_OUTPUTS).filter { it.type in BLUETOOTH }
        val route = liveRoute()
        // Refused when the permission is taken back meanwhile.
        return try {
            adapter.bondedDevices.orEmpty().mapNotNull { d ->
                // A headset can expose more than one output at the same address.
                val output = attached.asSequence().filter { it.address.equals(d.address, ignoreCase = true) }
                    .maxByOrNull { it.id == route?.id }
                PairedDevice(
                    output?.productName?.toString() ?: d.name.orEmpty(),
                    d.alias ?: return@mapNotNull null,
                    attached = output != null,
                    routed = output != null && output.id == route?.id,
                )
            }
        } catch (e: SecurityException) {
            emptyList()
        }
    }

    private val renamed = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) = readNames()
    }

    /** Drops a device from [known]; it comes back by itself the next time it is connected. */
    fun forget(output: String) {
        outputsForget(settings, _known.value, _current.value, output)?.let { _known.value = it; readNames() }
    }

    /**
     * A USB audio device is attached. Audio offload targets the phone's own DSP: with the stream handed
     * to the chip, a track routed to USB opens without complaint and then plays nothing, which is the
     * "silent DAC" this flag exists to prevent. [PlaybackService] decodes on the CPU while it is true.
     */
    private val _usb = MutableStateFlow(false)
    val usb: StateFlow<Boolean> = _usb

    private val callback = object : AudioDeviceCallback() {
        override fun onAudioDevicesAdded(added: Array<out AudioDeviceInfo>) { tell(added, true); refresh(); if (started && added.any { it.type in BLUETOOTH }) readNames() }
        override fun onAudioDevicesRemoved(removed: Array<out AudioDeviceInfo>) {
            tell(removed, false)
            refresh()
            // Another attached headset may share the departing one's output key.
            if (started && removed.any { it.type in BLUETOOTH }) readNames()
        }
    }

    /** The plugins hear of output devices plugged in or out (not the speaker and earpiece, there all along). */
    private fun tell(devices: Array<out AudioDeviceInfo>, connected: Boolean) {
        if (!started || !hears()) return
        devices.filter { it.isSink && it.type != AudioDeviceInfo.TYPE_BUILTIN_SPEAKER && it.type != AudioDeviceInfo.TYPE_BUILTIN_EARPIECE }
            .mapNotNull { it.productName?.toString()?.takeIf(String::isNotBlank) }.distinct().forEach { heard(it, connected) }
    }

    /** The first report lists what was attached already; it is no connection. */
    private var started = false

    fun start() {
        // registerAudioDeviceCallback reports every device already attached, so this also fills the
        // initial state: a DAC plugged in before the service started would otherwise go unnoticed.
        audio.registerAudioDeviceCallback(callback, SafeHandler())
        // That report arrives a moment later. Until then [current] would say "speaker" with a DAC plugged
        // in, and whatever follows the output would switch the sound away and straight back.
        refresh()
        SafeHandler().post { started = true }
        // Exported: it comes from the Bluetooth stack's own process, and only it can send it.
        ContextCompat.registerReceiver(context, renamed, IntentFilter(BluetoothDevice.ACTION_ALIAS_CHANGED), ContextCompat.RECEIVER_EXPORTED)
        // What was renamed while nothing listened.
        readNames()
    }

    /**
     * Pretend a USB device of this name is attached, so everything that hangs off it - offload standing
     * down, the player's output button, a sound profile bound to that output - can be checked without
     * the hardware. Null hands it back to the audio system.
     */
    fun testUsb(name: String?) {
        override = name
        refresh()
    }

    private var override: String? = null

    /** The device the open track is routed to, which the system's output picker changes without anything being plugged in. */
    @Volatile private var routed: AudioDeviceInfo? = null

    fun routedTo(device: AudioDeviceInfo) {
        val changed = routed?.id != device.id
        routed = device
        refresh(routeChanged = changed)
    }

    /** A new track opened: until the system says where it goes, the last one's device says nothing of it. */
    fun trackOpened() {
        routed = null
    }

    fun stop() {
        audio.unregisterAudioDeviceCallback(callback)
        runCatching { context.unregisterReceiver(renamed) }
    }

    /** Hands the core every output the audio system lists (type and product name) and keeps what it says. */
    private fun refresh(routeChanged: Boolean = false) {
        val devices = audio.getDevices(AudioManager.GET_DEVICES_OUTPUTS)
        val routed = liveRoute()
        val seen = outputsRefresh(settings, devices.map { it.type }, devices.map { it.productName?.toString().orEmpty() }, routed?.type, routed?.productName?.toString().orEmpty(), _known.value, override)
        _current.value = seen.current
        seen.known?.let { _known.value = it }
        _usb.value = seen.usb
        // Switching between attached headsets can change the alias without changing the output key.
        if (routeChanged && routed != null && routed.type in BLUETOOTH &&
            devices.any { it.id != routed.id && it.type in BLUETOOTH && it.productName.toString().trim() == routed.productName.toString().trim() }
        ) readNames()
    }

    // Only a live track is routed: Rust releases it, and the device it last had says nothing after that.
    private fun liveRoute() = routed.takeIf { PlaybackService.track?.track?.state == AudioTrack.STATE_INITIALIZED }

    companion object {
        /** The name nori_player::outputs::SPEAKER gives the phone's own speaker, read once. */
        val SPEAKER: String by lazy { dev.nori.music.ffi.devices.outputsSpeaker() }

        private val BLUETOOTH = setOf(AudioDeviceInfo.TYPE_BLUETOOTH_A2DP, AudioDeviceInfo.TYPE_BLE_HEADSET, AudioDeviceInfo.TYPE_BLE_SPEAKER)

        /** How [output] is shown: under the name the user gave it in [labels], else its own. */
        fun look(output: String, labels: Map<String, String>): OutputLook = outputLook(output).let { it.copy(name = labels[output] ?: it.name) }
    }
}
