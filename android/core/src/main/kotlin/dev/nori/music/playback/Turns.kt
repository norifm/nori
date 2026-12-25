package dev.nori.music.playback

/**
 * Keeps two ways to one queue in the order asked. What is asked of a controller reaches the service with a
 * later message of the main thread, and what the service changed reaches the controller with a later one too.
 * An edit made straight on the service's player ([edited]) would overtake the first, and what is asked of the
 * controller right after an edit would find its old list. [later] runs its block behind the messages already
 * waiting. Main thread only.
 */
internal class Turns(private val later: (() -> Unit) -> Unit) {
    private var asked = 0
    private var edits = 0
    /** Something asked of the controller has not reached the service yet: an edit goes the same way, behind it. */
    var commanded = false
        private set
    /** An edit made on the service's player has not reached the controller yet: its list is the old one. */
    var behind = false
        private set
    /** An edit waits for what the controller was asked to reach the service ([past]), and all after it with it. */
    private var held = false
    private var finishing = false
    private val waiting = ArrayDeque<() -> Unit>()

    /** Runs [action] on the controller, once that knows of the edits before it. */
    fun ask(action: () -> Unit) {
        if (behind || held) { waiting += { ask(action) }; return }
        commanded = true
        val n = ++asked
        action()
        later { if (n == asked) commanded = false }
    }

    /** Runs [action], an edit of the queue: at once behind another edit, else in its turn. */
    fun edit(action: () -> Unit) {
        if ((behind || held) && waiting.isNotEmpty()) waiting += { edit(action) } else action()
    }

    /**
     * Runs [action], an edit too long to go through the controller, on the service's player: once what the
     * controller was asked before it is there, or it would land in the queue that replaces. With the controller
     * about to be let go nothing can wait: [through] sends it that way after all.
     */
    fun past(through: () -> Unit, action: () -> Unit) {
        if (finishing) return through()
        if (!commanded) return action()
        held = true
        waiting.addFirst { past(through, action) }
        later { if (held) { held = false; next() } }
    }

    /** An edit was made on the service's player. */
    fun edited() {
        behind = true
        val n = ++edits
        later { if (n == edits) caughtUp() }
    }

    private fun caughtUp() {
        behind = false
        next()
    }

    private fun next() {
        while (!behind && !held) (waiting.removeFirstOrNull() ?: return)()
    }

    /** The controller is about to be let go: what still waits is asked of it now, edits included. */
    fun finish() {
        edits++
        commanded = true
        held = false
        finishing = true
        caughtUp()
        finishing = false
        val n = ++asked
        later { if (n == asked) commanded = false }
    }
}
