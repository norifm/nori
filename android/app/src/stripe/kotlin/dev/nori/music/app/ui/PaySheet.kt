package dev.nori.music.app.ui

import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.platform.LocalContext
import com.stripe.android.PaymentConfiguration
import com.stripe.android.paymentsheet.PaymentSheet
import com.stripe.android.paymentsheet.PaymentSheetResult
import com.stripe.android.paymentsheet.rememberPaymentSheet
import dev.nori.music.app.R
import dev.nori.music.ffi.SupportService

/**
 * Stripe's payment sheet over [service], in the theme worn now: what it returns shows a payment's client
 * secret in a currency; [taken] hears whether it was paid, and why not where it failed.
 */
@Composable
fun rememberPaySheet(service: SupportService, taken: (paid: Boolean, failure: String?) -> Unit): (clientSecret: String, currency: String) -> Unit {
    val context = LocalContext.current
    val sheet = rememberPaymentSheet { r ->
        when (r) {
            is PaymentSheetResult.Completed -> taken(true, null)
            is PaymentSheetResult.Canceled -> taken(false, null)
            is PaymentSheetResult.Failed -> taken(false, r.error.localizedMessage ?: say.supportFailed)
        }
    }
    val appearance = sheetAppearance()
    return { secret, currency ->
        PaymentConfiguration.init(context, service.publishableKey)
        val config = PaymentSheet.Configuration.Builder("nori")
            .googlePay(PaymentSheet.GooglePayConfiguration(
                if (service.test) PaymentSheet.GooglePayConfiguration.Environment.Test else PaymentSheet.GooglePayConfiguration.Environment.Production,
                service.merchantCountry, currency,
            ))
            .billingDetailsCollectionConfiguration(PaymentSheet.BillingDetailsCollectionConfiguration(email = PaymentSheet.BillingDetailsCollectionConfiguration.CollectionMode.Always))
            .allowsDelayedPaymentMethods(true)
            .appearance(appearance)
            .build()
        sheet.presentWithPaymentIntent(secret, config)
    }
}

/** Stripe's sheet in the theme worn now: its paper, ink, accent and corners, light or dark alike. */
@Composable
private fun sheetAppearance(): PaymentSheet.Appearance {
    val s = MaterialTheme.colorScheme
    val colors = PaymentSheet.Colors(
        primary = s.primary.toArgb(),
        surface = s.background.toArgb(),
        component = s.surfaceContainer.toArgb(),
        componentBorder = s.onSurface.copy(alpha = 0.14f).toArgb(),
        componentDivider = s.onSurface.copy(alpha = 0.10f).toArgb(),
        onComponent = s.onSurface.toArgb(),
        subtitle = s.onSurfaceVariant.toArgb(),
        placeholderText = s.onSurfaceVariant.toArgb(),
        onSurface = s.onSurface.toArgb(),
        appBarIcon = s.onSurface.toArgb(),
        error = s.error.toArgb(),
    )
    val button = PaymentSheet.PrimaryButtonColors(background = s.onSurface.toArgb(), onBackground = s.background.toArgb(), border = s.onSurface.toArgb())
    return PaymentSheet.Appearance(
        colorsLight = colors, colorsDark = colors,
        shapes = PaymentSheet.Shapes(cornerRadiusDp = 12f, borderStrokeWidthDp = 0.5f),
        typography = PaymentSheet.Typography(sizeScaleFactor = 1f, fontResId = R.font.inter),
        primaryButton = PaymentSheet.PrimaryButton(colorsLight = button, colorsDark = button, shape = PaymentSheet.PrimaryButtonShape(cornerRadiusDp = 100f)),
    )
}
