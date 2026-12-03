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
    /** Before Android 14 one resolve runs at a time; the others wait here. */
    private val resolving = ArrayDeque<NsdServiceInfo>()
    private var phase = Phase.BROWSING

    private enum class Phase { BROWSING, RESOLVING, STOPPED }

    private val listener = object : NsdManager.DiscoveryListener {
        override fun onDiscoveryStarted(type: String) {}
        override fun onDiscoveryStopped(type: String) {}
        override fun onStartDiscoveryFailed(type: String, error: Int) = dev.nori.music.NoriLog.w("nsd: no discovery of $type ($error)")
        override fun onStopDiscoveryFailed(type: String, error: Int) {}
        override fun onServiceFound(info: NsdServiceInfo) = resolve(info)
        override fun onServiceLost(info: NsdServiceInfo) { if (browsing()) dev.nori.music.logged("nsd: $type lost") { lost(info.serviceName) } }
    }

    init {
        runCatching { nsd.discoverServices(type, NsdManager.PROTOCOL_DNS_SD, listener) }
    }

    /** Nothing found or lost is handed on after this, not even what a resolve under way answers. */
    fun stop() {
        synchronized(this) {
            phase = Phase.STOPPED
            resolving.clear()
        }
        runCatching { nsd.stopServiceDiscovery(listener) }
    }

    @Synchronized
    private fun browsing() = phase != Phase.STOPPED

    @Synchronized
    private fun resolve(info: NsdServiceInfo) {
        when (phase) {
            Phase.STOPPED -> return
            Phase.RESOLVING -> { resolving.addLast(info); return }
            Phase.BROWSING -> phase = Phase.RESOLVING
        }
        val answer = object : NsdManager.ResolveListener {
            override fun onResolveFailed(info: NsdServiceInfo, error: Int) = next()
            override fun onServiceResolved(info: NsdServiceInfo) {
                dev.nori.music.logged("nsd: $type found") {
                    @Suppress("DEPRECATION")
                    val addresses = if (android.os.Build.VERSION.SDK_INT >= 34) info.hostAddresses else listOfNotNull(info.host)
                    val hosts = addresses.mapNotNull { it.hostAddress }
                    if (hosts.isNotEmpty() && browsing()) found(Found(info.serviceName, hosts, info.port, info.attributes.map { (k, v) -> k to v?.toString(Charsets.UTF_8).orEmpty() }))
                }
                next()
            }
        }
        @Suppress("DEPRECATION")
        if (dev.nori.music.logged("nsd: resolve on $type") { nsd.resolveService(info, answer) } == null) next()
    }

    @Synchronized
    private fun next() {
        if (phase == Phase.STOPPED) return
        phase = Phase.BROWSING
        resolving.removeFirstOrNull()?.let(::resolve)
    }
}
