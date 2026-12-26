package dev.nori.music.app.ui

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.ui.draw.clip
import dev.nori.music.ffi.PlaceInput
import dev.nori.music.ffi.PlaceList
import dev.nori.music.ffi.PlaceKind
import dev.nori.music.ffi.PlaceDetail
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateContentSize
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.width
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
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

/** A device's glyph. */
internal fun kindIcon(kind: DeviceKind): ImageVector = when (kind) {
    DeviceKind.PHONE -> Iconoir.SmartphoneDevice
    DeviceKind.DESKTOP -> Iconoir.Computer
    DeviceKind.TERMINAL -> Iconoir.Terminal
    DeviceKind.GUEST -> Iconoir.User
    DeviceKind.TV -> Iconoir.Tv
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
 * scanned or pasted), or a controlled device's page.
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
}

/** What of the jam the sheet opens on, from the jam's row over the queue; going back closes it. */
enum class JamPage { JAM, INVITE }

@Composable
fun DevicesSheet(open: Boolean, at: JamPage?, onDismiss: () -> Unit, onOutput: () -> Unit, jams: Boolean, remote: Boolean, sound: dev.nori.music.app.vm.SettingsViewModel) {
    val vm: RemoteViewModel = viewModel()
    val plugins: dev.nori.music.app.vm.PluginsViewModel = viewModel()
    val player: dev.nori.music.app.vm.PlayerViewModel = viewModel()
    val nav = LocalNav.current
    NoriSheet(open, onDismiss) {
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
            // The music goes to one place: wherever it goes now, a cast's device stops.
            if (cast != null) sound.endCast()
            // Keep the result in sight, including a refusal from the other device.
            vm.pick(device)
        }
        val hosted = jam?.takeIf { it.hosting }
        val first = when (at) {
            JamPage.JAM -> RoomPage.Jam
            JamPage.INVITE -> RoomPage.Invite
            null -> RoomPage.Main
        }
        var page by remember(hosted?.link) { mutableStateOf(first) }
        // The jam it was opened on ended: the sheet goes with it, and shows it as it was while it does.
        val seen = remember { arrayOfNulls<dev.nori.music.ffi.JamView>(1) }
        jam?.let { seen[0] = it }
        if (at != null) LaunchedEffect(jam == null) { if (jam == null) onDismiss() }
        // Jams nearby are looked for while the sheet is open, for its rows and Join a Jam's.
        if (jams) LifecycleResumeEffect(Unit) { vm.lookForJams(true); onPauseOrDispose { vm.lookForJams(false) } }
        val controlled by plugins.controlled.collectAsStateWithLifecycle()
        val output by sound.currentOutput.collectAsStateWithLifecycle()
        // The headphones playing now, when a plugin controls them; their page while it is open.
        val here = remember(controlled, output) { dev.nori.music.ffi.plugins.controlledOnOutput(controlled, output) }
        var expanded by remember { mutableStateOf(false) }
        val order = remember { arrayOf(emptyList<String>()) }
        val pageDevice = (page as? RoomPage.Device)?.let { p -> controlled.firstOrNull { it.id == p.id } }
        // What is showing: a page whose reason for being is gone is the main one.
        val showing = when {
            pageDevice != null -> page
            page == RoomPage.Invite && (hosted != null || at != null) -> page
            page == RoomPage.Jam && (jam != null || at != null) -> page
            page == RoomPage.Join && jam == null -> page
            page == RoomPage.Start && jam == null -> page
            else -> RoomPage.Main
        }
        BackHandler(showing != first) { page = first }
        // One page fades into the next, as the sheet takes the new one's height.
        androidx.compose.animation.AnimatedContent(
            showing,
            transitionSpec = {
                (AppMotion.appear() togetherWith AppMotion.vanish()).using(
                    androidx.compose.animation.SizeTransform(clip = false) { _, _ -> AppMotion.settle() },
                )
            },
            label = "devices page",
        ) { p ->
        // Leaving because its device went, the page keeps drawing the device while it fades.
        val heldDevice = remember { arrayOfNulls<dev.nori.music.ffi.plugins.ControlledDevice>(1) }
        val shownDevice = (p as? RoomPage.Device)?.let { d -> controlled.firstOrNull { it.id == d.id } ?: heldDevice[0] }
        heldDevice[0] = shownDevice
        // Kept below the status bar: a sheet reaching under it has its content pushed back down as it arrives.
        val density = androidx.compose.ui.platform.LocalDensity.current
        val window = androidx.compose.ui.platform.LocalWindowInfo.current.containerSize.height
        val tallest = with(density) { (window - statusBarRoom.getTop(density) - gestureBarRoom.getBottom(density)).toDp() } - SHEET_ROOM
        val scroll = rememberScrollState()
        val paper = MaterialTheme.colorScheme.surfaceContainer
        Column(Modifier.heightIn(max = tallest).fadesUnderTitle(scroll, paper).fadesAtFoot(scroll, paper).verticalScroll(scroll).windowInsetsPadding(gestureBarRoom)) {
            if (shownDevice != null) {
                SheetTitle(shownDevice.name)
                SheetRow(words(R.string.devices_output), Iconoir.SoundHigh, false, onOutput)
                ControlledDevicePage(plugins, shownDevice)
            } else if (p == RoomPage.Invite) {
                SheetTitle(words(R.string.jam_invite_title))
                seen[0]?.let { j ->
                    // Over the code, which stays where a camera is on it as the sheet grows.
                    Column(Modifier.animateContentSize(AppMotion.settle())) { Knocks(j) }
                    j.link?.let { InviteBody(it) }
                }
            } else if (p == RoomPage.Jam) {
                SheetTitle(jamName(seen[0]))
                seen[0]?.let { j -> JamBody(j, { player.cover(it, CoverSize.ROW) }, { page = RoomPage.Invite }) { if (at != null) onDismiss() else page = RoomPage.Main } }
            } else if (p == RoomPage.Join) {
                SheetTitle(words(R.string.jam_join_title))
                JoinPage(vm, onDismiss)
            } else if (p == RoomPage.Start) {
                SheetTitle(words(R.string.jam_start))
                JamStartPage(vm)
            } else {
                val sync: dev.nori.music.app.vm.SyncViewModel = viewModel()
                val account by sync.view.collectAsStateWithLifecycle()
                val cards by plugins.cards.collectAsStateWithLifecycle()
                val guest = destination is dev.nori.music.ffi.Destination.Guest
                val manage = { onDismiss(); nav.settingsGroup(dev.nori.music.app.vm.YOUR_DEVICES) }
                Row(Modifier.fillMaxWidth().padding(end = SHEET_SIDE), verticalAlignment = Alignment.CenterVertically) {
                    Box(Modifier.weight(1f).padding(top = 8.dp)) { SheetTitle(words(R.string.devices_title)) }
                    if (!guest) Box(Modifier.size(48.dp).clip(TileShape).clickable { manage() }, contentAlignment = Alignment.Center) {
                        Icon(Iconoir.Settings, words(R.string.settings_your_devices), Modifier.size(22.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
                    }
                }
                Column(Modifier.padding(horizontal = SHEET_SIDE).animateContentSize(AppMotion.settle())) {
                    if (!guest) {
                        val places = remember(destination, mirror?.id, here, cast, targets, devices, reached, account.devices, expanded) {
                            fun speaker(id: String, name: String, plugin: String) = PlaceInput(id, name, plugin, false, false, false)
                            val list = PlaceList(
                                mirror?.id, here?.name, cast?.let { speaker("", it.device, it.plugin) },
                                devices.map { d -> PlaceInput(d.id, d.name, "", d.state?.playing == true && !d.now?.title.isNullOrEmpty(), d.refused != null, d.state == null && !d.elsewhere) },
                                targets.map { speaker(it.id, it.name, it.plugin) },
                                reached.map { it.output.let { o -> speaker(o.id, o.name, o.plugin) } },
                                account.devices.isNotEmpty(),
                            )
                            dev.nori.music.ffi.places(destination, list, order[0], expanded).also { order[0] = it.order }
                        }
                        fun plugin(id: String) = when (id) {
                            "nori.dlna", "community.dlna" -> "DLNA"
                            "nori.chromecast" -> "Chromecast"
                            else -> cards.firstOrNull { it.id == id }?.name ?: id
                        }
                        // Bind actions and labels now: rows fading out can outlive their source list.
                        val rows = places.rows.map { row ->
                            val i = row.index.toInt()
                            when (row.kind) {
                                PlaceKind.HERE -> OutputRow(row.key, words(R.string.devices_this), kindIcon(if (LocalTv.current) DeviceKind.TV else DeviceKind.PHONE), chevron = row.active) {
                                    if (row.active) onOutput() else pick(null)
                                }
                                PlaceKind.HEADPHONES -> OutputRow(row.key, here?.let { d -> d.level?.let { say.withLevel(d.name, it) } ?: d.name }.orEmpty(), Iconoir.Headset, chevron = true) {
                                    here?.let { page = RoomPage.Device(it.id) }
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
                                        if (cast != null) sound.endCast()
                                        vm.castOn(r)
                                        onDismiss()
                                    }
                                }
                                PlaceKind.DEVICE -> devices[i].let { d ->
                                    val detail = when (row.detail) {
                                        PlaceDetail.REFUSED -> d.refused?.let { refusal(it) }
                                        PlaceDetail.OFFLINE -> words(R.string.sync_state_offline)
                                        PlaceDetail.PLAYING -> words(R.string.devices_playing, d.now?.title.orEmpty())
                                        else -> null
                                    }
                                    OutputRow(row.key, names.getOrNull(i) ?: d.name, kindIcon(d.kind), detail) { pick(d.id) }
                                }
                            }.copy(active = row.active)
                        }
                        AnimatedRows(rows, { it.key }) { r ->
                            DeviceRow(r.name, r.icon, r.detail, r.active, action = {
                                if (r.chevron) Icon(Iconoir.NavArrowRight, words(R.string.devices_output), Modifier.size(20.dp))
                            }, onClick = r.pick)
                        }
                        if (places.more > 0u) DeviceRow(words(R.string.devices_more, places.more.toInt()), Iconoir.NavArrowDown) { expanded = true }
                        if (account.read && places.pair) DeviceRow(say.syncPair, Iconoir.Plus) {
                            if (account.on) { onDismiss(); nav.go("pair-device") } else manage()
                        }
                        PluginDeviceSections(plugins, sound)
                    }
                    val start by vm.jamStarting.collectAsStateWithLifecycle()
                    if (jam != null || jams) {
                        if (!guest) Hairline(startIndent = GROUP_INSET)
                        AnimatedVisibility(jam == null, enter = AppMotion.grow(), exit = AppMotion.shrink()) {
                            Column {
                                JamsToJoin(vm, onDismiss)
                                val enabled = start == dev.nori.music.ffi.JamStart.OFFERED
                                val why = if (start == dev.nori.music.ffi.JamStart.UNSUPPORTED) words(R.string.jam_unsupported) else null
                                DeviceRow(words(R.string.jam_start), Iconoir.Community, why, enabled = enabled, wraps = true, action = {
                                    TextAction(words(R.string.jam_join_action), { page = RoomPage.Join })
                                }) { page = RoomPage.Start }
                            }
                        }
                        AnimatedVisibility(jam != null, enter = AppMotion.grow(), exit = AppMotion.shrink()) {
                            seen[0]?.let { j -> JamRow(j, calls = true, ring = { paper }, Modifier.padding(start = GROUP_INSET, end = 4.dp), { page = RoomPage.Invite }) { page = RoomPage.Jam } }
                        }
                    }
                }
            }
        }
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
    var failed by remember { mutableStateOf<Pair<String, String>?>(null) }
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
    var pasting by remember { mutableStateOf(false) }
    var trying by remember { mutableStateOf(false) }
    var said by remember { mutableStateOf<String?>(null) }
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
            nearby.forEachIndexed { i, j -> SheetRow(words(R.string.jam_nearby_host, j.host), Iconoir.AntennaSignal, divider = i < nearby.lastIndex) { join(j.link) } }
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
    var choice by remember { mutableStateOf(RemoteViewModel.JamChoice()) }
    val homeOnly = remember(vm) { vm.homeOnly() }
    val remoteSongsOffered by vm.remoteSongsOffered.collectAsStateWithLifecycle()
    JamChoices(
        choice, remoteSongsOffered,
        { choice = choice.copy(askFirst = it) }, { choice = choice.copy(along = it) }, { choice = choice.copy(remoteSongs = it) }, { choice = choice.copy(nearby = it) },
    )
    Text(
        words(R.string.jam_streams), Modifier.padding(horizontal = Space.gutter, vertical = 8.dp),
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
fun DevicesHost(open: Boolean, at: JamPage?, onDismiss: () -> Unit) {
    val settings: dev.nori.music.app.vm.SettingsViewModel = appViewModel()
    val prefs by settings.effective.collectAsStateWithLifecycle()
    val output by settings.currentOutput.collectAsStateWithLifecycle()
    val context = LocalContext.current
    val tell = LocalMessages.current
    val remote = prefs.remoteControl && LocalRules.current.remote
    // A guest has no devices to choose from, but its jam's page.
    DevicesSheet(open, at, onDismiss, { onDismiss(); openOutputPicker(context, output, tell) }, prefs.remoteControl, remote, settings)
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

/** A row of the sheet that is not a device. */
@Composable
private fun SheetRow(name: String, icon: ImageVector, divider: Boolean, onClick: () -> Unit) = GroupRow(name, onClick, icon = icon, divider = divider)

/** A disabled row can still have an independent end action, such as joining a jam. */
@Composable
internal fun DeviceRow(
    name: String, icon: ImageVector, subtitle: String? = null, active: Boolean = false,
    enabled: Boolean = true, wraps: Boolean = false, action: (@Composable () -> Unit)? = null, onClick: () -> Unit,
) {
    val scheme = MaterialTheme.colorScheme
    val ink = when {
        active -> scheme.primary
        enabled -> scheme.onSurface
        else -> scheme.onSurfaceVariant
    }
    Column(Modifier.clip(TileShape).background(if (active) scheme.primary.copy(alpha = 0.1f) else Color.Transparent).semantics { selected = active }) {
        Row(
            Modifier.fillMaxWidth().heightIn(min = 54.dp).clickable(enabled = enabled, onClick = onClick).padding(horizontal = GROUP_INSET, vertical = 4.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Icon(icon, null, Modifier.size(GROUP_ICON), tint = ink)
            Spacer(Modifier.width(GROUP_INSET))
            Column(Modifier.weight(1f)) {
                Text(name, style = MaterialTheme.typography.bodyLarge, color = ink, maxLines = 1, overflow = TextOverflow.Ellipsis)
                if (!subtitle.isNullOrEmpty()) Text(subtitle, style = MaterialTheme.typography.bodySmall, color = scheme.onSurfaceVariant, maxLines = if (wraps) 3 else 1, overflow = TextOverflow.Ellipsis)
            }
            action?.invoke()
        }
    }
}

private data class OutputRow(
    val key: String, val name: String, val icon: ImageVector, val detail: String? = null,
    val chevron: Boolean = false, val active: Boolean = false, val pick: () -> Unit,
)
