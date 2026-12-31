package dev.nori.music.app.ui

import androidx.compose.foundation.layout.windowInsetsPadding

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.draw.drawBehind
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
import androidx.compose.ui.layout.boundsInRoot
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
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
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import dev.nori.music.app.R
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

/** The words of [profile]'s provider: a plugin that isn't installed here goes by what another device calls it. */
@Composable
fun providerWords(vm: SettingsViewModel, profile: SavedServer): ProviderWords {
    val words = providerWords(vm, profile.kind)
    val names by vm.pluginNames.collectAsStateWithLifecycle()
    val id = (profile.kind as? dev.nori.music.ffi.settings.ServerKind.Plugin)?.id
    return if (id == null || id in names) words else remember(profile, say) { say.provider(profile.kind, dev.nori.music.ffi.settings.pluginCalled(profile)) }
}

/**
 * The account of a profile whose provider signs it in apart from the form (the core's
 * `ProviderInfo.sign_in`), as one row: who is signed in, opening the account's sheet (those it may act as,
 * its channels, and Sign out); or Sign in, opening a sheet of the ways the provider signs in (SignInPage.kt),
 * pasting among them. The sign-in itself, and what each answer means, are the core's (`Client::sign_in`);
 * [signed] hands the account's name to the form being edited.
 */
@Composable
private fun AccountPart(vm: SettingsViewModel, info: ProviderInfo, profile: String, signed: (String) -> Unit) {
    val ui by vm.account.collectAsStateWithLifecycle()
    val prefs by vm.prefs.collectAsStateWithLifecycle()
    val name = prefs.servers.firstOrNull { it.id == profile }?.user.orEmpty()
    val words = providerWords(vm, info.kind).account
    // Another profile's account through a client of its own while this shows; nothing else opens.
    androidx.compose.runtime.DisposableEffect(profile) {
        vm.accountPage(prefs.servers.firstOrNull { it.id == profile })
        onDispose { vm.accountPage(null) }
    }
    LaunchedEffect(name) { signed(name) }
    var open by rememberKept { false }
    var pasting by rememberKept { false }
    val signedIn = ui.account == AccountState.SIGNED_IN
    // Signed in, the sheet's work is done: it closes.
    LaunchedEffect(signedIn) { if (signedIn) pasting = false }
    GroupLabel(say.account)
    GroupCard {
        if (signedIn) {
            val acting = ui.identities.firstOrNull { it.chosen } ?: ui.identities.firstOrNull()
            IdentityLine(vm, name, acting?.name?.takeIf { it != name } ?: say.signedIn, acting?.picture, chosen = false, divider = false, Modifier.testTag("signed-in"), chevron = true) { open = true }
        } else GroupRow(
            say.signInAction, { open = true }, Modifier.testTag("sign-in-open"), icon = Iconoir.User, chevron = true, divider = false,
            subtitle = words.signedOutAgain.takeIf { ui.account == AccountState.ENDED },
        )
    }
    val other by vm.otherAccount.collectAsStateWithLifecycle()
    other?.takeIf { it.profile == profile }?.let {
        Text(say.syncOtherAccount(it.syncsWith), Modifier.padding(horizontal = Space.gutter).padding(top = 8.dp).testTag("other-account"), color = MaterialTheme.colorScheme.error)
    }
    NoriSheet(open, { open = false }) {
        Column(Modifier.windowInsetsPadding(gestureBarRoom)) {
            if (signedIn) AccountSheet(vm, info, ui) { open = false }
            else SignInWays(vm, info, profile, ui) { open = false; pasting = true }
        }
    }
    NoriSheet(pasting, { pasting = false }) { PasteSheet(vm, info, ui, words) }
}

/** The signed-in account: those it may act as, the one it acts as checked, and Sign out. */
@Composable
private fun AccountSheet(vm: SettingsViewModel, info: ProviderInfo, ui: dev.nori.music.app.vm.AccountUi, close: () -> Unit) {
    SheetTitle(say.account)
    val kind = info.identities
    if (kind != null && ui.identities.size > 1) {
        GroupLabel(say.identities(kind))
        GroupCard {
            ui.identities.forEachIndexed { i, id ->
                IdentityLine(vm, id.name, id.detail, id.picture, id.chosen, i < ui.identities.lastIndex, Modifier.testTag("identity-$i")) { if (!id.chosen) vm.chooseIdentity(i) }
            }
        }
    }
    GroupCard(Modifier.padding(top = 8.dp)) {
        GroupRow(say.signOut, { vm.signOut(); close() }, Modifier.testTag("sign-out"), divider = false)
    }
}

/**
 * The ways [info]'s provider signs in, a row each in the provider's order; pasting what the browser shows
 * leaves for its own sheet ([paste]). What signing in risks stands under them.
 */
@Composable
private fun SignInWays(vm: SettingsViewModel, info: ProviderInfo, profile: String, ui: dev.nori.music.app.vm.AccountUi, paste: () -> Unit) {
    val words = providerWords(vm, info.kind).account
    SheetTitle(say.signInAction)
    GroupCard {
        info.signIn.forEachIndexed { i, way ->
            val divider = i < info.signIn.lastIndex
            when (way) {
                SignIn.Code -> GroupRow(words.code.button, vm::signInWithCode.takeIf { !ui.busy }, Modifier.testTag("sign-in-code"), icon = Iconoir.Key, chevron = true, divider = divider)
                is SignIn.WebPage -> GroupRow(words.pageButton, vm::openSignInPage.takeIf { !ui.busy }, Modifier.testTag("sign-in-page"), icon = Iconoir.Globe, chevron = true, divider = divider)
                SignIn.Paste -> GroupRow(words.pasteInstead, paste, Modifier.testTag("paste-instead"), icon = Iconoir.Copy, chevron = true, divider = divider)
            }
        }
    }
    val reported by vm.reportedRules.collectAsStateWithLifecycle()
    val blocked = profile in reported?.second?.needsAccount.orEmpty()
    if (info.kind is ServerKind.Plugin) Text(if (blocked) words.blockedRisk else words.risk, Modifier.padding(horizontal = Space.gutter).padding(top = 10.dp), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
}

/** Signing in with what the provider's page shows, pasted: its steps, the guide, the box and Sign in. */
@Composable
private fun PasteSheet(vm: SettingsViewModel, info: ProviderInfo, ui: dev.nori.music.app.vm.AccountUi, words: AccountWords) {
    var answer by rememberKept(secret = true) { "" }
    val inLine = Modifier.padding(horizontal = Space.gutter)
    Column(Modifier.windowInsetsPadding(gestureBarRoom).verticalScroll(rememberScrollState()), Arrangement.spacedBy(8.dp)) {
        SheetTitle(words.pasteInstead)
        Column(inLine, Arrangement.spacedBy(4.dp)) {
            words.pasteSteps.forEachIndexed { n, step -> Text("${n + 1}. $step", color = MaterialTheme.colorScheme.onSurfaceVariant) }
        }
        val uri = LocalUriHandler.current
        TextAction(words.pasteGuide, { runCatching { uri.openUri(dev.nori.music.ffi.pasteGuide()) } }, Modifier.padding(start = Space.gutter - 12.dp).testTag("paste-guide"))
        info.signIn.firstNotNullOfOrNull { (it as? SignIn.WebPage)?.startUrl }?.let { BrowserSignInLinks(it, "paste-sign-in") }
        FormField(answer, { answer = it }, label = { Text(words.pasteLabel) }, minLines = 3, maxLines = 6, masked = true, modifier = inLine.fillMaxWidth().testTag("pasted"))
        // The sign-in page shows its own failures.
        ui.failed?.takeIf { ui.flow.shown !is dev.nori.music.ffi.SignInShown.Page && ui.flow.shown !is dev.nori.music.ffi.SignInShown.Code }?.let { Text(say.signIn(words, it), inLine.testTag("sign-in-failed"), color = MaterialTheme.colorScheme.error) }
        PillButton(
            if (ui.busy) say.connecting else say.signInAction, null, { vm.signIn(answer) },
            inLine.fillMaxWidth().padding(vertical = 8.dp).testTag("sign-in"), prominent = true, enabled = !ui.busy && answer.isNotBlank(),
        )
    }
}

/** A saved profile's circle atop its page; a tap picks what it shows (its icon or a picture). */
@Composable
private fun ProfileHead(vm: SettingsViewModel, profile: SavedServer) {
    var picking by rememberKept { false }
    ProfileIconPicker(vm, profile.takeIf { picking }) { picking = false }
    Column(Modifier.fillMaxWidth().padding(top = 12.dp), horizontalAlignment = Alignment.CenterHorizontally) {
        ProfileMark(
            profile, profileLabel(vm, profile), HEAD,
            Modifier.clip(androidx.compose.foundation.shape.CircleShape).clickable { picking = true }.testTag("profile-head"),
        )
        TextAction(say.editPicture, { picking = true }, Modifier.testTag("edit-picture"))
    }
}

private val HEAD = 88.dp

/** One the account is or may act as: its picture, its name and what tells it apart, a check in the accent on the one it acts as. */
@Composable
private fun IdentityLine(vm: SettingsViewModel, name: String, detail: String?, picture: String?, chosen: Boolean, divider: Boolean, modifier: Modifier, chevron: Boolean = false, onClick: (() -> Unit)?) {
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
            if (chevron) Icon(Iconoir.NavArrowRight, null, Modifier.padding(start = 4.dp, end = GROUP_INSET - 4.dp).size(20.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
        }
        if (divider) Hairline(startIndent = GROUP_INSET + IDENTITY_PICTURE + 12.dp)
    }
}

private val IDENTITY_PICTURE = 40.dp

// Compose can hand a new build the string an older screen saved.
private fun restoredProfile(kept: Any): SavedServer? = when (kept) {
    is ByteArray -> dev.nori.music.ffi.settings.serverFormRestored(kept)
    is String -> dev.nori.music.ffi.settings.serverFormRestored(kept.toByteArray())
    else -> null
}

/** The form's profile in saved state, as the core keeps it. */
private val ProfileForm = androidx.compose.runtime.saveable.Saver<SavedServer, Any>(
    save = { dev.nori.music.ffi.settings.serverFormKept(it) },
    restore = ::restoredProfile,
)

/** The profile a form is open on, or none, in saved state. */
internal val ProfileOpen = androidx.compose.runtime.saveable.Saver<SavedServer?, Any>(
    save = { it?.let { p -> dev.nori.music.ffi.settings.serverFormKept(p) } },
    restore = ::restoredProfile,
)

/** The kind a form is open on, or none, in saved state. */
internal val KindOpen = androidx.compose.runtime.saveable.Saver<ServerKind?, String>(
    save = { it?.let { k -> dev.nori.music.ffi.settings.serverKindKept(k) } },
    restore = { dev.nori.music.ffi.settings.serverKindRestored(it) },
)

/** A kind as tests tag it: its built-in id, or `plugin:<id>`. */
fun kindTag(kind: dev.nori.music.ffi.settings.ServerKind): String = when (kind) {
    dev.nori.music.ffi.settings.ServerKind.Subsonic -> "subsonic"
    dev.nori.music.ffi.settings.ServerKind.Jellyfin -> "jellyfin"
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
    HoldsUi()
    val add by vm.add.collectAsStateWithLifecycle()
    // What the form holds outlives the screen being made anew behind a picker or a permission (the core's
    // `server_form_kept`). The certificate sheet's password field does not: it comes back empty.
    var p by rememberSaveable(stateSaver = ProfileForm) {
        val form = initial ?: vm.newProfile().let { n -> kind?.let { n.copy(kind = it) } ?: n }
        // Quick Connect can replace this session while Edit is open. The core takes the latest one on Save.
        mutableStateOf(if (form.kind == ServerKind.Jellyfin) form.copy(apiKey = "") else form)
    }
    val adding = remember { initial == null || vm.prefs.value.servers.none { it.id == initial.id } }
    val providers by vm.providers.collectAsStateWithLifecycle()
    val info = providers.firstOrNull { it.kind == p.kind }
    val words = providerWords(vm, p)
    // An API key typed takes the user and password away.
    val shown = remember(info, p.apiKey, adding) { info?.let { dev.nori.music.ffi.formFields(it, dev.nori.music.ffi.Platform.PHONE, p, adding) }.orEmpty() }
    // A saved profile with a value under Advanced opens with it shown.
    var advanced by rememberKept(info != null) { !adding && dev.nori.music.ffi.advancedShown(shown, p) }
    var proxySheet by rememberSaveable { mutableStateOf(false) }
    var certSheet by rememberSaveable { mutableStateOf(false) }
    // Saving a synced profile with another address asks who uses it.
    val sync: dev.nori.music.app.vm.SyncViewModel? = if (adding) null else androidx.lifecycle.viewmodel.compose.viewModel()
    var addressAsked by rememberSaveable(stateSaver = ProfileOpen) { mutableStateOf<SavedServer?>(null) }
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
    val ready by produceState(false, p.kind, p.url, p.user, p.password.isEmpty(), p.apiKey) { value = vm.serverReady(p) }
    val schemes = remember(p.url) { dev.nori.music.ffi.settings.serverUrlSchemes(p.url) }

    /** One of the form's options, a row of its card: typed, a switch, or an entry opening its sheet. */
    @Composable
    fun Option(what: Field, divider: Boolean) {
        when (what) {
            Field.NAME -> GroupField(p.name, { p = p.copy(name = it) }, label = say.nameOptional, stacked = true, divider = divider)
            Field.ADDRESS -> {
                GroupField(
                    p.url, { p = p.copy(url = it) }, Modifier.testTag("url"), label = say.serverUrl, stacked = true, placeholder = say.serverUrlExample, divider = divider && schemes.isEmpty(),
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
                masked = true, keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password),
            )
            Field.JAM_USER -> GroupField(
                p.jamUser, { p = p.copy(jamUser = it) }, Modifier.testTag("jamUser"), label = words(R.string.jam_guest_username), stacked = true,
                supporting = words(R.string.jam_guest_warning), divider = divider,
            )
            Field.JAM_PASSWORD -> GroupField(
                p.jamPassword, { p = p.copy(jamPassword = it) }, Modifier.testTag("jamPassword"), label = words(R.string.jam_guest_password), stacked = true, divider = divider,
                masked = true, keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password),
            )
            Field.SECOND_ADDRESS -> GroupField(
                p.altUrl, { p = p.copy(altUrl = it) }, label = say.secondAddress, stacked = true, placeholder = say.serverUrlExample, supporting = say.secondAddressHint, divider = divider,
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri),
            )
            Field.API_KEY -> GroupField(p.apiKey, { p = p.copy(apiKey = it) }, label = say.apiKey, stacked = true, supporting = say.apiKeyHint, divider = divider)
            Field.HEADERS -> GroupField(headers, { headers = it }, label = say.extraHeaders, stacked = true, placeholder = say.headersExample, supporting = say.extraHeadersHint, minLines = 2, divider = divider)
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

    /** A part of the form ([dev.nori.music.ffi.formSections]): its name over a card of its options. */
    @Composable
    fun Section(part: dev.nori.music.ffi.FormSection) {
        GroupLabel(say.formGroup(part.group))
        GroupCard { part.fields.forEachIndexed { i, f -> Option(f, i < part.fields.lastIndex) } }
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
    val nameOnly = !adding && info == null
    // A group's members and switches are kept as they change: Save stands for its name alone, once it is another.
    val kept by vm.prefs.collectAsStateWithLifecycle()
    val group = !adding && p.kind == ServerKind.Group
    val named = kept.servers.firstOrNull { it.id == p.id }?.name
    val saves = if (group) named != null && p.name.trim() != named.trim() else adding || nameOnly || shown.isNotEmpty()
    // Its last member moved out, the group went.
    LaunchedEffect(group && named == null) { if (group && named == null) onClose?.invoke() }
    val failed = (add.send as? dev.nori.music.ffi.AddSend.Failed)?.why
    val sections = remember(shown) { dev.nori.music.ffi.formSections(shown) }
    val paper = MaterialTheme.colorScheme.surface
    Surface(Modifier.fillMaxSize()) {
        Column(Modifier.systemBarsPadding().imePadding()) {
            Column(Modifier.weight(1f).verticalScroll(rememberScrollState())) {
                LargeTitle(
                    if (adding) words.name else p.label.ifBlank { words.name }, Modifier.padding(top = 16.dp),
                    trailing = onClose?.let { close -> { GlyphButton(Iconoir.Xmark, if (group && !saves) say.done else say.cancel, Modifier.testTag("close"), onClick = close) } },
                )
                if (adding && words.hint.isNotEmpty()) Text(words.hint, Modifier.padding(horizontal = Space.gutter, vertical = 4.dp), color = MaterialTheme.colorScheme.onSurfaceVariant)
                val saved = vm.prefs.collectAsStateWithLifecycle().value.servers.firstOrNull { it.id == p.id }?.takeIf { !adding }
                if (saved != null) {
                    ProfileHead(vm, saved)
                    val unpaired by remember(vm, saved.id) { vm.unpaired(saved.id) }.collectAsStateWithLifecycle(false)
                    if (unpaired) GroupCard(Modifier.padding(top = 8.dp)) {
                        GroupRow(say.pairOpen, { vm.askPairing(saved.id) }, Modifier.testTag("pair-open"), chevron = true, divider = false)
                    } else if (vm.profilePlaces(saved.id).isNotEmpty()) {
                        var moving by remember(saved.id) { mutableStateOf(false) }
                        ProfilePlaces(vm, saved.takeIf { moving }) { moving = false }
                        GroupCard(Modifier.padding(top = 8.dp)) {
                            GroupRow(say.moveToGroup, { moving = true }, Modifier.testTag("move-${saved.id}"), chevron = true, divider = false)
                        }
                    }
                }
                if (nameOnly) GroupCard(Modifier.padding(top = 8.dp)) { Option(Field.NAME, false) }
                if (saved != null && saved.kind == ServerKind.Group) {
                    GroupCard(Modifier.padding(top = 8.dp)) {
                        GroupRow(say.showSources, { vm.showSources(saved, saved.hidesSources) }, Modifier.testTag("show-sources"), subtitle = say.sourceBadgesDetail, divider = false) {
                            Spacer(Modifier.width(12.dp))
                            NoriSwitch(!saved.hidesSources, { on -> vm.showSources(saved, on) })
                        }
                    }
                }
                if (info != null && info.signIn.isNotEmpty() && !adding) AccountPart(vm, info, p.id) { name -> p = p.copy(user = name) }
                if (!asksNothing) sections.filter { !it.advanced }.forEach { Section(it) }
                val folded = sections.filter { it.advanced }
                // Groups sync with their members and have no connection fields.
                if (p.kind != ServerKind.Group) {
                    GroupCard(Modifier.padding(top = 20.dp)) {
                        GroupRow(say.advanced, { advanced = !advanced }, Modifier.testTag("advanced"), divider = false) {
                            val turned by animateFloatAsState(if (advanced) 180f else 0f, AppMotion.move(), label = "advanced")
                            Icon(Iconoir.NavArrowDown, null, Modifier.size(20.dp).rotate(turned), tint = MaterialTheme.colorScheme.onSurfaceVariant)
                        }
                    }
                    AnimatedVisibility(
                        advanced,
                        enter = expandVertically(AppMotion.move()) + fadeIn(AppMotion.move()),
                        exit = shrinkVertically(AppMotion.move()) + fadeOut(AppMotion.move()),
                    ) {
                        Column {
                            folded.forEach { Section(it) }
                            GroupCard(Modifier.padding(top = 12.dp)) { SyncProfileSwitch(saved, !p.syncOff) { on -> p = p.copy(syncOff = !on) } }
                        }
                    }
                }
                // A group's members scrobble on their own.
                if (saved != null && saved.kind != ServerKind.Group) ScrobblingPart(vm, saved)
                Spacer(Modifier.height(24.dp))
            }
            // What the form does stands at the foot of the screen; what scrolls fades out above it.
            if (signsIn || saves || failed != null) Column(
                Modifier.fillMaxWidth().drawBehind {
                    val fade = HEAD_EDGE.toPx()
                    drawRect(androidx.compose.ui.graphics.Brush.verticalGradient(listOf(androidx.compose.ui.graphics.Color.Transparent, paper), startY = -fade, endY = 0f), androidx.compose.ui.geometry.Offset(0f, -fade), androidx.compose.ui.geometry.Size(size.width, fade))
                }.padding(horizontal = GROUP_MARGIN).padding(top = 8.dp, bottom = 12.dp),
                Arrangement.spacedBy(10.dp),
            ) {
                failed?.let { Text(say.addFailure(it), Modifier.padding(horizontal = GROUP_INSET), color = MaterialTheme.colorScheme.error) }
                if (signsIn) {
                    PillButton(
                        if (busy) say.connecting else words.account.pageButton, null,
                        { vm.login(dev.nori.music.ffi.settings.serverFromForm(p, headers), dev.nori.music.ffi.AfterAdding.SIGN_IN) },
                        Modifier.fillMaxWidth().testTag("connect-sign-in"), prominent = true, enabled = !busy && ready,
                    )
                    PillButton(
                        say.providerGuest, null, { vm.login(dev.nori.music.ffi.settings.serverFromForm(p, headers), dev.nori.music.ffi.AfterAdding.GUEST) },
                        Modifier.fillMaxWidth().testTag("connect-guest"), enabled = !busy && ready,
                    )
                } else if (saves) PillButton(
                    if (busy) say.connecting else if (adding) words.add else say.save, null,
                    {
                        val form = dev.nori.music.ffi.settings.serverFromForm(p, headers)
                        if (nameOnly && initial != null) {
                            vm.renameProfile(initial, p.name.trim())
                            onClose?.invoke()
                        } else if (sync == null) vm.login(form) else sync.addressed(form, { addressAsked = it }, { vm.login(it) })
                    },
                    Modifier.fillMaxWidth().testTag("connect"), prominent = true,
                    enabled = !busy && (nameOnly || ready),
                )
            }
        }
    }
    AddressAsked(addressAsked, { addressAsked = null }) { vm.login(it) }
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
    val scope = rememberCoroutineScope()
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
                masked = true, keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password), autofocus = true,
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
    var address by rememberKept { proxy?.let { dev.nori.music.ffi.settings.proxyAddress(it) }.orEmpty() }
    var user by rememberKept { proxy?.login?.user.orEmpty() }
    var password by rememberKept(secret = true) { proxy?.login?.password.orEmpty() }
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
                masked = true, keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password), onDone = save,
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
    var more by rememberKept { false }
    var grouping by rememberSaveable { mutableStateOf(false) }
    if (grouping) return NewGroupPage(vm, back = { grouping = false }) { onClose?.invoke() }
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
                        ServerKind.Subsonic -> ProviderLine(Iconoir.Subsonic, words.name, say.providerSubsonicAbout, divider, tag) { choose(kind) }
                        ServerKind.Jellyfin -> ProviderLine(Iconoir.Jellyfin, words.name, say.providerJellyfinAbout, divider, tag) { choose(kind) }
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
            // A group is made of saved profiles: apart from what a profile plays from.
            GroupCard(Modifier.padding(top = 20.dp)) {
                ProviderLine(Iconoir.Community, say.newGroup, say.newGroupAbout, false, Modifier.testTag("kind-group")) { grouping = true }
            }
            onClose?.let { Row(Modifier.padding(horizontal = 8.dp, vertical = 12.dp)) { TextAction(say.cancel, it) } }
        }
    }
}

/** A new group: its name, what a group is, and Create group at the foot; [done] once it is made. */
@Composable
private fun NewGroupPage(vm: SettingsViewModel, back: () -> Unit, done: () -> Unit) {
    var name by rememberSaveable { mutableStateOf("") }
    val create = { if (name.isNotBlank()) { vm.newGroup(name.trim()); done() } }
    androidx.activity.compose.BackHandler(onBack = back)
    Surface(Modifier.fillMaxSize()) {
        Column(Modifier.systemBarsPadding().imePadding()) {
            Column(Modifier.weight(1f).verticalScroll(rememberScrollState())) {
                LargeTitle(say.newGroup, Modifier.padding(top = 16.dp), trailing = { GlyphButton(Iconoir.Xmark, say.cancel, Modifier.testTag("close"), onClick = back) })
                GroupCard(Modifier.padding(top = 12.dp)) {
                    GroupField(name, { name = it }, Modifier.testTag("group-name"), label = say.name, stacked = true, placeholder = say.groupNameExample, divider = false, autofocus = true, onDone = create)
                }
                Text(say.newGroupHow, Modifier.padding(horizontal = Space.gutter).padding(top = 10.dp), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
            PillButton(say.createGroup, null, create, Modifier.fillMaxWidth().padding(horizontal = GROUP_MARGIN).padding(top = 8.dp, bottom = 12.dp).testTag("create-group"), prominent = true, enabled = name.isNotBlank())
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
    var installing by rememberKept { false }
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
                            dev.nori.music.ffi.ProfileWait.INSTALL, dev.nori.music.ffi.ProfileWait.UPDATE_BY_USER -> installing = true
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
    var adding by rememberSaveable { mutableStateOf(false) }
    var removing by rememberKept(profile.id) { false }
    NoriDialog(adding, { adding = false }, DialogStyle.Page) { LoginScreen(vm) { adding = false } }
    NoriDialog(removing, { removing = false }) {
        AlertCard(
            title = { Text(say.removeProfileTitle(profileLabel(vm, profile))) },
            text = { Text(if (profile.kind == ServerKind.Group) say.removeGroupText else say.removeProfileText) },
            confirmButton = { TextAction(say.remove, { removing = false; vm.removeServer(profile.id) }, Modifier.testTag("profile-remove-confirm"), destructive = true) },
            dismissButton = { TextAction(say.cancel, { removing = false }) },
        )
    }
    GroupLabel(say.profiles)
    GroupCard {
        // The one that doesn't open is listed even as a group's member: it is the one to remove.
        val listed by vm.libraryProfiles.collectAsStateWithLifecycle(emptyList())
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
