package dev.nori.music.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ColorProducer
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.layout
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import dev.nori.music.app.R
import dev.nori.music.app.vm.PlayerViewModel
import dev.nori.music.app.vm.RemoteViewModel
import dev.nori.music.ffi.JamAudio
import dev.nori.music.playback.PlayerState
import dev.nori.music.ffi.JamNote
import dev.nori.music.ffi.JamView
import dev.nori.music.ffi.Listening
import dev.nori.music.ffi.remote.JamMember
import dev.nori.music.ffi.remote.Pending
import dev.nori.music.ffi.remote.Role
import dev.nori.music.ffi.remote.Unreachable
import dev.nori.music.look.CoverLook

/*
 * The jam, inside the player the way Spotify's Jam and Apple's SharePlay sit in theirs: a strip under the
 * song while one is on, a header over the queue (who joined, Invite, End), the requests under it, and
 * who asked for each song on its row. Everything is the core's (nori-core remote.rs); this words and draws it.
 */

/** "Jam · 2 joined", or "Jam · No one yet". */
@Composable
internal fun jamListening(n: Int): String = if (n == 0) words(R.string.jam_no_one) else words(R.string.jam_listening, n)

/**
 * "Jam · 2 joined" while this phone hosts a jam, or "Jam · Filip · 2 joined" in one it is a guest in; "Jam · Ana
 * wants to join" while someone waits for an answer from here.
 */
@Composable
internal fun jamLabel(jam: PlayerViewModel.JamStripState): String {
    jam.call?.let { return words(R.string.jam_strip, say.jamCall(it)) }
    if (!jam.known) return if (jam.waiting) words(R.string.jam_strip, words(R.string.jam_waiting_for_host)) else words(R.string.jam_title)
    val listening = if (jam.watching) words(R.string.jam_not_playing_here) else jamListening(jam.listening)
    return if (jam.host == null) words(R.string.jam_strip, listening) else words(R.string.jam_strip_guest, jam.host, listening)
}

/**
 * The jam's button, where the output's speaker stands while a jam is on (the player's bottom row, the bar):
 * [lit] while someone listens or waits for an answer, [idle] while no one does. The host's opens the devices, a guest's the
 * queue with the jam's header.
 */
@Composable
internal fun JamButton(jam: PlayerViewModel.JamStripState, size: Dp, idle: ColorProducer, lit: ColorProducer) {
    val nav = LocalNav.current
    val devices = LocalDevices.current
    IconButton({ if (jam.host == null) devices() else nav.player(Panel.QUEUE) }) {
        LookIcon(Iconoir.Community, jamLabel(jam), Modifier.size(size), if (jam.listening > 0 || jam.call != null) lit else idle)
    }
}

/** Admins keep the host transport and have their own speaker beside the Jam button. */
internal val PlayerState.guestAudio get() = jam?.takeIf { it.asks }?.audio
internal val PlayerState.adminSpeaker get() = jam?.takeUnless { it.asks }?.audio

@Composable
internal fun JamAudioButton(audio: JamAudio, size: Dp, ink: ColorProducer, modifier: Modifier = Modifier, speaker: Boolean = false) {
    val vm: RemoteViewModel = viewModel()
    val (icon, label) = when (audio) {
        JamAudio.MUTED -> Iconoir.SoundOff to R.string.jam_unmute
        JamAudio.LISTENING -> if (speaker) Iconoir.SoundHighSolid to R.string.jam_mute else Iconoir.PauseSolid to R.string.jam_pause
        JamAudio.PAUSED -> Iconoir.PlaySolid to R.string.jam_rejoin
        JamAudio.HOST_PAUSED -> Iconoir.PlaySolid to R.string.jam_host_paused
    }
    val enabled = audio != JamAudio.HOST_PAUSED
    IconButton({ vm.listen(audio != JamAudio.LISTENING) }, modifier, enabled = enabled) {
        LookIcon(icon, words(label), Modifier.size(size), if (enabled) ink else ColorProducer { ink().copy(alpha = 0.35f) })
    }
}

/** A disc's colour for [name]: one of a few, the same for the same name everywhere. */
private fun avatarColour(name: String): Color = AVATARS[Math.floorMod(name.hashCode(), AVATARS.size)]

private val AVATARS = listOf(
    Color(0xFFF2994A), Color(0xFF27AE60), Color(0xFF2D9CDB), Color(0xFF9B51E0),
    Color(0xFFEB5757), Color(0xFF00A3A3), Color(0xFFD69E00), Color(0xFFE0569B),
)

/** A person as a disc with their initial. */
@Composable
internal fun Avatar(name: String, size: Dp, modifier: Modifier = Modifier) {
    val initial = remember(name) { name.trim().let { n -> if (n.isEmpty()) "?" else String(Character.toChars(n.codePointAt(0))).uppercase() } }
    Box(modifier.size(size).clip(CircleShape).background(avatarColour(name)), contentAlignment = Alignment.Center) {
        // Trimmed to the letter itself, so it sits in the middle of the smallest discs too.
        val type = (size.value * 0.44f).sp
        Text(
            initial, color = Color.White, maxLines = 1,
            style = androidx.compose.ui.text.TextStyle(
                fontSize = type, lineHeight = type, fontWeight = FontWeight.SemiBold,
                lineHeightStyle = androidx.compose.ui.text.style.LineHeightStyle(
                    androidx.compose.ui.text.style.LineHeightStyle.Alignment.Center, androidx.compose.ui.text.style.LineHeightStyle.Trim.Both,
                ),
            ),
        )
    }
}

/** The first few listeners' discs, overlapping, each ringed in [ring] so they read as separate. */
@Composable
private fun Avatars(names: List<String>, ring: ColorProducer) {
    Row(horizontalArrangement = Arrangement.spacedBy((-8).dp)) {
        names.take(AVATARS_SHOWN).forEach { n ->
            Box(
                Modifier.size(28.dp).drawWithCache { onDrawBehind { drawCircle(ring(), radius = size.minDimension / 2f) } },
                contentAlignment = Alignment.Center,
            ) { Avatar(n, 24.dp) }
        }
    }
}

/** How many listeners' discs the header shows before it lets the count speak. */
private const val AVATARS_SHOWN = 4

/** Who asked for a queue's song: their disc and name, a small chip before the artist. */
@Composable
internal fun AddedBy(name: String, ink: ColorProducer, plate: ColorProducer, modifier: Modifier = Modifier) {
    val said = words(R.string.jam_added_by, name)
    Row(
        modifier.padding(end = 6.dp).clip(RoundedCornerShape(50)).drawWithCache { onDrawBehind { drawRect(plate()) } }
            .padding(start = 2.dp, end = 7.dp, top = 1.dp, bottom = 1.dp)
            .semantics(mergeDescendants = true) { contentDescription = said },
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Avatar(name, 14.dp)
        LookText(name, ink, Modifier.padding(start = 4.dp), style = MaterialTheme.typography.labelSmall, maxLines = 1, overflow = TextOverflow.Ellipsis)
    }
}

/**
 * The songs guests asked for in the jam this phone hosts, over its queue, to accept or refuse; nothing while
 * there are none. Who is in the jam, Invite and End are in the devices sheet. Drawn in the player's own colours.
 */
@Composable
internal fun JamRequests(j: JamView, cover: (String?) -> String?) {
    val noted = remember(j) { dev.nori.music.ffi.jamNote(j) != null }
    if (j.pending.isEmpty() && j.knocking.isEmpty() && !noted) return
    val vm: RemoteViewModel = viewModel()
    val look = LocalLook.current
    val ink = ColorProducer { look.color(CoverLook.ON) }
    val quiet = ColorProducer { look.color(CoverLook.ON_VARIANT) }
    Column(Modifier.fillMaxWidth().padding(bottom = 6.dp)) {
        JamNoteLine(j, quiet)
        Knocking(j, ink, vm)
        if (j.pending.isNotEmpty()) Caption(words(R.string.jam_requests), Modifier.padding(top = 4.dp, bottom = 2.dp))
        Column(Modifier.sharesRoom()) {
            j.pending.forEach { p -> key(p.request) { Request(p, cover(p.song.coverArt), decides = true, ink, quiet, vm) } }
        }
    }
}

/**
 * A long line of requests scrolls within its own room, and the queue under it keeps the rest: on a short screen
 * its title, its controls and the song playing, down to one request and the head of the next here. The row
 * cut at the foot goes soft while more is below, as the queue's does.
 */
@Composable
private fun Modifier.sharesRoom(): Modifier {
    val scroll = rememberScrollState()
    return layout { measurable, constraints ->
        val room = (constraints.maxHeight - QUEUE_KEEPS.roundToPx()).coerceIn(REQUESTS_LEAST.roundToPx(), REQUESTS_MOST.roundToPx())
        val p = measurable.measure(constraints.copy(minHeight = 0, maxHeight = minOf(room, constraints.maxHeight)))
        layout(p.width, p.height) { p.place(0, 0) }
    }.graphicsLayer { compositingStrategy = if (scroll.canScrollForward) CompositingStrategy.Offscreen else CompositingStrategy.Auto }
        .drawWithCache {
            val foot = Brush.verticalGradient(listOf(Color.Black, Color.Transparent), startY = size.height - 28.dp.toPx(), endY = size.height)
            onDrawWithContent {
                drawContent()
                if (scroll.canScrollForward) drawRect(foot, blendMode = BlendMode.DstIn)
            }
        }
        .verticalScroll(scroll)
}

private val QUEUE_KEEPS = 190.dp
private val REQUESTS_LEAST = 72.dp
private val REQUESTS_MOST = 232.dp

/** Guests include people only watching. The People sheet also lists the host. */
@Composable
private fun JoinedGuests(names: List<String>, quiet: ColorProducer, modifier: Modifier, ring: ColorProducer) {
    Row(modifier.padding(vertical = 4.dp), verticalAlignment = Alignment.CenterVertically) {
        Avatars(names, ring)
        LookText(
            jamListening(names.size), quiet, Modifier.padding(start = if (names.isEmpty()) 0.dp else 8.dp),
            style = MaterialTheme.typography.bodyMedium, maxLines = 1,
        )
    }
}

/** Leave the jam: the sign-out glyph, its words read aloud. */
@Composable
private fun LeaveButton(tint: ColorProducer, onClick: () -> Unit) {
    Box(Modifier.size(40.dp).clip(CircleShape).clickable(onClick = onClick), contentAlignment = Alignment.Center) {
        LookIcon(Iconoir.LogOut, words(R.string.jam_leave), Modifier.size(22.dp), tint)
    }
}

/** A jam guest whose jam is not seen (not yet, or the relay cannot be reached): Leave is always there. */
@Composable
internal fun GuestLeaveHeader() {
    val vm: RemoteViewModel = viewModel()
    val look = LocalLook.current
    val ink = ColorProducer { look.color(CoverLook.ON) }
    Row(Modifier.fillMaxWidth().padding(top = 2.dp, bottom = 6.dp).heightIn(min = 40.dp), verticalAlignment = Alignment.CenterVertically) {
        LookIcon(Iconoir.Community, null, Modifier.size(22.dp), ink)
        LookText(
            words(R.string.jam_title), ink, Modifier.weight(1f).padding(start = 8.dp),
            style = MaterialTheme.typography.titleMedium.copy(fontWeight = FontWeight.SemiBold), maxLines = 1,
        )
        LeaveButton(ink, vm::leave)
    }
}

/**
 * The jam this phone is a guest in, over the host's queue: whose it is, who joined (a tap opens People),
 * Leave, and the songs asked for here until the host decides. Drawn in the player's own colours.
 */
@Composable
internal fun GuestJamHeader(j: JamView, cover: (String?) -> String?) {
    val vm: RemoteViewModel = viewModel()
    val look = LocalLook.current
    val ink = ColorProducer { look.color(CoverLook.ON) }
    val quiet = ColorProducer { look.color(CoverLook.ON_VARIANT) }
    var people by remember { mutableStateOf(false) }
    val host = remember(j.members) { j.members.firstOrNull { it.role == Role.HOST } }
    val guests = remember(j.members) { j.members.filter { it.role != Role.HOST }.map { it.name } }
    val mine = remember(j.pending, j.you) { j.pending.filter { it.from == j.you } }
    // Who joined is known once this guest is let in; until then Leave stands by the title.
    val known = remember(j) { dev.nori.music.ffi.jamListsPeople(j) }
    Column(Modifier.fillMaxWidth().padding(bottom = 6.dp)) {
        Row(Modifier.fillMaxWidth().padding(top = 2.dp).heightIn(min = 40.dp), verticalAlignment = Alignment.CenterVertically) {
            LookIcon(Iconoir.Community, null, Modifier.size(22.dp), ink)
            LookText(
                host?.let { words(R.string.jam_of, it.name) } ?: words(R.string.jam_title), ink, Modifier.weight(1f).padding(start = 8.dp),
                style = MaterialTheme.typography.titleMedium.copy(fontWeight = FontWeight.SemiBold), maxLines = 1, overflow = TextOverflow.Ellipsis,
            )
            if (!known) LeaveButton(ink, vm::leave)
        }
        if (known) Row(Modifier.fillMaxWidth().padding(top = 8.dp), verticalAlignment = Alignment.CenterVertically) {
            JoinedGuests(guests, quiet, Modifier.weight(1f)) { look.color(CoverLook.BACKGROUND) }
            PillButton(words(R.string.jam_people), Iconoir.Community, { people = true }, prominent = false)
            LeaveButton(ink, vm::leave)
        }
        when (j.listening) {
            Listening.HOST_OFF -> R.string.jam_along_host_off
            Listening.REFUSED -> R.string.jam_along_refused
            else -> null
        }?.let { LookText(words(it), quiet, Modifier.padding(top = 8.dp), style = MaterialTheme.typography.bodyMedium) }
        JamNoteLine(j, quiet)
        Knocking(j, ink, vm)
        j.refused?.let { r ->
            Text(refusal(r), Modifier.padding(top = 8.dp), color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodyMedium)
        }
        if (mine.isNotEmpty()) {
            Caption(words(R.string.jam_yours_waiting), Modifier.padding(top = 12.dp, bottom = 2.dp))
            Column(Modifier.sharesRoom()) {
                mine.forEach { p -> key(p.request) { Request(p, cover(p.song.coverArt), decides = false, ink, quiet, vm) } }
            }
        }
    }
    PeopleSheet(people, j) { people = false }
}

/**
 * A song asked for: its cover, who asked and, for a provider's song, that accepting it downloads it to the
 * server. The host and admins ([decides]) refuse or accept it with the two discs.
 */
@Composable
private fun Request(p: Pending, coverUrl: String?, decides: Boolean, ink: ColorProducer, quiet: ColorProducer, vm: RemoteViewModel) {
    Row(Modifier.fillMaxWidth().padding(vertical = 6.dp), verticalAlignment = Alignment.CenterVertically) {
        Cover(coverUrl, 44.dp, radius = Radius.cover)
        Column(Modifier.weight(1f).padding(horizontal = 12.dp)) {
            LookText(p.song.title, ink, style = MaterialTheme.typography.bodyLarge, maxLines = 1, overflow = TextOverflow.Ellipsis)
            LookText(
                if (decides) words(R.string.jam_asked_by, p.fromName) else words(R.string.jam_waiting_for_host), quiet,
                style = MaterialTheme.typography.bodySmall, maxLines = 1, overflow = TextOverflow.Ellipsis,
            )
            if (p.provider && decides) LookText(words(R.string.jam_will_download), quiet, style = MaterialTheme.typography.bodySmall, maxLines = 2)
        }
        if (decides) {
            GlyphButton(Iconoir.Xmark, words(R.string.jam_decline)) { vm.accept(p.request, false) }
            GlyphButton(Iconoir.Check, words(R.string.jam_accept)) { vm.accept(p.request, true) }
        }
    }
}

@Composable
internal fun InviteBody(link: String) {
    val vm: RemoteViewModel = viewModel()
    LinkCode(link, words(R.string.jam_invite), remember(vm) { vm.homeOnly() })
}

@Composable
internal fun LinkCode(link: String, hint: String, homeOnly: String? = null) {
    val vm: RemoteViewModel = viewModel()
    val context = LocalContext.current
    val copied = words(R.string.jam_link_copied)
    Column(
        Modifier.fillMaxWidth().windowInsetsPadding(gestureBarRoom).padding(start = Space.gutter, end = Space.gutter, bottom = 24.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        QrPicture(link, 232.dp)
        Text(
            hint, Modifier.padding(top = 16.dp), textAlign = TextAlign.Center,
            style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        homeOnly?.let { address ->
            Text(
                words(R.string.jam_home_only, address), Modifier.padding(top = 8.dp), textAlign = TextAlign.Center,
                style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error,
            )
        }
        Text(
            link, Modifier.padding(top = 14.dp).fillMaxWidth().clip(CardShape).background(LocalLook.current.color(CoverLook.FIELD))
                .padding(horizontal = 14.dp, vertical = 10.dp),
            style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant,
            maxLines = 1, overflow = TextOverflow.MiddleEllipsis,
        )
        Row(Modifier.fillMaxWidth().padding(top = 16.dp), Arrangement.spacedBy(10.dp)) {
            PillButton(words(R.string.jam_copy_link), Iconoir.Copy, {
                context.copyPrivateLink(link, copied)
            }, Modifier.weight(1f), prominent = true)
            PillButton(words(R.string.jam_share), Iconoir.ShareIos, {
                val send = android.content.Intent(android.content.Intent.ACTION_SEND).setType("text/plain").putExtra(android.content.Intent.EXTRA_TEXT, link)
                context.startActivity(android.content.Intent.createChooser(send, null))
            }, Modifier.weight(1f))
        }
    }
}

/** Who knocks, in a sheet: with the people in the jam, and over the invite's code its host shows them. */
@Composable
internal fun Knocks(j: JamView) {
    val vm: RemoteViewModel = viewModel()
    if (remember(j) { dev.nori.music.ffi.jamAdmits(j) }) j.knocking.forEach { m ->
        key(m.id) {
            Person(m, null, words(dev.nori.music.core.R.string.jam_knocking, m.name)) {
                IconButton({ vm.admit(m.id, false) }) { Icon(Iconoir.Xmark, words(R.string.jam_decline), Modifier.size(20.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant) }
                IconButton({ vm.admit(m.id, true) }) { Icon(Iconoir.Check, words(R.string.jam_let_in), Modifier.size(20.dp), tint = MaterialTheme.colorScheme.onSurface) }
            }
        }
    }
}

@Composable
private fun roleName(role: Role): String = words(
    when (role) {
        Role.HOST -> R.string.jam_role_host
        Role.ADMIN -> R.string.jam_role_admin
        Role.GUEST -> R.string.jam_role_guest
    },
)

/**
 * Who is in the jam: the host invites more (the invite's code and link), lets guests listen along, makes a
 * guest an admin (or a guest again) and sends people out; a guest sees who is in. In the devices sheet for
 * the host, in [PeopleSheet] for a guest.
 */
@Composable
internal fun JamControls(j: JamView, onInvite: () -> Unit = {}, onSettings: () -> Unit = {}) {
    val vm: RemoteViewModel = viewModel()
    val guests = j.members.filter { it.role != Role.HOST }
    Column {
        if (j.hosting) {
            Row(Modifier.fillMaxWidth().padding(horizontal = Space.gutter, vertical = 8.dp), verticalAlignment = Alignment.CenterVertically) {
                PillButton(words(R.string.jam_invite_button), Iconoir.UserPlus, onInvite, Modifier.weight(1f), prominent = true)
                IconButton(onSettings) { Icon(Iconoir.Settings, words(R.string.settings), Modifier.size(22.dp)) }
            }
        }
        SectionTitle(words(R.string.jam_people))
        Knocks(j)
        j.members.firstOrNull { it.role == Role.HOST }?.let { h -> Person(h, if (j.hosting) words(R.string.jam_you_host) else roleName(Role.HOST)) {} }
        guests.forEach { m ->
            key(m.id) {
                val role = roleName(m.role)
                Person(m, if (m.id == j.you) words(R.string.jam_you_role, role) else role) {
                    if (j.hosting) {
                        // A key, lit while they are an admin: a tap makes them one, or a guest again.
                        val admin = m.role == Role.ADMIN
                        IconButton({ vm.promote(m.id, !admin) }) {
                            Icon(
                                Iconoir.Key, words(if (admin) R.string.jam_make_guest else R.string.jam_make_admin), Modifier.size(20.dp),
                                tint = if (admin) MaterialTheme.colorScheme.onSurface else MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                        IconButton({ vm.remove(m.id) }) {
                            Icon(Iconoir.Xmark, words(R.string.jam_send_out), Modifier.size(20.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
                        }
                    }
                }
            }
        }
        if (guests.isEmpty() && j.knocking.isEmpty() && j.hosting) {
            Text(
                words(R.string.jam_people_none), Modifier.padding(horizontal = Space.gutter, vertical = 12.dp),
                style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
    }
}

@Composable
internal fun JamSettings(j: JamView) {
    val vm: RemoteViewModel = viewModel()
    val offered by vm.remoteSongsOffered.collectAsStateWithLifecycle()
    JamChoices(
        RemoteViewModel.JamChoice(j.askFirst, j.along, j.remoteSongs, j.nearby), offered,
        vm::jamAskFirst, vm::jamAlong, vm::jamRemoteSongs, vm::jamNearby,
    )
    JamSwitch(words(R.string.jam_auto_accept), words(R.string.jam_auto_accept_line), j.autoAccept, vm::jamAutoAccept)
}

/**
 * A jam's settings, before it starts and while it runs: who can join, listening along, remote songs (only
 * on octo-fiesta, [remoteSongsOffered]) and showing it to people nearby.
 */
@Composable
internal fun JamChoices(
    choice: RemoteViewModel.JamChoice, remoteSongsOffered: Boolean,
    onAskFirst: (Boolean) -> Unit, onAlong: (Boolean) -> Unit, onRemoteSongs: (Boolean) -> Unit, onNearby: (Boolean) -> Unit,
) {
    val (askFirst, along, remoteSongs, nearby) = choice
    Column(Modifier.fillMaxWidth().padding(horizontal = Space.gutter, vertical = 12.dp)) {
        Text(words(R.string.jam_who_joins), style = MaterialTheme.typography.bodyLarge)
        ChipRow(listOf(words(R.string.jam_anyone), words(R.string.jam_ask_first)), { i -> (i == 1) == askFirst }) { i -> onAskFirst(i == 1) }
    }
    JamSwitch(words(R.string.jam_let_listen), words(R.string.jam_let_listen_line), along, onAlong)
    if (remoteSongsOffered) JamSwitch(words(R.string.jam_remote_songs), words(R.string.jam_remote_songs_line), remoteSongs, onRemoteSongs)
    JamSwitch(words(R.string.jam_nearby), words(R.string.jam_nearby_line), nearby, onNearby)
}

@Composable
private fun JamSwitch(title: String, line: String, on: Boolean, onChange: (Boolean) -> Unit) {
    Row(Modifier.fillMaxWidth().clickable { onChange(!on) }.padding(horizontal = Space.gutter, vertical = 12.dp), verticalAlignment = Alignment.CenterVertically) {
        Column(Modifier.weight(1f).padding(end = 12.dp)) {
            Text(title, style = MaterialTheme.typography.bodyLarge)
            Text(line, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
        NoriSwitch(on, null)
    }
}

/** The jam's note under its header (the core's `jam_note`), in the player's quiet ink. */
@Composable
private fun JamNoteLine(j: JamView, quiet: ColorProducer, modifier: Modifier = Modifier) {
    val note = remember(j) { dev.nori.music.ffi.jamNote(j) } ?: return
    val said = when (note) {
        is JamNote.Waiting -> words(R.string.jam_note_waiting)
        is JamNote.HostGone -> words(R.string.jam_note_host_gone)
        is JamNote.Paused -> words(R.string.jam_note_paused, note.host)
        is JamNote.RequestsOnly -> words(R.string.jam_note_requests_only)
        is JamNote.Unreachable -> words(
            when (note.why) {
                Unreachable.HOME_ONLY -> R.string.jam_note_home_only
                Unreachable.SHARING_OFF -> R.string.jam_note_sharing_off
                Unreachable.NO_ANSWER -> R.string.jam_note_no_answer
                Unreachable.SAME_NETWORK_ONLY -> R.string.jam_note_same_network_only
                Unreachable.NO_PLUGIN -> R.string.jam_note_no_plugin
            },
        )
        is JamNote.NeedsPlugin -> words(R.string.jam_note_needs_plugin, note.plugin)
    }
    LookText(said, quiet, modifier.padding(top = 8.dp), style = MaterialTheme.typography.bodyMedium)
}

/** Who knocks under Ask me first, for the host and its admins to let in or turn away. */
@Composable
private fun Knocking(j: JamView, ink: ColorProducer, vm: RemoteViewModel) {
    if (j.knocking.isEmpty() || !remember(j) { dev.nori.music.ffi.jamAdmits(j) }) return
    Column(Modifier.fillMaxWidth().padding(top = 6.dp)) {
        j.knocking.forEach { m ->
            key(m.id) {
                Row(Modifier.fillMaxWidth().padding(vertical = 6.dp), verticalAlignment = Alignment.CenterVertically) {
                    Avatar(m.name, 32.dp)
                    LookText(
                        words(dev.nori.music.core.R.string.jam_knocking, m.name), ink, Modifier.weight(1f).padding(horizontal = 12.dp),
                        style = MaterialTheme.typography.bodyLarge, maxLines = 2, overflow = TextOverflow.Ellipsis,
                    )
                    GlyphButton(Iconoir.Xmark, words(R.string.jam_decline)) { vm.admit(m.id, false) }
                    GlyphButton(Iconoir.Check, words(R.string.jam_let_in)) { vm.admit(m.id, true) }
                }
            }
        }
    }
}

/** Who is in the jam, for a guest. */
@Composable
private fun PeopleSheet(open: Boolean, j: JamView, onDismiss: () -> Unit) {
    NoriSheet(open, onDismiss) {
        Column(Modifier.verticalScroll(rememberScrollState()).windowInsetsPadding(gestureBarRoom)) { JamControls(j) }
    }
}

/** One person of the jam, [line] under their [name] or what is said of them, [actions] at the end. */
@Composable
private fun Person(m: JamMember, line: String?, name: String = m.name, actions: @Composable androidx.compose.foundation.layout.RowScope.() -> Unit) {
    Row(Modifier.fillMaxWidth().padding(start = Space.gutter, end = 8.dp, top = 8.dp, bottom = 8.dp), verticalAlignment = Alignment.CenterVertically) {
        Avatar(m.name, 40.dp)
        Column(Modifier.weight(1f).padding(horizontal = 12.dp)) {
            Text(name, style = MaterialTheme.typography.bodyLarge, maxLines = if (line == null) 2 else 1, overflow = TextOverflow.Ellipsis)
            if (line != null) Text(line, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 1)
        }
        actions()
    }
}

/** Says a jam that could not start, wherever one was started from. */
@Composable
internal fun JamFailures(actions: dev.nori.music.app.vm.ActionsViewModel) {
    val vm: RemoteViewModel = viewModel()
    LaunchedEffect(vm) {
        vm.jamFailed.collect { actions.tell(it) }
    }
}
