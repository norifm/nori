package dev.nori.music.remote

import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.res.Resources
import androidx.core.app.NotificationChannelCompat
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import dev.nori.music.core.R
import dev.nori.music.text.isolatedName
import dev.nori.music.ffi.JamCall

/** Who waits for this phone to decide in its jam: "Maya wants to join". */
fun jamCallWords(res: Resources, call: JamCall): String = when (call) {
    is JamCall.Knock -> res.getString(R.string.jam_knocking, call.name.isolatedName())
    is JamCall.Song -> res.getString(R.string.jam_asks_song, call.name.isolatedName(), call.title.isolatedName())
}

/**
 * The notification that someone waits for this phone to decide in its jam, while the app is out of sight: a
 * tap opens the app, which asks again with the answer beside it. It makes no sound, which would duck the
 * jam's own music.
 */
internal class JamNotice(private val context: Context, private val words: () -> Resources) {
    /** Someone called while the app was away, until nobody waits or the app comes on screen; the notification is up if the system lets it. */
    @Volatile var called = false
        private set

    fun show(call: JamCall) {
        called = true
        val nm = NotificationManagerCompat.from(context)
        if (!nm.areNotificationsEnabled()) return
        val open = context.packageManager.getLaunchIntentForPackage(context.packageName) ?: return
        val res = words()
        nm.createNotificationChannel(
            NotificationChannelCompat.Builder(CHANNEL, NotificationManagerCompat.IMPORTANCE_HIGH)
                .setName(res.getString(R.string.jam_channel)).setSound(null, null).setVibrationEnabled(true).build(),
        )
        val n = NotificationCompat.Builder(context, CHANNEL)
            .setSmallIcon(R.drawable.ic_notification)
            .setContentTitle(jamCallWords(res, call))
            .setContentText(res.getString(R.string.jam_notice))
            .setContentIntent(PendingIntent.getActivity(context, 0, open, PendingIntent.FLAG_IMMUTABLE))
            .setCategory(NotificationCompat.CATEGORY_SOCIAL)
            .setAutoCancel(true)
            .build()
        @Suppress("MissingPermission")
        nm.notify(NOTIFICATION, n)
    }

    fun cancel() {
        if (!called) return
        called = false
        context.getSystemService(NotificationManager::class.java).cancel(NOTIFICATION)
    }

    private companion object {
        const val CHANNEL = "jams"
        const val NOTIFICATION = 7303
    }
}
