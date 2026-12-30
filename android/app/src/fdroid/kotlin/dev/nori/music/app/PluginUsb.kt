package dev.nori.music.app

import android.content.Context
import dev.nori.music.ffi.plugins.UsbHid

/** F-Droid's build gives plugins no USB. */
fun pluginUsb(context: Context): UsbHid? = null
