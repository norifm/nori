package dev.nori.music.plugins

import android.Manifest
import android.annotation.SuppressLint
import android.bluetooth.BluetoothDevice
import android.bluetooth.BluetoothGatt
import android.bluetooth.BluetoothGattCallback
import android.bluetooth.BluetoothGattCharacteristic
import android.bluetooth.BluetoothGattDescriptor
import android.bluetooth.BluetoothManager
import android.bluetooth.BluetoothProfile
import android.bluetooth.BluetoothSocket
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.os.Build
import androidx.core.content.ContextCompat
import dev.nori.music.ffi.plugins.Bluetooth
import dev.nori.music.ffi.plugins.BtDevice
import dev.nori.music.ffi.plugins.BtFailure
import dev.nori.music.ffi.plugins.Plugins
import java.io.IOException
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit

/**
 * Android's Bluetooth for plugins (the core's `Bluetooth`): devices connecting and going while the core
 * watches (a receiver registered only then), RFCOMM sockets and GATT connections numbered by the core's
 * links. Calls come on a plugin's own thread and may block; what a device sends goes to [plugins] from
 * the socket's reading thread or the GATT callback's. Without `BLUETOOTH_CONNECT` it watches nothing and
 * refuses every link.
 */
@SuppressLint("MissingPermission") // Every call that needs it checks granted() first.
class PluginBluetooth(private val context: Context, private val plugins: () -> Plugins) : Bluetooth {
    private val manager = context.getSystemService(BluetoothManager::class.java)
    private val links = ConcurrentHashMap<ULong, Link>()
    private val deliveryLock = Any()
    @Volatile private var receiver: Watch? = null

    private sealed interface Link
    private class Rfcomm(val socket: BluetoothSocket) : Link

    fun granted(): Boolean = Build.VERSION.SDK_INT < 31 ||
        ContextCompat.checkSelfPermission(context, Manifest.permission.BLUETOOTH_CONNECT) == PackageManager.PERMISSION_GRANTED

    // Its own name, which Android's audio output also carries; the alias the phone or the user gave it
    // ("Someone's WH-1000XM6") would not match the output the music plays on.
    private fun device(d: BluetoothDevice) = BtDevice(
        d.address,
        d.name.orEmpty(),
        d.uuids.orEmpty().map { it.uuid.toString().lowercase() },
        null, null,
    )

    internal class Watch(
        private val deliveryLock: Any,
        private val metadata: (BluetoothDevice) -> BtDevice,
        private val connected: (BtDevice) -> Unit,
        private val disconnected: (String) -> Unit,
        private val release: (Int, BluetoothProfile) -> Unit,
    ) : BroadcastReceiver(), BluetoothProfile.ServiceListener, AutoCloseable {
        private class Profile(val proxy: BluetoothProfile, var available: Boolean = true)
        private val profiles = mutableMapOf<Int, Profile>()
        private val events = Executors.newSingleThreadExecutor { task -> Thread(task, "nori-bluetooth") }

        @Synchronized private fun post(work: () -> Unit) {
            if (!events.isShutdown) events.execute { if (!events.isShutdown) work() }
        }

        override fun onReceive(context: Context, intent: Intent) {
            val device: BluetoothDevice = (if (Build.VERSION.SDK_INT >= 33) intent.getParcelableExtra(BluetoothDevice.EXTRA_DEVICE, BluetoothDevice::class.java)
            else @Suppress("DEPRECATION") intent.getParcelableExtra(BluetoothDevice.EXTRA_DEVICE)) ?: return
            when (val action = intent.action ?: return) {
                BluetoothDevice.ACTION_ACL_CONNECTED, BluetoothDevice.ACTION_UUID -> postConnected(action) { metadata(device) }
                BluetoothDevice.ACTION_ACL_DISCONNECTED -> postDisconnected { device.address }
            }
        }

        // Only workers take this lock. A callback already entering Rust must finish before
        // the next watch delivers anything, but slow Android reads need not delay it.
        private fun deliver(callback: () -> Unit) = synchronized(deliveryLock) {
            if (!events.isShutdown) callback()
        }

        fun postConnected(action: String, read: () -> BtDevice) = post {
            dev.nori.music.logged("plugins: bluetooth $action") {
                val info = read()
                deliver { connected(info) }
            }
        }

        fun postDisconnected(read: () -> String) = post {
            dev.nori.music.logged("plugins: bluetooth ${BluetoothDevice.ACTION_ACL_DISCONNECTED}") {
                val address = read()
                deliver { disconnected(address) }
            }
        }

        override fun onServiceConnected(profile: Int, proxy: BluetoothProfile) {
            val toClose = synchronized(this) {
                if (events.isShutdown) proxy else profiles.put(profile, Profile(proxy))?.proxy?.takeUnless { it === proxy }
            }
            toClose?.let { release(profile, it) }
            post {
                dev.nori.music.logged("plugins: bluetooth profile $profile") {
                    val devices = runCatching { proxy.connectedDevices }.getOrDefault(emptyList())
                    for (entry in devices) {
                        if (events.isShutdown) break
                        val info = metadata(entry)
                        deliver { connected(info) }
                    }
                }
            }
        }

        @Synchronized override fun onServiceDisconnected(profile: Int) {
            profiles[profile]?.available = false
        }

        @Synchronized fun available(): List<BluetoothProfile> = profiles.values.mapNotNull { if (it.available) it.proxy else null }

        override fun close() {
            val held = synchronized(this) {
                events.shutdown()
                profiles.toMap().also { profiles.clear() }
            }
            held.forEach { (profile, heldProxy) -> release(profile, heldProxy.proxy) }
        }
    }

    @Synchronized
    override fun watch(on: Boolean) {
        if (!on) {
            val stopped = receiver ?: return
            receiver = null
            runCatching { context.unregisterReceiver(stopped) }
            stopped.close()
            return
        }
        val adapter = manager?.adapter ?: return
        if (receiver != null || !granted()) return
        val listening = Watch(
            deliveryLock, ::device,
            { plugins().bluetoothConnected(it) },
            { plugins().bluetoothDisconnected(it) },
        ) { profile, proxy ->
            dev.nori.music.logged("plugins: close bluetooth profile $profile") { adapter.closeProfileProxy(profile, proxy) }
        }
        val filter = IntentFilter().apply {
            addAction(BluetoothDevice.ACTION_ACL_CONNECTED)
            addAction(BluetoothDevice.ACTION_ACL_DISCONNECTED)
            addAction(BluetoothDevice.ACTION_UUID)
        }
        // Exported: these come from the Bluetooth stack's own process, and only it can send them.
        ContextCompat.registerReceiver(context, listening, filter, ContextCompat.RECEIVER_EXPORTED)
        receiver = listening
        // Classic headphones are listed by the audio profiles' proxies, which come on the main thread, later:
        // each tells its devices then. Never waited for: the main thread may itself be waiting for the plugins.
        listOf(BluetoothProfile.A2DP, BluetoothProfile.HEADSET).forEach { profile ->
            adapter.getProfileProxy(context, listening, profile)
        }
    }

    /** None while the permission is not granted, or was taken back while they were read. */
    override fun connected(): List<BtDevice> {
        if (!granted()) return emptyList()
        val seen = LinkedHashMap<String, BluetoothDevice>()
        runCatching { manager?.getConnectedDevices(BluetoothProfile.GATT).orEmpty() }.getOrDefault(emptyList()).forEach { seen[it.address] = it }
        receiver?.available()?.forEach { proxy -> runCatching { proxy.connectedDevices }.getOrDefault(emptyList()).forEach { seen[it.address] = it } }
        return try { seen.values.map(::device) } catch (e: SecurityException) { emptyList() }
    }

    private fun remote(address: String): BluetoothDevice {
        if (!granted()) throw BtFailure.Refused()
        val adapter = manager?.adapter ?: throw BtFailure.Unsupported()
        return runCatching { adapter.getRemoteDevice(address) }.getOrElse { throw BtFailure.NotFound() }
    }

    override fun rfcomm(link: ULong, device: String, service: String) {
        val socket = try {
            remote(device).createRfcommSocketToServiceRecord(UUID.fromString(service))
        } catch (e: IOException) {
            throw BtFailure.Failed(e.message.orEmpty())
        } catch (e: SecurityException) {
            throw BtFailure.Refused()
        }
        try {
            socket.connect()
        } catch (e: IOException) {
            runCatching { socket.close() }
            throw BtFailure.Failed(e.message.orEmpty())
        } catch (e: SecurityException) {
            runCatching { socket.close() }
            throw BtFailure.Refused()
        }
        links[link] = Rfcomm(socket)
        // A failure in the core is logged here: this thread has no one else to throw to.
        Thread({
            val buf = ByteArray(4096)
            while (true) {
                val n = try { socket.inputStream.read(buf) } catch (e: IOException) { -1 }
                if (n < 0) { dev.nori.music.logged("plugins: rfcomm $link lost") { plugins().bluetoothLost(link) }; break }
                dev.nori.music.logged("plugins: rfcomm $link heard") { plugins().bluetoothHeard(link, "", buf.copyOf(n)) }
            }
        }, "nori-rfcomm-$link").start()
    }

    override fun rfcommWrite(link: ULong, bytes: ByteArray) {
        val s = (links[link] as? Rfcomm)?.socket ?: throw BtFailure.NotFound()
        try { s.outputStream.write(bytes); s.outputStream.flush() } catch (e: IOException) { throw BtFailure.Failed(e.message.orEmpty()) }
    }

    override fun gatt(link: ULong, device: String) {
        val g = Gatt(link)
        links[link] = g
        try {
            g.open(remote(device))
        } catch (e: BtFailure) {
            links.remove(link)?.let { close(it) }
            throw e
        }
    }

    private fun gattOf(link: ULong) = links[link] as? Gatt ?: throw BtFailure.NotFound()

    override fun gattMtu(link: ULong): UShort = ((links[link] as? Gatt)?.mtu ?: 23).toUShort()

    override fun gattServices(link: ULong): List<String> = servicesOf { (links[link] as? Gatt)?.gatt?.services?.map { it.uuid.toString().lowercase() } }

    override fun gattRead(link: ULong, service: String, characteristic: String): ByteArray = gattOf(link).read(service, characteristic)

    override fun gattWrite(link: ULong, service: String, characteristic: String, bytes: ByteArray, withResponse: Boolean) =
        gattOf(link).write(service, characteristic, bytes, withResponse)

    override fun gattNotify(link: ULong, service: String, characteristic: String, on: Boolean) = gattOf(link).notify(service, characteristic, on)

    override fun close(link: ULong) { links.remove(link)?.let { close(it) } }

    private fun close(l: Link) {
        when (l) {
            is Rfcomm -> runCatching { l.socket.close() }
            is Gatt -> l.gatt?.let { runCatching { it.disconnect(); it.close() } }
        }
    }

    /** One GATT connection: one call waits on the device at a time, its answer handed over by the callback. */
    private inner class Gatt(private val link: ULong) : BluetoothGattCallback(), Link {
        var gatt: BluetoothGatt? = null
        @Volatile var mtu = 23
        /** Where opening the link is; [ready] counts down once it settles on [Phase.READY] or [Phase.FAILED]. */
        @Volatile private var phase = Phase.CONNECTING
        private val ready = CountDownLatch(1)
        private val answers = LinkedBlockingQueue<Pair<Int, ByteArray>>()
        private val turn = Any()

        fun open(d: BluetoothDevice) {
            gatt = try {
                // The connection settings overload requires API 37.
                @Suppress("DEPRECATION")
                d.connectGatt(context, false, this, BluetoothDevice.TRANSPORT_LE)
            } catch (e: SecurityException) { throw BtFailure.Refused() }
            if (!ready.await(SLOWEST_S, TimeUnit.SECONDS)) throw BtFailure.Timeout()
            if (phase == Phase.FAILED) throw BtFailure.Failed("no connection")
        }

        private fun settle(to: Phase) {
            phase = to
            ready.countDown()
        }

        override fun onConnectionStateChange(g: BluetoothGatt, status: Int, state: Int) {
            when {
                state == BluetoothProfile.STATE_CONNECTED && phase == Phase.CONNECTING -> {
                    // Set before the call: its answer comes on another thread.
                    phase = Phase.DISCOVERING
                    if (!g.discoverServices()) settle(Phase.FAILED)
                }
                state == BluetoothProfile.STATE_CONNECTED -> {}
                phase == Phase.READY -> dev.nori.music.logged("plugins: gatt $link lost") { plugins().bluetoothLost(link) }
                else -> settle(Phase.FAILED)
            }
        }

        override fun onServicesDiscovered(g: BluetoothGatt, status: Int) {
            if (status != BluetoothGatt.GATT_SUCCESS) return settle(Phase.FAILED)
            phase = Phase.NEGOTIATING_MTU
            // Refused, the link keeps the smallest packets.
            if (!g.requestMtu(517)) settle(Phase.READY)
        }

        override fun onMtuChanged(g: BluetoothGatt, mtu: Int, status: Int) {
            if (phase != Phase.NEGOTIATING_MTU) return
            if (status == BluetoothGatt.GATT_SUCCESS) this.mtu = mtu
            settle(Phase.READY)
        }

        override fun onCharacteristicRead(g: BluetoothGatt, c: BluetoothGattCharacteristic, value: ByteArray, status: Int) { answers.offer(status to value) }

        @Deprecated("Before Android 13")
        override fun onCharacteristicRead(g: BluetoothGatt, c: BluetoothGattCharacteristic, status: Int) {
            @Suppress("DEPRECATION") answers.offer(status to (c.value ?: ByteArray(0)))
        }

        override fun onCharacteristicWrite(g: BluetoothGatt, c: BluetoothGattCharacteristic, status: Int) { answers.offer(status to ByteArray(0)) }

        override fun onDescriptorWrite(g: BluetoothGatt, d: BluetoothGattDescriptor, status: Int) { answers.offer(status to ByteArray(0)) }

        override fun onCharacteristicChanged(g: BluetoothGatt, c: BluetoothGattCharacteristic, value: ByteArray) = heard(c, value)

        @Deprecated("Before Android 13")
        override fun onCharacteristicChanged(g: BluetoothGatt, c: BluetoothGattCharacteristic) {
            @Suppress("DEPRECATION") heard(c, c.value ?: ByteArray(0))
        }

        /** On the binder's thread, which has no one else to throw to: a failure in the core is logged. */
        private fun heard(c: BluetoothGattCharacteristic, value: ByteArray) {
            dev.nori.music.logged("plugins: gatt $link heard") { plugins().bluetoothHeard(link, c.uuid.toString().lowercase(), value) }
        }

        private fun characteristic(service: String, characteristic: String): BluetoothGattCharacteristic =
            gatt?.getService(UUID.fromString(service))?.getCharacteristic(UUID.fromString(characteristic)) ?: throw BtFailure.NotFound()

        /** Starts one operation with [start] and waits for the callback's answer. */
        private fun waited(start: (BluetoothGatt) -> Boolean): ByteArray = synchronized(turn) {
            val g = gatt ?: throw BtFailure.NotFound()
            answers.clear()
            if (!start(g)) throw BtFailure.Failed("the device is busy")
            val (status, value) = answers.poll(SLOWEST_S, TimeUnit.SECONDS) ?: throw BtFailure.Timeout()
            if (status != BluetoothGatt.GATT_SUCCESS) throw BtFailure.Failed("GATT status $status")
            value
        }

        fun read(service: String, characteristic: String): ByteArray {
            val c = characteristic(service, characteristic)
            return waited { it.readCharacteristic(c) }
        }

        fun write(service: String, characteristic: String, bytes: ByteArray, withResponse: Boolean) {
            val c = characteristic(service, characteristic)
            val type = if (withResponse) BluetoothGattCharacteristic.WRITE_TYPE_DEFAULT else BluetoothGattCharacteristic.WRITE_TYPE_NO_RESPONSE
            waited { g ->
                if (Build.VERSION.SDK_INT >= 33) g.writeCharacteristic(c, bytes, type) == BluetoothGatt.GATT_SUCCESS
                else @Suppress("DEPRECATION") run { c.writeType = type; c.value = bytes; g.writeCharacteristic(c) }
            }
        }

        fun notify(service: String, characteristic: String, on: Boolean) {
            val c = characteristic(service, characteristic)
            val g = gatt ?: throw BtFailure.NotFound()
            if (!g.setCharacteristicNotification(c, on)) throw BtFailure.Failed("notifications refused")
            val d = c.getDescriptor(CLIENT_CONFIG) ?: return
            val value = when {
                !on -> BluetoothGattDescriptor.DISABLE_NOTIFICATION_VALUE
                c.properties and BluetoothGattCharacteristic.PROPERTY_NOTIFY != 0 -> BluetoothGattDescriptor.ENABLE_NOTIFICATION_VALUE
                else -> BluetoothGattDescriptor.ENABLE_INDICATION_VALUE
            }
            waited { gg ->
                if (Build.VERSION.SDK_INT >= 33) gg.writeDescriptor(d, value) == BluetoothGatt.GATT_SUCCESS
                else @Suppress("DEPRECATION") run { d.value = value; gg.writeDescriptor(d) }
            }
        }
    }

    private enum class Phase { CONNECTING, DISCOVERING, NEGOTIATING_MTU, READY, FAILED }

    internal companion object {
        /**
         * The services [read] names from Android's own list, which a discovery under way fills as it is read:
         * none when reading it fails. A Kotlin answer, so nothing may throw.
         */
        fun servicesOf(read: () -> List<String>?): List<String> = runCatching(read).getOrNull().orEmpty()

        private val CLIENT_CONFIG: UUID = UUID.fromString("00002902-0000-1000-8000-00805f9b34fb")
        /** The longest a connection or one GATT call takes. */
        private const val SLOWEST_S = 10L
    }
}
