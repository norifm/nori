package dev.nori.music

import android.content.Context
import android.media.AudioDeviceInfo
import android.media.AudioManager
import android.os.Build
import java.time.ZonedDateTime
import java.time.format.DateTimeFormatter

/**
 * What a report of a problem says, for someone to paste into an issue: the app and the phone, the time now
 * (the log's lines carry theirs, so "it stuttered ten minutes ago" can be found), what was playing and to
 * which output, what the profile plays from and what its server says it is, the settings changed from their defaults, the plugins on with what they override, and the
 * app's log as kept on the disk for the last day or so (nori-model's alog, [start]). Tooling, so in English.
 * Never the server's address, the user or a typed key: the settings leave text out, and the log says none of them.
 */
object Report {
    /** From now on the app's log is kept on the disk too, under the app's own files. Off the main thread. */
    fun start(context: Context) {
        val offset = ZonedDateTime.now().offset.totalSeconds / 60
        runCatching { dev.nori.music.ffi.model.alogPersist(context.filesDir.resolve("logs").path, offset) }
        // A crash is said in the log too, with where it happened, before the platform's handler ends the process;
        // and its trace kept for the next start to offer in its report ([lastCrash]).
        val platform = Thread.getDefaultUncaughtExceptionHandler()
        Thread.setDefaultUncaughtExceptionHandler { thread, e ->
            if (goesOnWithout(e, messages = android.os.Looper.myLooper() != null)) {
                NoriLog.w("${thread.name} ended", e)
                return@setDefaultUncaughtExceptionHandler
            }
            runCatching { NoriLog.w("crashed on ${thread.name}: ${e.stackTraceToString()}") }
            runCatching {
                trace(context).writeText(buildString {
                    append("${e.stackTraceToString().trimEnd()}\non thread ${thread.name}")
                    // The page it happened on; not the log's lines, which may name songs and people (the
                    // report becomes a public issue).
                    page?.let { append("\n\n## Page open\n$it") }
                })
            }
            platform?.uncaughtException(thread, e)
        }
    }

    /**
     * Whether the app goes on without the thread [e] ended: a worker's (an executor makes itself a new one,
     * a request of OkHttp's was told it failed). Not one that takes messages ([messages]: the main thread, a
     * library's own such as ExoPlayer's), which leaves the app waiting on it for good, and not after an
     * [Error] (no memory left, a broken build), which the next thread meets too.
     */
    internal fun goesOnWithout(e: Throwable, messages: Boolean): Boolean = e is Exception && !messages

    /** The page on top as the app last showed it (its route, its arguments filled in), for a crash's report. */
    @Volatile var page: String? = null

    /** Where the trace of the crash that ended the process is kept, for the next start's report. */
    private fun trace(context: Context) = context.filesDir.resolve("logs/crash-trace.txt")

    /**
     * How the app's process before this one ended, as Android tells it (API 30+); null where it doesn't.
     * The list also holds the package's other processes, such as WebView's sandbox. One process can end
     * twice in it, newest first: a crash, then the force stop that cleaned up after it; the crash is how
     * it ended.
     */
    fun previousExit(context: Context): android.app.ApplicationExitInfo? {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) return null
        val am = context.getSystemService(android.app.ActivityManager::class.java)
        val exits = runCatching { am.getHistoricalProcessExitReasons(context.packageName, 0, 8).filter { it.processName == context.packageName } }.getOrNull()
        val last = exits?.firstOrNull() ?: return null
        return exits.takeWhile { it.pid == last.pid }.firstOrNull { it.reason in CRASHES } ?: last
    }

    /** The exit reasons that are a crash: an exception, a native crash, not answering. */
    private val CRASHES = setOf(
        android.app.ApplicationExitInfo.REASON_CRASH,
        android.app.ApplicationExitInfo.REASON_CRASH_NATIVE,
        android.app.ApplicationExitInfo.REASON_ANR,
    )

    /**
     * The crash that ended the process before this one, for its report: what ended it on the first line,
     * then what Android and nori kept of it (a crash's trace). Null after any other end, before Android 11,
     * and for a crash offered before (the core's `crash_first_offer`). Reads files: off the main thread.
     */
    fun lastCrash(context: Context): String? {
        val last = previousExit(context) ?: return null
        val what = when (last.reason) {
            android.app.ApplicationExitInfo.REASON_CRASH -> "Crash"
            android.app.ApplicationExitInfo.REASON_CRASH_NATIVE -> "Native crash"
            android.app.ApplicationExitInfo.REASON_ANR -> "Not responding (ANR)"
            else -> return null
        }
        if (!dev.nori.music.ffi.crashFirstOffer(context.filesDir.resolve("logs/crash-offered").path, last.timestamp)) return null
        // The trace kept is this crash's when it was written as the process ended, not an earlier one's.
        val kept = trace(context).takeIf { last.reason == android.app.ApplicationExitInfo.REASON_CRASH && kotlin.math.abs(it.lastModified() - last.timestamp) < 60_000 }
        val trace = kept?.let { runCatching { it.readText() }.getOrNull() }
        val described = last.description?.takeIf { it.isNotBlank() }?.let { "$what: $it" } ?: what
        val at = java.time.Instant.ofEpochMilli(last.timestamp).atZone(java.time.ZoneId.systemDefault()).format(DateTimeFormatter.ofPattern("yyyy-MM-dd HH:mm:ss xxx"))
        // The trace first (its first line is the report's title), then how Android saw the end and when.
        if (trace == null) return "$described\n\n## Ended\n$at"
        val (stack, rest) = trace.indexOf("\n\n## ").let { if (it < 0) trace to "" else trace.substring(0, it) to trace.substring(it) }
        return "$stack\n\n## Ended\n$described, $at$rest"
    }

    /**
     * The whole report, under [header] (the client's own facts of its build). [positionMs] is read by the
     * caller on the main thread, where the player answers. Reads files and asks the core: off the main thread.
     */
    fun write(context: Context, header: String, positionMs: Long): String {
        val nori = Nori.get(context)
        val now = ZonedDateTime.now()
        val p = nori.player.state.value
        val song = p.queue.getOrNull(p.index)
        return buildString {
            appendLine(header.trimEnd())
            appendLine("${Build.MANUFACTURER} ${Build.MODEL}, Android ${Build.VERSION.RELEASE} (SDK ${Build.VERSION.SDK_INT})")
            appendLine("now ${now.format(DateTimeFormatter.ofPattern("yyyy-MM-dd HH:mm:ss"))} ${now.zone} (UTC${now.offset})")
            appendLine()
            appendLine("## Playing")
            appendLine(
                if (song == null) "nothing" else
                    "${if (p.playing) "playing" else "paused"} ${song.id} \"${song.title}\" - ${song.artist}, ${song.suffix} ${song.bitRate} kbps " +
                        "${song.samplingRate} Hz ${song.bitDepth} bit, at ${positionMs / 1000} s of ${song.duration} s" +
                        (if (p.buffering) ", buffering" else "") + (if (p.bridging) ", from downloads" else "") + (p.error?.let { ", error: $it" } ?: ""),
            )
            appendLine("queue ${p.queue.size} songs, at ${p.index + 1}, shuffle ${p.shuffle}, repeat ${p.repeat}")
            appendLine("outputs: ${outputs(context)}")
            appendLine()
            appendLine("## Source")
            append(runCatching { nori.core.sourceReport() }.getOrDefault("(could not be read)\n"))
            appendLine()
            appendLine("## Settings changed")
            append(runCatching { nori.settings.core.settingsChanged() }.getOrDefault("(could not be read)\n").ifEmpty { "none\n" })
            appendLine()
            appendLine("## Plugins")
            append(runCatching { nori.plugins.report() }.getOrDefault("(could not be read)\n").ifEmpty { "none\n" })
            appendLine()
            appendLine("## Log")
            append(runCatching { dev.nori.music.ffi.model.alogJournal() }.getOrDefault("").ifEmpty { "(empty)\n" })
        }
    }

    /** The outputs the phone has now, by kind and name: whether it played over Bluetooth, a DAC, the speaker. */
    private fun outputs(context: Context): String {
        val am = context.getSystemService(AudioManager::class.java) ?: return "?"
        return am.getDevices(AudioManager.GET_DEVICES_OUTPUTS).filter { it.type != AudioDeviceInfo.TYPE_BUILTIN_EARPIECE && it.type != AudioDeviceInfo.TYPE_TELEPHONY }
            .joinToString { d ->
                val kind = when (d.type) {
                    AudioDeviceInfo.TYPE_BUILTIN_SPEAKER -> "speaker"
                    AudioDeviceInfo.TYPE_BLUETOOTH_A2DP -> "bluetooth"
                    AudioDeviceInfo.TYPE_BLUETOOTH_SCO -> "bluetooth call"
                    AudioDeviceInfo.TYPE_WIRED_HEADPHONES, AudioDeviceInfo.TYPE_WIRED_HEADSET -> "wired"
                    AudioDeviceInfo.TYPE_USB_DEVICE, AudioDeviceInfo.TYPE_USB_HEADSET -> "usb"
                    else -> "type ${d.type}"
                }
                "$kind ${d.productName}"
            }
    }
}
