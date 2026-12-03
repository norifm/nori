package dev.nori.music.net

import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities

/**
 * The process's one watch on the default network, registered with Android only while something follows it
 * ([follow]): the playback service for its life, the app while it is in front, the downloads while media3
 * holds any. Each change reaches every follower and every listener ([hear]) from that one registration; with
 * no follower, Android tells the process nothing. A follower joining a registered watch hears the network
 * already up and its capabilities at once, as a registration of its own would. [N] is the platform's
 * network, [C] its capabilities; [register] and [unregister] are Android's (each registration its own callback).
 */
class NetworkWatch<N : Any, C : Any>(private val register: (Follower<N, C>) -> Unit, private val unregister: () -> Unit) {
    /** What the watch passes on, on the thread Android tells it on (a follower joining hears the network already up on its own). */
    interface Follower<N, C> {
        fun available(network: N) {}
        fun lost(network: N) {}
        fun capabilities(network: N, caps: C) {}
        /** Android lets the process on [network] again (one started in the background is kept off at first). */
        fun unblocked(network: N) {}
    }

    private val lock = Any()
    private val followers = mutableListOf<Follower<N, C>>()
    private val listeners = mutableListOf<Follower<N, C>>()
    private var up: N? = null
    private var caps: C? = null

    /** Whether Android tells the process of the network now: something follows it. */
    @Volatile var watching = false
        private set

    private val heard = object : Follower<N, C> {
        override fun available(network: N) {
            synchronized(lock) { up = network; caps = null }
            each { it.available(network) }
        }

        override fun lost(network: N) {
            synchronized(lock) { if (up == network) { up = null; caps = null } }
            each { it.lost(network) }
        }

        override fun capabilities(network: N, caps: C) {
            synchronized(lock) { if (up == network) this@NetworkWatch.caps = caps }
            each { it.capabilities(network, caps) }
        }

        override fun unblocked(network: N) = each { it.unblocked(network) }
    }

    private fun each(tell: (Follower<N, C>) -> Unit) = synchronized(lock) { listeners + followers }.forEach(tell)

    /** [f] hears every change while the watch is registered, without keeping it registered. */
    fun hear(f: Follower<N, C>) = synchronized(lock) { listeners += f }

    /** [f] follows the network: the watch is registered until every follower has left. */
    fun follow(f: Follower<N, C>) {
        val (network, known) = synchronized(lock) {
            if (f in followers) return
            followers += f
            if (!watching) {
                watching = true
                register(heard)
            }
            up to caps
        }
        network?.let { n ->
            f.available(n)
            known?.let { f.capabilities(n, it) }
        }
    }

    /** [f] no longer follows the network; the last to leave unregisters the watch. */
    fun leave(f: Follower<N, C>) = synchronized(lock) {
        if (!followers.remove(f) || followers.isNotEmpty() || !watching) return@synchronized
        watching = false
        up = null
        caps = null
        unregister()
    }

    companion object {
        /** The watch over Android's default network for the app's process. */
        fun ofDefault(context: Context): NetworkWatch<Network, NetworkCapabilities> {
            val connectivity = context.getSystemService(ConnectivityManager::class.java)
            var callback: ConnectivityManager.NetworkCallback? = null
            return NetworkWatch({ heard ->
                val cb = object : ConnectivityManager.NetworkCallback() {
                    override fun onAvailable(network: Network) = heard.available(network)
                    override fun onLost(network: Network) = heard.lost(network)
                    override fun onCapabilitiesChanged(network: Network, caps: NetworkCapabilities) = heard.capabilities(network, caps)
                    override fun onBlockedStatusChanged(network: Network, blocked: Boolean) {
                        if (!blocked) heard.unblocked(network)
                    }
                }
                runCatching { connectivity.registerDefaultNetworkCallback(cb) }
                    .onSuccess { callback = cb }
                    .onFailure { dev.nori.music.NoriLog.w("network: could not watch it", it) }
            }, {
                callback?.let { runCatching { connectivity.unregisterNetworkCallback(it) } }
                callback = null
            })
        }
    }
}
