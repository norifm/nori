package dev.nori.music.app.ui

import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateContentSize
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.IconButton
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.width
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.sp
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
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
import dev.nori.music.ffi.remote.Role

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

/** The song a state is on, if it lists it. */

/**
 * Where the music plays: this phone, or one of the account's other devices with nori (one tap moves the
 * playback there, and this phone then shows and controls it), the phone's own audio output (Android's
 * picker), and the jam: "Start a Jam", or "Your Jam" with End while one is on. Up only while remote control
 * or jams are on.
 */
/**
 * The devices sheet's page: the devices, a hosted jam's invite or settings, joining a jam (its invite scanned
 * or pasted), or a controlled device's page.
 */
private sealed interface RoomPage {
    data object Main : RoomPage
    data object Invite : RoomPage
    data object Settings : RoomPage
    data object Join : RoomPage
    /** A jam's settings before it starts. */
    data object Start : RoomPage
    /** The page of the controlled device [id]. */
    data class Device(val id: String) : RoomPage
}

@Composable
fun DevicesSheet(open: Boolean, onDismiss: () -> Unit, onOutput: () -> Unit, jams: Boolean, remote: Boolean, sound: dev.nori.music.app.vm.SettingsViewModel) {
    val vm: RemoteViewModel = viewModel()
    val plugins: dev.nori.music.app.vm.PluginsViewModel = viewModel()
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
        val hosted = jam?.takeIf { it.hosting }
        val pick = { device: String? ->
            // The music goes to one place: wherever it goes now, a cast's device stops.
            if (cast != null) sound.endCast()
            vm.pick(device)
            // A host can see where the jam went, or why the device refused it.
            if (hosted == null) onDismiss()
        }
        var page by remember(hosted?.link) { mutableStateOf<RoomPage>(RoomPage.Main) }
        // Jams nearby are looked for while the sheet is open, for its rows and Join a Jam's.
        if (jams) LifecycleResumeEffect(Unit) { vm.lookForJams(true); onPauseOrDispose { vm.lookForJams(false) } }
        val controlled by plugins.controlled.collectAsStateWithLifecycle()
        val output by sound.currentOutput.collectAsStateWithLifecycle()
        // The headphones playing now, when a plugin controls them; their page while it is open.
        val here = remember(controlled, output) { dev.nori.music.ffi.plugins.controlledOnOutput(controlled, output) }
        val pageDevice = (page as? RoomPage.Device)?.let { p -> controlled.firstOrNull { it.id == p.id } }
        // What is showing: a page whose reason for being is gone is the main one.
        val showing = when {
            pageDevice != null -> page
            hosted != null && (page == RoomPage.Invite || page == RoomPage.Settings) -> page
            page == RoomPage.Join && jam == null -> page
            page == RoomPage.Start && jam == null -> page
            else -> RoomPage.Main
        }
        BackHandler(showing != RoomPage.Main) { page = RoomPage.Main }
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
                ControlledDevicePage(plugins, shownDevice)
            } else if (hosted != null && (p == RoomPage.Invite || p == RoomPage.Settings)) {
                SheetTitle(words(if (p == RoomPage.Invite) R.string.jam_invite_title else R.string.settings))
                if (p == RoomPage.Invite) {
                    // Over the code, which stays where a camera is on it as the sheet grows.
                    Column(Modifier.animateContentSize(AppMotion.settle())) { Knocks(hosted) }
                    hosted.link?.let { InviteBody(it) }
                } else JamSettings(hosted)
            } else if (p == RoomPage.Join) {
                SheetTitle(words(R.string.jam_join_title))
                JoinPage(vm, onDismiss)
            } else if (p == RoomPage.Start) {
                SheetTitle(words(R.string.jam_start))
                JamStartPage(vm)
            } else {
                SheetTitle(words(R.string.devices_title))
                here?.let { d -> DeviceControls(plugins, d, Modifier.padding(bottom = 12.dp)) { page = RoomPage.Device(d.id) } }
                val canMove = jam == null || hosted != null
                val more = canMove && (devices.isNotEmpty() || reached.isNotEmpty())
                GroupCard {
                    DeviceRow(words(R.string.devices_this), kindIcon(if (LocalTv.current) DeviceKind.TV else DeviceKind.PHONE), null, destination is dev.nori.music.ffi.Destination.Here, divider = cast != null || targets.isNotEmpty() || more) { pick(null) }
                    // A plugin's device, playing: picking this phone above ends the cast.
                    cast?.let { c ->
                        val what = words(if (c.kind == dev.nori.music.ffi.plugins.CastKind.SINK) R.string.devices_casting else R.string.devices_cast_target)
                        DeviceRow(c.device, castIcon(c.look), what, destination is dev.nori.music.ffi.Destination.Cast, divider = targets.isNotEmpty() || more, trailing = c.volume?.let { "$it %" }) {}
                    }
                    // What plugins found on the network, as any other place the music can go.
                    targets.forEachIndexed { k, t ->
                        DeviceRow(t.name, castIcon(t.look), null, false, divider = k < targets.lastIndex || more) {
                            sound.castTo(t)
                            vm.pick(null)
                            onDismiss()
                        }
                    }
                    if (canMove) devices.forEachIndexed { k, d ->
                        val now = d.now
                        DeviceRow(
                            names.getOrNull(k) ?: d.name, kindIcon(d.kind),
                            d.refused?.let { refusal(it) } ?: now?.let { "${it.title} · ${it.artist}" } ?: words(R.string.devices_idle),
                            mirror?.id == d.id, k < devices.lastIndex || reached.isNotEmpty(), if (d.nearby) words(R.string.devices_nearby) else null,
                        ) { pick(d.id) }
                    }
                    // A speaker another device casts to: the music goes through that device.
                    if (canMove) reached.forEachIndexed { k, r ->
                        DeviceRow(r.output.name, outputIcon(r.output.look), words(R.string.devices_via, r.via), false, k < reached.lastIndex) {
                            if (cast != null) sound.endCast()
                            vm.castOn(r)
                            if (hosted == null) onDismiss()
                        }
                    }
                }
                if (canMove) {
                    mirror?.refused?.let { Text(refusal(it), Modifier.padding(horizontal = Space.gutter, vertical = 6.dp), color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodyMedium) }
                }
                val start by vm.jamStarting.collectAsStateWithLifecycle()
                // Unsupported shows the row grayed, with the reason under it.
                val unsupported = jams && hosted == null && start == dev.nori.music.ffi.JamStart.UNSUPPORTED
                val offered = jams && hosted == null && start == dev.nori.music.ffi.JamStart.OFFERED || unsupported
                // A guest's way in, as the other clients have it: the invite's code scanned or its link pasted.
                val joinable = jams && jam == null
                // The phone's own speaker, headphones or Bluetooth: Android's picker. The speaker's outline, as the
                // player's button has it idle: a filled glyph is one lit in the accent.
                GroupCard {
                    SheetRow(words(R.string.devices_output), Iconoir.SoundHigh, divider = offered || joinable || (jams && hosted != null), onClick = onOutput)
                    if (offered) DeviceRow(
                        words(R.string.jam_start), Iconoir.Community, if (unsupported) words(R.string.jam_unsupported) else null, false, divider = joinable,
                        enabled = !unsupported, wraps = true,
                    ) { page = RoomPage.Start }
                    if (joinable) SheetRow(words(R.string.jam_join), Iconoir.UserPlus, divider = false) { page = RoomPage.Join }
                    if (joinable) JamsToJoin(vm, onDismiss)
                    if (jams && hosted != null) YourJam(hosted, { onDismiss(); nav.player(Panel.QUEUE) }, vm::jamEnd)
                }
                AnimatedVisibility(jams && hosted != null, enter = AppMotion.grow(), exit = AppMotion.shrink()) {
                    hosted?.let { JamControls(it, { page = RoomPage.Invite }, { page = RoomPage.Settings }) }
                }
                if (open) {
                    val sync: dev.nori.music.app.vm.SyncViewModel = viewModel()
                    val account by sync.view.collectAsStateWithLifecycle()
                    GroupCard {
                        if (account.read && account.on) SheetRow(say.syncPair, Iconoir.Plus, divider = true) {
                            onDismiss()
                            nav.go("pair-device")
                        }
                        SheetRow(words(R.string.settings_your_devices), Iconoir.Settings, divider = false) {
                            onDismiss()
                            nav.settingsGroup(dev.nori.music.app.vm.YOUR_DEVICES)
                        }
                    }
                }
                // Plugins' rows for this phone's devices, after nori's own.
                PluginDeviceSections(viewModel(), sound)
            }
        }
        }
    }
}

/** The jams of the user's other devices and of people nearby, each a row that joins it; what joining says shows under its name. */
@Composable
private fun JamsToJoin(vm: RemoteViewModel, onJoined: () -> Unit) {
    val found by vm.nearbyJams.collectAsStateWithLifecycle()
    // Kept while the rows fold away once the last jam ended.
    val held = remember { arrayOf(found) }
    if (found.isNotEmpty()) held[0] = found
    var trying by remember { mutableStateOf<String?>(null) }
    var failed by remember { mutableStateOf<Pair<String, String>?>(null) }
    val joining = words(R.string.jam_joining)
    AnimatedVisibility(found.isNotEmpty(), enter = AppMotion.grow(), exit = AppMotion.shrink()) {
        Column(Modifier.animateContentSize(AppMotion.settle()).testTag("jams-to-join")) {
            Hairline(startIndent = GROUP_INSET * 2 + GROUP_ICON)
            held[0].forEachIndexed { i, j ->
                val said = if (trying == j.link) joining else failed?.takeIf { it.first == j.link }?.second
                DeviceRow(words(R.string.jam_nearby_host, j.host), Iconoir.AntennaSignal, said, false, divider = i < held[0].lastIndex, wraps = true) {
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

/** The devices sheet, opened from the player's output button and the bar's speaker ([LocalDevices]). */
@Composable
fun DevicesHost(open: Boolean, onDismiss: () -> Unit) {
    val settings: dev.nori.music.app.vm.SettingsViewModel = appViewModel()
    val prefs by settings.effective.collectAsStateWithLifecycle()
    val output by settings.currentOutput.collectAsStateWithLifecycle()
    val context = LocalContext.current
    val tell = LocalMessages.current
    val pluginDevices by settings.pluginDevices.collectAsStateWithLifecycle()
    val controlled by viewModel<dev.nori.music.app.vm.PluginsViewModel>().controlled.collectAsStateWithLifecycle()
    val cast by settings.pluginCast.collectAsStateWithLifecycle()
    val finds by settings.pluginsFindOutputs.collectAsStateWithLifecycle()
    val remote = prefs.remoteControl && LocalRules.current.remote
    if (remote || pluginDevices.isNotEmpty() || controlled.isNotEmpty() || cast != null || finds) DevicesSheet(open, onDismiss, { onDismiss(); openOutputPicker(context, output, tell) }, prefs.remoteControl, remote, settings)
}

/** The jam this phone hosts, as the devices list it: how many joined, or who waits for an answer. A tap opens its queue, End ends it. */
@Composable
private fun YourJam(j: dev.nori.music.ffi.JamView, onOpen: () -> Unit, onEnd: () -> Unit) {
    val call = remember(j) { dev.nori.music.ffi.jamCall(j) }
    GroupRow(
        words(R.string.jam_yours), onOpen, subtitle = call?.let(say::jamCall) ?: jamListening(j.members.count { it.role != Role.HOST }), icon = Iconoir.Community, divider = false,
        trailing = {
            IconButton(onEnd) { Icon(Iconoir.LogOut, words(R.string.jam_end_short), Modifier.size(22.dp), tint = MaterialTheme.colorScheme.onSurface) }
        },
    )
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

/** A place the music can play: the one playing has its name and glyph in the accent, the rest are ink. */
@Composable
/** Off ([enabled] false), the row is in the quiet ink and takes no tap; its [action] still does. */
private fun DeviceRow(
    name: String, icon: ImageVector, subtitle: String?, active: Boolean, divider: Boolean, trailing: String? = null,
    enabled: Boolean = true, wraps: Boolean = false, action: (@Composable () -> Unit)? = null, onClick: () -> Unit,
) {
    val scheme = MaterialTheme.colorScheme
    val ink = when {
        active -> scheme.primary
        enabled -> scheme.onSurface
        else -> scheme.onSurfaceVariant
    }
    Column(Modifier.semantics { selected = active }) {
        Row(
            Modifier.fillMaxWidth().heightIn(min = 52.dp).clickable(enabled = enabled, onClick = onClick).padding(horizontal = GROUP_INSET, vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Icon(icon, null, Modifier.size(GROUP_ICON), tint = ink)
            Spacer(Modifier.width(GROUP_INSET))
            Column(Modifier.weight(1f)) {
                Text(name, style = MaterialTheme.typography.bodyLarge, color = ink, maxLines = 1, overflow = TextOverflow.Ellipsis)
                if (!subtitle.isNullOrEmpty()) Text(subtitle, style = MaterialTheme.typography.bodySmall, color = scheme.onSurfaceVariant, maxLines = if (wraps) 3 else 1, overflow = TextOverflow.Ellipsis)
            }
            if (trailing != null) Text(trailing, Modifier.padding(start = 10.dp), style = MaterialTheme.typography.bodyMedium.copy(fontSize = 13.5.sp), color = scheme.onSurfaceVariant)
            action?.invoke()
        }
        if (divider) Hairline(startIndent = GROUP_INSET * 2 + GROUP_ICON)
    }
}
