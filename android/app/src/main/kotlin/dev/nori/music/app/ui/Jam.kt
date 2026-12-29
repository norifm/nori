package dev.nori.music.app.ui

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.animateContentSize
import androidx.compose.animation.togetherWith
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
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ColorProducer
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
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
import dev.nori.music.ffi.JamCall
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
 * song while one is on, one row in the devices sheet (whose it is, who joined, Invite), and who asked for each song on
 * its row in the queue. Who knocks and what is asked for floats over the app (JamCalls). The invite, the people and
 * the settings are pages of the devices sheet, opened from its row. Everything is the core's (nori-core remote.rs);
 * this words and draws it.
 */

/** "Jam · 2 joined", or "Jam · No one yet". */
@Composable
internal fun jamListening(n: Int): String = if (n == 0) words(R.string.jam_no_one) else words(R.string.jam_listening, n)

/** "3 people": all of a jam, as a guest counts it, the host among them. */
@Composable
internal fun jamPeople(n: Int): String {
    val r = androidx.compose.ui.platform.LocalResources.current
    return remember(r, n) { r.getQuantityString(R.plurals.jam_people, n, n) }
}

/**
 * "Jam · 2 joined" while this phone hosts a jam, or "Jam · Filip · 3 people" in one it is a guest in; "Jam · Ana
 * wants to join" while someone waits for an answer from here.
 */
@Composable
internal fun jamLabel(jam: PlayerViewModel.JamStripState): String {
    jam.call?.let { return words(R.string.jam_strip, say.jamCall(it)) }
    if (!jam.known) return if (jam.waiting) words(R.string.jam_strip, words(R.string.jam_waiting_for_host)) else words(R.string.jam_title)
    val listening = when {
        jam.watching -> words(R.string.jam_not_playing_here)
        jam.host == null -> jamListening(jam.listening)
        else -> jamPeople(jam.listening + 1)
    }
    return if (jam.host == null) words(R.string.jam_strip, listening) else words(R.string.jam_strip_guest, jam.host, listening)
}

/**
 * The jam's button, where the output's speaker stands while a jam is on (the player's bottom row, the bar):
 * [lit] while someone listens or waits for an answer, [idle] while no one does. It opens the devices, the jam among them.
 */
@Composable
internal fun JamButton(jam: PlayerViewModel.JamStripState, size: Dp, idle: ColorProducer, lit: ColorProducer) {
    val devices = LocalDevices.current
    IconButton(devices) {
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
    Row(horizontalArrangement = Arrangement.spacedBy((-9).dp)) {
        names.take(AVATARS_SHOWN).forEach { n ->
            Box(
                Modifier.size(36.dp).drawWithCache { onDrawBehind { drawCircle(ring(), radius = size.minDimension / 2f) } },
                contentAlignment = Alignment.Center,
            ) { Avatar(n, 32.dp) }
        }
    }
}

/** How many listeners' discs the jam's row shows before it lets the count speak. */
private const val AVATARS_SHOWN = 3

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

/** A jam's name for who looks at it: "Your Jam" for its host, "Ana's Jam" for a guest once the host is known. */
@Composable
internal fun jamName(j: JamView?): String {
    if (j?.hosting == true) return words(R.string.jam_yours)
    val host = j?.members?.firstOrNull { it.role == Role.HOST } ?: return words(R.string.jam_title)
    return words(R.string.jam_of, host.name)
}

/**
 * The jam as one row in the devices sheet: who joined (or the jam's glyph), whose it is, how
 * many joined or who waits for an answer. Invite and Leave are separate actions.
 * A tap opens the jam's page. [j] is null for a guest whose jam is not seen (not yet, or the relay cannot be
 * reached): Leave is always there.
 */
@Composable
internal fun JamRow(j: JamView?, ring: ColorProducer, modifier: Modifier = Modifier, onInvite: () -> Unit, onOpen: () -> Unit) {
    val vm: RemoteViewModel = viewModel()
    val look = LocalLook.current
    val ink = ColorProducer { look.color(CoverLook.ON) }
    val quiet = ColorProducer { look.color(CoverLook.ON_VARIANT) }
    // Who joined; for a guest everyone, its host first.
    val faces = remember(j) { j?.members.orEmpty().filter { j?.hosting != true || it.role != Role.HOST }.sortedByDescending { it.role == Role.HOST }.map { it.name } }
    // Who joined is known once a guest is let in.
    val known = remember(j) { j != null && (j.hosting || dev.nori.music.ffi.jamListsPeople(j)) }
    val call = remember(j) { if (j != null && j.device == null) dev.nori.music.ffi.jamCall(j) else null }
    Row(modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
        Row(
            Modifier.weight(1f).clip(TileShape).clickable(enabled = j != null, onClick = onOpen).heightIn(min = 56.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            if (known && faces.isNotEmpty()) Avatars(faces, ring)
            else Box(Modifier.size(36.dp).clip(CircleShape).drawWithCache { onDrawBehind { drawRect(look.color(CoverLook.VEIL_13)) } }, Alignment.Center) {
                LookIcon(Iconoir.Community, null, Modifier.size(20.dp)) { look.color(CoverLook.ACCENT) }
            }
            Column(Modifier.weight(1f).padding(horizontal = 12.dp)) {
                LookText(jamName(j), ink, style = MaterialTheme.typography.bodyLarge.copy(fontWeight = FontWeight.SemiBold), maxLines = 1, overflow = TextOverflow.Ellipsis)
                if (known) LookText(j?.device?.let { words(R.string.onboard_on, it) } ?: call?.let(say::jamCall) ?: if (j?.hosting == true) jamListening(faces.size) else jamPeople(faces.size), quiet, style = MaterialTheme.typography.bodySmall, maxLines = if (call == null) 1 else 2, overflow = TextOverflow.Ellipsis)
            }
            if (j != null) LookIcon(Iconoir.NavArrowRight, null, Modifier.padding(end = 14.dp).size(19.dp), quiet)
        }
        if (j?.hosting == true) SmallPill(words(R.string.jam_invite_button), prominent = true, onInvite)
        else SmallPill(words(R.string.jam_leave), prominent = false, vm::leave)
    }
}

/** A pill that stands in a row: a [PillButton]'s colors at a row's size, with a full touch target round it. */
@Composable
private fun SmallPill(text: String, prominent: Boolean, onClick: () -> Unit) {
    val look = LocalLook.current
    Box(Modifier.heightIn(min = 48.dp).clip(PillShape).clickable(role = androidx.compose.ui.semantics.Role.Button, onClick = onClick), Alignment.Center) {
        Box(
            Modifier.heightIn(min = 36.dp).clip(PillShape)
                .drawWithCache { onDrawBehind { drawRect(look.color(if (prominent) CoverLook.PILL else CoverLook.PILL_PLATE)) } }
                .padding(horizontal = 16.dp),
            Alignment.Center,
        ) {
            LookText(text, { look.color(if (prominent) CoverLook.PILL_INK else CoverLook.TINT_INK) }, style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.SemiBold), maxLines = 1)
        }
    }
}

/**
 * Who knocks at the jam and the songs asked for, one at a time over whatever is shown, for its host (and its admins)
 * to answer. A tap opens the jam, which lists them all; left unanswered there, they wait in the devices sheet.
 */
@Composable
internal fun JamCalls(look: Look, modifier: Modifier = Modifier) {
    val vm: RemoteViewModel = viewModel()
    val player: PlayerViewModel = viewModel()
    val open = LocalJam.current
    val jam by vm.jam.collectAsStateWithLifecycle()
    val asked = jam?.asked.orEmpty()
    NoriDialog(jam?.takeIf { it.peerPrompt }, { vm.jamPeerAnswer(false) }) { j ->
        AlertCard(
            title = { Text(words(R.string.jam_peer_title)) },
            text = { Text(words(if (j.hosting) R.string.jam_peer_host else R.string.jam_peer_guest)) },
            confirmButton = { TextAction(words(R.string.jam_peer_yes), { vm.jamPeerAnswer(true) }, Modifier.testTag("jam-peer-yes")) },
            dismissButton = { TextAction(say.cancel, { vm.jamPeerAnswer(false) }) },
        )
    }
    CompositionLocalProvider(LocalLook provides look) {
        AnimatedContent(
            asked.firstOrNull(), modifier, contentAlignment = Alignment.TopCenter,
            transitionSpec = { (AppMotion.appear() togetherWith AppMotion.vanish()).using(null) }, label = "jam call",
        ) { call -> if (call != null) JamCallCard(call, asked.size - 1, { player.cover(it, CoverSize.ROW) }, open) { vm.answer(call, it) } }
    }
}

@Composable
private fun JamCallCard(call: JamCall, more: Int, cover: (String?) -> String?, onOpen: () -> Unit, answer: (Boolean) -> Unit) {
    val look = LocalLook.current
    val ink = ColorProducer { look.color(CoverLook.CHROME_CONTENT) }
    val quiet = ColorProducer { look.color(CoverLook.CHROME_CONTENT_75) }
    Row(
        Modifier.widthIn(max = 480.dp).fillMaxWidth().drawBehind {
            val round = androidx.compose.ui.geometry.CornerRadius(20.dp.toPx())
            drawRoundRect(look.color(CoverLook.SURFACE_CONTAINER), cornerRadius = round)
            drawRoundRect(look.color(CoverLook.OUTLINE_VARIANT), cornerRadius = round, style = androidx.compose.ui.graphics.drawscope.Stroke(0.5.dp.toPx()))
        }.clip(RoundedCornerShape(20.dp)).padding(6.dp).testTag("jam-call")
            // Read out as it comes up, as a snackbar is.
            .semantics { liveRegion = LiveRegionMode.Polite },
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Row(Modifier.weight(1f).clip(TileShape).clickable(onClick = onOpen).heightIn(min = 48.dp), verticalAlignment = Alignment.CenterVertically) {
            when (call) {
                is JamCall.Knock -> Avatar(call.name, 44.dp)
                is JamCall.Song -> Cover(cover(call.cover), 44.dp, radius = Radius.cover)
            }
            Column(Modifier.weight(1f).padding(horizontal = 12.dp)) {
                val title = MaterialTheme.typography.bodyLarge.copy(fontWeight = FontWeight.SemiBold)
                when (call) {
                    is JamCall.Knock -> LookText(words(dev.nori.music.core.R.string.jam_knocking, call.name), ink, style = title, maxLines = 2, overflow = TextOverflow.Ellipsis)
                    is JamCall.Song -> {
                        LookText(call.title, ink, style = title, maxLines = 1, overflow = TextOverflow.Ellipsis)
                        LookText(words(R.string.jam_asked_by, call.name), quiet, style = MaterialTheme.typography.bodySmall, maxLines = 1, overflow = TextOverflow.Ellipsis)
                        if (call.provider) LookText(words(R.string.jam_will_download), quiet, style = MaterialTheme.typography.bodySmall, maxLines = 2, overflow = TextOverflow.Ellipsis)
                    }
                }
            }
            if (more > 0) LookText("+$more", quiet, Modifier.padding(end = 4.dp), style = MaterialTheme.typography.labelLarge)
        }
        GlyphButton(Iconoir.Xmark, words(R.string.jam_decline)) { answer(false) }
        Box(
            Modifier.size(44.dp).clip(CircleShape).drawWithCache { onDrawBehind { drawRect(look.color(CoverLook.PILL)) } }
                .clickable(role = androidx.compose.ui.semantics.Role.Button) { answer(true) },
            Alignment.Center,
        ) { LookIcon(Iconoir.Check, words(if (call is JamCall.Knock) R.string.jam_let_in else R.string.jam_accept), Modifier.size(24.dp)) { look.color(CoverLook.PILL_INK) } }
    }
}

/** What there is to know of the jam under its row: why nothing sounds here, or what its guests can't do. */
@Composable
internal fun JamNotes(j: JamView, modifier: Modifier = Modifier) {
    val look = LocalLook.current
    val quiet = ColorProducer { look.color(CoverLook.ON_VARIANT) }
    val along = when (j.listening) {
        Listening.HOST_OFF -> R.string.jam_along_host_off
        Listening.REFUSED -> R.string.jam_along_refused
        else -> null
    }
    Column(modifier) {
        if (!j.hosting && along != null) LookText(words(along), quiet, Modifier.padding(vertical = 4.dp), style = MaterialTheme.typography.bodyMedium)
        JamNoteLine(j, quiet)
        if (!j.hosting) j.refused?.let { r ->
            Text(refusal(r), Modifier.padding(vertical = 4.dp), color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodyMedium)
        }
    }
}

/**
 * Who knocks, and the songs asked for: all of them for the host to answer, a guest's own until the host has.
 */
@Composable
internal fun JamWaiting(j: JamView, cover: (String?) -> String?) {
    val vm: RemoteViewModel = viewModel()
    val look = LocalLook.current
    val ink = ColorProducer { look.color(CoverLook.ON) }
    val quiet = ColorProducer { look.color(CoverLook.ON_VARIANT) }
    val asks = remember(j) { if (j.hosting) j.pending else j.pending.filter { it.from == j.you } }
    Knocking(j, ink, vm)
    if (asks.isEmpty()) return
    Caption(words(if (j.hosting) R.string.jam_requests else R.string.jam_yours_waiting), Modifier.padding(top = 8.dp, bottom = 2.dp))
    asks.forEach { p -> key(p.request) { Request(p, cover(p.song.coverArt), decides = j.hosting, ink, quiet, vm) } }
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
    val homeOnly = remember(vm) { vm.homeOnly() }
    val context = LocalContext.current
    val copied = words(R.string.jam_link_copied)
    Column(
        Modifier.fillMaxWidth().windowInsetsPadding(gestureBarRoom).padding(start = Space.gutter, end = Space.gutter, bottom = 24.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        QrPicture(link, 220.dp)
        Text(
            words(R.string.jam_invite), Modifier.padding(top = 16.dp), textAlign = TextAlign.Center,
            style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        homeOnly?.let { address ->
            Text(
                words(R.string.jam_home_only, address), Modifier.padding(top = 8.dp), textAlign = TextAlign.Center,
                style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error,
            )
        }
        Row(Modifier.fillMaxWidth().padding(top = 20.dp), Arrangement.spacedBy(10.dp)) {
            PillButton(words(R.string.jam_copy_link), Iconoir.Copy, {
                context.copyPrivateLink(link, copied)
            }, Modifier.weight(1f), prominent = true)
            PillButton(words(R.string.jam_share), Iconoir.ShareIos, {
                val send = android.content.Intent(android.content.Intent.ACTION_SEND).setType("text/plain").putExtra(android.content.Intent.EXTRA_TEXT, link)
                context.openScreen(android.content.Intent.createChooser(send, null))
            }, Modifier.weight(1f))
        }
    }
}

/** Who knocks, over the invite's code its host shows them. */
@Composable
internal fun Knocks(j: JamView) {
    val vm: RemoteViewModel = viewModel()
    val look = LocalLook.current
    Column(Modifier.padding(horizontal = Space.gutter)) { Knocking(j, { look.color(CoverLook.ON) }, vm) }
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
 * The jam's page of the devices sheet, as Spotify's Jam opens: who and what waits, who is in (the host makes them
 * admins, or sends them out), the settings, and ending it. A guest sees who is in, and leaves.
 */
@Composable
internal fun JamBody(j: JamView, cover: (String?) -> String?, onInvite: () -> Unit, onGone: () -> Unit) {
    val vm: RemoteViewModel = viewModel()
    val guests = j.members.filter { it.role != Role.HOST }
    Column(Modifier.fillMaxWidth().animateContentSize(AppMotion.settle())) {
        JamNotes(j, Modifier.padding(horizontal = Space.gutter))
        val waiting = j.pending.any { j.hosting || it.from == j.you } || j.knocking.isNotEmpty() && remember(j) { dev.nori.music.ffi.jamAdmits(j) }
        if (waiting) {
            Column(Modifier.padding(horizontal = Space.gutter)) { JamWaiting(j, cover) }
            Caption(words(R.string.jam_in), Modifier.padding(start = Space.gutter, end = Space.gutter, top = 20.dp, bottom = 2.dp))
        }
        j.members.firstOrNull { it.role == Role.HOST }?.let { h -> Person(h, if (j.hosting) words(R.string.jam_you_host) else roleName(Role.HOST)) {} }
        guests.forEach { m ->
            key(m.id) {
                val role = roleName(m.role)
                Person(m, if (m.id == j.you) words(R.string.jam_you_role, role) else role) {
                    if (j.hosting) {
                        // A key, lit while they are an admin: a tap makes them one, or a guest again.
                        val admin = m.role == Role.ADMIN
                        GlyphButton(Iconoir.Key, words(if (admin) R.string.jam_make_guest else R.string.jam_make_admin), lit = admin, quiet = !admin, iconSize = 20.dp) { vm.promote(m.id, !admin) }
                        GlyphButton(Iconoir.Xmark, words(R.string.jam_send_out), quiet = true, iconSize = 20.dp) { vm.remove(m.id) }
                    }
                }
            }
        }
        if (j.hosting && guests.isEmpty()) Row(
            Modifier.fillMaxWidth().padding(horizontal = Space.gutter, vertical = 4.dp), verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(words(R.string.jam_people_none), Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
            SmallPill(words(R.string.jam_invite_button), prominent = true, onInvite)
        }
        if (j.hosting) JamSettings(j)
        TextAction(
            words(if (j.hosting) R.string.jam_end else R.string.jam_leave_long),
            { onGone(); if (j.hosting) vm.jamEnd() else vm.leave() },
            Modifier.align(Alignment.CenterHorizontally).padding(vertical = 8.dp), destructive = true,
        )
    }
}

@Composable
private fun JamSettings(j: JamView) {
    val vm: RemoteViewModel = viewModel()
    val offered by vm.remoteSongsOffered.collectAsStateWithLifecycle()
    JamChoices(
        RemoteViewModel.JamChoice(j.askFirst, j.along, j.remoteSongs, j.nearby), offered,
        vm::jamAskFirst, vm::jamAlong, vm::jamRemoteSongs, vm::jamNearby,
        // Accepting by itself is offered once there is a jam to ask in.
        autoAccept = j.autoAccept, onAutoAccept = vm::jamAutoAccept,
    )
}

/** A jam's settings on one plate, the same before it starts and while it is on. */
@Composable
internal fun JamChoices(
    choice: RemoteViewModel.JamChoice, remoteSongsOffered: Boolean,
    onAskFirst: (Boolean) -> Unit, onAlong: (Boolean) -> Unit, onRemoteSongs: (Boolean) -> Unit, onNearby: (Boolean) -> Unit,
    autoAccept: Boolean = false, onAutoAccept: ((Boolean) -> Unit)? = null, onPeer: ((Boolean) -> Unit)? = null,
) {
    val (askFirst, along, remoteSongs, nearby) = choice
    GroupCard {
        Column(Modifier.fillMaxWidth().padding(horizontal = GROUP_INSET, vertical = 12.dp)) {
            Text(words(R.string.jam_who_joins), style = MaterialTheme.typography.bodyLarge)
            ChipRow(listOf(words(R.string.jam_anyone), words(R.string.jam_ask_first)), { i -> (i == 1) == askFirst }) { i -> onAskFirst(i == 1) }
        }
        Hairline(startIndent = GROUP_INSET)
        JamSwitch(words(R.string.jam_let_listen), words(R.string.jam_let_listen_line), along, onChange = onAlong)
        if (along && onPeer != null) {
            Column(Modifier.fillMaxWidth().padding(horizontal = GROUP_INSET, vertical = 12.dp)) {
                Text(words(R.string.jam_transport), style = MaterialTheme.typography.bodyLarge)
                ChipRow(listOf(words(R.string.jam_auto), words(R.string.jam_no_peer)), { i -> (i == 0) == choice.peer }) { i -> onPeer(i == 0) }
            }
            Hairline(startIndent = GROUP_INSET)
        }
        if (remoteSongsOffered) JamSwitch(words(R.string.jam_remote_songs), words(R.string.jam_remote_songs_line), remoteSongs, onChange = onRemoteSongs)
        JamSwitch(words(R.string.jam_nearby), words(R.string.jam_nearby_line), nearby, divider = onAutoAccept != null, onChange = onNearby)
        if (onAutoAccept != null) JamSwitch(words(R.string.jam_auto_accept), words(R.string.jam_auto_accept_line), autoAccept, divider = false, onChange = onAutoAccept)
    }
}

@Composable
private fun JamSwitch(title: String, line: String, on: Boolean, divider: Boolean = true, onChange: (Boolean) -> Unit) =
    GroupRow(title, { onChange(!on) }, subtitle = line, divider = divider, wrapTitle = true, trailing = { NoriSwitch(on, null) })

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
    LookText(said, quiet, modifier.padding(vertical = 4.dp), style = MaterialTheme.typography.bodyMedium)
}

/** Who knocks under Ask me first, for the host and its admins to let in or turn away. */
@Composable
private fun Knocking(j: JamView, ink: ColorProducer, vm: RemoteViewModel) {
    if (j.knocking.isEmpty() || !remember(j) { dev.nori.music.ffi.jamAdmits(j) }) return
    Column(Modifier.fillMaxWidth()) {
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
