package dev.nori.music.app.ui

import androidx.compose.foundation.layout.windowInsetsPadding

import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.material3.Icon
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.systemBarsPadding
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.MaterialTheme
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.detectDragGesturesAfterLongPress
import androidx.compose.ui.zIndex
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.boundsInRoot
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.ui.draw.alpha
import dev.nori.music.ffi.settings.ServerKind
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.testTagsAsResourceId
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import dev.nori.music.app.vm.SettingsViewModel
import dev.nori.music.ffi.AccountState
import dev.nori.music.ffi.FormField as Field
import dev.nori.music.ffi.ProviderInfo
import dev.nori.music.ffi.SignIn
import dev.nori.music.ffi.settings.SavedServer
import dev.nori.music.settings.label
import dev.nori.music.settings.server
import kotlinx.coroutines.launch

/** [kind]'s words, a plugin kind's name and about from its plugin as the view model has them. */
@Composable
fun providerWords(vm: SettingsViewModel, kind: dev.nori.music.ffi.settings.ServerKind): ProviderWords {
    val names by vm.pluginNames.collectAsStateWithLifecycle()
    val cards by vm.pluginCards.collectAsStateWithLifecycle()
    val id = (kind as? dev.nori.music.ffi.settings.ServerKind.Plugin)?.id
    return remember(kind, names, cards, say) { say.provider(kind, id?.let(names::get), cards.firstOrNull { it.id == id }?.about) }
}

/**
 * The account of a profile whose provider signs it in apart from the form (the core's
 * `ProviderInfo.sign_in`), as Spotify's and Apple Music's account rows read: who is signed in, and those
 * the account may act as (its channels), the one it acts as checked; or a button for each way the
 * provider signs in elsewhere, its page or a code (SignInPage.kt), with pasting folded under them. The
 * sign-in itself, and what each answer means, are the core's (`Client::sign_in`); [signed] hands the
 * account's name to the form being edited.
 */
@Composable
private fun AccountPart(vm: SettingsViewModel, info: ProviderInfo, profile: String, signed: (String) -> Unit) {
    val ui by vm.account.collectAsStateWithLifecycle()
    val prefs by vm.prefs.collectAsStateWithLifecycle()
    val name = prefs.servers.firstOrNull { it.id == profile }?.user.orEmpty()
    // Another profile's account through a client of its own while this shows; nothing else opens.
    androidx.compose.runtime.DisposableEffect(profile) {
        vm.accountOf(prefs.servers.firstOrNull { it.id == profile })
        onDispose { vm.accountOf(null) }
    }
    LaunchedEffect(name) { signed(name) }
    GroupLabel(say.account)
    if (ui.account == AccountState.SIGNED_IN) {
        GroupCard {
            IdentityLine(vm, name, say.signedIn, ui.identities.firstOrNull()?.picture, chosen = false, divider = true, Modifier.testTag("signed-in"), null)
            GroupRow(say.signOut, vm::signOut, Modifier.testTag("sign-out"), divider = false)
        }
        val kind = info.identities
        if (kind != null && ui.identities.size > 1) {
            GroupLabel(say.identities(kind))
            GroupCard {
                ui.identities.forEachIndexed { i, id ->
                    IdentityLine(vm, id.name, id.detail, id.picture, id.chosen, i < ui.identities.lastIndex, Modifier.testTag("identity-$i")) { if (!id.chosen) vm.chooseIdentity(i) }
                }
            }
        }
        return
    }
    Column(Modifier.padding(horizontal = GROUP_MARGIN), Arrangement.spacedBy(12.dp)) { SignInWays(vm, info, ui) }
}

/** The ways [info]'s provider signs in, for an account that is not signed in, or whose session [ui] says ended. */
@Composable
private fun SignInWays(vm: SettingsViewModel, info: ProviderInfo, ui: dev.nori.music.app.vm.AccountUi) {
    val words = providerWords(vm, info.kind).account
    var answer by remember { mutableStateOf("") }
    val page = info.signIn.any { it is SignIn.WebPage }
    val code = SignIn.Code in info.signIn
    val pastes = info.signIn.any { it is SignIn.Paste }
    var pasting by remember { mutableStateOf(!page && !code) }
    // Words in line with the label above, the buttons as wide as a card.
    val inLine = Modifier.padding(horizontal = GROUP_MARGIN)
    if (ui.account == AccountState.ENDED) Text(words.signedOutAgain, inLine, color = MaterialTheme.colorScheme.error)
    Text(words.signInHint, inLine, color = MaterialTheme.colorScheme.onSurfaceVariant)
    // The ways in the provider's order, the first prominent.
    for (way in info.signIn) when (way) {
        SignIn.Code -> PillButton(words.code.button, null, vm::signInWithCode, Modifier.fillMaxWidth().testTag("sign-in-code"), prominent = way == info.signIn.first(), enabled = !ui.busy)
        is SignIn.WebPage -> PillButton(words.pageButton, null, vm::openSignInPage, Modifier.fillMaxWidth().testTag("sign-in-page"), prominent = way == info.signIn.first(), enabled = !ui.busy)
        SignIn.Paste -> {}
    }
    if (pastes && !pasting) {
        TextAction(words.pasteInstead, { pasting = true }, Modifier.padding(start = GROUP_MARGIN - 12.dp).testTag("paste-instead"))
    } else if (pastes) {
        Column(inLine, Arrangement.spacedBy(4.dp)) {
            words.pasteSteps.forEachIndexed { n, step -> Text("${n + 1}. $step", color = MaterialTheme.colorScheme.onSurfaceVariant) }
        }
        val uri = LocalUriHandler.current
        TextAction(words.pasteGuide, { runCatching { uri.openUri(dev.nori.music.ffi.pasteGuide()) } }, Modifier.padding(start = GROUP_MARGIN - 12.dp).testTag("paste-guide"))
        info.signIn.firstNotNullOfOrNull { (it as? SignIn.WebPage)?.startUrl }?.let { BrowserSignInLinks(it, "paste-sign-in") }
        FormField(answer, { answer = it }, label = { Text(words.pasteLabel) }, minLines = 3, maxLines = 6, visualTransformation = PasswordVisualTransformation(), modifier = Modifier.fillMaxWidth().testTag("pasted"))
        // The sign-in page shows its own failures.
        ui.failed?.takeIf { ui.flow.shown !is dev.nori.music.ffi.SignInShown.Page && ui.flow.shown !is dev.nori.music.ffi.SignInShown.Code }?.let { Text(say.signIn(words, it), inLine.testTag("sign-in-failed"), color = MaterialTheme.colorScheme.error) }
        PillButton(
            if (ui.busy) say.connecting else say.signInAction, null, { vm.signIn(answer) },
            Modifier.fillMaxWidth().testTag("sign-in"), enabled = !ui.busy && answer.isNotBlank(),
        )
    }
    Text(words.risk, inLine, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
}

/** One the account is or may act as: its picture, its name and what tells it apart, a check in the accent on the one it acts as. */
@Composable
private fun IdentityLine(vm: SettingsViewModel, name: String, detail: String?, picture: String?, chosen: Boolean, divider: Boolean, modifier: Modifier, onClick: (() -> Unit)?) {
    Column(modifier.fillMaxWidth()) {
        Row(
            Modifier.fillMaxWidth().then(if (onClick != null) Modifier.clickable(onClick = onClick) else Modifier)
                .padding(start = GROUP_INSET, end = 4.dp, top = 10.dp, bottom = 10.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Cover(remember(picture) { vm.cover(picture, CoverSize.ROW) }, IDENTITY_PICTURE, radius = IDENTITY_PICTURE / 2)
            Spacer(Modifier.width(12.dp))
            Column(Modifier.weight(1f)) {
                Text(name, style = MaterialTheme.typography.bodyLarge, maxLines = 1, overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis)
                if (!detail.isNullOrEmpty()) Text(detail, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 1, overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis)
            }
            if (chosen) Icon(Iconoir.Check, say.inUse, Modifier.padding(horizontal = 10.dp).size(20.dp), tint = MaterialTheme.colorScheme.primary)
        }
        if (divider) Hairline(startIndent = GROUP_INSET + IDENTITY_PICTURE + 12.dp)
    }
}

private val IDENTITY_PICTURE = 40.dp

/** The form's profile in saved state, as the core keeps it. */
private val ProfileForm = androidx.compose.runtime.saveable.Saver<SavedServer, String>(
    save = { dev.nori.music.ffi.settings.serverFormKept(it) },
    restore = { dev.nori.music.ffi.settings.serverFormRestored(it) },
)

/** The profile a form is open on, or none, in saved state. */
internal val ProfileOpen = androidx.compose.runtime.saveable.Saver<SavedServer?, String>(
    save = { it?.let { p -> dev.nori.music.ffi.settings.serverFormKept(p) } },
    restore = { dev.nori.music.ffi.settings.serverFormRestored(it) },
)

/** The kind a form is open on, or none, in saved state. */
internal val KindOpen = androidx.compose.runtime.saveable.Saver<ServerKind?, String>(
    save = { it?.let { k -> dev.nori.music.ffi.settings.serverKindKept(k) } },
    restore = { dev.nori.music.ffi.settings.serverKindRestored(it) },
)

/** A kind as tests tag it: `subsonic`, or `plugin:<id>`. */
fun kindTag(kind: dev.nori.music.ffi.settings.ServerKind): String = when (kind) {
    dev.nori.music.ffi.settings.ServerKind.Subsonic -> "subsonic"
    dev.nori.music.ffi.settings.ServerKind.Local -> "local"
    dev.nori.music.ffi.settings.ServerKind.Group -> "group"
    is dev.nori.music.ffi.settings.ServerKind.Plugin -> "plugin:${kind.id}"
}

/** A switch of the form, as a row of a [GroupCard]. */
@Composable
private fun Check(title: String, detail: String, value: Boolean, divider: Boolean, onChange: (Boolean) -> Unit) {
    GroupRow(title, { onChange(!value) }, subtitle = detail, divider = divider) { Spacer(Modifier.width(12.dp)); NoriSwitch(value, onChange) }
}

/**
 * "Add / edit server" from settings ([initial] and [onClose] set), and a profile of [kind] the welcome chose. A
 * profile being added picks its kind first (the core's `providers`) unless [kind] is given; the form then has
 * the fields that kind's provider asks, its advanced ones folded away.
 */
@Composable
fun LoginScreen(vm: SettingsViewModel, initial: SavedServer? = null, kind: ServerKind? = null, onClose: (() -> Unit)? = null) {
    val add by vm.add.collectAsStateWithLifecycle()
    // What the form holds outlives the screen being made anew behind a picker or a permission (the core's
    // `server_form_kept`). The certificate sheet's password field does not: it comes back empty.
    var p by rememberSaveable(stateSaver = ProfileForm) { mutableStateOf(initial ?: vm.newProfile().let { n -> kind?.let { n.copy(kind = it) } ?: n }) }
    val adding = remember { initial == null || vm.prefs.value.servers.none { it.id == initial.id } }
    val providers by vm.providers.collectAsStateWithLifecycle()
    val info = providers.firstOrNull { it.kind == p.kind }
    val words = providerWords(vm, p.kind)
    // The fields the form shows, the core's: an API key typed takes the user and password away, and a saved
    // profile is renamed from its menu.
    val shown = remember(info, p.apiKey, adding) { info?.let { dev.nori.music.ffi.formFields(it, dev.nori.music.ffi.Platform.PHONE, p, adding) }.orEmpty() }
    // A saved profile with a value under Advanced opens with it shown.
    var advanced by remember(info != null) { mutableStateOf(!adding && dev.nori.music.ffi.advancedShown(shown, p)) }
    var proxySheet by rememberSaveable { mutableStateOf(false) }
    var certSheet by rememberSaveable { mutableStateOf(false) }
    var headers by rememberSaveable { mutableStateOf(dev.nori.music.ffi.settings.serverHeadersText(p.headers)) }
    LaunchedEffect(vm) { vm.added.collect { onClose?.invoke() } }
    // Local files read the device's music: its permission is asked as the kind is chosen, and it goes on once granted.
    // Saved: the activity may be made anew behind the permission dialog.
    var awaitingMusic by rememberSaveable { mutableStateOf(false) }
    val askMusic = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
        val chosen = awaitingMusic.also { awaitingMusic = false }
        if (granted && chosen) vm.chooseKind(ServerKind.Local) { dev.nori.music.ffi.settings.serverFromForm(p, headers) }
    }
    val choose = { chosen: ServerKind ->
        if (chosen == ServerKind.Local && !vm.musicAllowed()) {
            awaitingMusic = true
            askMusic.launch(vm.musicPermission)
        } else vm.chooseKind(chosen) { dev.nori.music.ffi.settings.serverFromForm(p, headers) }
    }
    LaunchedEffect(kind) { if (kind != null) choose(kind) }
    // The form was open when the screen was made anew, and its flow started over (the process was gone, or the
    // screen turned): it opens again on its kind.
    var onForm by rememberSaveable { mutableStateOf(false) }
    LaunchedEffect(add.page) { if (add.page is dev.nori.music.ffi.AddPage.Provider) onForm = true }
    LaunchedEffect(Unit) {
        if (kind != null || !onForm || add.page is dev.nori.music.ffi.AddPage.Provider) return@LaunchedEffect
        if (adding) choose(p.kind) else vm.openLogin(p)
    }
    // Gone, the next form starts afresh (the core's `AddFlow`).
    androidx.compose.runtime.DisposableEffect(vm) { onDispose { vm.addOn(dev.nori.music.ffi.AddEvent.Start) } }
    val busy = add.send is dev.nori.music.ffi.AddSend.Sending

    // Reading the form - the headers typed, the addresses trimmed, whether it can be sent, the schemes
    // offered for an address typed without one - is the core's (settings.rs, providers).
    val ready by androidx.compose.runtime.produceState(false, p.kind, p.url, p.user, p.apiKey) { value = vm.serverReady(p) }
    val schemes = remember(p.url) { dev.nori.music.ffi.settings.serverUrlSchemes(p.url) }

    /** One of the form's options, a row of its card: typed, a switch, or an entry opening its sheet. */
    @Composable
    fun Option(what: Field, divider: Boolean) {
        when (what) {
            Field.NAME -> GroupField(p.name, { p = p.copy(name = it) }, label = say.nameOptional, stacked = true, divider = divider)
            Field.ADDRESS -> {
                GroupField(
                    p.url, { p = p.copy(url = it) }, Modifier.testTag("url"), label = say.serverUrl, stacked = true, divider = divider && schemes.isEmpty(),
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri),
                )
                if (schemes.isNotEmpty()) {
                    Row(Modifier.padding(start = GROUP_INSET, end = GROUP_INSET, bottom = 10.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        schemes.forEach { s -> Chip(s, false) { p = p.copy(url = s + p.url) } }
                    }
                    if (divider) Hairline(startIndent = GROUP_INSET)
                }
            }
            Field.USER -> GroupField(p.user, { p = p.copy(user = it) }, Modifier.testTag("user"), label = say.user, stacked = true, divider = divider)
            Field.PASSWORD -> GroupField(
                p.password, { p = p.copy(password = it) }, Modifier.testTag("password"), label = say.password, stacked = true, divider = divider,
                visualTransformation = PasswordVisualTransformation(), keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password),
            )
            Field.SECOND_ADDRESS -> GroupField(p.altUrl, { p = p.copy(altUrl = it) }, label = say.secondAddress, stacked = true, supporting = say.secondAddressHint, divider = divider)
            Field.API_KEY -> GroupField(p.apiKey, { p = p.copy(apiKey = it) }, label = say.apiKey, stacked = true, divider = divider)
            Field.HEADERS -> GroupField(headers, { headers = it }, label = say.extraHeaders, stacked = true, supporting = say.extraHeadersHint, minLines = 2, divider = divider)
            Field.LEGACY_AUTH -> Check(say.legacyAuth, say.legacyAuthHint, p.legacyAuth, divider) { p = p.copy(legacyAuth = it) }
            Field.SELF_SIGNED -> Check(say.selfSigned, say.selfSignedHint, p.allowSelfSigned, divider) { p = p.copy(allowSelfSigned = it) }
            Field.WIFI_ONLY -> Check(say.wifiOnly, say.wifiOnlyHint, p.wifiOnly, divider) { p = p.copy(wifiOnly = it) }
            Field.CLIENT_CERT -> GroupRow(
                say.clientCert, { certSheet = true }, Modifier.testTag("client-cert"),
                value = if (p.clientCert.isEmpty()) say.proxyNone else say.clientCertImported, chevron = true, divider = divider,
            )
            Field.PROXY -> GroupRow(
                say.proxy, { proxySheet = true }, Modifier.testTag("proxy"),
                value = p.proxy?.let { dev.nori.music.ffi.settings.proxyAddress(it) } ?: say.proxyNone, chevron = true, divider = divider,
            )
            // Not on a phone, whose local files are its music (`formFields`).
            Field.FOLDERS -> {}
        }
    }

    /** The options among [fields], in the core's order, on one card. */
    @Composable
    fun Options(fields: List<Field>) {
        if (fields.isNotEmpty()) GroupCard(Modifier.padding(top = 8.dp)) { fields.forEachIndexed { i, f -> Option(f, i < fields.lastIndex) } }
    }

    // A new profile starts by choosing what it plays from; back from its form chooses again. One with
    // nothing to ask is added as soon as it's chosen, its page showing only a failure (the core's `AddFlow`).
    val page = add.page
    // Back from a kind's page chooses again; a kind chosen before (the welcome's) closes instead.
    androidx.activity.compose.BackHandler(adding && page is dev.nori.music.ffi.AddPage.Provider) { if (kind != null) onClose?.invoke() else vm.addOn(dev.nori.music.ffi.AddEvent.Back) }
    if (adding && page !is dev.nori.music.ffi.AddPage.Provider) {
        if (kind == null) ProviderChoice(vm, onClose) { chosen ->
            p = p.copy(kind = chosen)
            choose(chosen)
        } else Surface(Modifier.fillMaxSize()) {}
        return
    }
    // Nothing to ask: an account's provider offers signing in or going on as a guest.
    val step = (page as? dev.nori.music.ffi.AddPage.Provider)?.step ?: dev.nori.music.ffi.FirstStep.FORM
    val asksNothing = step != dev.nori.music.ffi.FirstStep.FORM
    val signsIn = step == dev.nori.music.ffi.FirstStep.ACCOUNT
    Surface(Modifier.fillMaxSize()) {
        Column(Modifier.systemBarsPadding().imePadding().verticalScroll(rememberScrollState())) {
            LargeTitle(
                if (adding) words.name else p.label.ifBlank { words.name }, Modifier.padding(top = 16.dp),
                trailing = onClose?.let { close -> { GlyphButton(Iconoir.Xmark, say.cancel, Modifier.testTag("close"), onClick = close) } },
            )
            if (adding && words.hint.isNotEmpty()) Text(words.hint, Modifier.padding(horizontal = Space.gutter, vertical = 4.dp), color = MaterialTheme.colorScheme.onSurfaceVariant)
            val main = shown.filter { !it.advanced }.map { it.what }
            val folded = shown.filter { it.advanced }.map { it.what }
            if (!asksNothing) Options(main)
            if (folded.isNotEmpty()) {
                GroupCard(Modifier.padding(top = 8.dp)) {
                    GroupRow(say.advanced, { advanced = !advanced }, Modifier.testTag("advanced"), divider = false) {
                        Icon(if (advanced) Iconoir.NavArrowUp else Iconoir.NavArrowDown, null, Modifier.size(20.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
                    }
                }
                if (advanced) Options(folded)
            }
            // A saved profile with nothing to edit here has no button: it is renamed from its menu.
            val saves = adding || shown.isNotEmpty()
            val failed = (add.send as? dev.nori.music.ffi.AddSend.Failed)?.why
            if (signsIn || saves || failed != null) Column(Modifier.padding(horizontal = GROUP_MARGIN, vertical = 12.dp), Arrangement.spacedBy(12.dp)) {
                failed?.let { Text(say.addFailure(it), color = MaterialTheme.colorScheme.error) }
                if (signsIn) {
                    PillButton(
                        if (busy) say.connecting else words.account.pageButton, null,
                        { vm.login(dev.nori.music.ffi.settings.serverFromForm(p, headers), dev.nori.music.ffi.AfterAdding.SIGN_IN) },
                        Modifier.fillMaxWidth().padding(top = 4.dp).testTag("connect-sign-in"), prominent = true, enabled = !busy && ready,
                    )
                    PillButton(
                        say.providerGuest, null, { vm.login(dev.nori.music.ffi.settings.serverFromForm(p, headers), dev.nori.music.ffi.AfterAdding.GUEST) },
                        Modifier.fillMaxWidth().testTag("connect-guest"), enabled = !busy && ready,
                    )
                } else if (saves) PillButton(
                    if (busy) say.connecting else if (adding) words.add else say.save, null,
                    { vm.login(dev.nori.music.ffi.settings.serverFromForm(p, headers)) },
                    Modifier.fillMaxWidth().padding(top = 4.dp).testTag("connect"), prominent = true,
                    enabled = !busy && ready,
                )
            }
            if (info != null && info.signIn.isNotEmpty() && !adding) AccountPart(vm, info, p.id) { name -> p = p.copy(user = name) }
            val saved = vm.prefs.collectAsStateWithLifecycle().value.servers.firstOrNull { it.id == p.id }?.takeIf { !adding }
            if (saved != null) ScrobblingPart(vm, saved)
            Spacer(Modifier.height(24.dp))
        }
    }
    NoriSheet(proxySheet, { proxySheet = false }) {
        ProxySheet(p.proxy, close = { proxySheet = false }) { p = p.copy(proxy = it) }
    }
    NoriSheet(certSheet, { certSheet = false }) {
        CertSheet(
            set = p.clientCert.isNotEmpty(), close = { certSheet = false },
            import = { uri, password -> runCatching { vm.importClientCert(p, uri, password) }.fold({ p = it; null }, { it as? dev.nori.music.ffi.cert.CertException ?: dev.nori.music.ffi.cert.CertException.ReadFile() }) },
        ) {
            p = p.copy(clientCert = "", clientCertPassword = "")
        }
    }
}

/**
 * A profile's client certificate: its password, then the .p12 file picked, which [import] keeps, or says why
 * it can't; Remove, offered while one is [set], takes it off. Cancel keeps what is set.
 */
@Composable
private fun CertSheet(set: Boolean, close: () -> Unit, import: suspend (android.net.Uri, String) -> dev.nori.music.ffi.cert.CertException?, removed: () -> Unit) {
    var password by remember { mutableStateOf("") }
    var failed by remember { mutableStateOf<dev.nori.music.ffi.cert.CertException?>(null) }
    val scope = androidx.compose.runtime.rememberCoroutineScope()
    val pick = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        if (uri != null) scope.launch {
            failed = import(uri, password)
            if (failed == null) close()
        }
    }
    Column(Modifier.windowInsetsPadding(gestureBarRoom)) {
        SheetTitle(say.clientCert)
        GroupCard {
            GroupField(
                password, { password = it; failed = null }, Modifier.testTag("cert-password"), label = say.clientCertPassword, stacked = true, divider = false,
                visualTransformation = PasswordVisualTransformation(), keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password), autofocus = true,
            )
        }
        failed?.let { Text(say.certError(it), Modifier.padding(horizontal = Space.gutter).padding(top = 10.dp).testTag("cert-failed"), color = MaterialTheme.colorScheme.error) }
        Row(Modifier.fillMaxWidth().padding(start = Space.gutter - 12.dp, end = Space.gutter - 12.dp, top = 8.dp), verticalAlignment = Alignment.CenterVertically) {
            if (set) TextAction(say.remove, { removed(); close() }, Modifier.testTag("cert-remove"), destructive = true)
            Spacer(Modifier.weight(1f))
            TextAction(say.cancel, close, Modifier.testTag("cert-cancel"))
            TextAction(
                if (set) say.replaceClientCert else say.importClientCert,
                { pick.launchPicker(arrayOf("application/x-pkcs12", "application/octet-stream", "*/*")) }, Modifier.testTag("cert-import"),
            )
        }
    }
}

/**
 * A profile's proxy, [proxy] as saved: its address, user and password, read by the core on Save
 * (`proxy_from_form`), which says here what is wrong with them; an empty address is no proxy. Cancel keeps
 * [proxy]; Remove, offered while one is set, saves none.
 */
@Composable
private fun ProxySheet(proxy: dev.nori.music.ffi.settings.SavedProxy?, close: () -> Unit, saved: (dev.nori.music.ffi.settings.SavedProxy?) -> Unit) {
    var address by remember { mutableStateOf(proxy?.let { dev.nori.music.ffi.settings.proxyAddress(it) }.orEmpty()) }
    var user by remember { mutableStateOf(proxy?.login?.user.orEmpty()) }
    var password by remember { mutableStateOf(proxy?.login?.password.orEmpty()) }
    var failed by remember { mutableStateOf<dev.nori.music.ffi.settings.ProxyException?>(null) }
    val save = {
        try {
            saved(dev.nori.music.ffi.settings.proxyFromForm(address, user, password))
            close()
        } catch (e: dev.nori.music.ffi.settings.ProxyException) {
            failed = e
        }
    }
    Column(Modifier.windowInsetsPadding(gestureBarRoom)) {
        SheetTitle(say.proxy)
        GroupCard {
            GroupField(
                address, { address = it; failed = null }, Modifier.testTag("proxy-address"), label = say.proxyAddress, stacked = true,
                placeholder = say.proxyHint, keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri), autofocus = true,
            )
            GroupField(user, { user = it; failed = null }, Modifier.testTag("proxy-user"), label = say.user, stacked = true)
            GroupField(
                password, { password = it; failed = null }, Modifier.testTag("proxy-password"), label = say.password, stacked = true, divider = false,
                visualTransformation = PasswordVisualTransformation(), keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password), onDone = save,
            )
        }
        failed?.let { Text(say.proxyError(it), Modifier.padding(horizontal = Space.gutter).padding(top = 10.dp).testTag("proxy-failed"), color = MaterialTheme.colorScheme.error) }
        Row(Modifier.fillMaxWidth().padding(start = Space.gutter - 12.dp, end = Space.gutter - 12.dp, top = 8.dp), verticalAlignment = Alignment.CenterVertically) {
            if (proxy != null) TextAction(say.proxyRemove, { saved(null); close() }, Modifier.testTag("proxy-remove"), destructive = true)
            Spacer(Modifier.weight(1f))
            TextAction(say.cancel, close, Modifier.testTag("proxy-cancel"))
            TextAction(say.save, save, Modifier.testTag("proxy-save"))
        }
    }
}

/**
 * What a new profile plays from: nori's own and the plugins' providers in ink, then, quieter, those a repo
 * offers that aren't on. Choosing one of those installs it (its sheet says what it may do) and turns it on.
 * The title's plus reaches every plugin and the repos.
 */
@Composable
private fun ProviderChoice(vm: SettingsViewModel, onClose: (() -> Unit)?, choose: (ServerKind) -> Unit) {
    val plugins: dev.nori.music.app.vm.PluginsViewModel = androidx.lifecycle.viewmodel.compose.viewModel()
    val providers by vm.providers.collectAsStateWithLifecycle()
    val offers by plugins.providerOffers.collectAsStateWithLifecycle()
    val cards by plugins.cards.collectAsStateWithLifecycle()
    var more by remember { mutableStateOf(false) }
    // The page of a plugin a repo offers, open to install it, then that plugin installing on this screen
    // (the core's `AddPage::Offered`, `AddPage::Installing`).
    val page = vm.add.collectAsStateWithLifecycle().value.page
    val offered = (page as? dev.nori.music.ffi.AddPage.Offered)?.plugin
    val awaited = (page as? dev.nori.music.ffi.AddPage.Installing)?.plugin
    val installing by plugins.installing.collectAsStateWithLifecycle()
    val refused by plugins.refused.collectAsStateWithLifecycle()
    val allOff = vm.prefs.collectAsStateWithLifecycle().value.pluginsOff
    LaunchedEffect(Unit) { plugins.loadOffers() }
    LaunchedEffect(installing, offered) { if (installing != null && installing == offered) vm.addOn(dev.nori.music.ffi.AddEvent.InstallBegan) }
    // Installed, it goes on and its form opens; refused, its page says why.
    LaunchedEffect(cards, awaited, installing, refused) {
        val id = awaited ?: return@LaunchedEffect
        when {
            cards.any { it.id == id } -> { plugins.turn(id, true); choose(ServerKind.Plugin(id)) }
            installing != id && refused != null -> vm.addOn(dev.nori.music.ffi.AddEvent.InstallRefused)
        }
    }
    NoriDialog(more, { more = false }, DialogStyle.Page) {
        Surface(Modifier.fillMaxSize()) { Column(Modifier.systemBarsPadding()) { PluginsPages(plugins, vm) } }
    }
    val back = { vm.addOn(dev.nori.music.ffi.AddEvent.Back); Unit }
    NoriDialog(offered != null, back, DialogStyle.Page) {
        Surface(Modifier.fillMaxSize()) {
            Column(Modifier.systemBarsPadding()) { offered?.let { PluginPage(plugins, vm, it, back) } }
        }
    }
    Surface(Modifier.fillMaxSize()) {
        Column(Modifier.systemBarsPadding().verticalScroll(rememberScrollState())) {
            LargeTitle(say.providerChoose, Modifier.padding(top = 16.dp), trailing = { GlyphButton(Iconoir.Plus, say.pluginsGet, Modifier.testTag("get-plugins")) { more = true } })
            Spacer(Modifier.height(12.dp))
            GroupCard {
                providers.forEachIndexed { i, k ->
                    val words = providerWords(vm, k.kind)
                    val divider = i < providers.lastIndex || offers.isNotEmpty()
                    val tag = Modifier.testTag("kind-${kindTag(k.kind)}")
                    when (val kind = k.kind) {
                        is ServerKind.Plugin -> ProviderLine(plugins, kind.id, null, words.name, null, divider, tag) { choose(kind) }
                        ServerKind.Subsonic -> ProviderLine(Iconoir.Server, words.name, say.providerSubsonicAbout, divider, tag) { choose(kind) }
                        ServerKind.Local -> ProviderLine(Iconoir.Folder, words.name, say.providerLocalAbout, divider, tag) { choose(kind) }
                        // A group is made of saved profiles, never added as one.
                        ServerKind.Group -> {}
                    }
                }
                offers.forEachIndexed { i, o ->
                    ProviderLine(plugins, o.id, o, o.name, null, i < offers.lastIndex, Modifier.alpha(0.5f).testTag("offered-${o.id}")) {
                        when {
                            // With every plugin off none could run: it leads to the switch.
                            allOff -> more = true
                            cards.any { it.id == o.id } -> { plugins.turn(o.id, true); choose(ServerKind.Plugin(o.id)) }
                            else -> vm.addOn(dev.nori.music.ffi.AddEvent.OfferOpened(o.id))
                        }
                    }
                }
            }
            onClose?.let { Row(Modifier.padding(horizontal = 8.dp, vertical = 12.dp)) { TextAction(say.cancel, it) } }
        }
    }
}

/**
 * The profile in use while its plugin doesn't run here ([wait], the core's `Kinds::waits`): what it plays
 * from and the one step that opens it, then the other profiles to switch to. Once the plugin runs, the
 * view model opens the profile.
 */
@Composable
fun WaitingProfile(vm: SettingsViewModel, wait: dev.nori.music.ffi.ProfileWait) {
    val plugins: dev.nori.music.app.vm.PluginsViewModel = androidx.lifecycle.viewmodel.compose.viewModel()
    val prefs by vm.prefs.collectAsStateWithLifecycle()
    val cards by plugins.cards.collectAsStateWithLifecycle()
    val offers by plugins.offers.collectAsStateWithLifecycle()
    val profile = prefs.server ?: return
    val id = (profile.kind as? ServerKind.Plugin)?.id ?: return
    LaunchedEffect(Unit) { plugins.loadOffers() }
    val name = remember(id, cards, offers) { dev.nori.music.ffi.plugins.pluginDisplayName(id, cards, offers.offers) }
    var installing by remember { mutableStateOf(false) }
    NoriDialog(installing, { installing = false }, DialogStyle.Page) {
        Surface(Modifier.fillMaxSize()) { Column(Modifier.systemBarsPadding()) { PluginPage(plugins, vm, id) { installing = false } } }
    }
    Surface(Modifier.fillMaxSize()) {
        Column(Modifier.systemBarsPadding().verticalScroll(rememberScrollState())) {
            LargeTitle(profile.label.ifBlank { name }, Modifier.padding(top = 16.dp))
            Column(Modifier.padding(horizontal = GROUP_MARGIN, vertical = 12.dp), Arrangement.spacedBy(12.dp)) {
                Text(say.profileWaits(name, wait), Modifier.padding(horizontal = Space.gutter - GROUP_MARGIN), color = MaterialTheme.colorScheme.onSurfaceVariant)
                say.profileWaitAction(name, wait)?.let { action ->
                    PillButton(action, null, {
                        when (wait) {
                            dev.nori.music.ffi.ProfileWait.INSTALL -> installing = true
                            dev.nori.music.ffi.ProfileWait.TURN_ON -> plugins.turn(id, true)
                            dev.nori.music.ffi.ProfileWait.PLUGINS_ON -> plugins.allOff(vm, false)
                            dev.nori.music.ffi.ProfileWait.UPDATE, dev.nori.music.ffi.ProfileWait.NO_PLUGINS -> {}
                        }
                    }, Modifier.fillMaxWidth().padding(top = 4.dp).testTag("profile-wait"), prominent = true)
                }
            }
            OtherProfiles(vm, profile)
        }
    }
}

/**
 * The profile in use did not open ([message] says why), and one step opens it again; under it the saved
 * profiles, to open another or remove this one. Its tags are resource ids, for the device check that
 * reads them.
 */
@Composable
fun UnopenedProfile(vm: SettingsViewModel, message: String) {
    val prefs by vm.prefs.collectAsStateWithLifecycle()
    val profile = prefs.server ?: return
    Surface(Modifier.fillMaxSize().semantics { testTagsAsResourceId = true }.testTag("profile-unopened")) {
        Column(Modifier.systemBarsPadding().verticalScroll(rememberScrollState())) {
            LargeTitle(profile.label, Modifier.padding(top = 16.dp))
            Column(Modifier.padding(horizontal = GROUP_MARGIN, vertical = 12.dp), Arrangement.spacedBy(12.dp)) {
                Text(message, Modifier.padding(horizontal = Space.gutter - GROUP_MARGIN), color = MaterialTheme.colorScheme.onSurfaceVariant)
                PillButton(say.tryAgain, null, vm::retryOpen, Modifier.fillMaxWidth().padding(top = 4.dp).testTag("profile-retry"), prominent = true)
            }
            OtherProfiles(vm, profile)
        }
    }
}

/**
 * The saved profiles under a profile in use that doesn't open ([profile]): this one too, so the list is the
 * one the user knows, with its menu removing it (the last one gone, the app starts over at its welcome);
 * any other opens on a tap; then a row adding one.
 */
@Composable
private fun OtherProfiles(vm: SettingsViewModel, profile: SavedServer) {
    val prefs by vm.prefs.collectAsStateWithLifecycle()
    var adding by rememberSaveable { mutableStateOf(false) }
    var removing by remember(profile.id) { mutableStateOf(false) }
    NoriDialog(adding, { adding = false }, DialogStyle.Page) { LoginScreen(vm) { adding = false } }
    NoriDialog(removing, { removing = false }) {
        AlertCard(
            title = { Text(say.removeProfileTitle(profileLabel(vm, profile))) },
            text = { Text(say.removeProfileText) },
            confirmButton = { TextAction(say.remove, { removing = false; vm.removeServer(profile.id) }, Modifier.testTag("profile-remove-confirm"), destructive = true) },
            dismissButton = { TextAction(say.cancel, { removing = false }) },
        )
    }
    GroupLabel(say.profiles)
    GroupCard {
        // The one that doesn't open is listed even as a group's member: it is the one to remove.
        val listed = remember(prefs.servers) { dev.nori.music.ffi.settings.profilesListed(prefs.servers) }
        val shown = if (listed.any { it.id == profile.id }) listed else listOf(profile) + listed
        shown.forEach { saved ->
            val active = saved.id == profile.id
            ProfileLine(
                vm, saved, active, divider = true, Modifier.testTag("profile-${saved.id}"),
                trailing = { if (active) MoreButton(listOf(say.remove to { removing = true }), Modifier.testTag("profile-more")) },
                onClick = if (active) null else ({ vm.switchServer(saved) }),
            )
        }
        GroupRow(say.addProfile, { adding = true }, icon = Iconoir.Plus, divider = false)
    }
}

/**
 * A group's members, in order, each with its mark (picking its icon) and a menu editing, moving or taking it
 * out, then a row adding another. A member held and dragged onto No group, shown in that row's place while
 * one is held, goes back on its own; the last one going asks first to remove the group.
 */
@Composable
private fun MembersCard(
    vm: SettingsViewModel,
    groupId: String,
    members: List<SavedServer>,
    onEdit: (SavedServer) -> Unit,
    onAdd: () -> Unit,
    modifier: Modifier = Modifier,
) {
    var asking by remember { mutableStateOf<ProfileMove?>(null) }
    ProfileMoveAsk(vm, asking) { asking = it }
    var iconFor by remember { mutableStateOf<SavedServer?>(null) }
    ProfileIconPicker(vm, iconFor) { iconFor = null }
    var moving by remember { mutableStateOf<SavedServer?>(null) }
    ProfilePlaces(vm, moving) { moving = null }
    val out = { id: String -> asking = profileMove(vm, id, dev.nori.music.ffi.settings.ProfilePlace.Alone) }
    // The member held, how far the finger has taken it, where each row's middle and the No group row are
    // on the screen, and whether it is over that row.
    var held by remember { mutableStateOf<String?>(null) }
    var heldY by remember { androidx.compose.runtime.mutableFloatStateOf(0f) }
    val middles = remember { androidx.compose.runtime.mutableStateMapOf<String, Float>() }
    var zone by remember { mutableStateOf<androidx.compose.ui.geometry.Rect?>(null) }
    var over by remember { mutableStateOf(false) }
    val haptics = androidx.compose.ui.platform.LocalHapticFeedback.current
    val prefs by vm.prefs.collectAsStateWithLifecycle()
    GroupCard(modifier) {
        members.forEachIndexed { i, s ->
            val moves = listOfNotNull(
                say.edit to { onEdit(s) },
                (say.sourceEarlier to { vm.moveMember(groupId, s.id, -1) }).takeIf { i > 0 },
                (say.sourceLater to { vm.moveMember(groupId, s.id, 1) }).takeIf { i < members.lastIndex },
                say.moveToGroup to { moving = s },
                say.removeFromGroup to { out(s.id) },
            )
            // Called as a member is everywhere (the core's `member_label`): two accounts of one server by their accounts.
            val words = providerWords(vm, s.kind)
            val called = dev.nori.music.ffi.settings.memberLabel(members, s).ifBlank { words.name }
            val under = when (val u = dev.nori.music.ffi.settings.memberUnder(members, s)) {
                is dev.nori.music.ffi.settings.MemberUnder.Text -> u.text
                dev.nori.music.ffi.settings.MemberUnder.NoUser -> words.noUser
                dev.nori.music.ffi.settings.MemberUnder.Nothing -> ""
            }
            val mine = held == s.id
            val pickUp = Modifier
                .zIndex(if (mine) 1f else 0f)
                .onGloballyPositioned { middles[s.id] = it.boundsInRoot().center.y }
                .graphicsLayer { translationY = if (mine) heldY else 0f }
                .pointerInput(s.id) {
                    detectDragGesturesAfterLongPress(
                        onDragStart = {
                            held = s.id; heldY = 0f; over = false
                            haptics.performHapticFeedback(androidx.compose.ui.hapticfeedback.HapticFeedbackType.LongPress)
                        },
                        onDragEnd = { if (over) out(s.id); held = null; heldY = 0f; over = false },
                        onDragCancel = { held = null; heldY = 0f; over = false },
                    ) { change, moved ->
                        change.consume()
                        heldY += moved.y
                        val y = (middles[s.id] ?: 0f) + heldY
                        val now = zone?.let { y in it.top..it.bottom } == true
                        if (now != over) {
                            over = now
                            if (now) haptics.performHapticFeedback(androidx.compose.ui.hapticfeedback.HapticFeedbackType.TextHandleMove)
                        }
                    }
                }
                .testTag("member-${s.id}")
            // A member opens on its own from here, as a profile in no group does from the list.
            val inUse = s.id == prefs.activeServerId
            ProfileLine(
                vm, s, active = inUse, divider = true, pickUp, called = called, detail = under,
                onMark = { iconFor = s }, trailing = { MoreButton(moves) }, onClick = if (inUse) null else ({ vm.switchServer(s) }),
            )
        }
        if (held != null) {
            val raised = if (over) MaterialTheme.colorScheme.surfaceContainerHighest else androidx.compose.ui.graphics.Color.Transparent
            GroupRow(
                say.noGroup, null,
                Modifier.background(raised).onGloballyPositioned { zone = it.boundsInRoot() }.testTag("member-out"),
                icon = Iconoir.User, divider = false,
            )
        } else GroupRow(say.addMember, onAdd, Modifier.testTag("add-member"), icon = Iconoir.Plus, divider = false)
    }
}

/** Sheet picking a saved profile to add to group [groupId], or signing in to a new one. */
@Composable
private fun MemberPickerSheet(vm: SettingsViewModel, groupId: String, offered: List<SavedServer>, open: Boolean, onDismiss: () -> Unit) {
    var signingIn by rememberSaveable(groupId) { mutableStateOf(false) }
    NoriSheet(open, onDismiss) {
        Column(Modifier.windowInsetsPadding(gestureBarRoom)) {
            SheetTitle(say.addMember)
            GroupCard(Modifier.padding(bottom = 16.dp)) {
                offered.forEach { o ->
                    ProfileLine(vm, o, active = false, divider = true, Modifier.testTag("offered-${o.id}")) { vm.addMember(groupId, o); onDismiss() }
                }
                GroupRow(say.sourceSignIn, { onDismiss(); signingIn = true }, Modifier.testTag("member-sign-in"), icon = Iconoir.Plus, divider = false)
            }
        }
    }
    NoriDialog(signingIn, { signingIn = false }, DialogStyle.Page) {
        // A new profile's flow from its start, the profile it adds then a member of the group.
        androidx.compose.runtime.DisposableEffect(groupId) {
            vm.addOn(dev.nori.music.ffi.AddEvent.Start)
            vm.signInAsMemberOf(groupId)
            onDispose { vm.signInAsMemberOf(null) }
        }
        LoginScreen(vm) { signingIn = false }
    }
}

/** A group's sheet, opened from its Edit or once it is made ([adding]: its picker of profiles first): its members, edited, moved, taken out or added. */
@Composable
internal fun GroupSheet(
    vm: SettingsViewModel,
    groupId: String,
    open: Boolean,
    adding: Boolean,
    onDismiss: () -> Unit,
    onEdit: (SavedServer) -> Unit,
) {
    val prefs by vm.prefs.collectAsStateWithLifecycle()
    val ui by androidx.compose.runtime.produceState<SettingsViewModel.GroupUi?>(null, prefs.servers, groupId, open) {
        value = if (open) kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.Default) { vm.groupUi(groupId) } else null
    }
    var picking by remember(groupId, open) { mutableStateOf(open && adding) }
    val shown = ui
    NoriSheet(open && shown != null && !picking, onDismiss) {
        Column(Modifier.windowInsetsPadding(gestureBarRoom)) {
            SheetTitle(shown?.let { profileLabel(vm, it.group) }.orEmpty())
            MembersCard(vm, groupId, shown?.members.orEmpty(), onEdit = onEdit, onAdd = { picking = true }, modifier = Modifier.padding(bottom = 16.dp))
        }
    }
    MemberPickerSheet(vm, groupId, shown?.offered.orEmpty(), open && picking && shown != null) { picking = false }
}
