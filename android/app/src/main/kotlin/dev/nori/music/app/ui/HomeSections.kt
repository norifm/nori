package dev.nori.music.app.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import dev.nori.music.app.vm.SettingsViewModel
import dev.nori.music.ffi.settings.HomeEdit
import dev.nori.music.ffi.settings.HomeKind
import dev.nori.music.ffi.settings.HomeSection
import dev.nori.music.ffi.settings.HomeSize

/** What the sections of the open profile's Home are called: a playlist's by its name, once the core has it. */
@Composable
private fun rememberSectionTitles(settings: SettingsViewModel, sections: List<HomeSection>): (HomeKind) -> String {
    val names by produceState<Map<HomeKind, String?>>(emptyMap(), sections) {
        value = sections.map { it.kind }.zip(settings.homeSectionNames(sections)).toMap()
    }
    return { kind -> say.homeKind(kind, names[kind]) }
}

/**
 * Which sections the open profile's Home has, their order, and adding one (Settings, Appearance). In the sheet
 * [onClose] closes, which opening a section's page does first.
 */
@Composable
fun HomeSections(settings: SettingsViewModel, onClose: (() -> Unit)? = null) {
    val prefs by settings.prefs.collectAsStateWithLifecycle()
    val sections = remember(prefs) { dev.nori.music.ffi.settings.homeSectionsIn(prefs, prefs.activeServerId) }
    val title = rememberSectionTitles(settings, sections)
    val nav = LocalNav.current
    var adding by remember { mutableStateOf(false) }
    // Which are left out, and where one shown goes, are the core's (`home_edited`).
    RowEditor(
        say.homeSectionsTitle, sections.map { it.kind }, dev.nori.music.ffi.settings.homeSectionsHidden(sections),
        key = { it.toString() }, label = title,
        onToggle = { kind, on -> settings.editHome(if (on) HomeEdit.Add(kind) else HomeEdit.Remove(kind)) },
        onMove = { from, to -> settings.editHome(HomeEdit.Place(sections[from].kind, sections[to].kind)) },
        onOpen = { at -> onClose?.invoke(); nav.homeSection(at) },
        inSheet = onClose != null,
        footer = {
            val room = dev.nori.music.ffi.settings.homeHasRoom(sections)
            GroupRow(say.addSection, onClick = if (room) ({ adding = true }) else null, subtitle = if (room) null else say.sectionsFull, icon = Iconoir.Plus, divider = false)
        },
    )
    AddSectionSheet(settings, adding) { adding = false }
}

/** Home's sections arranged from Home: Settings' page of them in a sheet, each change made as it is touched. */
@Composable
fun HomeSectionsSheet(settings: SettingsViewModel, open: Boolean, onDismiss: () -> Unit) {
    NoriSheet(open, onDismiss) { HomeSections(settings, onDismiss) }
}

/** One section of the open profile's Home: its layout and size, and taking it off. */
@Composable
fun HomeSectionPage(settings: SettingsViewModel, index: Int) {
    val prefs by settings.prefs.collectAsStateWithLifecycle()
    val sections = remember(prefs) { dev.nori.music.ffi.settings.homeSectionsIn(prefs, prefs.activeServerId) }
    val title = rememberSectionTitles(settings, sections)
    val nav = LocalNav.current
    val section = sections.getOrNull(index)
    Column(Modifier.fillMaxSize()) {
        LargeTitle(section?.let { title(it.kind) }.orEmpty())
        if (section == null) return@Column
        Column(Modifier.verticalScroll(rememberScrollState()).padding(bottom = LocalChromeInset.current)) {
            SectionControls(section, settings::editHome)
            GroupCard(Modifier.padding(top = 24.dp)) {
                GroupRow(say.removeSection, onClick = { settings.editHome(HomeEdit.Remove(section.kind)); nav.back() }, divider = false)
            }
        }
    }
}

/** A section's layout and size as chips, each lit while it is the section's. */
@Composable
internal fun SectionControls(section: HomeSection, edit: (HomeEdit) -> Unit) {
    GroupLabel(say.sectionLayout)
    Row(Modifier.padding(horizontal = Space.gutter), Arrangement.spacedBy(8.dp)) {
        for (layout in dev.nori.music.ffi.settings.homeLayouts(section.kind)) Chip(say.homeLayout(layout), layout == section.layout) { edit(HomeEdit.Layout(section.kind, layout)) }
    }
    GroupLabel(say.sectionSize)
    Row(Modifier.padding(horizontal = Space.gutter), Arrangement.spacedBy(8.dp)) {
        for (size in HomeSize.entries) Chip(dev.nori.music.ffi.settings.homeSizeCount(size).toString(), size == section.size) { edit(HomeEdit.Size(section.kind, size)) }
    }
}

/**
 * The menu of a section's title on Home: move it up or down, its layout and size, hide it. [first] and [last]
 * are whether it already stands there among the sections Home shows.
 */
@Composable
fun SectionMenu(section: HomeSection?, title: String, first: Boolean, last: Boolean, settings: SettingsViewModel, onMove: (up: Boolean) -> Unit, onDismiss: () -> Unit) {
    NoriSheet(section != null, onDismiss) {
        val s = section ?: return@NoriSheet
        SheetTitle(title)
        if (!first || !last) GroupCard {
            if (!first) GroupRow(say.moveUp, onClick = { onMove(true); onDismiss() }, icon = Iconoir.NavArrowUp, divider = !last)
            if (!last) GroupRow(say.moveDown, onClick = { onMove(false); onDismiss() }, icon = Iconoir.NavArrowDown, divider = false)
        }
        // The chips are the section's now, so they follow a change made here as it is made.
        val prefs by settings.prefs.collectAsStateWithLifecycle()
        val now = remember(prefs, s) { dev.nori.music.ffi.settings.homeSectionsIn(prefs, prefs.activeServerId).firstOrNull { it.kind == s.kind } ?: s }
        SectionControls(now, settings::editHome)
        GroupCard(Modifier.padding(top = 12.dp)) {
            GroupRow(say.hideSection, onClick = { settings.editHome(HomeEdit.Remove(s.kind)); onDismiss() }, divider = false)
        }
        Spacer(Modifier.padding(bottom = 16.dp))
    }
}

/** Which kind of section to add to Home, then the playlist, genre or decade it is of. */
@Composable
private fun AddSectionSheet(settings: SettingsViewModel, open: Boolean, onDismiss: () -> Unit) {
    var choosing by remember(open) { mutableStateOf<Choice?>(null) }
    val additions by produceState<dev.nori.music.ffi.HomeAdditions?>(null, open) { value = if (open) settings.homeAdditions() else null }
    val add = { kind: HomeKind -> settings.editHome(HomeEdit.Add(kind)); onDismiss() }
    NoriSheet(open && additions != null, onDismiss) {
        val found = additions ?: return@NoriSheet
        val step = choosing
        Row(Modifier.fillMaxWidth().padding(start = Space.gutter, end = Space.tight, bottom = 12.dp), verticalAlignment = Alignment.CenterVertically) {
            if (step != null) {
                GlyphButton(Iconoir.NavArrowLeft, say.setupBack, onClick = { choosing = null })
                Spacer(Modifier.width(4.dp))
            }
            Text(
                when (step) {
                    Choice.PLAYLIST -> say.playlist
                    Choice.GENRE -> say.filterGenre
                    Choice.DECADE -> say.sectionDecade
                    null -> say.addSection
                },
                style = MaterialTheme.typography.titleMedium, modifier = Modifier.weight(1f),
            )
            if (step == null) TextAction(say.done, onDismiss)
        }
        Column(Modifier.verticalScroll(rememberScrollState())) {
            when (step) {
                null -> GroupCard(Modifier.padding(horizontal = Space.gutter)) {
                    val kinds = found.kinds
                    val choices = listOf(
                        Choice.PLAYLIST to found.playlists.isNotEmpty(),
                        Choice.GENRE to found.genres.isNotEmpty(),
                        Choice.DECADE to found.decades.isNotEmpty(),
                    ).filter { it.second }.map { it.first }
                    kinds.forEachIndexed { i, kind -> GroupRow(say.homeKind(kind), onClick = { add(kind) }, divider = i < kinds.lastIndex || choices.isNotEmpty()) }
                    choices.forEachIndexed { i, c ->
                        GroupRow(
                            when (c) { Choice.PLAYLIST -> say.playlist; Choice.GENRE -> say.filterGenre; Choice.DECADE -> say.sectionDecade },
                            onClick = { choosing = c }, chevron = true, divider = i < choices.lastIndex,
                        )
                    }
                }
                Choice.PLAYLIST -> GroupCard(Modifier.padding(horizontal = Space.gutter)) {
                    found.playlists.forEachIndexed { i, p ->
                        GroupRow(p.name, onClick = { settings.update { it -> dev.nori.music.ffi.library.playlistPinSet(it, p, dev.nori.music.ffi.settings.serverDb(it.activeServerId), true) ?: it }; onDismiss() }, divider = i < found.playlists.lastIndex)
                    }
                }
                Choice.GENRE -> GroupCard(Modifier.padding(horizontal = Space.gutter)) {
                    found.genres.forEachIndexed { i, name -> GroupRow(name, onClick = { add(HomeKind.Genre(name)) }, divider = i < found.genres.lastIndex) }
                }
                Choice.DECADE -> GroupCard(Modifier.padding(horizontal = Space.gutter)) {
                    found.decades.forEachIndexed { i, start -> GroupRow(say.decade(start.toInt()), onClick = { add(HomeKind.Decade(start)) }, divider = i < found.decades.lastIndex) }
                }
            }
        }
    }
}

private enum class Choice { PLAYLIST, GENRE, DECADE }
