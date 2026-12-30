package dev.nori.music.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.LifecycleResumeEffect
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import dev.nori.music.app.R
import dev.nori.music.app.vm.PairStep
import dev.nori.music.app.vm.SettingsViewModel
import dev.nori.music.app.vm.SyncView
import dev.nori.music.app.vm.SyncViewModel
import dev.nori.music.app.vm.PairRole
import dev.nori.music.app.vm.settingKey
import dev.nori.music.ffi.settings.SavedServer
import dev.nori.music.ffi.sync.Came
import dev.nori.music.ffi.sync.Confirmation
import dev.nori.music.ffi.sync.Seen
import kotlinx.coroutines.launch

/** The most characters the core keeps of a device's chosen name (`NAME_MOST` in crates/sync). */
private const val DEVICE_NAME_MOST = 64

/**
 * Your devices: this device and its group's others with when each was last seen, Pair a device, the sync
 * server's settings and the kept copy, and Reset pairing. Not paired, one line says so over Pair a device.
 */
@Composable
fun YourDevices(settings: SettingsViewModel) {
    val vm: SyncViewModel = viewModel()
    val nav = LocalNav.current
    val v by vm.view.collectAsStateWithLifecycle()
    LifecycleResumeEffect(vm) { vm.read(); onPauseOrDispose {} }
    if (!v.read) return
    val draft = rememberServerDraft(vm, v)
    val asks = rememberCoroutineScope()
    if (!v.paired) {
        Text(say.syncNotPaired, Modifier.padding(horizontal = Space.gutter, vertical = 4.dp), color = MaterialTheme.colorScheme.onSurfaceVariant)
        PillButton(say.syncPair, Iconoir.Plus, { asks.launch { if (draft.keep(vm, v)) nav.go("pair-device") } }, Modifier.padding(horizontal = GROUP_MARGIN, vertical = 12.dp).fillMaxWidth().testTag("pair-device"), prominent = true, enabled = v.on)
    } else {
        val scope = rememberCoroutineScope()
        var renaming by remember { mutableStateOf<Seen?>(null) }
        var removing by remember { mutableStateOf<Seen?>(null) }
        var failed by remember { mutableStateOf(false) }
        GroupLabel(say.syncSectionDevices)
        GroupCard(Modifier.testTag("your-devices")) {
            val pencil: @Composable RowScope.() -> Unit = {
                Icon(Iconoir.EditPencil, say.rename, Modifier.padding(start = 10.dp).size(20.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
            }
            val me = v.me.takeIf { v.on }
            GroupRow(
                v.me?.name ?: vm.name, me?.let { { renaming = it } }, Modifier.testTag("rename-this-device"),
                subtitle = say.syncThisDevice, icon = kindIcon(vm.kind), trailing = pencil.takeIf { me != null },
            )
            val now = remember(v.devices) { System.currentTimeMillis() }
            v.devices.forEachIndexed { index, d ->
                GroupRow(
                    d.name, if (v.on) ({ renaming = d }) else null, Modifier.testTag("rename-${d.device}"),
                    subtitle = say.syncSeen(d, now), icon = kindIcon(d.kind), divider = v.on || index < v.devices.lastIndex, trailing = pencil.takeIf { v.on },
                )
            }
            if (v.on) GroupRow(say.syncPair, { nav.go("pair-device") }, Modifier.testTag("pair-device"), icon = Iconoir.Plus, divider = false)
        }
        NoriDialog(renaming, { renaming = null }) { d ->
            RenameDialog(
                d.chosenName ?: d.ownName, d.ownName, { renaming = null }, title = d.name, note = say.syncRenameNote, most = DEVICE_NAME_MOST,
                // This device leaves with Unpair this device, below.
                startButton = if (d.device == v.me?.device) null else ({
                    TextAction(say.syncResetConfirm, { renaming = null; removing = d }, Modifier.testTag("unpair-${d.device}"), destructive = true)
                }),
            ) { name -> renaming = null; vm.renameDevice(d.device, name) }
        }
        NoriDialog(removing, { removing = null }) { d ->
            AlertCard(
                title = { Text(say.syncRemoveTitle(d.name)) },
                text = { Text(say.syncRemoveNote(v.authKey.isNotEmpty())) },
                confirmButton = {
                    TextAction(say.syncResetConfirm, {
                        removing = null
                        scope.launch { failed = !vm.removeDevice(d.device) }
                    }, Modifier.testTag("unpair-confirm"), destructive = true)
                },
                dismissButton = { TextAction(say.cancel, { removing = null }) },
            )
        }
        NoriDialog(if (failed) say.syncRemoveFailed else null, { failed = false }) { message ->
            AlertCard(title = { Text(say.syncResetConfirm) }, text = { Text(message) }, confirmButton = { TextAction(say.done, { failed = false }) })
        }
    }
    if (v.paired && v.devices.isNotEmpty()) {
        val scope = rememberCoroutineScope()
        var resetting by remember { mutableStateOf<String?>(null) }
        GroupCard(Modifier.padding(top = 8.dp)) {
            GroupRow(say.syncReset, { scope.launch { resetting = vm.resetNotice()?.let { say.syncResetText } } }, Modifier.testTag("reset-pairing"), icon = Iconoir.LogOut, divider = false)
        }
        NoriDialog(resetting, { resetting = null }) { text ->
            AlertCard(
                title = { Text(say.syncResetTitle) }, text = { Text(text) },
                confirmButton = { TextAction(say.syncResetConfirm, { vm.reset(); resetting = null }, Modifier.testTag("reset-confirm"), destructive = true) },
                dismissButton = { TextAction(say.cancel, { resetting = null }) },
            )
        }
    }
    NeededPlugins(vm, v)
    GroupLabel(say.syncSectionServer)
    SyncServerCard(vm, v, draft)
}

/**
 * Once after the update that made devices pair, over the app as it opens: why, which sync server, and Pair a
 * device, or Later. Swiped away counts as Later. Never over the first run or the welcome. [open] says while it
 * is up; with another question up ([waits]) it comes once that is answered.
 */
@Composable
internal fun SyncUpgradeHost(settings: SettingsViewModel, open: MutableState<Boolean>, waits: Boolean, pair: () -> Unit) {
    val welcome by settings.welcome.collectAsStateWithLifecycle()
    val setup by settings.setup.collectAsStateWithLifecycle()
    if (welcome.page != dev.nori.music.ffi.WelcomePage.Picking || setup != null) {
        SideEffect { open.value = false }
        return
    }
    val vm: SyncViewModel = viewModel()
    LaunchedEffect(vm) { vm.askMoved() }
    val moved by vm.moved.collectAsStateWithLifecycle()
    val v by vm.view.collectAsStateWithLifecycle()
    val shown = moved && v.read && (open.value || !waits)
    SideEffect { open.value = shown }
    NoriSheet(shown, vm::movedSeen) {
        val draft = rememberServerDraft(vm, v)
        val scope = rememberCoroutineScope()
        Column(Modifier.imePadding().verticalScroll(rememberScrollState()).windowInsetsPadding(gestureBarRoom).testTag("moved-notice")) {
            SheetTitle(say.syncMoved)
            Text(
                say.syncMovedPair, Modifier.padding(start = Space.gutter, end = Space.gutter, bottom = 10.dp),
                style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            SyncServerCard(vm, v, draft, switch = false)
            PillButton(
                say.syncPair, Iconoir.Plus, { scope.launch { if (draft.keep(vm, v)) { vm.movedSeen(); pair() } } },
                Modifier.padding(start = SHEET_SIDE, end = SHEET_SIDE, top = 16.dp).fillMaxWidth().testTag("moved-pair"), prominent = true,
            )
            TextAction(words(R.string.update_later), vm::movedSeen, Modifier.align(Alignment.CenterHorizontally).padding(vertical = 6.dp).testTag("moved-later"))
        }
    }
}

/**
 * The sync server as a screen edits it: which is picked, and the address and key typed for the user's own.
 * Nothing counts until [keep] takes it, so a server picked with no address yet is nobody's.
 */
class ServerDraft(v: SyncView) {
    var own by mutableStateOf(v.ownServer != null)
    var address by mutableStateOf(v.ownServer.orEmpty())
    var key by mutableStateOf(v.authKey)

    /** What was typed as the address and is none; empty when nothing was. */
    var noAddress by mutableStateOf<String?>(null)

    /** What was typed as the auth key and is none. */
    var noKey by mutableStateOf<String?>(null)

    /** Whether it says anything else than what is in use. */
    fun changes(v: SyncView): Boolean = own != (v.ownServer != null) || own && (address.trim() != v.ownServer.orEmpty() || key.trim() != v.authKey)

    /** The auth key held when last followed. */
    private var held = v.authKey

    /**
     * The server in use changed: an address typed before stays, to go back to, and so does a key being typed, as
     * one that doesn't read does when the server typed with it was taken.
     */
    fun follow(v: SyncView) {
        own = v.ownServer != null
        v.ownServer?.let { address = it }
        if (key.trim() == held) key = v.authKey
        held = v.authKey
    }

    /** Uses what it says from now on; false, saying why at the field, when that is no server. */
    suspend fun keep(vm: SyncViewModel, v: SyncView): Boolean {
        if (!changes(v)) return true
        val (typedAddress, typedKey) = address to key
        val typed = vm.useServer(typedAddress.takeIf { own }, typedKey)
        noAddress = typedAddress.takeIf { !typed.address }
        noKey = typedKey.takeIf { !typed.key }
        // A key taken shows as it is written, however it was typed: [follow] brings it.
        if (typed.address && typed.key) held = typedKey.trim()
        return typed.address && typed.key
    }
}

/** A draft of the server [v] says is in use, kept as the screen it is on goes. */
@Composable
fun rememberServerDraft(vm: SyncViewModel, v: SyncView): ServerDraft {
    val draft = remember(vm) { ServerDraft(v) }
    LaunchedEffect(v.ownServer, v.authKey) { draft.follow(v) }
    val now by androidx.compose.runtime.rememberUpdatedState(v)
    androidx.compose.runtime.DisposableEffect(vm) {
        onDispose { if (draft.changes(now)) vm.leaveServer(draft.address.takeIf { draft.own }, draft.key) }
    }
    return draft
}

/**
 * Where paired devices sync: with [switch], whether they do at all; nori's server or the user's own, whose
 * address and auth key open under it; and the encrypted copy kept there. Once other devices meet on a server,
 * it alone is shown. Your devices has it, the first run's last page, Pair a device and the upgrade's sheet.
 */
@Composable
fun SyncServerCard(vm: SyncViewModel, v: SyncView, draft: ServerDraft, switch: Boolean = true) {
    val scope = rememberCoroutineScope()
    val keep = { scope.launch { draft.keep(vm, v) }; Unit }
    val pick = { own: Boolean ->
        draft.own = own
        draft.noAddress = null
        // One of the user's own counts once its address is in.
        if (!own || draft.address.isNotBlank()) keep()
    }
    if (switch) GroupCard { Toggle(say.syncOn, if (v.on) say.syncState(v.state) else "", v.on, key = settingKey(say.syncOn), divider = false) { vm.setOn(it) } }
    if (!v.on) return
    GroupCard(Modifier.padding(top = if (switch) 8.dp else 0.dp).testTag("sync-servers")) {
        if (!v.serverFixed || !draft.own) ServerPick(say.syncServerNori, say.syncServerNoriDetail, !draft.own, Modifier.testTag("sync-server-nori"), divider = !v.serverFixed) { pick(false) }
        if (!v.serverFixed || draft.own) ServerPick(
            say.syncServerMine, v.ownServer.takeIf { v.serverFixed }, draft.own,
            Modifier.testTag("sync-server-own").spotlight(settingKey(say.syncServer)), divider = draft.own,
        ) { pick(true) }
        if (draft.own) {
            if (!v.serverFixed) GroupField(
                draft.address, { draft.address = it }, Modifier.testTag("sync-server"), label = say.syncServer, stacked = true,
                placeholder = say.syncServerPlaceholder, autofocus = draft.address.isEmpty() && !LocalTv.current,
                supporting = say.syncServerBad.takeIf { draft.noAddress == draft.address },
                keyboardOptions = androidx.compose.foundation.text.KeyboardOptions(keyboardType = androidx.compose.ui.text.input.KeyboardType.Uri),
                onDone = keep,
            )
            GroupField(
                draft.key, { draft.key = it }, Modifier.testTag("sync-auth-key"), label = say.syncAuthKey, stacked = true,
                placeholder = say.syncAuthKeyPlaceholder, divider = false,
                supporting = say.syncAuthKeyWrong.takeIf { draft.key.isNotEmpty() && draft.noKey == draft.key },
                keyboardOptions = androidx.compose.foundation.text.KeyboardOptions(
                    capitalization = androidx.compose.ui.text.input.KeyboardCapitalization.Characters, autoCorrectEnabled = false,
                    keyboardType = androidx.compose.ui.text.input.KeyboardType.Ascii,
                ),
                onDone = keep,
            )
        }
    }
    if (v.serverFixed) Text(
        say.syncServerFixed, Modifier.padding(horizontal = Space.gutter, vertical = 8.dp),
        style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant,
    )
    GroupCard(Modifier.padding(top = if (v.serverFixed) 0.dp else 8.dp).testTag("sync-copy")) {
        Toggle(say.syncKeepCopy, say.syncKeepCopyDetail, v.keepsCopy, divider = false) { vm.keepCopy(it) }
    }
}

/** One of the servers to sync through, checked while [picked]. */
@Composable
private fun ServerPick(name: String, line: String?, picked: Boolean, modifier: Modifier, divider: Boolean, onPick: () -> Unit) = GroupRow(
    name, { if (!picked) onPick() }, modifier.semantics { selected = picked }, subtitle = line, divider = divider,
) { if (picked) Icon(Iconoir.Check, null, Modifier.padding(start = 8.dp).size(20.dp), tint = MaterialTheme.colorScheme.primary) }

/**
 * Plugins the profiles sync brought play from and this phone lacks, listed with one Install for them all
 * (each from its repo, the core's rule); one installed from a file on the other device only says so.
 */
@Composable
private fun NeededPlugins(vm: SyncViewModel, v: dev.nori.music.app.vm.SyncView) {
    if (v.needed.isEmpty()) return
    val plugins: dev.nori.music.app.vm.PluginsViewModel = viewModel()
    val cards by plugins.cards.collectAsStateWithLifecycle()
    val offers by plugins.offers.collectAsStateWithLifecycle()
    LaunchedEffect(Unit) { plugins.loadOffers() }
    GroupLabel(say.syncSectionInstall)
    GroupCard(Modifier.testTag("needed-plugins")) {
        v.needed.forEachIndexed { i, p ->
            val name = remember(p.id, cards, offers) { dev.nori.music.ffi.plugins.pluginDisplayName(p.id, cards, offers.offers) }
            GroupRow(name, subtitle = if (p.repo == null) say.syncInstallFile else null, icon = Iconoir.Download, divider = i < v.needed.lastIndex)
        }
    }
    val requestDownload = rememberPluginDownload()
    if (dev.nori.music.app.vm.installOffered(v.needed)) PillButton(
        say.pluginInstall, Iconoir.Download, { requestDownload { vm.installNeeded(v.needed) } },
        Modifier.padding(horizontal = GROUP_MARGIN, vertical = 12.dp).fillMaxWidth().testTag("install-needed"), prominent = true, enabled = !v.installing,
    )
}

/**
 * Pair a device, with the two roles a device can have: in no group, its code shows at once (the QR code,
 * Copy link, how long it works, a new one once it ran out); on the other tab, it scans another's code (the
 * camera asked for only then), takes a pasted link, or a device waiting nearby. The other device's yes
 * comes as a confirmation here. Leaving stops a pairing that did not finish. [done] leaves it: back in the
 * app, closing it over the welcome.
 */
@Composable
fun PairDevice(done: () -> Unit = LocalNav.current::back) {
    val vm: SyncViewModel = viewModel()
    val tell = LocalMessages.current
    val step by vm.step.collectAsStateWithLifecycle()
    val role by vm.role.collectAsStateWithLifecycle()
    val nearby by vm.nearby.collectAsStateWithLifecycle()
    val draft = remember { mutableStateOf("") }
    LaunchedEffect(vm) { vm.opened() }
    // Devices waiting nearby are looked for only while this screen is open.
    androidx.compose.runtime.DisposableEffect(vm) {
        vm.look(true)
        onDispose { vm.look(false) }
    }
    val context = LocalContext.current
    // Android can only present one permission request at a time.
    var networkReady by rememberSaveable { mutableStateOf(!dev.nori.music.sync.LocalNetwork.wanted(context)) }
    val askLocalNetwork = androidx.activity.compose.rememberLauncherForActivityResult(androidx.activity.result.contract.ActivityResultContracts.RequestPermission()) { networkReady = true }
    LaunchedEffect(Unit) { if (!networkReady) askLocalNetwork.launch(dev.nori.music.sync.LocalNetwork.PERMISSION) }
    LaunchedEffect(step) {
        when (step) {
            PairStep.Paired -> { tell(say.syncPaired); done() }
            // The group's notice says the new device came.
            PairStep.Sent -> done()
            else -> {}
        }
    }
    (step as? PairStep.Confirm)?.let { c -> PairConfirmation(c.confirmation, vm.view.value.keepsCopy, { vm.confirm(c.confirmation, it) }, vm::cancelQuestion) }
    (step as? PairStep.Join)?.let { j -> JoinQuestion(j, { if (j.mergeGroups) vm.mergeGroups(j.words) else vm.join() }, vm::cancelQuestion) }
    val refused = (step as? PairStep.Refused)?.reason?.takeIf { role == PairRole.TAKES }
    // This side said yes: another way to pair would drop the one the other device is asked about.
    val agreed = step is PairStep.Waiting || step == PairStep.Merging
    // The code taken stays behind the question about who took it.
    val taken = remember { arrayOfNulls<PairStep.Code>(1) }
    (step as? PairStep.Code)?.let { taken[0] = it }
    val shows = if (step is PairStep.Join) taken[0] else step.takeIf { role == PairRole.SHOWS && !agreed }
    Column(Modifier.imePadding().verticalScroll(rememberScrollState())) {
        LargeTitle(say.syncPair)
        if (role != null && !agreed && step !is PairStep.Join && step !is PairStep.Confirm) {
            val selected = if (role == PairRole.TAKES) 0 else 1
            ChipRow(
                listOf(say.syncAnotherDevice, say.syncThisDevice), { it == selected },
                Modifier.padding(horizontal = GROUP_MARGIN, vertical = Space.row),
                chipModifier = { Modifier.testTag(if (it == 0) "paste-link" else "show-code") },
            ) { index ->
                if (index != selected) {
                    if (index == 0) vm.cancelPairing() else vm.showCode()
                }
            }
        }
        if (shows != null) {
            CodeCard(shows) { vm.showCode() }
            OwnServer(vm)
        } else if (role == PairRole.TAKES && !agreed) {
            val words = pairScan()
            val ready = step == PairStep.Idle || step is PairStep.Refused
            val focus = LocalFocusManager.current
            var typing by remember { mutableStateOf(false) }
            if (networkReady && (ready || step == PairStep.Starting)) {
                Scan(words, onFound = { vm.take(it, Came.CAMERA) }, resume = if (typing) ({ focus.clearFocus() }) else null, busy = !ready)
                Spacer(Modifier.height(Space.row))
            }
            Paste(words, draft = draft, autofocus = false, onFocus = { typing = it }, takes = { ready && it.isNotBlank() }) {
                vm.take(it, Came.LINK)
            }
            if (nearby.isNotEmpty() && ready) {
                GroupLabel(say.syncSectionNearby)
                GroupCard(Modifier.testTag("nearby")) {
                    nearby.forEachIndexed { i, d -> GroupRow(d.name, { vm.take(d) }, icon = kindIcon(d.kind), chevron = true, divider = i < nearby.lastIndex) }
                }
            }
        }
        if (role == PairRole.TAKES && step == PairStep.Starting) Text(say.syncStarting, Modifier.padding(horizontal = Space.gutter, vertical = 12.dp), color = MaterialTheme.colorScheme.onSurfaceVariant)
        if (step == PairStep.Merging) Text(say.syncMergingGroups, Modifier.padding(horizontal = Space.gutter, vertical = 12.dp))
        (step as? PairStep.Waiting)?.let { w -> Text(say.syncWaitingFor(w.name), Modifier.padding(horizontal = Space.gutter, vertical = 12.dp).testTag("pair-waiting"), color = MaterialTheme.colorScheme.onSurfaceVariant) }
        refused?.let { r ->
            Text(say.pairingRefused(r), Modifier.padding(horizontal = Space.gutter, vertical = 12.dp).testTag("pair-refused"), color = MaterialTheme.colorScheme.error)
        }
        Spacer(Modifier.height(Space.section + LocalChromeInset.current))
    }
}

/** In no group, this device may join by its owner's sync server alone: a tap from the code; open once that server wants its key. */
@Composable
private fun OwnServer(vm: SyncViewModel) {
    val v by vm.view.collectAsStateWithLifecycle()
    if (!v.read || v.paired) return
    var open by rememberSaveable { mutableStateOf(false) }
    if (open || v.ownServer != null) {
        GroupLabel(say.syncSectionServer)
        SyncServerCard(vm, v, rememberServerDraft(vm, v))
    } else TextAction(say.syncServerOwn, { open = true }, Modifier.padding(start = Space.gutter - 12.dp, top = 8.dp).testTag("own-server"))
}

private val PairCodeSide = 220.dp
private val PairSquare = PairCodeSide + QrPadding * 2

/** This device's code: the QR code on white, the code to type under it, how long it works and Copy link; ran out, a new one. */
@Composable
private fun CodeCard(step: PairStep, onNew: () -> Unit) {
    val scheme = MaterialTheme.colorScheme
    Column(Modifier.fillMaxWidth().padding(horizontal = Space.gutter), horizontalAlignment = Alignment.CenterHorizontally) {
        when (step) {
            is PairStep.Code -> {
                QrPicture(step.link, PairCodeSide, Modifier.testTag("pair-code"))
                step.short?.let { ShortCode(it, Modifier.padding(top = 14.dp)) }
                // The codes alone are centered; the lines around them keep the leading edge.
                step.note?.let { Text(say.pairingRefused(it), Modifier.fillMaxWidth().padding(top = 8.dp), style = MaterialTheme.typography.bodySmall, color = scheme.error) }
                Text(if (step.short != null) say.syncCodeType else say.syncCodeLasts, Modifier.fillMaxWidth().padding(top = 8.dp), style = MaterialTheme.typography.bodySmall, color = scheme.onSurfaceVariant)
                CopyLink(step.link, Modifier.padding(top = 14.dp))
            }
            PairStep.RanOut -> {
                Text(say.syncCodeRanOut, Modifier.padding(vertical = 12.dp).testTag("code-ran-out"), style = MaterialTheme.typography.bodyMedium)
                PillButton(say.syncNewCode, Iconoir.Refresh, onNew, Modifier.fillMaxWidth().testTag("new-code"), prominent = true)
            }
            is PairStep.Refused -> {
                Text(say.pairingRefused(step.reason), Modifier.padding(vertical = 12.dp).testTag("pair-refused"), color = scheme.error, textAlign = TextAlign.Center)
                PillButton(say.syncNewCode, Iconoir.Refresh, onNew, Modifier.fillMaxWidth().testTag("new-code"), prominent = true)
            }
            else -> Text(say.syncStarting, Modifier.padding(vertical = 24.dp), color = scheme.onSurfaceVariant)
        }
    }
}

/** On the new device, once the other took its code: join that device's group, the same three words on both screens. */
@Composable
private fun JoinQuestion(j: PairStep.Join, onJoin: () -> Unit, onCancel: () -> Unit) {
    NoriDialog(j, onCancel) {
        AlertCard(
            title = { Text(if (j.mergeGroups) say.syncMergeGroupsTitle(j.name) else say.syncJoinTitle(j.name), Modifier.testTag("pair-join-title")) },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    if (j.mergeGroups) Text(say.syncMergeGroupsDetail)
                    Words(j.words, Modifier.fillMaxWidth())
                    Text(say.syncConfirmWords, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                }
            },
            confirmButton = { TextAction(if (j.mergeGroups) say.syncMerge else say.syncJoinAction, onJoin, Modifier.testTag("pair-join")) },
            dismissButton = { TextAction(say.cancel, onCancel) },
        )
    }
}

/** The code to type on a device without a camera, in a face whose characters do not look alike. */
@Composable
private fun ShortCode(code: String, modifier: Modifier) {
    Text(
        code, modifier.testTag("pair-short"), textAlign = TextAlign.Center,
        style = MaterialTheme.typography.headlineMedium.copy(fontFamily = androidx.compose.ui.text.font.FontFamily.Monospace, fontWeight = FontWeight.SemiBold, letterSpacing = 2.sp),
        color = MaterialTheme.colorScheme.onSurface,
    )
}

/** The pairing link copied, for a device without a camera. */
@Composable
private fun CopyLink(link: String, modifier: Modifier) {
    val context = LocalContext.current
    PillButton(say.syncCopyLink, Iconoir.Copy, {
        context.copyPrivateLink(link, say.syncCopyLink)
    }, modifier.fillMaxWidth().testTag("copy-link"), prominent = true)
}

/** The three words both screens show while pairing. */
@Composable
private fun Words(words: List<String>, modifier: Modifier = Modifier) {
    Text(
        // The code alone is centered: the question over it and the line under it keep the leading edge.
        words.joinToString("  "), modifier.testTag("pair-words"), textAlign = TextAlign.Center,
        style = MaterialTheme.typography.titleLarge.copy(fontWeight = FontWeight.SemiBold), color = MaterialTheme.colorScheme.onSurface,
    )
}

/** What a scan-or-paste step says: the camera missing or refused, the hint under it, Paste, the field, its action. */
internal class ScanWords(val noCamera: String, val denied: String, val hint: String, val paste: String, val link: String, val action: String)

/** Pairing's words, for taking another device's code. */
private fun pairScan() = ScanWords(say.syncNoCamera, say.syncCameraDenied, say.syncScanHint, say.syncTypeCode, say.syncLink, say.syncPairAction)

/** Pairing keeps the field below the camera. Joining a jam has a separate paste step. */
@Composable
internal fun Scan(
    w: ScanWords, onFound: (String) -> Unit, onPaste: (() -> Unit)? = null,
    resume: (() -> Unit)? = null, busy: Boolean = false,
) {
    val context = LocalContext.current
    val scheme = MaterialTheme.colorScheme
    val camera = remember { context.packageManager.hasSystemFeature(android.content.pm.PackageManager.FEATURE_CAMERA_ANY) }
    val granted = { androidx.core.content.ContextCompat.checkSelfPermission(context, android.Manifest.permission.CAMERA) == android.content.pm.PackageManager.PERMISSION_GRANTED }
    var allowed by remember { mutableStateOf(granted()) }
    var refused by remember { mutableStateOf(false) }
    val ask = androidx.activity.compose.rememberLauncherForActivityResult(androidx.activity.result.contract.ActivityResultContracts.RequestPermission()) { ok ->
        allowed = ok
        refused = !ok
    }
    var resumed by remember { mutableStateOf(false) }
    LifecycleResumeEffect(Unit) {
        resumed = true
        allowed = granted()
        onPauseOrDispose { resumed = false }
    }
    LaunchedEffect(busy) { if (camera && !busy && !allowed && !refused) ask.launch(android.Manifest.permission.CAMERA) }
    // A code read once is taken once, while it stays in sight.
    var taken by remember { mutableStateOf<String?>(null) }
    Column(Modifier.fillMaxWidth().padding(horizontal = Space.gutter), horizontalAlignment = Alignment.CenterHorizontally) {
        when {
            busy -> Unit
            !camera -> Text(w.noCamera, color = scheme.onSurfaceVariant, textAlign = TextAlign.Center)
            refused -> Text(w.denied, color = scheme.onSurfaceVariant, textAlign = TextAlign.Center)
            allowed && resumed -> {
                val found = { text: String -> if (text != taken) { taken = text; onFound(text) } }
                val missing = @Composable { Text(w.noCamera, color = scheme.onSurfaceVariant) }
                if (onPaste != null) {
                    QrScanner(found, missing)
                } else {
                    Box(Modifier.widthIn(max = PairSquare).fillMaxWidth().aspectRatio(1f).background(scheme.surfaceContainer, CardShape), contentAlignment = Alignment.Center) {
                        if (resume == null) QrScanner(found, missing, square = true)
                        else TextAction(say.syncScan, resume, Modifier.testTag("scan-code"))
                    }
                }
                Text(w.hint, Modifier.padding(top = 12.dp), textAlign = TextAlign.Center, style = MaterialTheme.typography.bodyMedium, color = scheme.onSurfaceVariant)
            }
        }
        if (onPaste != null) TextAction(w.paste, onPaste, Modifier.padding(top = 4.dp))
    }
}

/** A link pasted, starting from [prefill]; its action takes it once [takes] says it may. */
@Composable
internal fun Paste(
    w: ScanWords, prefill: String = "", draft: MutableState<String> = remember { mutableStateOf(prefill) },
    autofocus: Boolean = prefill.isEmpty(), onFocus: ((Boolean) -> Unit)? = null,
    takes: (String) -> Boolean = String::isNotBlank, onTake: (String) -> Unit,
) {
    var entered by draft
    val field = if (onFocus == null) Modifier else Modifier.semantics { contentDescription = w.paste }.onFocusChanged { onFocus(it.isFocused) }
    GroupCard {
        GroupField(
            entered, { entered = it }, field.testTag("pair-link"), placeholder = w.link, divider = false, autofocus = autofocus,
            keyboardOptions = androidx.compose.foundation.text.KeyboardOptions(keyboardType = androidx.compose.ui.text.input.KeyboardType.Uri, autoCorrectEnabled = false),
            onDone = { if (takes(entered)) onTake(entered) },
        )
    }
    PillButton(w.action, null, { onTake(entered) }, Modifier.padding(horizontal = GROUP_MARGIN, vertical = 12.dp).fillMaxWidth().testTag("pair-take"), prominent = true, enabled = takes(entered))
}

/**
 * On the device with the profiles: who the new device is and how many profiles' sign-ins it gets, the three
 * words to compare, the group it leaves, and at the first pairing
 * whether to keep an encrypted copy (kept, unless switched off here).
 */
@Composable
private fun PairConfirmation(c: Confirmation, keeps: Boolean, onPair: (Boolean) -> Unit, onCancel: () -> Unit) {
    var keep by rememberSaveable(c.words) { mutableStateOf(keeps) }
    val scheme = MaterialTheme.colorScheme
    NoriDialog(c, onCancel) {
        AlertCard(
            title = { Text(if (c.profiles == 0u) "${say.syncPair} · ${c.name}" else say.syncConfirmTitle(c.name, c.profiles.toInt()), Modifier.testTag("pair-confirm-title")) },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    Words(c.words, Modifier.fillMaxWidth())
                    Text(say.syncConfirmWords, style = MaterialTheme.typography.bodySmall, color = scheme.onSurfaceVariant)
                    c.leaves?.let { n -> Text(say.syncConfirmLeaves(c.name, n.toInt()), style = MaterialTheme.typography.bodyMedium) }
                    if (c.asksKeepCopy) Row(Modifier.fillMaxWidth().testTag("keep-copy"), verticalAlignment = Alignment.CenterVertically) {
                        Column(Modifier.weight(1f).padding(end = 12.dp)) {
                            Text(say.syncKeepCopy, style = MaterialTheme.typography.bodyLarge, color = scheme.onSurface)
                            Text(say.syncKeepCopyDetail, style = MaterialTheme.typography.bodySmall, color = scheme.onSurfaceVariant)
                        }
                        NoriSwitch(keep, { keep = it })
                    }
                }
            },
            confirmButton = { TextAction(say.syncPairAction, { onPair(keep) }, Modifier.testTag("pair-confirm")) },
            dismissButton = { TextAction(say.cancel, onCancel) },
        )
    }
}

/** Two profiles that may be one account, which the core cannot tell: both shown, Merge keeping the one in use, or Keep both. */
@Composable
fun MergeOffers(settings: SettingsViewModel) {
    val vm: SyncViewModel = viewModel()
    val v by vm.view.collectAsStateWithLifecycle()
    val prefs by settings.prefs.collectAsStateWithLifecycle()
    v.offers.forEach { offer ->
        val a = prefs.servers.firstOrNull { it.id == offer.a } ?: return@forEach
        val b = prefs.servers.firstOrNull { it.id == offer.b } ?: return@forEach
        GroupLabel(say.syncMergeTitle)
        GroupCard(Modifier.testTag("merge-offer")) {
            ProfileLine(settings, a, false, divider = true, onClick = null)
            ProfileLine(settings, b, false, divider = true, onClick = null)
            Row(Modifier.fillMaxWidth().padding(horizontal = 4.dp), Arrangement.End) {
                TextAction(say.syncKeepBoth, { vm.keepApart(offer) })
                TextAction(say.syncMerge, { vm.merge(offer) }, Modifier.testTag("merge"))
            }
        }
    }
}

/** Which devices use [form]'s address, a synced profile about to be saved with one the others do not have; null asks nothing. */
@Composable
fun AddressAsked(form: SavedServer?, close: () -> Unit, save: (SavedServer) -> Unit) {
    val answered = { own: Boolean -> form?.let { close(); save(it.copy(ownAddress = own)) } ?: Unit }
    NoriDialog(form != null, close) {
        AlertCard(
            title = { Text(say.syncAddressTitle) },
            text = { Text(say.syncAddressText) },
            confirmButton = { TextAction(say.syncAddressAll, { answered(false) }, Modifier.testTag("address-all")) },
            dismissButton = { TextAction(say.syncAddressHere, { answered(true) }, Modifier.testTag("address-here")) },
        )
    }
}

/**
 * Sync this profile, among a profile's advanced settings: on by default. Switched off on a profile that
 * syncs, it asks whether the other devices remove it too. [saved] is the profile as kept, null while it
 * is being added, when the switch only changes the form ([onForm]).
 */
@Composable
fun SyncProfileSwitch(saved: SavedServer?, on: Boolean, onForm: (Boolean) -> Unit) {
    val vm: SyncViewModel = viewModel()
    val v by vm.view.collectAsStateWithLifecycle()
    var asking by remember { mutableStateOf(false) }
    Toggle(say.syncProfile, "", on, key = "sync-profile", divider = false) { next ->
        when {
            saved == null -> onForm(next)
            !next && dev.nori.music.app.vm.syncOffAsks(saved.id, v) -> asking = true
            else -> { onForm(next); vm.syncProfile(saved, next) }
        }
    }
    if (saved != null) NoriDialog(asking, { asking = false }) {
        AlertCard(
            title = { Text(say.syncProfileOffTitle(saved.name.ifBlank { saved.url }), maxLines = 2, overflow = TextOverflow.Ellipsis) },
            text = { Text(say.syncProfileOffText) },
            confirmButton = { TextAction(say.syncProfileOffRemove, { asking = false; onForm(false); vm.syncProfile(saved, false, elsewhere = true) }, Modifier.testTag("sync-off-remove"), destructive = true) },
            dismissButton = { TextAction(say.syncProfileOffKeep, { asking = false; onForm(false); vm.syncProfile(saved, false) }, Modifier.testTag("sync-off-keep")) },
        )
    }
}
