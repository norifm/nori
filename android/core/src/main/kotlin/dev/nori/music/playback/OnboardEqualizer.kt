package dev.nori.music.playback

import dev.nori.music.ffi.devices.EqPlace
import dev.nori.music.ffi.devices.OnboardEq
import dev.nori.music.ffi.devices.OnboardListener
import dev.nori.music.ffi.devices.OnboardRead
import dev.nori.music.ffi.devices.OnboardSave
import dev.nori.music.ffi.devices.OnboardView
import dev.nori.music.logged
import dev.nori.music.plugins.PluginHost
import dev.nori.music.settings.Settings
import dev.nori.music.settings.sound
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch

/**
 * The playing device's own equalizer, through the plugin speaking for it: the core's [OnboardEq] told where
 * the music goes, and its [view] for the equalizer screen. The core decides the rest, and leaves nori's own
 * equalizer out of what the player applies while the device has it. Every call is made off the main thread.
 */
class OnboardEqualizer(private val scope: CoroutineScope, plugins: PluginHost, private val settings: Settings, output: StateFlow<String>) : OnboardListener {
    private val _view = MutableStateFlow(OnboardView("", null, OnboardRead.Hidden, false, false, false, OnboardSave.Idle))
    val view: StateFlow<OnboardView> = _view

    private val eq = scope.async(Dispatchers.IO, CoroutineStart.LAZY) { plugins.onboardEq(this@OnboardEqualizer) }

    init {
        scope.launch(Dispatchers.IO) { output.collect { logged("onboard eq: $it") { eq.await().route(it) } } }
    }

    override fun changed(view: OnboardView) { _view.value = view }

    private fun tell(what: OnboardEq.() -> Unit) {
        scope.launch(Dispatchers.IO) { logged("onboard eq") { eq.await().what() } }
    }

    /** The equalizer opened, Retry, or Load from the device. */
    fun refresh() = tell { refresh() }
    /** Android asks for the device: only a tap calls this. */
    fun allow() = tell { allow() }
    fun choose(place: EqPlace) = tell { choose(place) }
    /** Fits the equalizer as it is set now. Nothing is sent. */
    fun preview() = settings.value.sound().let { sound -> tell { preview(sound) } }
    /** Only the confirmation calls this. */
    fun save() = tell { save() }
}
