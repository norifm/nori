package dev.nori.music.plugins

import android.content.Context
import dev.nori.music.ffi.plugins.UsbHid

object AppUsb : PluginUsbProvider {
    override fun pluginUsb(context: Context): UsbHid? = null
}
