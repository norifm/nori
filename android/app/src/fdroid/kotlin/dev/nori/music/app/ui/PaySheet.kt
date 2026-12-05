package dev.nori.music.app.ui

import androidx.compose.runtime.Composable
import dev.nori.music.ffi.SupportService

/** F-Droid's build pays in the browser ([dev.nori.music.app.SUPPORT_PAY_IN]): no payment comes to a sheet. */
@Composable
@Suppress("UNUSED_PARAMETER")
fun rememberPaySheet(service: SupportService, taken: (paid: Boolean, failure: String?) -> Unit): (clientSecret: String, currency: String) -> Unit = { _, _ -> }
