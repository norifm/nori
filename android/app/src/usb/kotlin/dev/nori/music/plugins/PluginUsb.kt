package dev.nori.music.plugins

import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.hardware.usb.UsbConstants
import android.hardware.usb.UsbDeviceConnection
import android.hardware.usb.UsbEndpoint
import android.hardware.usb.UsbInterface
import android.hardware.usb.UsbManager
import androidx.core.content.ContextCompat
import dev.nori.music.ffi.plugins.UsbDevice
import dev.nori.music.ffi.plugins.UsbFailure
import dev.nori.music.ffi.plugins.UsbHid
import dev.nori.music.ffi.plugins.UsbModel
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

private typealias SystemDevice = android.hardware.usb.UsbDevice

/** How long the system's prompt is waited for. */
private const val ANSWER_S = 60L
private const val SEND_MS = 500

object AppUsb : PluginUsbProvider {
    override fun pluginUsb(context: Context) = PluginUsb(context)
}

/**
 * Android's USB host for plugins (the core's `UsbHid`). Devices are listed only when the core asks, and
 * opened only with the permission Android keeps per device; [ask] alone shows its prompt. Calls come on a
 * plugin's own thread and may block. The core opens one device at a time.
 */
class PluginUsb(private val context: Context) : UsbHid {
    private val usb = context.getSystemService(UsbManager::class.java)

    private class Open(val connection: UsbDeviceConnection, val hid: UsbInterface, val input: UsbEndpoint?, val out: UsbEndpoint?, var reportBytes: Int = 0)

    @Volatile private var open: Open? = null

    private fun interfaces(d: SystemDevice) = (0 until d.interfaceCount).map(d::getInterface)

    private fun hid(d: SystemDevice, model: UsbModel): UsbInterface? =
        interfaces(d).firstOrNull { it.id == model.`interface`.toInt() && it.interfaceClass == UsbConstants.USB_CLASS_HID && it.interfaceSubclass != UsbConstants.USB_INTERFACE_SUBCLASS_BOOT }

    override fun attached(models: List<UsbModel>): List<UsbDevice> = usb?.deviceList.orEmpty().values.mapNotNull { d ->
        if (interfaces(d).none { it.interfaceClass == UsbConstants.USB_CLASS_AUDIO }) return@mapNotNull null
        val model = models.firstOrNull { it.vendor.toInt() == d.vendorId && it.product.toInt() == d.productId && hid(d, it) != null } ?: return@mapNotNull null
        UsbDevice(d.deviceId.toString(), model, d.productName.orEmpty())
    }

    private fun device(id: String): SystemDevice? = usb?.deviceList.orEmpty().values.firstOrNull { it.deviceId.toString() == id }

    override fun allowed(device: String) {
        val d = device(device) ?: throw UsbFailure.NotFound()
        if (!usb.hasPermission(d)) throw UsbFailure.Refused()
    }

    /** Whether Android granted it is read again from the system: the broadcast only says it was answered. */
    override fun ask(device: String) {
        val d = device(device) ?: throw UsbFailure.NotFound()
        if (usb.hasPermission(d)) return
        val answered = CountDownLatch(1)
        val action = "${context.packageName}.USB_ANSWERED.${d.deviceId}"
        val receiver = object : BroadcastReceiver() {
            override fun onReceive(c: Context, intent: Intent) = answered.countDown()
        }
        ContextCompat.registerReceiver(context, receiver, IntentFilter(action), ContextCompat.RECEIVER_NOT_EXPORTED)
        try {
            usb.requestPermission(d, PendingIntent.getBroadcast(context, 0, Intent(action).setPackage(context.packageName), PendingIntent.FLAG_IMMUTABLE))
            answered.await(ANSWER_S, TimeUnit.SECONDS)
        } finally {
            context.unregisterReceiver(receiver)
        }
        if (!usb.hasPermission(d)) throw UsbFailure.Refused()
    }

    override fun open(device: String, model: UsbModel) {
        letGo()
        val d = device(device) ?: throw UsbFailure.NotFound()
        val hid = hid(d, model) ?: throw UsbFailure.NotFound()
        // A DAC has an audio interface; a boot interface is a keyboard's or a mouse's.
        val audio = interfaces(d).any { it.interfaceClass == UsbConstants.USB_CLASS_AUDIO }
        if (!audio || !usb.hasPermission(d)) throw UsbFailure.Refused()
        val ends = (0 until hid.endpointCount).map(hid::getEndpoint).filter { it.type == UsbConstants.USB_ENDPOINT_XFER_INT }
        val input = ends.firstOrNull { it.direction == UsbConstants.USB_DIR_IN }
        val connection = usb.openDevice(d) ?: throw UsbFailure.Failed("not opened")
        if (!connection.claimInterface(hid, true)) {
            connection.close()
            throw UsbFailure.Failed("interface not claimed")
        }
        open = Open(connection, hid, input, ends.firstOrNull { it.direction == UsbConstants.USB_DIR_OUT })
    }

    /** With an interrupt OUT endpoint through it, else as a SET_REPORT request (HID 1.11, 7.2.2). */
    override fun send(report: ByteArray) {
        val o = open ?: throw UsbFailure.NotFound()
        val id = report[0].toInt() and 0xff
        // A device whose reports have no ID gets none.
        val bytes = if (id == 0) report.copyOfRange(1, report.size) else report
        val sent = if (o.out != null) o.connection.bulkTransfer(o.out, bytes, bytes.size, SEND_MS)
        else o.connection.controlTransfer(0x21, 0x09, 0x0200 or id, o.hid.id, bytes, bytes.size, SEND_MS)
        o.reportBytes = bytes.size
        if (sent != bytes.size) throw UsbFailure.Failed("$sent of ${bytes.size} bytes went")
    }

    /** A full-sized reply can span multiple packets on a small interrupt endpoint. */
    override fun receive(timeoutMs: UInt): ByteArray {
        val o = open ?: throw UsbFailure.NotFound()
        val input = o.input ?: throw UsbFailure.Unsupported()
        val report = ByteArray(maxOf(input.maxPacketSize, o.reportBytes))
        val n = o.connection.bulkTransfer(input, report, report.size, timeoutMs.toInt())
        if (n <= 0) throw UsbFailure.Timeout()
        return report.copyOf(n)
    }

    override fun getReport(feature: Boolean, id: UByte, size: UShort): ByteArray {
        val o = open ?: throw UsbFailure.NotFound()
        val report = ByteArray(size.toInt())
        val kind = if (feature) 0x0300 else 0x0100
        val n = o.connection.controlTransfer(0xa1, 0x01, kind or id.toInt(), o.hid.id, report, report.size, SEND_MS)
        if (n <= 0) throw UsbFailure.Timeout()
        return report.copyOf(n)
    }

    override fun letGo() {
        val o = open ?: return
        open = null
        try {
            o.connection.releaseInterface(o.hid)
        } finally {
            o.connection.close()
        }
    }
}
