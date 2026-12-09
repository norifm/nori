package dev.nori.music.sync

import android.content.Context
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import dev.nori.music.ffi.sync.Nearby
import dev.nori.music.ffi.sync.NearbyAnnouncement
import dev.nori.music.ffi.sync.NearbyService
import dev.nori.music.ffi.sync.NearbyTxt
import dev.nori.music.ffi.sync.Syncing
import dev.nori.music.ffi.sync.nearbyServiceType

/**
 * The core's [Nearby] over Android's NsdManager, for each [NearbyService]: a device waiting to be paired
 * is announced while its pairing screen shows its code, a jam while its host shows it to people nearby;
 * each is looked for while a pairing screen or Join a Jam is open (the core says when). The pairing
 * door itself is the core's. The system's daemon does the mDNS, so the app holds no multicast lock.
 * Refused the local network, nothing is found.
 */
class NsdNearby(context: Context, private val sync: () -> Syncing) : Nearby {
    private val nsd = context.getSystemService(NsdManager::class.java)
    private val registered = HashMap<NearbyService, NsdManager.RegistrationListener>()
    private val browsing = HashMap<NearbyService, dev.nori.music.net.NsdBrowse>()

    @Synchronized
    override fun announce(service: NearbyService, what: NearbyAnnouncement?) {
        registered.remove(service)?.let { runCatching { nsd.unregisterService(it) } }
        what ?: return
        val info = NsdServiceInfo().apply {
            serviceName = what.name
            serviceType = nearbyServiceType(service)
            port = what.port.toInt()
            what.txt.forEach { setAttribute(it.key, it.value) }
        }
        val listener = object : NsdManager.RegistrationListener {
            override fun onServiceRegistered(info: NsdServiceInfo) {}
            override fun onRegistrationFailed(info: NsdServiceInfo, error: Int) = dev.nori.music.NoriLog.w("nsd: $service not announced ($error)")
            override fun onServiceUnregistered(info: NsdServiceInfo) {}
            override fun onUnregistrationFailed(info: NsdServiceInfo, error: Int) {}
        }
        registered[service] = listener
        runCatching { nsd.registerService(info, NsdManager.PROTOCOL_DNS_SD, listener) }
    }

    @Synchronized
    override fun browse(service: NearbyService, on: Boolean) {
        browsing.remove(service)?.stop()
        if (!on) return
        browsing[service] = dev.nori.music.net.NsdBrowse(nsd, nearbyServiceType(service), { f ->
            sync().nearbyFound(service, f.name, f.txt.map { (k, v) -> NearbyTxt(k, v) }, f.hosts, f.port.toUShort())
        }, { name -> sync().nearbyLost(service, name) })
    }
}
