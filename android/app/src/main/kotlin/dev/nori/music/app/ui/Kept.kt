package dev.nori.music.app.ui

import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.Saver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.lifecycle.ViewModel
import java.util.UUID

/**
 * The states [rememberKept] saved, themselves, while the screen they were on is gone (LetGo.kt): a page made
 * anew takes the very state the old one had, so a view model's late answer to the old page reaches the new one.
 */
internal class KeptStates : ViewModel() {
    private val states = object : LinkedHashMap<String, MutableState<*>>(16, 0.75f, true) {
        override fun removeEldestEntry(eldest: MutableMap.MutableEntry<String, MutableState<*>>?) = size > MOST
    }

    /** [state] kept under [id], with its value beside it where Android can keep that once the process ended; not a [secret]. */
    fun save(id: String, state: MutableState<*>, secret: Boolean): ArrayList<Any?> {
        states[id] = state
        val value = state.value
        return if (secret || !plain(value)) arrayListOf(id) else arrayListOf(id, value)
    }

    /** The state [saved] names, or one of its value; null when the process ended and Android could not keep it. */
    fun <T> restore(saved: List<Any?>): MutableState<T>? {
        @Suppress("UNCHECKED_CAST")
        return (states[saved[0]] ?: if (saved.size > 1) mutableStateOf(saved[1]) else null) as MutableState<T>?
    }

    companion object {
        /** States of pages left for good are pushed out by later ones. */
        const val MOST = 256

        fun plain(value: Any?) = value == null || value is Boolean || value is Number || value is Enum<*> || value is String && value.length <= LONGEST

        /** Android ends an app that saves too much; text pasted by the page stays in the process. */
        private const val LONGEST = 4_000
    }
}

/**
 * What the user opened, chose or typed on a page: `remember { mutableStateOf(init()) }`, begun again when
 * [inputs] change, that comes back when the screen is made anew. Switches, numbers and text also outlive the
 * process; a song or a [secret] only the screen. Not for what a job of the page's own will undo (its "busy"):
 * the job goes with the page. Nor for lambdas, which would hold on to the old screen.
 */
@Composable
internal fun <T> rememberKept(vararg inputs: Any?, secret: Boolean = false, init: () -> T): MutableState<T> {
    val kept: KeptStates = appViewModel()
    val saver = remember(kept, secret) {
        var id = UUID.randomUUID().toString()
        // Saved again under the id it came back by: once per state, however often the screen goes.
        Saver<MutableState<T>, ArrayList<Any?>>(save = { kept.save(id, it, secret) }, restore = { id = it[0] as String; kept.restore(it) })
    }
    return rememberSaveable(*inputs, saver = saver) { mutableStateOf(init()) }
}

/** While [held], the screen is not let go of (LetGo.kt): for what can't be put back as it was. */
@Composable
internal fun HoldsUi(held: Boolean = true) {
    if (held) DisposableEffect(Unit) {
        HeldUi.hold()
        onDispose { HeldUi.release() }
    }
}

/** How many things on the screen can't be put back after it was let go of. Main thread. */
internal object HeldUi {
    private var count = 0
    val any: Boolean get() = count > 0
    fun hold() { count++ }
    fun release() { count-- }
}
