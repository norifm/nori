package dev.nori.music.app

/**
 * The handles a test harness drives the app by. The app fills them in while it is running; the debug
 * build's broadcast receiver calls them. Empty in a release build, where nothing ever registers or
 * invokes them, so this costs three null fields.
 *
 * Driving the app by tapping screen coordinates is what made every earlier check flaky: the on-screen
 * keyboard swallowed taps, a sleeping device returned stale layouts, and a title added to a screen
 * moved every row below it. These go straight at the app instead.
 */
object TestHooks {
    /** Navigate to a route, e.g. "library", "settings/audio", "album/<id>"; the second is called once it is in place. */
    @Volatile var open: ((String, () -> Unit) -> Unit)? = null

    /** A one-line JSON snapshot: route, what is playing, and the settings a test cares about. */
    @Volatile var state: (() -> String)? = null

    /** Flip one named setting, e.g. "limiter" to true. Returns false for a name it does not know. */
    @Volatile var set: ((String, String) -> Boolean)? = null

    /** Play something by id: "song:<id>", "album:<id>", or "search:<text>" for the first hit. */
    @Volatile var play: ((String) -> Unit)? = null

    /** Sign in to a server: "url|user|password". */
    @Volatile var login: ((String) -> Unit)? = null

    /** Anything that is neither navigation nor settings: "download search:x", "star", "pause", "next". */
    @Volatile var act: ((String) -> Unit)? = null

    /**
     * Where the lyrics panel's words come from instead of the server and the services, while set: a check
     * that needs a slower, finer answer to replace a first one (the lyrics race) sets this. Never set
     * outside a test; the player asks it once per song.
     */
    @Volatile var lyrics: ((dev.nori.music.ffi.model.Song) -> kotlinx.coroutines.flow.Flow<dev.nori.music.data.FoundLyrics>)? = null

    /** The lyrics panel logs every reading it takes and the moment it shows (tag norilyrics), for a check frame by frame. */
    @Volatile @JvmField var traceLyrics = false

    /** One app content's handles ([open], [state], [set], [play], [act]). */
    class Handles(val open: (String, () -> Unit) -> Unit, val state: () -> String, val set: (String, String) -> Boolean, val play: (String) -> Unit, val act: (String) -> Unit)

    /**
     * The handles of each app content alive, the newest last. Two are alive while one crossfades into the
     * other, and the one kept may be one that was fading out: the handles are always the newest still alive,
     * and one going away takes only its own.
     */
    private val alive = mutableListOf<Handles>()

    /** [h], of an app content now on screen, are the handles from now on. */
    fun install(h: Handles) = synchronized(alive) {
        alive.remove(h)
        alive.add(h)
        shown()
    }

    /** [h]'s content went: the handles are the newest content's still alive, or none. */
    fun remove(h: Handles) = synchronized(alive) {
        alive.remove(h)
        shown()
    }

    private fun shown() {
        val h = alive.lastOrNull()
        open = h?.open
        state = h?.state
        set = h?.set
        play = h?.play
        act = h?.act
    }
}
