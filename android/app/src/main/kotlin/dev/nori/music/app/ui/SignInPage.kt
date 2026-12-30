package dev.nori.music.app.ui

import android.annotation.SuppressLint
import android.content.ClipData
import android.content.ClipboardManager
import android.graphics.Bitmap
import android.os.Message
import android.webkit.WebChromeClient
import android.widget.FrameLayout
import android.webkit.CookieManager
import android.webkit.WebResourceRequest
import android.webkit.WebStorage
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.webkit.ProxyConfig
import androidx.webkit.ProxyController
import androidx.webkit.WebViewFeature
import dev.nori.music.app.R
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.systemBarsPadding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import dev.nori.music.app.vm.SettingsViewModel
import dev.nori.music.ffi.SignIn
import kotlinx.coroutines.launch
import dev.nori.music.ffi.settings.ServerKind

/**
 * Signing the account of a [kind] profile in elsewhere: on its provider's own page (the core's
 * `SignIn::WebPage`) or with a code allowed in a browser (`SignIn::Code`), the profile open's unless the
 * account looked at is another's. The offer a just-added profile
 * makes, the page and the code, shown over everything while the view model says so; nothing for a kind
 * signing in neither way.
 */
@Composable
fun SignInFlow(vm: SettingsViewModel, open: ServerKind) {
    val ui by vm.account.collectAsStateWithLifecycle()
    HoldsUi(ui.flow.shown is dev.nori.music.ffi.SignInShown.Page || ui.flow.shown is dev.nori.music.ffi.SignInShown.Code)
    // The account's own kind: an edit page looks at a profile apart from the one open.
    val kind = ui.apart ?: open
    val providers by vm.providers.collectAsStateWithLifecycle()
    val words = providerWords(vm, kind).account
    val ways = providers.firstOrNull { it.kind == kind }?.signIn.orEmpty()
    val start = ways.firstNotNullOfOrNull { (it as? SignIn.WebPage)?.startUrl }
    if (start == null && SignIn.Code !in ways) return
    NoriDialog(ui.flow.shown as? dev.nori.music.ffi.SignInShown.Offered, vm::skipSignIn) { offered ->
        AlertCard(
            confirmButton = { TextAction(words.pageButton, { vm.openSignIn() }, Modifier.testTag("offer-sign-in")) },
            dismissButton = {
                Row {
                    if (offered.why == dev.nori.music.ffi.SignInWhy.ENDED) TextAction(say.word(R.string.dont_show_again), vm::stopReminding, Modifier.testTag("offer-quiet"))
                    TextAction(say.notNow, vm::skipSignIn, Modifier.testTag("offer-skip"))
                }
            },
            title = { Text(words.offerTitle) },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                    val blocked = offered.why == dev.nori.music.ffi.SignInWhy.BLOCKED
                    Text(
                        when (offered.why) {
                            dev.nori.music.ffi.SignInWhy.ASKED -> words.offerText
                            dev.nori.music.ffi.SignInWhy.ENDED -> words.signedOutAgain
                            dev.nori.music.ffi.SignInWhy.BLOCKED -> words.blocked
                        },
                    )
                    if (kind is ServerKind.Plugin) Text(if (blocked) words.blockedRisk else words.risk, style = MaterialTheme.typography.bodySmall)
                }
            },
        )
    }
    NoriDialog(ui.flow.shown as? dev.nori.music.ffi.SignInShown.Page, vm::closeSignInPage, DialogStyle.Page) { page ->
        (page.start ?: start)?.let { SignInSheet(vm, kind, it, words) }
    }
    NoriDialog(ui.flow.shown as? dev.nori.music.ffi.SignInShown.Code, vm::closeSignInPage) { shown -> CodeCard(vm, shown, ui.failed, words) }
}

/** A server that refuses its profile's login: the question, then the profile's form. */
@Composable
fun RefusedLogin(vm: SettingsViewModel) {
    val refused by vm.refusedLogin.collectAsStateWithLifecycle()
    var editing by rememberSaveable(stateSaver = ProfileOpen) { mutableStateOf<dev.nori.music.ffi.settings.SavedServer?>(null) }
    NoriDialog(refused, vm::refusedLoginAnswered) { profile ->
        val name = dev.nori.music.ffi.settings.serverCalled(profile).ifBlank { profileLabel(vm, profile) }
        AlertCard(
            confirmButton = {
                TextAction(say.signInAction, {
                    vm.refusedLoginAnswered()
                    editing = profile.also(vm::openLogin)
                }, Modifier.testTag("refused-sign-in"))
            },
            dismissButton = { TextAction(say.notNow, vm::refusedLoginAnswered, Modifier.testTag("refused-skip")) },
            title = { Text(say.signInTo(name)) },
            text = { Text(say.signedYouOut(name)) },
        )
    }
    NoriDialog(editing, { editing = null }, DialogStyle.Page) { profile -> LoginScreen(vm, profile) { editing = null } }
}

/**
 * The code step: the code large, a button opening its page in the system's browser and one copying it,
 * and whether it waits, expired or failed (a new code then).
 */
@Composable
private fun CodeCard(vm: SettingsViewModel, shown: dev.nori.music.ffi.SignInShown.Code, failed: dev.nori.music.ffi.SignInResult?, words: AccountWords) {
    val context = androidx.compose.ui.platform.LocalContext.current
    val code = shown.code
    val renew = shown.expired || failed != null
    AlertCard(
        confirmButton = { TextAction(say.cancel, vm::closeSignInPage, Modifier.testTag("code-cancel")) },
        title = { Text(words.pageButton) },
        text = {
            Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState()), Arrangement.spacedBy(12.dp), Alignment.CenterHorizontally) {
                Text(words.code.how, textAlign = TextAlign.Center)
                if (code == null) {
                    LoadingDots(Modifier.testTag("code-asking"))
                    Text(words.code.asking, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    return@Column
                }
                Text(
                    code.code, Modifier.testTag("sign-in-code"),
                    style = MaterialTheme.typography.headlineMedium.copy(fontWeight = FontWeight.SemiBold, letterSpacing = 4.sp),
                    color = if (renew) MaterialTheme.colorScheme.onSurfaceVariant else MaterialTheme.colorScheme.onSurface,
                )
                when {
                    failed != null -> Text(say.signInCode(words, failed), color = MaterialTheme.colorScheme.error, textAlign = TextAlign.Center, modifier = Modifier.testTag("code-failed"))
                    shown.expired -> Text(words.code.expired, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.testTag("code-expired"))
                }
                if (renew) {
                    PillButton(words.code.renew, Iconoir.Refresh, vm::signInWithCode, Modifier.fillMaxWidth().testTag("code-renew"), prominent = true)
                    return@Column
                }
                BrowserSignInLinks(code.url, "code", prominent = true)
                PillButton(words.code.copy, Iconoir.Copy, {
                    val clip = context.getSystemService(android.content.ClipboardManager::class.java)
                    dev.nori.music.logged("copy the code") { clip?.setPrimaryClip(android.content.ClipData.newPlainText(code.code, code.code)) }
                    // Android 13 and later show the copy themselves.
                    if (android.os.Build.VERSION.SDK_INT < 33) android.widget.Toast.makeText(context, words.code.copied, android.widget.Toast.LENGTH_SHORT).show()
                }, Modifier.fillMaxWidth().testTag("code-copy"))
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                    LoadingDots(dot = 5.dp)
                    Text(words.code.waiting, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.testTag("code-waiting"))
                }
            }
        },
    )
}

/** Opens the external approval page or copies its address for use in another browser. */
@Composable
internal fun BrowserSignInLinks(url: String, tag: String, prominent: Boolean = false, autoOpen: Boolean = false) {
    val context = LocalContext.current
    val uri = LocalUriHandler.current
    val words = say
    var failed by remember(url) { mutableStateOf(false) }
    var copied by remember(url) { mutableStateOf<Boolean?>(null) }
    fun open() {
        failed = runCatching { uri.openUri(url) }.isFailure
    }
    if (autoOpen) LaunchedEffect(url) { open() }
    Column(Modifier.fillMaxWidth(), Arrangement.spacedBy(8.dp), Alignment.CenterHorizontally) {
        PillButton(words.word(R.string.sign_in_open_browser), Iconoir.ShareIos, ::open, Modifier.fillMaxWidth().testTag("$tag-open"), prominent = prominent)
        PillButton(words.word(if (copied == true) R.string.jam_link_copied else R.string.jam_copy_link), Iconoir.Copy, {
            copied = runCatching {
                context.getSystemService(ClipboardManager::class.java)?.setPrimaryClip(ClipData.newPlainText(null, url)) != null
            }.getOrDefault(false)
        }, Modifier.fillMaxWidth().testTag("$tag-copy-link"))
        if (failed) Text(words.word(R.string.sign_in_browser_failed), color = MaterialTheme.colorScheme.error, textAlign = TextAlign.Center)
        if (copied == false) Text(words.word(R.string.sign_in_copy_link_failed), color = MaterialTheme.colorScheme.error, textAlign = TextAlign.Center)
    }
}

/** The sign-in page as a sheet: Cancel and the title over the provider's page, then the core's answer. */
@Composable
private fun SignInSheet(vm: SettingsViewModel, kind: ServerKind, start: String, words: AccountWords) {
    val ui by vm.account.collectAsStateWithLifecycle()
    var loading by remember { mutableStateOf(true) }
    // No WebView on this device (turned off, taken out, being updated), or its page's process died: said,
    // and tried again with a new one.
    var broken by remember { mutableStateOf(!hasWebView()) }
    Surface(Modifier.fillMaxSize()) {
        Column(Modifier.systemBarsPadding()) {
            Box(Modifier.fillMaxWidth().height(52.dp)) {
                TextAction(say.cancel, vm::closeSignInPage, Modifier.align(Alignment.CenterStart).padding(start = 4.dp).testTag("sign-in-cancel"))
                Text(
                    words.pageTitle, Modifier.align(Alignment.Center),
                    style = MaterialTheme.typography.titleMedium.copy(fontWeight = FontWeight.SemiBold), maxLines = 1,
                )
                if (loading && !ui.busy && ui.failed == null) LoadingDots(Modifier.align(Alignment.CenterEnd).padding(end = Space.gutter), dot = 5.dp)
            }
            Hairline(0.dp, 0.dp)
            val failed = ui.failed
            when {
                ui.busy -> Centered {
                    LoadingDots()
                    Text(say.signingIn, color = MaterialTheme.colorScheme.onSurfaceVariant)
                }
                failed != null -> Centered {
                    Text(say.signInPage(words, failed), textAlign = TextAlign.Center, modifier = Modifier.testTag("page-failed"))
                    PillButton(say.tryAgain, null, vm::retrySignIn, prominent = true)
                }
                broken -> Centered {
                    Text(say.word(R.string.sign_in_no_web_view), textAlign = TextAlign.Center, modifier = Modifier.testTag("page-broken"))
                    PillButton(say.tryAgain, null, { broken = !hasWebView() }, prominent = true)
                }
                else -> WebSignIn({ broken = true }, { url, cookies -> vm.signInDone(kind, url, cookies) }, start, remember { vm.signInProxy() }, { loading = it }, vm::signIn, Modifier.weight(1f).fillMaxWidth())
            }
        }
    }
}

@Composable
private fun ColumnScope.Centered(content: @Composable ColumnScope.() -> Unit) {
    Column(
        Modifier.weight(1f).fillMaxWidth().padding(horizontal = Space.gutter * 2),
        Arrangement.spacedBy(16.dp, Alignment.CenterVertically), Alignment.CenterHorizontally, content,
    )
}

/**
 * A provider's sign-in page, opened at [start] through [proxy] (see [proxied]), in a WebView of its own: no
 * JavaScript bridge, nothing but https, no other WebView in the app to share its cookies with. Once the core says the page is done
 * (`sign_in_done`, from the address shown or refused and its cookies), its Cookie header goes to [signedIn]. Every
 * cookie and all storage are cleared before it opens, as soon as the cookies are taken, and when it
 * leaves (Cancel included): a WebView keeping the session could rotate it behind nori's back and end
 * nori's copy.
 */
@Composable
private fun WebSignIn(gone: () -> Unit, done: suspend (String, String) -> Boolean, start: String, proxy: dev.nori.music.ffi.settings.SavedProxy?, loading: (Boolean) -> Unit, signedIn: (String) -> Unit, modifier: Modifier) {
    val onLoading by rememberUpdatedState(loading)
    val onGone by rememberUpdatedState(gone)
    val onSignedIn by rememberUpdatedState(signedIn)
    val isDone by rememberUpdatedState(done)
    val scope = rememberCoroutineScope()
    DisposableEffect(Unit) {
        onDispose {
            forgetWebSession()
            if (proxy != null) unproxied()
        }
    }
    // Windows the page opened, the newest last: Back goes back in the newest, then closes it.
    val popups = remember { androidx.compose.runtime.mutableStateListOf<WebView>() }
    fun close(window: WebView) {
        popups.remove(window)
        (window.parent as? FrameLayout)?.removeView(window)
        window.destroy()
    }
    androidx.activity.compose.BackHandler(popups.isNotEmpty()) {
        // Pressed twice before the page is drawn again: the last window went with the first press.
        val top = popups.lastOrNull() ?: return@BackHandler
        if (top.canGoBack()) top.goBack() else close(top)
    }
    AndroidView(
        factory = { context ->
            CookieManager.getInstance().setAcceptCookie(true)
            val page = WebView(context)
            val client = object : WebViewClient() {
                var taken = false

                // Android ends a WebView's process when memory is short (while a code is read in another app),
                // and the app's with it unless this is answered. The views are let go with the page.
                override fun onRenderProcessGone(view: WebView, detail: android.webkit.RenderProcessGoneDetail): Boolean {
                    dev.nori.music.NoriLog.w("sign-in: the page's process ended, crashed: ${detail.didCrash()}")
                    onGone()
                    return true
                }

                // Web pages only: an intent:// or app link opens nothing. Its address is still looked at, as a
                // sign-in may end there (an OAuth redirect to an app's own address carries its code).
                override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest): Boolean {
                    if (request.url.scheme == "https") return false
                    look(view, request.url.toString())
                    return true
                }

                override fun onPageStarted(view: WebView, url: String, favicon: Bitmap?) = onLoading(true)

                override fun onPageFinished(view: WebView, url: String) {
                    onLoading(false)
                    look(view, url)
                }

                override fun doUpdateVisitedHistory(view: WebView, url: String, isReload: Boolean) = look(view, url)

                // The provider answers off the main thread; the page goes on meanwhile.
                fun look(view: WebView, url: String) {
                    if (taken) return
                    val cookies = CookieManager.getInstance().getCookie(url).orEmpty()
                    scope.launch {
                        if (taken || !isDone(url, cookies)) return@launch
                        taken = true
                        view.stopLoading()
                        forgetWebSession()
                        onSignedIn(cookies)
                    }
                }
            }
            FrameLayout(context).apply {
                // Signing in with another account (Apple, Google) opens it in a window of its own, which
                // hands the page its answer through `window.opener`: drawn over the page until it closes.
                val windows = object : WebChromeClient() {
                    override fun onCreateWindow(view: WebView, isDialog: Boolean, isUserGesture: Boolean, resultMsg: Message): Boolean {
                        val popup = runCatching { WebView(context) }.getOrNull()?.also { signInSettings(it, client, this) } ?: return false
                        addView(popup, FrameLayout.LayoutParams(FrameLayout.LayoutParams.MATCH_PARENT, FrameLayout.LayoutParams.MATCH_PARENT))
                        popups.add(popup)
                        (resultMsg.obj as WebView.WebViewTransport).webView = popup
                        resultMsg.sendToTarget()
                        return true
                    }

                    override fun onCloseWindow(window: WebView) = close(window)
                }
                signInSettings(page, client, windows)
                addView(page, FrameLayout.LayoutParams(FrameLayout.LayoutParams.MATCH_PARENT, FrameLayout.LayoutParams.MATCH_PARENT))
                forgetWebSession { proxied(proxy) { page.loadUrl(start) } }
            }
        },
        modifier = modifier,
        onRelease = { frame ->
            popups.clear()
            for (i in frame.childCount - 1 downTo 0) {
                val view = frame.getChildAt(i) as WebView
                // One whose process died takes nothing but its end.
                runCatching {
                    view.stopLoading()
                    view.clearHistory()
                    view.clearCache(true)
                    view.clearFormData()
                }
                view.destroy()
            }
            frame.removeAllViews()
        },
    )
}

/** A sign-in WebView's settings: JavaScript and storage on, files and content off, windows through [windows]. */
@SuppressLint("SetJavaScriptEnabled")
private fun signInSettings(view: WebView, client: WebViewClient, windows: WebChromeClient) {
    view.settings.javaScriptEnabled = true
    view.settings.domStorageEnabled = true
    view.settings.allowFileAccess = false
    view.settings.allowContentAccess = false
    view.settings.setSupportMultipleWindows(true)
    view.settings.javaScriptCanOpenWindowsAutomatically = true
    view.webViewClient = client
    view.webChromeClient = windows
}

/**
 * Every WebView's connections through [proxy], without its login (a WebView takes none), but those to a
 * local destination (the core's `proxy_bypass_rules`), then [then]: the override is the process's, and
 * the sign-in page is the app's only WebView. A WebView older than 72, without the override, goes direct.
 */
private fun proxied(proxy: dev.nori.music.ffi.settings.SavedProxy?, then: () -> Unit) {
    if (proxy == null || !WebViewFeature.isFeatureSupported(WebViewFeature.PROXY_OVERRIDE)) return then()
    val config = ProxyConfig.Builder().addProxyRule("socks5://" + dev.nori.music.ffi.settings.proxyAddress(proxy))
    dev.nori.music.ffi.settings.proxyBypassRules().forEach(config::addBypassRule)
    ProxyController.getInstance().setProxyOverride(config.build(), Runnable::run) { then() }
}

/** Whether a WebView can be made here; without its package, or while it is updated, making one throws. */
private fun hasWebView(): Boolean = runCatching { CookieManager.getInstance() }.isSuccess

/** WebViews connect directly again. */
private fun unproxied() {
    if (!hasWebView()) return
    if (WebViewFeature.isFeatureSupported(WebViewFeature.PROXY_OVERRIDE)) ProxyController.getInstance().clearProxyOverride(Runnable::run) {}
}

/** Clears the sign-in WebView's cookies and storage, then [then]. */
private fun forgetWebSession(then: () -> Unit = {}) {
    if (!hasWebView()) return
    WebStorage.getInstance().deleteAllData()
    val cookies = CookieManager.getInstance()
    cookies.removeAllCookies {
        cookies.flush()
        then()
    }
}
