package dev.nori.music.app.ui

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.ui.input.pointer.positionChange
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.zIndex
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.role
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import dev.nori.music.app.vm.PluginsViewModel
import dev.nori.music.app.vm.SettingsViewModel
import dev.nori.music.ffi.settings.SavedServer
import dev.nori.music.ffi.settings.ServerKind
import dev.nori.music.ffi.settings.ProfileIcon
import dev.nori.music.ffi.settings.ProfilePlace
import dev.nori.music.ffi.settings.profileIcons
import dev.nori.music.ffi.settings.profileLetter
import dev.nori.music.ffi.settings.profileWithIcon
import dev.nori.music.ffi.profilePicture
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.ui.semantics.selected
import dev.nori.music.settings.label

/** What a profile is called: its name, else its provider's. */
@Composable
fun profileLabel(vm: SettingsViewModel, profile: SavedServer): String {
    val words = providerWords(vm, profile)
    return profile.label.ifBlank { words.name }
}

/**
 * A profile's mark on a circle, as its icon says: a letter (the account's picture when it has one), its
 * provider's mark, a face, or the picture the user picked for it.
 */
@Composable
fun ProfileMark(profile: SavedServer, label: String, side: Dp, modifier: Modifier = Modifier, icon: ProfileIcon = profile.icon) {
    val kind = profile.kind
    if (icon == ProfileIcon.LETTER || icon == ProfileIcon.PICTURE) {
        val context = androidx.compose.ui.platform.LocalContext.current
        val dir = remember(context) { context.filesDir.path }
        val px = with(androidx.compose.ui.platform.LocalDensity.current) { side.roundToPx() }
        // One picked on another device comes a moment after its profile.
        val came = if (icon == ProfileIcon.PICTURE) viewModel<SettingsViewModel>().syncs.collectAsStateWithLifecycle().value else 0
        // Drawn as [icon] would show it: the picker draws every icon of one profile.
        val picture = remember(profile, icon, px, came) { profilePicture(dir, if (icon == profile.icon) profile else profileWithIcon(profile, icon), px.toUInt()) }
        if (picture != null) {
            Cover(picture, side, modifier, radius = side / 2)
            return
        }
    }
    if (icon == ProfileIcon.PROVIDER && kind is ServerKind.Plugin) {
        val plugins: PluginsViewModel = viewModel()
        Box(modifier) { PluginTile(plugins, kind.id, null, label, side, CircleShape) }
        return
    }
    Box(modifier.size(side).background(MaterialTheme.colorScheme.surfaceContainerHighest, CircleShape), Alignment.Center) {
        when (icon) {
            ProfileIcon.LETTER, ProfileIcon.PICTURE -> Text(
                remember(profile, label) { profileLetter(profile, label) },
                style = MaterialTheme.typography.titleMedium.copy(fontSize = (side.value * 0.42f).sp, lineHeight = (side.value * 0.42f).sp, fontWeight = FontWeight.SemiBold),
            )
            ProfileIcon.PROVIDER -> Icon(when (kind) { ServerKind.Local -> Iconoir.Folder; ServerKind.Jellyfin -> Iconoir.Jellyfin; ServerKind.Group -> Iconoir.Community; else -> Iconoir.Server }, null, Modifier.size(side * 0.6f))
            else -> Icon(faceGlyph(icon), null, Modifier.size(side * 0.6f))
        }
    }
}

/** The glyph of [icon] drawn as a glyph: a face, or the server's for nori's own provider. */
private fun faceGlyph(icon: ProfileIcon) = when (icon) {
    ProfileIcon.SING -> Iconoir.EmojiSingRight
    ProfileIcon.SURPRISE -> Iconoir.EmojiSurpriseAlt
    ProfileIcon.TALKING -> Iconoir.EmojiTalkingHappy
    ProfileIcon.LOOK_UP -> Iconoir.EmojiLookUp
    ProfileIcon.SATISFIED -> Iconoir.EmojiSatisfied
    ProfileIcon.THINK -> Iconoir.EmojiThinkRight
    ProfileIcon.PROVIDER, ProfileIcon.LETTER, ProfileIcon.PICTURE -> Iconoir.Server
}

/**
 * The icons [profile]'s circle can show, in a sheet, five to a line: the one shown ringed in the accent, then
 * its own picture where it has one, with an × that takes it away (back to the letter), then a tile choosing a
 * picture from the photo picker, the sheet open until it is kept (or says why not).
 */
@Composable
fun ProfileIconPicker(vm: SettingsViewModel, profile: SavedServer?, onDismiss: () -> Unit) {
    val failed by vm.pictureFailed.collectAsStateWithLifecycle()
    val choose = androidx.activity.compose.rememberLauncherForActivityResult(androidx.activity.result.contract.ActivityResultContracts.PickVisualMedia()) { uri ->
        val shown = profile ?: return@rememberLauncherForActivityResult
        if (uri != null) vm.choosePicture(shown, uri, onDismiss)
    }
    val close = { vm.pictureFailedShown(); onDismiss() }
    NoriSheet(profile != null, close) {
        val shown = profile ?: return@NoriSheet
        val label = profileLabel(vm, shown)
        val provider = providerWords(vm, shown).name
        val own = shown.ownPicture != null
        Column(Modifier.windowInsetsPadding(gestureBarRoom)) {
            SheetTitle(say.profileIcon)
            // The icons and, last, the tile choosing a picture (null).
            val tiles = remember(own) { profileIcons() + listOfNotNull(ProfileIcon.PICTURE.takeIf { own }) + listOf(null) }
            Column(
                Modifier.fillMaxWidth().padding(horizontal = Space.gutter, vertical = 8.dp).padding(bottom = 16.dp),
                verticalArrangement = Arrangement.spacedBy(14.dp),
            ) {
                tiles.chunked(PER_LINE).forEach { line ->
                    Row(Modifier.fillMaxWidth()) {
                        line.forEach { icon ->
                            Box(Modifier.weight(1f), Alignment.Center) {
                                if (icon == null) {
                                    val choosing = say.choosePicture
                                    Box(
                                        Modifier.size(PICKED).clip(CircleShape).border(hairlineBorder(), CircleShape)
                                            .clickable {
                                                vm.pictureFailedShown()
                                                choose.launchPicker(androidx.activity.result.PickVisualMediaRequest(androidx.activity.result.contract.ActivityResultContracts.PickVisualMedia.ImageOnly))
                                            }.testTag("choose-picture")
                                            .clearAndSetSemantics { contentDescription = choosing; role = androidx.compose.ui.semantics.Role.Button },
                                        Alignment.Center,
                                    ) { Icon(Iconoir.MediaImagePlus, null, Modifier.size(24.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant) }
                                } else {
                                    val chosen = icon == shown.icon
                                    val named = say.profileIconName(icon, provider, shown.picture != null)
                                    val ring = if (chosen) BorderStroke(2.dp, MaterialTheme.colorScheme.primary) else hairlineBorder()
                                    Box(Modifier.size(PICKED)) {
                                        Box(
                                            Modifier.matchParentSize().clip(CircleShape).border(ring, CircleShape)
                                                .clickable { if (!chosen) vm.setProfileIcon(shown, icon); close() }.testTag("profile-icon-${icon.name.lowercase()}")
                                                .clearAndSetSemantics { contentDescription = named; selected = chosen; role = androidx.compose.ui.semantics.Role.RadioButton },
                                            Alignment.Center,
                                        ) { ProfileMark(shown, label, PICKED - 10.dp, icon = icon) }
                                        if (icon == ProfileIcon.PICTURE) RemovePicture(Modifier.align(Alignment.TopEnd).offset(10.dp, (-10).dp)) {
                                            vm.setProfileIcon(shown, ProfileIcon.LETTER)
                                            close()
                                        }
                                    }
                                }
                            }
                        }
                        repeat(PER_LINE - line.size) { Spacer(Modifier.weight(1f)) }
                    }
                }
                failed?.let { e ->
                    Text(say.pictureError(e), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error)
                }
            }
        }
    }
}

/** The × on the picture's corner: a small raised disc, its touch target the size of a finger. */
@Composable
private fun RemovePicture(modifier: Modifier, onClick: () -> Unit) {
    val removing = say.removePicture
    Box(
        modifier.size(40.dp).clip(CircleShape).clickable(onClick = onClick).testTag("remove-picture")
            .clearAndSetSemantics { contentDescription = removing; role = androidx.compose.ui.semantics.Role.Button },
        Alignment.Center,
    ) {
        Box(Modifier.size(22.dp).clip(CircleShape).background(MaterialTheme.colorScheme.surface).border(hairlineBorder(), CircleShape), Alignment.Center) {
            Icon(Iconoir.Xmark, null, Modifier.size(14.dp))
        }
    }
}

private const val PER_LINE = 5
private val PICKED = 56.dp

/** Home's corner: the profile in use's mark, opening the switcher. */
@Composable
fun ProfileButton(vm: SettingsViewModel, onManage: () -> Unit) {
    val prefs by vm.prefs.collectAsStateWithLifecycle()
    val profile = prefs.servers.firstOrNull { it.id == prefs.activeServerId } ?: return
    var open by remember { mutableStateOf(false) }
    val label = profileLabel(vm, profile)
    val profiles = say.profiles
    Box(
        Modifier.padding(end = 8.dp).size(40.dp).remoteRing(CircleShape).clip(CircleShape).clickable { open = true }.testTag("profile-button")
            .clearAndSetSemantics { contentDescription = profiles; role = androidx.compose.ui.semantics.Role.Button },
        Alignment.Center,
    ) {
        ProfileMark(profile, label, 32.dp, Modifier.border(hairlineBorder(), CircleShape))
    }
    ProfileSwitcher(vm, open, { open = false }, onManage)
}

/** The profiles to switch to, in a sheet: each with its mark, the one in use checked in the accent. */
@Composable
private fun ProfileSwitcher(vm: SettingsViewModel, open: Boolean, onDismiss: () -> Unit, onManage: () -> Unit) {
    var adding by androidx.compose.runtime.saveable.rememberSaveable { mutableStateOf(false) }
    NoriDialog(adding, { adding = false }, DialogStyle.Page) { LoginScreen(vm) { adding = false } }
    NoriSheet(open, onDismiss) {
        val prefs by vm.prefs.collectAsStateWithLifecycle()
        val options = dev.nori.music.ffi.settings.SettingsPart.SERVER_OPTIONS in LocalRules.current.settings
        Column(Modifier.windowInsetsPadding(gestureBarRoom).verticalScroll(rememberScrollState())) {
            SheetTitle(say.profiles)
            GroupCard {
                // The groups and the profiles in no group; a group's members are listed on the profiles page.
                val shown by vm.libraryProfiles.collectAsStateWithLifecycle(emptyList())
                shown.forEachIndexed { i, profile ->
                    val active = profile.id == prefs.activeServerId
                    ProfileLine(vm, profile, active, divider = i < shown.lastIndex, Modifier.testTag("profile-${profile.id}")) {
                        if (!active) vm.switchServer(profile)
                        onDismiss()
                    }
                }
            }
            if (options) GroupCard {
                GroupRow(say.addProfile, { onDismiss(); adding = true }, icon = Iconoir.Plus)
                GroupRow(say.manageProfiles, { onDismiss(); onManage() }, icon = Iconoir.Settings, divider = false)
            }
            if (options || prefs.offlineMode) GroupCard {
                GroupRow(
                    say.offlineMode, { vm.update { it.copy(offlineMode = !it.offlineMode) } },
                    icon = Iconoir.CloudXmark, divider = false, trailing = { NoriSwitch(prefs.offlineMode, null) },
                )
            }
        }
    }
}

/** A profile in a list: its mark, what it is called ([called]: by another name there, a group's member's) and who
 * signs in (a group's members, none when they are its name), a check in the accent while it is in use. */
@Composable
fun ProfileLine(
    vm: SettingsViewModel, profile: SavedServer, active: Boolean, divider: Boolean, modifier: Modifier = Modifier,
    called: String? = null, detail: String? = null, onMark: (() -> Unit)? = null, trailing: @Composable () -> Unit = {}, onClick: (() -> Unit)?,
) {
    val label = called ?: profileLabel(vm, profile)
    // A profile whose plugin doesn't run here is dimmed and says so.
    val waits by vm.profileWaits.collectAsStateWithLifecycle()
    val wait = waits[profile.id]
    val elsewhere by vm.librariesElsewhere.collectAsStateWithLifecycle()
    val prefs by vm.prefs.collectAsStateWithLifecycle()
    val reported by vm.reportedRules.collectAsStateWithLifecycle()
    val signedOut = reported?.second?.signedOut.orEmpty().contains(profile.id)
    val account = wait?.let(say::profileUnavailable) ?: detail ?: when (profile.kind) {
        ServerKind.Group -> dev.nori.music.ffi.settings.groupLine(prefs.servers, profile)?.let { ms ->
            ms.map { dev.nori.music.ffi.settings.memberLabel(ms, it).ifBlank { providerWords(vm, it).name } }.joinToString(", ").ifEmpty { say.groupEmpty }
        }.orEmpty()
        ServerKind.Local -> if (profile.id in elsewhere) say.libraryElsewhere else providerWords(vm, profile).noUser
        else -> if (dev.nori.music.ffi.remote.isGuestKey(profile.apiKey)) say.guest else profile.user.ifBlank { providerWords(vm, profile).noUser }
    }
    val who = if (signedOut) listOf(account, say.signedOut).filter { it.isNotEmpty() }.joinToString(" · ") else account
    Column(modifier.fillMaxWidth().alpha(if (wait != null) 0.5f else 1f)) {
        Row(
            Modifier.fillMaxWidth().then(if (onClick != null) Modifier.clickable(onClick = onClick) else Modifier)
                .padding(start = GROUP_INSET, end = 4.dp, top = 10.dp, bottom = 10.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            val mark = if (onMark != null) Modifier.clip(CircleShape).clickable(onClickLabel = say.profileIcon, onClick = onMark).testTag("profile-mark") else Modifier
            ProfileMark(profile, label, PROFILE_MARK, mark)
            Spacer(Modifier.width(12.dp))
            Column(Modifier.weight(1f)) {
                Text(label, style = MaterialTheme.typography.bodyLarge, maxLines = 1, overflow = TextOverflow.Ellipsis)
                if (who.isNotEmpty()) Text(who, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
            if (active) Icon(Iconoir.Check, say.inUse, Modifier.padding(horizontal = 10.dp).size(20.dp), tint = MaterialTheme.colorScheme.primary)
            trailing()
        }
        if (divider) Hairline(startIndent = GROUP_INSET + PROFILE_MARK + 12.dp)
    }
}

private val PROFILE_MARK = 40.dp

/**
 * The library or group a playback-only profile plays for, asked in a sheet once it is added and again from its
 * page: one tap pairs it. With no library saved it leads to adding one, then offers it.
 */
@Composable
fun PairingHost(vm: SettingsViewModel) {
    val pairing by vm.pairing.collectAsStateWithLifecycle()
    val welcome by vm.welcome.collectAsStateWithLifecycle()
    var adding by androidx.compose.runtime.saveable.rememberSaveable { mutableStateOf(false) }
    NoriDialog(adding, { adding = false }, DialogStyle.Page) { LoginScreen(vm) { adding = false } }
    // The welcome has other sources to sign in to first: one of them may be the library.
    val busy = welcome.page == dev.nori.music.ffi.WelcomePage.SigningIn && dev.nori.music.ffi.welcomeOne(welcome) == null
    NoriSheet(pairing.takeUnless { adding || busy }, { vm.askPairing(null) }) { (profile, targets) ->
        Column(Modifier.windowInsetsPadding(gestureBarRoom).verticalScroll(rememberScrollState()).testTag("pairing")) {
            SheetTitle(say.pairTitle(profileLabel(vm, profile)))
            if (targets.isEmpty()) Text(
                say.pairNoLibrary, Modifier.padding(horizontal = Space.gutter).padding(bottom = 10.dp),
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            GroupCard {
                targets.forEachIndexed { i, target ->
                    val name = profileLabel(vm, target)
                    ProfileLine(vm, target, active = false, divider = i < targets.lastIndex, Modifier.testTag("pair-${target.id}")) { vm.pair(profile.id, target.id, name) }
                }
                if (targets.isEmpty()) GroupRow(say.addProfile, { vm.openLogin(null); adding = true }, Modifier.testTag("pair-add-library"), icon = Iconoir.Plus, divider = false)
            }
            GroupCard(Modifier.padding(top = 8.dp)) {
                GroupRow(say.notNow, { vm.askPairing(null) }, Modifier.testTag("pair-skip"), divider = false)
            }
        }
    }
}

/** Preview the accounts in the group without making them separate rows in Settings. */
@Composable
fun GroupMarks(vm: SettingsViewModel, members: List<SavedServer>) {
    Row(Modifier.padding(start = 4.dp), horizontalArrangement = Arrangement.spacedBy((-6).dp)) {
        members.take(3).forEach { member ->
            ProfileMark(member, profileLabel(vm, member), 24.dp, Modifier.border(1.dp, MaterialTheme.colorScheme.surfaceContainer, CircleShape))
        }
    }
    Icon(Iconoir.NavArrowRight, say.showProfiles, Modifier.padding(start = 4.dp).size(20.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
}

/** A member's move actions stay separate from deleting the profile itself. */
@Composable
fun ProfileActions(
    vm: SettingsViewModel, profile: SavedServer, label: String, onEdit: () -> Unit,
    member: SettingsViewModel.Member? = null, group: String? = null, onMove: (ProfilePlace) -> Unit = {},
) {
    var open by remember { mutableStateOf(false) }
    var removing by remember { mutableStateOf(false) }
    var moving by remember { mutableStateOf(false) }
    if (member != null) ProfilePlaces(vm, profile.takeIf { moving }) { moving = false }
    NoriDialog(removing, { removing = false }) {
        val sync: dev.nori.music.app.vm.SyncViewModel = viewModel()
        val synced = profile.id in sync.view.collectAsStateWithLifecycle().value.synced
        val isGroup = profile.kind == ServerKind.Group
        AlertCard(
            title = { Text(say.removeProfileTitle(label)) },
            text = { Text(listOfNotNull(say.syncRemoveEverywhere.takeIf { synced }, if (isGroup) say.removeGroupText else say.removeProfileText.takeIf { !synced }).joinToString(" ")) },
            confirmButton = { TextAction(say.remove, { removing = false; vm.removeServer(profile.id) }, destructive = true) },
            dismissButton = { TextAction(say.cancel, { removing = false }) },
        )
    }
    Box {
        val tag = if (member == null) "profile-more" else "member-more"
        GlyphButton(Iconoir.MoreHoriz, say.more, Modifier.testTag("$tag-${profile.id}"), quiet = true, iconSize = 20.dp) { open = true }
        NoriPopover(open, { open = false }) {
            val choice = member?.choice
            if (group != null && choice != null && choice.enabled) {
                PopoverItem(if (choice.on) say.showInLibrary else say.useForPlayback) {
                    open = false
                    vm.playbackOnly(group, choice.id, !choice.on)
                }
            }
            PopoverItem(say.edit) { open = false; onEdit() }
            if (member != null) {
                if (member.places.any { it is ProfilePlace.Group }) PopoverItem(say.moveToGroup) { open = false; moving = true }
                member.places.firstOrNull { it is ProfilePlace.Alone }?.let { out ->
                    PopoverItem(say.moveOutOfGroup) { open = false; onMove(out) }
                }
            }
            PopoverItem(say.remove) { open = false; removing = true }
        }
    }
}

@Composable
fun GroupProfiles(vm: SettingsViewModel, id: String?, visible: Boolean, close: () -> Unit, edit: ((SavedServer) -> Unit)?) {
    val data = androidx.compose.runtime.key(id) {
        id?.let { remember(vm, it) { vm.groupProfiles(it) }.collectAsStateWithLifecycle(null).value }
    }
    NoriSheet(data.takeIf { visible }, close) { group ->
        val profile = group.profile
        val name = profileLabel(vm, profile)
        Column(Modifier.windowInsetsPadding(gestureBarRoom).verticalScroll(rememberScrollState()).testTag("group-profiles")) {
            Row(Modifier.fillMaxWidth().padding(start = Space.gutter, end = SHEET_SIDE), verticalAlignment = Alignment.CenterVertically) {
                ProfileMark(profile, name, PROFILE_MARK)
                Text(
                    name, Modifier.weight(1f).padding(horizontal = 12.dp),
                    style = MaterialTheme.typography.titleLarge.copy(fontSize = 19.sp, fontWeight = FontWeight.SemiBold),
                    maxLines = 1, overflow = TextOverflow.Ellipsis,
                )
                if (edit != null) GlyphButton(Iconoir.EditPencil, say.edit, Modifier.testTag("group-edit"), quiet = true, iconSize = 20.dp) { edit(profile) }
                GlyphButton(Iconoir.Xmark, say.close, Modifier.testTag("group-close"), quiet = true, iconSize = 20.dp, onClick = close)
            }
            GroupAccounts(vm, group, edit)
        }
    }
}

@Composable
private fun GroupAccounts(vm: SettingsViewModel, data: SettingsViewModel.Group, edit: ((SavedServer) -> Unit)?) {
    val group = data.profile.id
    val candidates = data.candidates
    var asking by remember { mutableStateOf<ProfileMove?>(null) }
    ProfileMoveAsk(vm, asking) { asking = it }
    var adding by remember { mutableStateOf(false) }
    NoriSheet(edit != null && adding && candidates.isNotEmpty(), { adding = false }) {
        Column(Modifier.windowInsetsPadding(gestureBarRoom).verticalScroll(rememberScrollState())) {
            SheetTitle(say.addProfiles)
            GroupCard {
                candidates.forEachIndexed { i, profile ->
                    androidx.compose.runtime.key(profile.id) {
                        ProfileLine(
                            vm, profile, active = false, divider = i < candidates.lastIndex, Modifier.testTag("group-add-${profile.id}"),
                            trailing = { Icon(Iconoir.Plus, null, Modifier.padding(horizontal = 10.dp).size(20.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant) },
                        ) {
                            if (candidates.size == 1) adding = false
                            asking = profileMove(vm, profile.id, ProfilePlace.Group(group, null))
                        }
                    }
                }
            }
        }
    }
    val (playing, library) = data.members.partition { it.choice.on }
    @Composable
    fun Members(shown: List<SettingsViewModel.Member>) {
        // Each plate owns its drag. Crossing the gap must never change a profile's role.
        val drag = remember(shown) { QueueDrag().apply { size = shown.size } }
        fun move(from: Int, to: Int) { vm.reorderMember(group, shown[from].profile.id, to) }
        shown.forEachIndexed { i, member ->
            val profile = member.profile
            val choice = member.choice
            val label = choice.label.ifBlank { providerWords(vm, profile).name }
            androidx.compose.runtime.key(choice.id) {
                var picking by remember { mutableStateOf(false) }
                if (edit != null) ProfileIconPicker(vm, profile.takeIf { picking }) { picking = false }
                val held = drag.from == i
                val step by remember(drag, i) { androidx.compose.runtime.derivedStateOf { drag.step(i) } }
                val aside by animateFloatAsState(step, AppMotion.settle(), label = "account")
                var height by remember { androidx.compose.runtime.mutableFloatStateOf(0f) }
                val row = Modifier.testTag("member-${choice.id}").onSizeChanged { height = it.height.toFloat() }
                    .zIndex(if (held) 1f else 0f)
                    .graphicsLayer { translationY = if (held) drag.offset.floatValue else if (drag.from == null) 0f else aside }
                    .then(if (held) Modifier.background(MaterialTheme.colorScheme.surfaceContainerHigh) else Modifier)
                ProfileLine(
                    vm, profile, active = false, divider = i < shown.lastIndex, row, called = label,
                    detail = when (val under = member.detail) {
                        is dev.nori.music.ffi.settings.MemberUnder.Text -> under.text
                        dev.nori.music.ffi.settings.MemberUnder.Nothing -> ""
                        dev.nori.music.ffi.settings.MemberUnder.NoUser -> null
                    },
                    onMark = if (edit != null) ({ picking = true }) else null,
                    trailing = {
                        if (edit != null && shown.size > 1) MemberHandle(choice.id, i, height, drag, ::move)
                        if (edit != null) ProfileActions(vm, profile, label, { edit(profile) }, member, group) { asking = profileMove(vm, choice.id, it) }
                    },
                    onClick = if (edit != null) ({ edit(profile) }) else null,
                )
            }
        }
    }
    GroupLabel(say.library)
    GroupCard(Modifier.testTag("group-library")) {
        if (library.isEmpty()) GroupRow(say.groupNoLibrary, divider = false) else Members(library)
    }
    if (playing.isNotEmpty()) {
        GroupLabel(say.playbackOnly)
        GroupCard(Modifier.testTag("group-playback")) { Members(playing) }
    }
    if (edit != null && candidates.isNotEmpty()) GroupCard(Modifier.padding(top = 12.dp)) {
        GroupRow(say.addProfiles, { adding = true }, Modifier.testTag("group-add"), icon = Iconoir.Plus, divider = false)
    }
}

/** A tap offers the same moves as the handle's accessibility actions. */
@Composable
private fun MemberHandle(id: String, at: Int, height: Float, drag: QueueDrag, move: (Int, Int) -> Unit) {
    var open by remember { mutableStateOf(false) }
    Box {
        ReorderHandle(at, drag.size, move, Modifier.testTag("reorder-$id").clickable { open = true }.pointerInput(drag, at, height) {
            // Own the grip from the first movement so a downward drag cannot dismiss the sheet.
            awaitEachGesture {
                val down = awaitFirstDown()
                if (drag.from != null) return@awaitEachGesture
                down.consume()
                var distance = 0f
                try {
                    while (true) {
                        val change = awaitPointerEvent().changes.singleOrNull() ?: break
                        if (change.id != down.id || change.isConsumed) break
                        val dy = change.positionChange().y
                        change.consume()
                        if (!change.pressed) {
                            if (drag.from == null) open = true
                            else drag.target()?.takeIf { it != at }?.let { move(at, it) }
                            break
                        }
                        distance += dy
                        if (drag.from != null) drag.moveBy(dy)
                        else if (kotlin.math.abs(distance) > viewConfiguration.touchSlop) {
                            drag.rowHeight = height
                            drag.from = at
                            drag.moveBy(distance)
                        }
                    }
                } finally {
                    drag.clear()
                }
            }
        })
        NoriPopover(open, { open = false }) {
            if (at > 0) PopoverItem(say.moveUp) { open = false; move(at, at - 1) }
            if (at + 1 < drag.size) PopoverItem(say.moveDown) { open = false; move(at, at + 1) }
        }
    }
}

/**
 * Where saved profile [profile] can move, in a sheet (the core's `profile_places`): each group it is not in,
 * then No group while it is in one. A move that leaves a group without members asks first to remove it
 * ([ProfileMoveAsk]).
 */
@Composable
fun ProfilePlaces(vm: SettingsViewModel, profile: SavedServer?, onDismiss: () -> Unit) {
    var asking by remember { mutableStateOf<ProfileMove?>(null) }
    ProfileMoveAsk(vm, asking) { asking = it }
    NoriSheet(profile != null, onDismiss) {
        val moving = profile ?: return@NoriSheet
        val prefs by vm.prefs.collectAsStateWithLifecycle()
        val places = remember(prefs.servers, moving.id) { vm.profilePlaces(moving.id) }
        Column(Modifier.windowInsetsPadding(gestureBarRoom)) {
            SheetTitle(say.moveToGroup)
            GroupCard(Modifier.padding(bottom = 16.dp)) {
                places.forEachIndexed { i, place ->
                    val pick = { onDismiss(); asking = profileMove(vm, moving.id, place) }
                    when (place) {
                        is ProfilePlace.Group -> prefs.servers.firstOrNull { it.id == place.group }?.let { g ->
                            ProfileLine(vm, g, active = false, divider = i < places.lastIndex, Modifier.testTag("place-${g.id}"), onClick = pick)
                        }
                        is ProfilePlace.Alone -> GroupRow(say.noGroup, pick, Modifier.testTag("place-alone"), icon = Iconoir.User, divider = i < places.lastIndex)
                    }
                }
            }
        }
    }
}

/** Saved profile [id] moving to [to]; [emptied], the groups that leave without members. */
data class ProfileMove(val id: String, val to: ProfilePlace, val emptied: List<SavedServer>)

/**
 * Saved profile or group [id] put at [to] at once ([unmoved] when the core moves nothing), or, when that leaves
 * groups without members, the move to ask about first.
 */
fun profileMove(vm: SettingsViewModel, id: String, to: ProfilePlace, unmoved: () -> Unit = {}): ProfileMove? {
    val emptied = vm.placeEmpties(id, to)
    if (emptied.isNotEmpty()) return ProfileMove(id, to, emptied)
    vm.placeProfile(id, to, emptyList(), unmoved)
    return null
}

/**
 * Asks whether to remove the groups [move] leaves without members: Remove moves the profile and removes
 * them; Cancel moves nothing.
 */
@Composable
fun ProfileMoveAsk(vm: SettingsViewModel, move: ProfileMove?, onAsk: (ProfileMove?) -> Unit) {
    NoriDialog(move, { onAsk(null) }) { m ->
        AlertCard(
            title = { Text(say.removeProfileTitle(m.emptied.map { profileLabel(vm, it) }.joinToString(", "))) },
            text = { Text(say.removeGroupText) },
            confirmButton = {
                TextAction(say.remove, {
                    onAsk(null)
                    vm.placeProfile(m.id, m.to, m.emptied.map { it.id })
                }, Modifier.testTag("group-emptied-confirm"), destructive = true)
            },
            dismissButton = { TextAction(say.cancel, { onAsk(null) }) },
        )
    }
}
