package dev.nori.music.net

import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo

/** A service NsdManager found and resolved: its name, every address it resolved to, port and TXT. */
class Found(val name: String, val hosts: List<String>, val port: Int, val txt: List<Pair<String, String>>)

/**
 * Browsing one mDNS service [type] through Android's NsdManager until [stop]: each service found is
 * resolved and handed to [found], each one gone to [lost]. The system's daemon does the looking, so the
 * app holds no multicast lock for it. They are called on NsdManager's thread, which has no one else to
 * throw to: what they or a resolve throw is logged, and a resolve that throws moves on to the next.
 */
class NsdBrowse(private val nsd: NsdManager, private val type: String, private val found: (Found) -> Unit, private val lost: (String) -> Unit) {
    @Volatile private var stopped = false

    private val listener = object : NsdManager.DiscoveryListener {
        override fun onDiscoveryStarted(type: String) {}
        override fun onDiscoveryStopped(type: String) {}
        override fun onStartDiscoveryFailed(type: String, error: Int) = dev.nori.music.NoriLog.w("nsd: no discovery of $type ($error)")
        override fun onStopDiscoveryFailed(type: String, error: Int) {}
        override fun onServiceFound(info: NsdServiceInfo) = Resolves.add(Resolve(this@NsdBrowse, info))
        override fun onServiceLost(info: NsdServiceInfo) { if (!stopped) dev.nori.music.logged("nsd: $type lost") { lost(info.serviceName) } }
    }

    init {
        runCatching { nsd.discoverServices(type, NsdManager.PROTOCOL_DNS_SD, listener) }
    }

    /** Nothing found or lost is handed on after this, not even what a resolve under way answers. */
    fun stop() {
        stopped = true
        Resolves.drop(this)
        runCatching { nsd.stopServiceDiscovery(listener) }
    }

    /** A service [of] a browser to resolve, and how often it was refused. */
    private class Resolve(val of: NsdBrowse, val info: NsdServiceInfo, var refused: Int = 0)

    /**
     * What waits to be resolved, whichever browser found it: before Android 14 the app has one resolve at a
     * time, and one asked for beside it is refused. One of a service gone meanwhile may never answer, and
     * gives its turn up after [ANSWERS_MS].
     */
    private object Resolves {
        private val waiting = ArrayDeque<Resolve>()
        private var running: Resolve? = null
        private val clock by lazy { android.os.Handler(android.os.Looper.getMainLooper()) }
        private const val REFUSED_MOST = 5
        private const val REFUSED_RESTS_MS = 1_500L
        private const val ANSWERS_MS = 8_000L

        fun add(r: Resolve) {
            synchronized(this) { waiting.addLast(r) }
            go()
        }

        @Synchronized
        fun drop(of: NsdBrowse) { waiting.removeAll { it.of === of } }

        private fun go() {
            val r = synchronized(this) {
                if (running != null) return
                waiting.removeFirstOrNull()?.also { running = it }
            } ?: return
            androidx.core.os.HandlerCompat.postDelayed(clock, { ended(r) }, r, ANSWERS_MS)
            val answer = object : NsdManager.ResolveListener {
                override fun onResolveFailed(info: NsdServiceInfo, error: Int) {
                    if (error != NsdManager.FAILURE_ALREADY_ACTIVE || r.of.stopped || ++r.refused >= REFUSED_MOST) return ended(r)
                    // One that gave its turn up still ends: this one takes its turn again, a moment on.
                    synchronized(Resolves) { waiting.addLast(r) }
                    clock.postDelayed({ ended(r) }, REFUSED_RESTS_MS)
                }

                override fun onServiceResolved(info: NsdServiceInfo) {
                    dev.nori.music.logged("nsd: ${r.of.type} found") {
                        @Suppress("DEPRECATION")
                        val addresses = if (android.os.Build.VERSION.SDK_INT >= 34) info.hostAddresses else listOfNotNull(info.host)
                        val hosts = addresses.mapNotNull { it.hostAddress }
                        if (hosts.isNotEmpty() && !r.of.stopped) r.of.found(Found(info.serviceName, hosts, info.port, info.attributes.map { (k, v) -> k to v?.toString(Charsets.UTF_8).orEmpty() }))
                    }
                    ended(r)
                }
            }
            @Suppress("DEPRECATION")
            if (dev.nori.music.logged("nsd: resolve on ${r.of.type}") { r.of.nsd.resolveService(r.info, answer) } == null) ended(r)
        }

        /** [r]'s turn is over, unless it was already. */
        private fun ended(r: Resolve) {
            clock.removeCallbacksAndMessages(r)
            synchronized(this) {
                if (running !== r) return
                running = null
            }
            go()
        }
    }
}
