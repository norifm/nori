package dev.nori.music.app.ui

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.ui.draw.clip
import dev.nori.music.ffi.DevicePage
import dev.nori.music.ffi.PlaceInput
import dev.nori.music.ffi.PlaceList
import dev.nori.music.ffi.PlaceKind
import dev.nori.music.ffi.PlaceDetail
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.SizeTransform
import androidx.compose.animation.animateContentSize
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.relocation.BringIntoViewRequester
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.foundation.verticalScroll
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.width
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.LifecycleResumeEffect
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import dev.nori.music.app.R
import dev.nori.music.app.vm.RemoteViewModel
import dev.nori.music.ffi.remote.DeviceKind
import dev.nori.music.ffi.remote.Refusal
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.map

/** A device's glyph. */
internal fun kindIcon(kind: DeviceKind): ImageVector = when (kind) {
    DeviceKind.PHONE -> Iconoir.SmartphoneDevice
    DeviceKind.DESKTOP -> Iconoir.Computer
    DeviceKind.TERMINAL -> Iconoir.Terminal
    DeviceKind.GUEST -> Iconoir.User
    DeviceKind.TV -> Iconoir.Tv
    DeviceKind.BROWSER -> Iconoir.Globe
}

@Composable
internal fun words(id: Int, vararg args: Any): String {
    val r = androidx.compose.ui.platform.LocalResources.current
    return remember(r, id, *args) { r.getString(id, *args) }
}

@Composable
internal fun refusal(r: Refusal): String = words(
    when (r) {
        Refusal.STALE -> R.string.devices_stale
        Refusal.NOT_ALLOWED -> R.string.devices_not_allowed
        Refusal.UNKNOWN -> R.string.devices_unknown
        Refusal.TOO_MANY -> R.string.jam_too_many
        Refusal.OTHER_SOURCE -> R.string.devices_other_source
        Refusal.DEVICE_FILES -> R.string.devices_device_files
        Refusal.JAM_NEEDS_UPDATE -> R.string.devices_jam_needs_update
        Refusal.JAM_STAYS_HERE -> R.string.devices_jam_stays
        Refusal.HOSTS_A_JAM -> R.string.devices_hosts_a_jam
    },
)

/**
 * The devices sheet's page: the devices, a jam (who is in, its settings) or its invite, joining a jam (its invite
 * scanned or pasted), the headphones' page, or that of another of the account's devices.
 */
private sealed interface RoomPage {
    data object Main : RoomPage
    data object Invite : RoomPage
    data object Jam : RoomPage
    data object Join : RoomPage
    /** A jam's settings before it starts. */
    data object Start : RoomPage
    /** The page of the controlled device [id]. */
    data class Device(val id: String) : RoomPage
    /** The page of the account's device [id]: what plays there, and leaving or controlling it. */
    data class Remote(val id: String) : RoomPage
}

/** The sheet opens on the devices or, with [onJam] (a tap on who waits), on the jam's page: going back closes it. */
@Composable
fun DevicesSheet(open: Boolean, onJam: Boolean, onDismiss: () -> Unit, onOutput: () -> Unit, jams: Boolean, remote: Boolean, sound: dev.nori.music.app.vm.SettingsViewModel) {
    val vm: RemoteViewModel = viewModel()
    val plugins: dev.nori.music.app.vm.PluginsViewModel = viewModel()
    val player: dev.nori.music.app.vm.PlayerViewModel = viewModel()
    val nav = LocalNav.current
    val context = LocalContext.current
    // Cast receivers on the LAN are reached directly, which Android 17 allows only after asking.
    val askLocalNetwork = androidx.activity.compose.rememberLauncherForActivityResult(androidx.activity.result.contract.ActivityResultContracts.RequestPermission()) {}
    LaunchedEffect(open) { if (open && dev.nori.music.sync.LocalNetwork.wanted(context)) askLocalNetwork.launch(dev.nori.music.sync.LocalNetwork.PERMISSION) }
    NoriSheet(open, onDismiss) {
        // Let the sheet finish sliding away before asking Android to show its own chooser.
        var showPicker by rememberKept { false }
        val openPicker by rememberUpdatedState(onOutput)
        DisposableEffect(Unit) { onDispose { if (showPicker) openPicker() } }
        LaunchedEffect(open) { if (open) showPicker = false }
        val pickOutput = { showPicker = true; onDismiss() }
        // Other devices are looked for only with remote control on; a plugin's rows alone need none of it.
        if (remote) LifecycleResumeEffect(Unit) { vm.watch(true); onPauseOrDispose { vm.watch(false) } }
        LifecycleResumeEffect(Unit) { plugins.outputPicker(true); onPauseOrDispose { plugins.outputPicker(false) } }
        val devices by vm.devices.collectAsStateWithLifecycle()
        val names by vm.names.collectAsStateWithLifecycle()
        val jam by vm.jam.collectAsStateWithLifecycle()
        val mirror by vm.mirror.collectAsStateWithLifecycle()
        val destination by vm.destination.collectAsStateWithLifecycle()
        val cast by sound.pluginCast.collectAsStateWithLifecycle()
        val targets by sound.pluginTargets.collectAsStateWithLifecycle()
        val reached by vm.outputs.collectAsStateWithLifecycle()
        val pick = { device: String? ->
            if (device == null && cast != null) sound.endCast()
            // Keep the result in sight, including a refusal from the other device.
            vm.pick(device)
        }
        val hosted = jam?.takeIf { it.hosting }
        val first = if (onJam) RoomPage.Jam else RoomPage.Main
        var page by rememberKept(hosted?.link) { first }
        // The jam it was opened on ended: the sheet goes with it, and shows it as it was while it does.
        val seen = remember { arrayOfNulls<dev.nori.music.ffi.JamView>(1) }
        jam?.let { seen[0] = it }
        if (onJam) LaunchedEffect(jam == null) { if (jam == null) onDismiss() }
        // Jams nearby are looked for while the sheet is open, for its rows and Join a Jam's.
        if (jams) LifecycleResumeEffect(Unit) { vm.lookForJams(true); onPauseOrDispose { vm.lookForJams(false) } }
        val controlled by plugins.controlled.collectAsStateWithLifecycle()
        val output by sound.currentOutput.collectAsStateWithLifecycle()
        // The headphones playing now, when a plugin controls them; their page while it is open.
        val here = remember(controlled, output) { dev.nori.music.ffi.plugins.controlledOnOutput(controlled, output) }
        val route = outputShown()
        val called = { d: dev.nori.music.ffi.plugins.ControlledDevice -> route.name?.takeIf { d.id == here?.id } ?: d.name }
        val sync: dev.nori.music.app.vm.SyncViewModel = viewModel()
        val account by sync.view.collectAsStateWithLifecycle()
        val cards by plugins.cards.collectAsStateWithLifecycle()
        val guest = destination is dev.nori.music.ffi.Destination.Guest
        val manage = { onDismiss(); nav.settingsGroup(dev.nori.music.app.vm.YOUR_DEVICES) }
        val listScroll = rememberScrollState()
        var inviteFromJam by rememberKept(hosted?.link) { false }
        val order = remember { arrayOf(emptyList<String>()) }
        val pageDevice = (page as? RoomPage.Device)?.let { p -> controlled.firstOrNull { it.id == p.id } }
        val pageRemote = (page as? RoomPage.Remote)?.let { p ->
            devices.indexOfFirst { it.id == p.id && it.page != null }.takeIf { it >= 0 }?.let { devices[it] to (names.getOrNull(it) ?: devices[it].name) }
        }
        // Its page is over for good: it must not open again by itself when the device is back.
        if (page is RoomPage.Remote && pageRemote == null) LaunchedEffect(Unit) { page = RoomPage.Main }
        // What is showing: a page whose reason for being is gone is the main one.
        val showing = when {
            pageDevice != null || pageRemote != null -> page
            page == RoomPage.Invite && (hosted != null || onJam) -> page
            page == RoomPage.Jam && (jam != null || onJam) -> page
            page == RoomPage.Join && jam == null -> page
            page == RoomPage.Start && jam == null -> page
            else -> RoomPage.Main
        }
        val back = {
            page = if (showing == RoomPage.Invite && inviteFromJam) RoomPage.Jam else first
            inviteFromJam = false
        }
        BackHandler(showing != first, back)
        // The jam's page lists who and what waits: it does not float over the app any more. The devices' row names
        // only the first.
        val waits = jam?.asked.orEmpty()
        if (showing == RoomPage.Jam) LaunchedEffect(waits) { if (waits.isNotEmpty()) vm.jamSeen() }
        val density = androidx.compose.ui.platform.LocalDensity.current
        val window = androidx.compose.ui.platform.LocalWindowInfo.current.containerSize.height
        val tallest = with(density) { (window - statusBarRoom.getTop(density) - gestureBarRoom.getBottom(density)).toDp() } - SHEET_ROOM
        val paper = MaterialTheme.colorScheme.surfaceContainer
        androidx.compose.animation.AnimatedContent(
            showing, Modifier.windowInsetsPadding(gestureBarRoom).heightIn(max = tallest.coerceIn(0.dp, 390.dp)),
            transitionSpec = {
                (AppMotion.appear() togetherWith AppMotion.vanish()).using(SizeTransform { _, _ -> AppMotion.move() })
            },
            label = "devices page",
        ) { p ->
            // Leaving because its device went, the page keeps drawing the device while it fades.
            val heldDevice = remember { arrayOfNulls<dev.nori.music.ffi.plugins.ControlledDevice>(1) }
            val shownDevice = (p as? RoomPage.Device)?.let { d -> controlled.firstOrNull { it.id == d.id } ?: heldDevice[0] }
            heldDevice[0] = shownDevice
            // Left, it keeps the action that was tapped, not the one that takes its place.
            val heldRemote = remember { arrayOfNulls<Pair<dev.nori.music.ffi.RemoteDevice, String>>(1) }
            if (p is RoomPage.Remote && p == showing) heldRemote[0] = pageRemote
            val shownRemote = heldRemote[0]
            val scroll = if (p == RoomPage.Main) listScroll else rememberScrollState()
            // On very short screens let the whole page scroll so the footer cannot hide the list.
            val compact = tallest < 304.dp || density.fontScale > 1.4f
            val scrolling = Modifier.fadesUnderTitle(scroll, paper).fadesAtFoot(scroll, paper).verticalScroll(scroll)
            Column(if (compact) scrolling else Modifier) {
                val title = when (p) {
                    RoomPage.Main -> words(R.string.devices_title)
                    RoomPage.Invite -> words(R.string.jam_invite_title)
                    RoomPage.Jam -> jamName(seen[0])
                    RoomPage.Join -> words(R.string.jam_join_title)
                    RoomPage.Start -> words(R.string.jam_start)
                    is RoomPage.Device -> shownDevice?.let(called).orEmpty()
                    is RoomPage.Remote -> shownRemote?.second.orEmpty()
                }
                Row(Modifier.fillMaxWidth().heightIn(min = 48.dp), verticalAlignment = Alignment.CenterVertically) {
                    if (p != first) GlyphButton(Iconoir.ArrowLeft, say.setupBack, Modifier.padding(start = SHEET_SIDE), onClick = back)
                    Box(Modifier.weight(1f).padding(top = 8.dp)) { SheetTitle(title) }
                }
                // Let the list grow with discovery. Only scroll once the title and footer leave no more room.
                // Another device's page is two rows: filled, it would stand taller than the list it came from.
                val body = if (compact) Modifier else Modifier.weight(1f, fill = p != RoomPage.Main && p !is RoomPage.Remote).then(scrolling)
                Column(body.padding(horizontal = if (p == RoomPage.Main) SHEET_SIDE else 0.dp)) {
                    if (shownDevice != null) {
                        ControlledDevicePage(plugins, shownDevice)
                    } else if (shownRemote != null) {
                        // Back on the list, the result is in sight, as when a device is picked there.
                        RemotePage(shownRemote.first, { player.cover(it, CoverSize.ROW) }, { page = RoomPage.Main; vm.disconnect(shownRemote.first.id) }) {
                            page = RoomPage.Main
                            vm.connect(shownRemote.first.id)
                        }
                    } else if (p == RoomPage.Invite) {
                        seen[0]?.let { j ->
                            Column(Modifier.animateContentSize(AppMotion.settle())) { Knocks(j) }
                            j.link?.let { InviteBody(it) }
                        }
                    } else if (p == RoomPage.Jam) {
                        seen[0]?.let { j ->
                            JamBody(j, { player.cover(it, CoverSize.ROW) }, { inviteFromJam = true; page = RoomPage.Invite }) {
                                if (onJam) onDismiss() else page = RoomPage.Main
                            }
                        }
                    } else if (p == RoomPage.Join) {
                        JoinPage(vm, onDismiss)
                    } else if (p == RoomPage.Start) {
                        JamStartPage(vm)
                    } else if (p == RoomPage.Main) {
                        val places = remember(destination, mirror?.id, here, cast, targets, devices, reached, account.devices) {
                            fun speaker(id: String, name: String, plugin: String) = PlaceInput(id, name, plugin, false, false, false)
                            val list = PlaceList(
                                mirror?.id, here?.name, cast?.let { speaker("", it.device, it.plugin) },
                                devices.map { d -> PlaceInput(d.id, d.name, "", d.state?.playing == true && !d.now?.title.isNullOrEmpty(), d.refused != null, d.state == null && !d.elsewhere) },
                                targets.map { speaker(it.id, it.name, it.plugin) },
                                reached.map { it.output.let { o -> speaker(o.id, o.name, o.plugin) } },
                                account.devices.isNotEmpty(),
                            )
                            dev.nori.music.ffi.places(destination, list, order[0], true).also { order[0] = it.order }
                        }
                        fun plugin(id: String) = when (id) {
                            "nori.dlna", "community.dlna" -> "DLNA"
                            "nori.chromecast" -> "Chromecast"
                            else -> cards.firstOrNull { it.id == id }?.name ?: id
                        }
                        // Its title alone: the sheet is not to be drawn again for whatever else the player says.
                        val own by remember(player) { player.state.map { s -> s.current?.takeIf { s.playing }?.title }.distinctUntilChanged() }.collectAsStateWithLifecycle(null)
                        // Bind actions and labels now: rows fading out can outlive their source list.
                        val rows = places.rows.mapNotNull { row ->
                            val i = row.index.toInt()
                            when (row.kind) {
                                // Playing here, the row opens the system's outputs. Playing elsewhere, it brings the music back.
                                PlaceKind.HERE -> OutputRow(
                                    row.key, words(R.string.devices_this), kindIcon(if (LocalTv.current) DeviceKind.TV else DeviceKind.PHONE),
                                    detail = (if (row.active && here == null) {
                                        if (route.glyph != dev.nori.music.ffi.devices.OutputGlyph.PHONE) say.outputName(route.port, route.name) else null
                                    } else null) ?: when (row.detail) {
                                        PlaceDetail.PLAYING -> own?.let { words(R.string.devices_playing, say.title(it)) }
                                        PlaceDetail.BRING -> words(R.string.devices_bring)
                                        else -> null
                                    },
                                    local = true, opens = if (row.active) words(R.string.devices_output) else null,
                                ) { if (row.active) pickOutput() else pick(null) }
                                PlaceKind.HEADPHONES -> {
                                    val d = here ?: return@mapNotNull null
                                    OutputRow(row.key, d.level?.let { say.withLevel(called(d), it) } ?: called(d), Iconoir.Headset, opens = called(d)) {
                                        page = RoomPage.Device(d.id)
                                    }
                                }
                                PlaceKind.CAST -> OutputRow(row.key, cast!!.device, castIcon(cast!!.look), if (row.detail == PlaceDetail.PLUGIN) plugin(cast!!.plugin) else null) {}
                                PlaceKind.TARGET -> targets[i].let { t ->
                                    OutputRow(row.key, t.name, castIcon(t.look), if (row.detail == PlaceDetail.PLUGIN) plugin(t.plugin) else null) {
                                        sound.castTo(t)
                                        vm.pick(null)
                                        onDismiss()
                                    }
                                }
                                PlaceKind.REACHED -> reached[i].let { r ->
                                    OutputRow(row.key, r.output.name, outputIcon(r.output.look), words(R.string.devices_via, r.via)) {
                                        vm.castOn(r)
                                        if (hosted == null) onDismiss()
                                    }
                                }
                                PlaceKind.DEVICE -> devices[i].let { d ->
                                    val detail = when (row.detail) {
                                        PlaceDetail.REFUSED -> d.refused?.let { refusal(it) }
                                        PlaceDetail.OFFLINE -> words(R.string.sync_state_offline)
                                        PlaceDetail.PLAYING -> words(R.string.devices_playing, d.now?.title.orEmpty())
                                        else -> null
                                    }
                                    val options = if (d.page != null) ({ page = RoomPage.Remote(d.id) }) else null
                                    // Picking the device already controlled does nothing: its whole row opens the page.
                                    OutputRow(row.key, names.getOrNull(i) ?: d.name, kindIcon(d.kind), detail, options = options) {
                                        if (row.active) options?.invoke() else pick(d.id)
                                    }
                                }
                            }.copy(active = row.active)
                        }
                        AnimatedRows(rows, { it.key }) { r ->
                            val reveal = remember { BringIntoViewRequester() }
                            LaunchedEffect(r.active) { if (r.active) reveal.bringIntoView() }
                            Box(Modifier.bringIntoViewRequester(reveal)) {
                                DeviceRow(r.name, r.icon, r.detail, r.active, local = r.local, opens = r.opens, onOptions = r.options, onClick = r.pick)
                            }
                        }
                        if (!guest) PluginDeviceSections(plugins, sound)
                        if (jam == null && jams) JamsToJoin(vm, onDismiss)
                    }
                }
                if (p == RoomPage.Main) {
                    Column(Modifier.padding(horizontal = SHEET_SIDE)) {
                        if (!guest) {
                            if (account.read && !account.paired && devices.isEmpty()) {
                                DeviceRow(say.syncPair, Iconoir.Plus) {
                                    if (account.on) { onDismiss(); nav.go("pair-device") } else manage()
                                }
                            } else {
                                GroupRow(words(R.string.manage_devices), manage, icon = Iconoir.Settings, chevron = true, divider = false, minHeight = 54.dp)
                            }
                        }
                        val start by vm.jamStarting.collectAsStateWithLifecycle()
                        if (jam != null || jams) {
                            if (!guest) Hairline(startIndent = GROUP_INSET)
                            AnimatedVisibility(jam == null, enter = AppMotion.grow(), exit = AppMotion.shrink()) {
                                Column {
                                    val enabled = start == dev.nori.music.ffi.JamStart.OFFERED
                                    val why = if (start == dev.nori.music.ffi.JamStart.UNSUPPORTED) words(R.string.jam_unsupported) else null
                                    DeviceRow(words(R.string.jam_start), Iconoir.Community, why, enabled = enabled, wraps = true, action = {
                                        TextAction(words(R.string.jam_join_action), { page = RoomPage.Join })
                                    }) { page = RoomPage.Start }
                                }
                            }
                            AnimatedVisibility(jam != null, enter = AppMotion.grow(), exit = AppMotion.shrink()) {
                                seen[0]?.let { j ->
                                    Column {
                                        JamRow(j, ring = { paper }, Modifier.padding(horizontal = GROUP_INSET), { page = RoomPage.Invite }) { page = RoomPage.Jam }
                                        JamNotes(j, Modifier.padding(horizontal = GROUP_INSET))
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/** What plays on [d], and the one thing to do about it: leave it playing, or control it. */
@Composable
private fun RemotePage(d: dev.nori.music.ffi.RemoteDevice, cover: (String?) -> String?, onDisconnect: () -> Unit, onConnect: () -> Unit) {
    Column(Modifier.padding(horizontal = SHEET_SIDE)) {
        d.now?.let { song ->
            Row(Modifier.fillMaxWidth().padding(horizontal = GROUP_INSET, vertical = 8.dp), verticalAlignment = Alignment.CenterVertically) {
                Cover(cover(song.coverArt), 44.dp, radius = Radius.cover)
                Column(Modifier.weight(1f).padding(start = 12.dp)) {
                    Text(say.title(song.title), style = MaterialTheme.typography.bodyLarge, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    if (song.artist.isNotEmpty()) Text(
                        song.artist, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant,
                        maxLines = 1, overflow = TextOverflow.Ellipsis,
                    )
                }
            }
        }
        when (d.page) {
            DevicePage.DISCONNECT -> DeviceRow(
                words(R.string.devices_disconnect), Iconoir.LinkSlash,
                words(if (d.state?.playing == true) R.string.devices_disconnect_playing else R.string.devices_disconnect_paused), wraps = true, onClick = onDisconnect,
            )
            DevicePage.CONNECT -> DeviceRow(words(R.string.connect), Iconoir.Link, words(R.string.devices_connect_detail), wraps = true, onClick = onConnect)
            null -> {}
        }
    }
}

/** Show the first available jam here. The Join page lists them all. */
@Composable
private fun JamsToJoin(vm: RemoteViewModel, onJoined: () -> Unit) {
    val found by vm.nearbyJams.collectAsStateWithLifecycle()
    // Keep the last row while it folds away.
    val held = remember { arrayOf(found) }
    if (found.isNotEmpty()) held[0] = found
    var trying by remember { mutableStateOf<String?>(null) }
    var failed by rememberKept<Pair<String, String>?> { null }
    val joining = words(R.string.jam_joining)
    AnimatedVisibility(found.isNotEmpty(), enter = AppMotion.grow(), exit = AppMotion.shrink()) {
        Column(Modifier.animateContentSize(AppMotion.settle()).testTag("jams-to-join")) {
            held[0].firstOrNull()?.let { j ->
                val said = if (trying == j.link) joining else failed?.takeIf { it.first == j.link }?.second
                val join = {
                    if (trying == null) {
                        trying = j.link
                        failed = null
                        vm.join(j.link) { why ->
                            trying = null
                            failed = why?.let { j.link to it }
                            if (why == null) onJoined()
                        }
                    }
                }
                DeviceRow(words(R.string.jam_nearby_host, j.host), Iconoir.Community, said, wraps = true, action = {
                    TextAction(words(R.string.jam_join_action), join)
                }, onClick = join)
            }
        }
    }
}

/**
 * Joining a jam: one of the user's other devices or shown to people nearby picked from the top, the camera on its invite code, or its link
 * pasted (one already copied is offered). What is not an invite, joining, or why it did not join shows under
 * it; joined, [onJoined] closes the sheet.
 */
@Composable
private fun JoinPage(vm: RemoteViewModel, onJoined: () -> Unit) {
    val context = LocalContext.current
    val scheme = MaterialTheme.colorScheme
    var pasting by rememberKept { false }
    var trying by remember { mutableStateOf(false) }
    var said by rememberKept<String?> { null }
    val other = words(R.string.jam_join_scan_other)
    val joining = words(R.string.jam_joining)
    val w = ScanWords(
        words(R.string.jam_join_no_camera), words(R.string.jam_join_camera_denied), words(R.string.jam_join_scan_hint),
        say.syncPaste, words(R.string.jam_join_link), if (trying) joining else words(R.string.jam_join_action),
    )
    val join = { text: String ->
        val link = text.trim()
        if (!trying) {
            if (!dev.nori.music.ffi.remote.isInvite(link)) said = other else {
                trying = true
                said = joining
                vm.join(link) { failure ->
                    trying = false
                    said = failure
                    if (failure == null) onJoined()
                }
            }
        }
    }
    // On Android 17 the local network is asked for before jams nearby are found, as the pairing screen does.
    // Refused, none is and the camera or a link remain.
    val askLocalNetwork = androidx.activity.compose.rememberLauncherForActivityResult(androidx.activity.result.contract.ActivityResultContracts.RequestPermission()) {}
    LaunchedEffect(Unit) { if (dev.nori.music.sync.LocalNetwork.wanted(context)) askLocalNetwork.launch(dev.nori.music.sync.LocalNetwork.PERMISSION) }
    val nearby by vm.nearbyJams.collectAsStateWithLifecycle()
    if (nearby.isNotEmpty()) {
        GroupLabel(words(R.string.devices_nearby))
        GroupCard(Modifier.padding(bottom = 8.dp).testTag("nearby-jams")) {
            nearby.forEachIndexed { i, j ->
                GroupRow(words(R.string.jam_nearby_host, j.host), { join(j.link) }, icon = Iconoir.AntennaSignal, divider = i < nearby.lastIndex)
            }
        }
    }
    if (pasting) {
        val copied = remember {
            val clip = context.getSystemService(android.content.ClipboardManager::class.java)?.primaryClip
            clip?.takeIf { it.itemCount > 0 }?.getItemAt(0)?.coerceToText(context)?.toString()?.trim()
                ?.takeIf { dev.nori.music.ffi.remote.isInvite(it) }.orEmpty()
        }
        Text(
            words(R.string.jam_join_paste_hint), Modifier.padding(horizontal = Space.gutter, vertical = 4.dp),
            style = MaterialTheme.typography.bodyMedium, color = scheme.onSurfaceVariant,
        )
        Paste(w, copied, takes = { !trying && dev.nori.music.ffi.remote.isInvite(it.trim()) }, onTake = join)
    } else Scan(w, onFound = join, onPaste = { pasting = true; said = null })
    said?.let {
        Text(
            it, Modifier.fillMaxWidth().padding(horizontal = Space.gutter, vertical = 12.dp), textAlign = androidx.compose.ui.text.style.TextAlign.Center,
            style = MaterialTheme.typography.bodyMedium, color = if (trying) scheme.onSurfaceVariant else scheme.error,
        )
    }
}

/**
 * A jam's settings before it starts: who can join, guests listening along and, on octo-fiesta, remote songs;
 * how guests get the music, and an address that works only at home. Start a jam starts it with them.
 */
@Composable
private fun JamStartPage(vm: RemoteViewModel) {
    var choice by rememberKept { RemoteViewModel.JamChoice() }
    val homeOnly = remember(vm) { vm.homeOnly() }
    val remoteSongsOffered by vm.remoteSongsOffered.collectAsStateWithLifecycle()
    val route by vm.jamRoute.collectAsStateWithLifecycle()
    JamChoices(
        choice, remoteSongsOffered,
        { choice = choice.copy(askFirst = it) }, { choice = choice.copy(along = it) }, { choice = choice.copy(remoteSongs = it) }, { choice = choice.copy(nearby = it) },
    )
    if (choice.along) Text(
        words(when (route) {
            dev.nori.music.ffi.JamRoute.DEDICATED -> R.string.jam_dedicated
            dev.nori.music.ffi.JamRoute.PLAYLIST -> R.string.jam_playlist
            dev.nori.music.ffi.JamRoute.TRACK -> R.string.jam_track
            dev.nori.music.ffi.JamRoute.ACCOUNT -> R.string.jam_account
            dev.nori.music.ffi.JamRoute.DEVICE -> R.string.jam_device
            dev.nori.music.ffi.JamRoute.PLUGIN -> R.string.jam_plugin
            dev.nori.music.ffi.JamRoute.UNKNOWN -> R.string.jam_unknown
        }), Modifier.padding(horizontal = Space.gutter, vertical = 8.dp),
        style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant,
    )
    homeOnly?.let {
        Text(
            words(R.string.jam_home_only, it), Modifier.padding(horizontal = Space.gutter, vertical = 4.dp),
            style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.error,
        )
    }
    PillButton(
        words(R.string.jam_start), Iconoir.Community, { vm.jamStart(choice) },
        Modifier.fillMaxWidth().padding(horizontal = Space.gutter, vertical = 16.dp).testTag("jam-start"), prominent = true,
    )
}

/** What a sheet's handle and foot take, kept out of how tall a page of the devices sheet may be. */
private val SHEET_ROOM = 48.dp

/** The devices sheet, opened from the player's output button and the bar's speaker ([LocalDevices]), or on the jam ([LocalJam]). */
@Composable
fun DevicesHost(open: Boolean, onJam: Boolean, onDismiss: () -> Unit) {
    val settings: dev.nori.music.app.vm.SettingsViewModel = appViewModel()
    val prefs by settings.effective.collectAsStateWithLifecycle()
    val output = outputShown()
    val context = LocalContext.current
    val tell = LocalMessages.current
    val remote = prefs.remoteControl && LocalRules.current.remote
    DevicesSheet(open, onJam, onDismiss, { openOutputPicker(context, output, tell) }, prefs.remoteControl, remote, settings)
}

/** The icon of what a plugin casts to. */
internal fun castIcon(look: dev.nori.music.ffi.plugins.CastLook) = when (look) {
    dev.nori.music.ffi.plugins.CastLook.SPEAKER -> Iconoir.SoundHigh
    dev.nori.music.ffi.plugins.CastLook.HEADPHONES -> Iconoir.Headset
    dev.nori.music.ffi.plugins.CastLook.PHONE -> Iconoir.SmartphoneDevice
    dev.nori.music.ffi.plugins.CastLook.TV -> Iconoir.Airplay
}

/** The icon of what another device casts to. */
private fun outputIcon(look: dev.nori.music.ffi.remote.OutputLook) = when (look) {
    dev.nori.music.ffi.remote.OutputLook.SPEAKER -> Iconoir.SoundHigh
    dev.nori.music.ffi.remote.OutputLook.HEADPHONES -> Iconoir.Headset
    dev.nori.music.ffi.remote.OutputLook.PHONE -> Iconoir.SmartphoneDevice
    dev.nori.music.ffi.remote.OutputLook.TV -> Iconoir.Airplay
}

/**
 * A disabled row can still have an independent end action, such as joining a jam. [opens] names what a tap
 * opens and ends the row in a chevron. An active row that opens nothing is ticked and takes no taps.
 * [onOptions] ends the row in a chevron that is a button of its own, after the tick.
 */
@Composable
internal fun DeviceRow(
    name: String, icon: ImageVector, subtitle: String? = null, active: Boolean = false,
    enabled: Boolean = true, wraps: Boolean = false, local: Boolean = false, opens: String? = null,
    onOptions: (() -> Unit)? = null, action: (@Composable () -> Unit)? = null, onClick: () -> Unit,
) {
    val scheme = MaterialTheme.colorScheme
    val ink = when {
        active && local -> scheme.primary
        active || enabled -> scheme.onSurface
        else -> scheme.onSurfaceVariant
    }
    val plate = when {
        active && local -> scheme.primary.copy(alpha = 0.1f)
        active -> scheme.surface
        else -> Color.Transparent
    }
    val options = if (onOptions != null) words(R.string.devices_options, name) else null
    val links = if (onOptions != null) rememberRowLinks() else null
    val taps = if (active && opens == null && onOptions == null) Modifier
        else Modifier.clickable(enabled = enabled, onClickLabel = opens ?: options.takeIf { active }, onClick = onClick)
    // The button's own room stands in for the row's: its chevron lines up with the other rows' and the row is no taller.
    val room = if (onOptions != null) Modifier.padding(start = GROUP_INSET, end = GROUP_INSET - (GLYPH_TARGET - GROUP_ICON) / 2, top = 3.dp, bottom = 3.dp)
        else Modifier.padding(horizontal = GROUP_INSET, vertical = 4.dp)
    Column(Modifier.clip(TileShape).background(plate).semantics { selected = active }) {
        Row(
            Modifier.fillMaxWidth().heightIn(min = 54.dp).remoteRow(links).then(taps).then(room),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Icon(icon, null, Modifier.size(GROUP_ICON), tint = ink)
            Spacer(Modifier.width(GROUP_INSET))
            Column(Modifier.weight(1f)) {
                Text(name, style = MaterialTheme.typography.bodyLarge, fontWeight = if (active) FontWeight.SemiBold else null, color = ink, maxLines = 1, overflow = TextOverflow.Ellipsis)
                if (!subtitle.isNullOrEmpty()) Text(subtitle, style = MaterialTheme.typography.bodySmall, color = scheme.onSurfaceVariant, maxLines = if (wraps) 3 else 1, overflow = TextOverflow.Ellipsis)
            }
            if (opens != null) Icon(Iconoir.NavArrowRight, null, Modifier.size(20.dp), tint = ink)
            else if (active) Icon(Iconoir.Check, null, Modifier.size(22.dp), tint = ink)
            if (onOptions != null) RowControls(links) { GlyphButton(Iconoir.NavArrowRight, options.orEmpty(), quiet = true, iconSize = GROUP_ICON, onClick = onOptions) }
            action?.invoke()
        }
    }
}

private data class OutputRow(
    val key: String, val name: String, val icon: ImageVector, val detail: String? = null,
    val local: Boolean = false, val opens: String? = null, val options: (() -> Unit)? = null, val active: Boolean = false, val pick: () -> Unit,
)
