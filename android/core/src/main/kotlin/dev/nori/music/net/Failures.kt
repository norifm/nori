package dev.nori.music.net

import android.content.res.Resources
import dev.nori.music.core.R
import dev.nori.music.ffi.model.CoreException
import dev.nori.music.ffi.net.FailureKind
import dev.nori.music.ffi.net.NetException
import dev.nori.music.ffi.net.SmartRefusal
import dev.nori.music.ffi.settings.SoundException

/**
 * Failures in words, from core/res/values/strings.xml. The core hands over what kind of failure it was
 * (`NetError`, `CoreError`, `SoundError`: a kind and its facts, such as an HTTP status or the Subsonic
 * error's code); which words go with which kind is the app's. The resources are handed over once at start
 * and again when the locale changes, like the screens' `Say`. Only called when something failed.
 */
object Failures {
    @Volatile private var res: Resources? = null

    /** The app's resources, at start and whenever the locale changes. */
    fun use(r: Resources) { res = r }

    private fun str(id: Int, vararg args: Any): String? = res?.getString(id, *args)

    /** An HTTP error response without a Subsonic error body. */
    fun http(status: Int): String? = str(
        when (status) {
            401 -> R.string.error_http_unauthorized
            403 -> R.string.error_http_forbidden
            404 -> R.string.error_http_not_found
            407 -> R.string.error_proxy_login
            429 -> R.string.error_http_rate_limited
            502, 503, 504 -> R.string.error_http_unavailable
            else -> R.string.error_http
        },
        status,
    )

    /** What a failure says, including details for callers that need them. */
    fun said(e: Throwable): String? = when (e) {
        is CoreException.Parse -> str(R.string.error_bad_response, e.reason)
        is CoreException.Db -> str(R.string.error_database, e.reason)
        is NetException.Parse -> str(R.string.error_bad_response, e.reason)
        is NetException.Db -> str(R.string.error_database, e.reason)
        else -> known(e)
    } ?: e.message

    /** A user-facing cause for recognized failures. */
    fun known(e: Throwable): String? = when (e) {
        is NetException.Http -> http(e.status.toInt())
        is NetException.Transport -> network(e.kind)
        is NetException.Api -> api(e.code, e.reason)
        is NetException.PlaylistReadOnly -> str(R.string.error_playlist_read_only)
        is NetException.Smart -> str(
            when (e.refusal) {
                SmartRefusal.UNAVAILABLE -> R.string.error_smart_unavailable
                SmartRefusal.SIGNED_OUT -> R.string.error_wrong_login
                SmartRefusal.NOT_ALLOWED -> R.string.error_playlist_read_only
                SmartRefusal.MISSING -> R.string.error_playlist_gone
                SmartRefusal.RULES -> R.string.error_smart_rules
            },
        )
        is NetException.Parse, is CoreException.Parse -> str(R.string.error_not_subsonic)
        is NetException.Db, is CoreException.Db, is SoundException.Db -> str(R.string.error_storage)
        is CoreException.Repairing -> str(R.string.error_repairing)
        is CoreException.NoProvider -> str(R.string.error_no_provider)
        is NetException.LocalScan -> str(R.string.error_local_scan)
        is CoreException.Api -> api(e.code, e.reason)
        is CoreException.Smart -> str(R.string.error_smart_playlist)
        is SoundException.NoFilters -> str(R.string.error_no_filters)
        is HttpStatusException -> http(e.status)
        else -> network(failureKind(e))
    }

    private fun api(code: Int, reason: String): String? = when (code) {
        40 -> str(R.string.error_wrong_login)
        41 -> str(R.string.error_token_auth)
        50 -> str(R.string.error_not_allowed)
        else -> reason.ifBlank { null }
    }

    private fun network(kind: FailureKind): String? = when (kind) {
        FailureKind.METERED -> str(R.string.error_metered)
        FailureKind.UNKNOWN_HOST -> str(R.string.error_unknown_host)
        FailureKind.CONNECT -> str(R.string.error_connect)
        FailureKind.NO_ROUTE -> str(R.string.error_no_route)
        FailureKind.TIMEOUT -> str(R.string.error_timeout)
        FailureKind.TLS -> str(R.string.error_tls)
        FailureKind.CLEARTEXT -> str(R.string.error_cleartext)
        FailureKind.PROXY_UNREACHABLE -> str(R.string.error_proxy_unreachable)
        FailureKind.PROXY_LOGIN -> str(R.string.error_proxy_login)
        FailureKind.PROXY_NO_ROUTE -> str(R.string.error_proxy_no_route)
        else -> null
    }

    fun describe(e: Throwable): String = known(e) ?: str(R.string.error_request_failed).orEmpty()
}
