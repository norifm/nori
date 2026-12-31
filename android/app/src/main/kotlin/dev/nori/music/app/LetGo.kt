package dev.nori.music.app

import android.app.Activity
import android.app.ActivityManager
import android.view.Display
import androidx.lifecycle.ViewModelStore
import dev.nori.music.SafeHandler
import dev.nori.music.data.CoverLoader
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharingCommand
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.combine

/*
 * The screen let go of while the app is out of sight. The playback service keeps the process, and with it the
 * stopped activity: its pages, their covers and its GPU context, for a screen nobody sees. After
 * [HIDDEN_MS] MainActivity releases itself (Activity.releaseInstance): Android keeps its saved state and makes
 * it anew when the user comes back. [KeptUi] keeps the view models and their choices. A page with no
 * readers gives back its rows and reads them again on return. What a page remembers itself is saved
 * with `rememberKept` (ui/Kept.kt).
 */

/** How long the app is out of sight before its screen is let go of: past a look at another app. */
internal const val HIDDEN_MS = 45_000L

/** How long after the screen went its memory is collected: its window and GPU context end a moment after it. */
private const val TIDY_MS = 5_000L
private const val FREED_MS = 1_000L

/** How the activity stands once it has been out of sight for [HIDDEN_MS]. */
internal data class Hidden(
    /** The playback service is in the foreground, so the process stays, with the screen in it. */
    val serviceHolds: Boolean,
    /** Finishing, or being made anew for a new configuration. */
    val leaving: Boolean,
    /** A picker, a permission question, a payment sheet or a share sheet is over it in its task, and may answer to it. */
    val covered: Boolean,
    val inPicture: Boolean,
    /** On a car's or a desktop's screen rather than the device's own. */
    val otherDisplay: Boolean,
    /** Something on the screen can't be put back as it was ([HoldsUi]): a sign-in, a pairing, a payment. */
    val held: Boolean,
)

/** Whether the screen is let go of now. */
internal fun letsGo(h: Hidden): Boolean = h.serviceHolds && !h.leaving && !h.covered && !h.inPicture && !h.otherDisplay && !h.held

/** How [this] stands; [serviceHolds] as the playback service says. Asks the system: once per time out of sight. */
internal fun Activity.standing(serviceHolds: Boolean): Hidden {
    val top = getSystemService(ActivityManager::class.java).appTasks
        .firstNotNullOfOrNull { t -> dev.nori.music.logged("task") { t.taskInfo }?.takeIf { taskIdOf(it) == taskId } }?.topActivity
    @Suppress("DEPRECATION")
    val shownOn = windowManager.defaultDisplay?.displayId ?: Display.DEFAULT_DISPLAY
    return Hidden(
        serviceHolds, isFinishing || isDestroyed || isChangingConfigurations, covered = top != componentName,
        inPicture = isInPictureInPictureMode, otherDisplay = shownOn != Display.DEFAULT_DISPLAY, held = dev.nori.music.app.ui.HeldUi.any,
    )
}

@Suppress("DEPRECATION")
private fun taskIdOf(t: ActivityManager.RecentTaskInfo) = if (android.os.Build.VERSION.SDK_INT >= 29) t.taskId else t.persistentId

/**
 * The view models of the screen let go of, for the one made in its place: the one restored from the state saved
 * under the same id. Any other start finds them gone. They hold the application, never a screen. Main thread.
 */
internal object KeptUi {
    private val id = MutableStateFlow<String?>(null)
    private var store: ViewModelStore? = null

    /** Keep a page across rotations and trips back in the stack. Either the reader or the activity
     * can stop first, so wait for both before clearing the last value. */
    fun pages(started: SharingStarted) = SharingStarted { subscribers ->
        started.command(subscribers).combine(id) { command, kept ->
            if (kept != null && command == SharingCommand.STOP) SharingCommand.STOP_AND_RESET_REPLAY_CACHE else command
        }
    }

    fun keep(id: String, store: ViewModelStore) {
        if (this.store !== store) drop()
        this.store = store
        this.id.value = id
    }

    /** What was kept under [id]; null for another screen's, which stays kept. */
    fun take(id: String?): ViewModelStore? {
        val kept = store.takeIf { id != null && id == this.id.value } ?: return null
        this.id.value = null
        store = null
        return kept
    }

    /** The app was swiped away, or started afresh: nobody comes back for them. */
    fun drop() {
        val gone = store
        id.value = null
        store = null
        gone?.clear()
    }
}

/** Gives back what only a screen needs, once the one there was is gone. */
internal object Tidy {
    private val main = SafeHandler()
    private val collect = Runnable {
        // Bitmaps and the pages' native objects go with their Java ones: once, for a screen that is gone.
        Thread({
            dev.nori.music.logged("memory given back") {
                Runtime.getRuntime().gc()
                // The native halves are freed on ART's own thread right after.
                Thread.sleep(FREED_MS)
                dev.nori.music.NativeHeap.giveBack()
            }
        }, "nori-tidy").start()
    }

    fun screenGone(activity: Activity) {
        CoverLoader.get(activity).letGo()
        dev.nori.music.app.ui.letGoOfCoverColors()
        main.removeCallbacks(collect)
        main.postDelayed(collect, TIDY_MS)
    }

    /** A screen again: collecting now would only stutter it. */
    fun screenBack() = main.removeCallbacks(collect)
}
