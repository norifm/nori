package dev.nori.music.app.ui

import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.heightIn
import androidx.compose.ui.layout.layout
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.wrapContentSize
import androidx.compose.foundation.lazy.grid.GridItemSpan
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.Crossfade
import androidx.compose.ui.platform.testTag
import dev.nori.music.downloads.DownloadPhase
import dev.nori.music.downloads.processing
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.sp
import androidx.compose.ui.draw.clip
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.rememberLazyGridState
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import dev.nori.music.app.vm.ActionsViewModel
import dev.nori.music.app.vm.AlbumsViewModel
import dev.nori.music.app.vm.ArtistsViewModel
import dev.nori.music.app.vm.DecadesViewModel
import dev.nori.music.app.vm.FolderViewModel
import dev.nori.music.ffi.LibraryWait
import dev.nori.music.ffi.library.FolderSort
import dev.nori.music.ffi.model.OriginKind
import dev.nori.music.app.vm.FoldersViewModel
import dev.nori.music.app.vm.LibraryAllViewModel
import dev.nori.music.app.vm.emptyLibraryFilter
import dev.nori.music.ffi.model.Artist
import dev.nori.music.ffi.settings.LibrarySection
import dev.nori.music.ffi.library.LibraryFacets
import dev.nori.music.ffi.library.LibraryShelfItems
import dev.nori.music.ffi.library.LibraryFilter
import dev.nori.music.ffi.library.SortDirection
import dev.nori.music.ffi.library.libraryFacetsEmpty
import dev.nori.music.ffi.library.libraryFilterEmpty
import androidx.compose.foundation.layout.RowScope
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.LocalMinimumInteractiveComponentSize
import androidx.compose.material3.Surface
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.unit.Dp
import dev.nori.music.app.vm.SongSort
import dev.nori.music.app.vm.SongsViewModel
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.runtime.snapshotFlow
import kotlinx.coroutines.flow.drop
import dev.nori.music.app.vm.GenresViewModel
import dev.nori.music.app.vm.Load
import dev.nori.music.app.vm.PlaylistsViewModel
import dev.nori.music.app.vm.RadioViewModel
import dev.nori.music.playback.RADIO_PREFIX
import dev.nori.music.app.vm.StarredViewModel
import dev.nori.music.data.key

/** The gap between the library's stacked parts: the strip of sections, the bar of a list, the list. */
private val LIST_GAP = 10.dp

private enum class FilterField { FAVORITES, GENRE, YEAR, GROUPING, MOOD, RELEASE_TYPE, COMPILATION }

/** The filters on, a removable chip each: the favorites alone where [favorites], then [f]'s. */
private fun filterChips(f: LibraryFilter, favorites: Boolean, say: Say): List<Pair<FilterField, String>> = buildList {
    if (favorites) add(FilterField.FAVORITES to say.starredFavourites)
    f.genre?.let { add(FilterField.GENRE to it) }
    if (f.yearFrom > 0u) add(FilterField.YEAR to if (f.yearTo > f.yearFrom) "${f.yearFrom}–${f.yearTo}" else "${f.yearFrom}")
    f.grouping?.let { add(FilterField.GROUPING to it) }
    f.mood?.let { add(FilterField.MOOD to it) }
    f.releaseType?.let { add(FilterField.RELEASE_TYPE to it) }
    f.compilation?.let { add(FilterField.COMPILATION to if (it) say.filterCompilations else say.filterNotCompilations) }
}

/** The places in [all] of the rows whose [words] [find] keeps (the core's `TextIndex`), all of them while it is empty. */
@Composable
private fun <T> found(all: List<T>, find: String, words: (T) -> List<String>): List<T> {
    // Only once something is typed: a list read in pages is another list with each page, and its text would
    // go over to the core again for every one of them.
    if (find.isBlank()) return all
    val index = remember(all) { dev.nori.music.ffi.library.TextIndex(all.map(words)) }
    return remember(index, find) { index.view(find).rows.map { all[it.toInt()] } }
}

/**
 * A list bar's row: its [pills], then Find at the row's end ([find], none without). Pressed, the field grows out
 * of it over the pills, which fade aside, and the glyph becomes the one that closes it; typed into, it stays open.
 */
@Composable
private fun FindRow(find: String?, onFind: (String) -> Unit, pills: @Composable RowScope.() -> Unit) {
    var finding by rememberSaveable { mutableStateOf(false) }
    val open = find != null && (finding || find.isNotEmpty())
    val opening by animateFloatAsState(if (open) 1f else 0f, AppMotion.move(), label = "find")
    // As tall as its pills: the glyphs' touch targets reach past the row rather than pushing the pills down.
    Row(Modifier.fillMaxWidth().height(34.dp).padding(start = Space.gutter - BarInset, end = Space.tight), verticalAlignment = Alignment.CenterVertically) {
        Box(Modifier.weight(1f).height(34.dp), contentAlignment = Alignment.CenterStart) {
            if (opening < 1f) Row(
                Modifier.fillMaxWidth().graphicsLayer { alpha = 1f - opening; translationX = -opening * 24.dp.toPx() },
                verticalAlignment = Alignment.CenterVertically, content = pills,
            )
            if (find != null && opening > 0f) SearchField(
                find, onFind, say.find, compact = true, autofocus = true,
                modifier = Modifier.align(Alignment.CenterEnd).padding(start = BarInset)
                    .layout { measurable, constraints ->
                        val width = (constraints.maxWidth * (0.12f + 0.88f * opening)).toInt()
                        val placeable = measurable.measure(constraints.copy(minWidth = width, maxWidth = width))
                        layout(constraints.maxWidth, placeable.height) { placeable.place(constraints.maxWidth - width, 0) }
                    }
                    .graphicsLayer { alpha = (opening * 2f).coerceAtMost(1f) },
            )
        }
        if (find != null) Crossfade(open, label = "find glyph", animationSpec = AppMotion.fadeIn()) { closing ->
            if (closing) GlyphButton(Iconoir.Xmark, say.close, Modifier.wrapContentSize(unbounded = true)) { onFind(""); finding = false }
            else GlyphButton(Iconoir.Search, say.find, Modifier.wrapContentSize(unbounded = true), iconSize = 22.dp) { finding = true }
        }
    }
}

/** A list's bar of its Find alone, for a list with no order to choose. */
@Composable
private fun FindBar(find: String, onFind: (String) -> Unit) {
    FindRow(find, onFind) {}
    Spacer(Modifier.height(LIST_GAP))
}

private fun emptyLibraryFacets() = LibraryFacets(emptyList(), emptyList(), emptyList(), emptyList(), emptyList(), false)

private fun removeFilterField(f: LibraryFilter, field: FilterField): LibraryFilter = when (field) {
    FilterField.FAVORITES -> f
    FilterField.GENRE -> f.copy(genre = null)
    FilterField.YEAR -> f.copy(yearFrom = 0u, yearTo = 0u)
    FilterField.GROUPING -> f.copy(grouping = null)
    FilterField.MOOD -> f.copy(mood = null)
    FilterField.RELEASE_TYPE -> f.copy(releaseType = null)
    FilterField.COMPILATION -> f.copy(compilation = null)
}

/**
 * A long list's bar, pinned over it: its [OrderPill]; the Filter (Favorites and the metadata, [metaOffered]) with
 * a removable chip for each filter on ([metaChips]); Shuffle ([shuffle], the account's own library only); and Find
 * at the row's end ([find], see [FindRow]).
 */
@Composable
private fun ListBar(
    orders: List<String>, chosen: Int, direction: SortDirection, onOrder: (Int) -> Unit,
    shuffle: (() -> Unit)?,
    bottomGap: Dp = LIST_GAP,
    metaOffered: Boolean = false,
    metaChips: List<Pair<FilterField, String>> = emptyList(),
    onMetaOpen: () -> Unit = {},
    onMetaRemove: (FilterField) -> Unit = {},
    find: String? = null,
    onFind: (String) -> Unit = {},
) {
    val scheme = MaterialTheme.colorScheme
    Column(Modifier.fillMaxWidth().padding(bottom = bottomGap)) {
        FindRow(find, onFind) {
            OrderPill(orders, chosen, direction, onOrder)
            if (metaOffered) {
                val active = metaChips.isNotEmpty()
                BarPill(active, onMetaOpen, Modifier.padding(start = 8.dp)) {
                    Icon(Iconoir.FilterList, null, Modifier.size(16.dp), tint = if (active) scheme.primary else LocalContentColor.current)
                    Text(say.filter, Modifier.padding(start = 6.dp), style = BAR_TEXT)
                }
            }
            Spacer(Modifier.weight(1f))
            if (shuffle != null) GlyphButton(Iconoir.Shuffle, say.shuffle, Modifier.wrapContentSize(unbounded = true), onClick = shuffle)
        }
        if (metaChips.isNotEmpty()) {
            LazyRow(
                Modifier.remoteRestores().fillMaxWidth().padding(top = 8.dp),
                contentPadding = PaddingValues(horizontal = Space.gutter - BarInset),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                items(metaChips, key = { it.first }) { (field, label) ->
                    BarPill(true, { onMetaRemove(field) }) {
                        if (field == FilterField.FAVORITES) Icon(Kanji.Sealed, null, Modifier.padding(end = 6.dp).size(16.dp), tint = scheme.primary)
                        Text(label, style = BAR_TEXT)
                        Icon(Iconoir.Xmark, say.remove, Modifier.padding(start = 6.dp).size(14.dp), tint = scheme.onSurfaceVariant)
                    }
                }
            }
        }
    }
}

/** A [ListBar] with only the order and Find, for a page's list outside the Library (a playlist's songs). */
@Composable
internal fun OrderBar(orders: List<String>, chosen: Int, direction: SortDirection, onOrder: (Int) -> Unit, find: String?, onFind: (String) -> Unit) =
    ListBar(orders, chosen, direction, onOrder, shuffle = null, find = find, onFind = onFind)

/**
 * The order a list is in and which way that runs, which opens the others ([orders], [chosen] among them; the
 * chosen one again turns it around).
 */
@Composable
private fun OrderPill(orders: List<String>, chosen: Int, direction: SortDirection, onOrder: (Int) -> Unit) {
    var open by remember { mutableStateOf(false) }
    val sorted = say.sortByOrder(orders[chosen])
    Box {
        BarPill(true, { open = true }, Modifier.semantics { contentDescription = sorted }) {
            Text(orders[chosen], style = BAR_TEXT)
            when (direction) {
                SortDirection.ASCENDING -> Icon(Iconoir.ArrowUp, null, Modifier.padding(start = 4.dp).size(14.dp))
                SortDirection.DESCENDING -> Icon(Iconoir.ArrowDown, null, Modifier.padding(start = 4.dp).size(14.dp))
                SortDirection.SHUFFLED -> Unit
            }
        }
        NoriPopover(open, { open = false }) {
            orders.forEachIndexed { i, label -> PopoverItem(label, chosen = i == chosen) { onOrder(i); open = false } }
        }
    }
}

/** Two-step metadata filter sheet matching Desktop and Web: pick a facet, then a value (or Any). */
@Composable
private fun FilterSheet(
    open: Boolean,
    albums: Boolean,
    facets: LibraryFacets?,
    filter: LibraryFilter,
    onChange: (LibraryFilter) -> Unit,
    onClear: () -> Unit,
    onDismiss: () -> Unit,
    favorites: Boolean?,
    onFavorites: (Boolean) -> Unit,
) {
    var picking by remember(open) { mutableStateOf<FilterField?>(null) }
    val scheme = MaterialTheme.colorScheme
    NoriSheet(open && (facets != null || favorites != null), onDismiss) {
        val f = facets ?: emptyLibraryFacets()
        val field = picking
        val title = when (field) {
            FilterField.FAVORITES -> say.starredFavourites
            FilterField.GENRE -> say.filterGenre
            FilterField.YEAR -> say.filterYear
            FilterField.GROUPING -> say.filterGrouping
            FilterField.MOOD -> say.filterMood
            FilterField.RELEASE_TYPE -> say.filterReleaseType
            FilterField.COMPILATION -> say.filterCompilation
            null -> if (albums) say.filterAlbums else say.filterSongs
        }
        Row(Modifier.fillMaxWidth().padding(start = Space.gutter, end = Space.tight, bottom = 12.dp), verticalAlignment = Alignment.CenterVertically) {
            if (field != null) {
                GlyphButton(Iconoir.NavArrowLeft, say.setupBack, onClick = { picking = null })
                Spacer(Modifier.width(4.dp))
            }
            Text(title, style = MaterialTheme.typography.titleMedium, modifier = Modifier.weight(1f))
            if (field == null && (!libraryFilterEmpty(filter) || favorites == true)) TextAction(say.clear, { onClear(); onFavorites(false) })
            if (field == null) TextAction(say.done, onDismiss)
        }
        if (field == null) {
            val rows = buildList {
                if (f.genres.isNotEmpty() || filter.genre != null) add(Triple(FilterField.GENRE, say.filterGenre, filter.genre))
                if (f.years.isNotEmpty() || filter.yearFrom > 0u) add(Triple(FilterField.YEAR, say.filterYear, filter.yearFrom.takeIf { it > 0u }?.toString()))
                if (f.groupings.isNotEmpty() || filter.grouping != null) add(Triple(FilterField.GROUPING, say.filterGrouping, filter.grouping))
                if (f.moods.isNotEmpty() || filter.mood != null) add(Triple(FilterField.MOOD, say.filterMood, filter.mood))
                if (albums && (f.releaseTypes.isNotEmpty() || filter.releaseType != null)) add(Triple(FilterField.RELEASE_TYPE, say.filterReleaseType, filter.releaseType))
                if (albums && (f.hasCompilations || filter.compilation != null)) {
                    add(Triple(FilterField.COMPILATION, say.filterCompilation, filter.compilation?.let { if (it) say.filterCompilations else say.filterNotCompilations }))
                }
            }
            // Favorites alone is a switch over whatever else is picked, where the profile keeps them.
            if (favorites != null) GroupCard(Modifier.padding(horizontal = Space.gutter).padding(bottom = if (rows.isEmpty()) 0.dp else 12.dp)) {
                GroupRow(
                    say.starredFavourites, { onFavorites(!favorites) }, icon = if (favorites) Kanji.Sealed else Kanji.Seal, divider = false,
                    trailing = { NoriSwitch(favorites, onFavorites) },
                )
            }
            if (rows.isNotEmpty()) GroupCard(Modifier.padding(horizontal = Space.gutter)) {
                rows.forEachIndexed { i, (fld, label, current) ->
                    GroupRow(
                        title = label,
                        onClick = { picking = fld },
                        chevron = true,
                        divider = i < rows.lastIndex,
                        trailing = {
                            Text(
                                current ?: say.filterAny,
                                Modifier.padding(start = 10.dp),
                                style = MaterialTheme.typography.bodyMedium.copy(fontSize = 13.5.sp, fontWeight = if (current != null) FontWeight.Medium else FontWeight.Normal),
                                color = if (current != null) scheme.primary else scheme.onSurfaceVariant,
                                maxLines = 1,
                            )
                        },
                    )
                }
            }
        } else {
            val choices: List<Triple<String, String, Boolean>> = when (field) {
                FilterField.GENRE -> listOf(Triple("", say.filterAny, filter.genre == null)) + f.genres.map { Triple(it, it, filter.genre == it) }
                FilterField.YEAR -> listOf(Triple("", say.filterAny, filter.yearFrom == 0u)) + f.years.map { Triple("$it", "$it", filter.yearFrom == it && filter.yearTo == it) }
                FilterField.GROUPING -> listOf(Triple("", say.filterAny, filter.grouping == null)) + f.groupings.map { Triple(it, it, filter.grouping == it) }
                FilterField.MOOD -> listOf(Triple("", say.filterAny, filter.mood == null)) + f.moods.map { Triple(it, it, filter.mood == it) }
                FilterField.RELEASE_TYPE -> listOf(Triple("", say.filterAny, filter.releaseType == null)) + f.releaseTypes.map { Triple(it, it, filter.releaseType == it) }
                FilterField.COMPILATION -> listOf(
                    Triple("", say.filterAny, filter.compilation == null),
                    Triple("1", say.filterCompilations, filter.compilation == true),
                    Triple("0", say.filterNotCompilations, filter.compilation == false),
                )
                FilterField.FAVORITES -> emptyList()
            }
            var query by remember(open, field) { mutableStateOf("") }
            val searchable = dev.nori.music.ffi.library.filterSearchOffered(choices.size.toUInt())
            val shown = remember(choices, query, searchable) {
                if (!searchable || query.isBlank()) choices
                else choices.filter { it.first.isNotEmpty() && dev.nori.music.ffi.library.filterValueMatches(it.second, query) }
            }
            if (searchable) {
                SearchField(query, { query = it }, say.filterValues, Modifier.padding(start = Space.gutter, end = Space.gutter, bottom = 8.dp))
            }
            GroupCard(Modifier.padding(horizontal = Space.gutter)) {
                if (shown.isEmpty()) {
                    Text(
                        say.nothingMatches,
                        Modifier.padding(horizontal = 16.dp, vertical = 14.dp),
                        style = MaterialTheme.typography.bodyMedium,
                        color = scheme.onSurfaceVariant,
                    )
                } else {
                    LazyColumn(Modifier.remoteRestores().heightIn(max = 420.dp)) {
                        items(shown.size) { i ->
                            val (value, label, chosen) = shown[i]
                            GroupRow(
                                title = label,
                                onClick = {
                                    val next = if (value.isEmpty()) removeFilterField(filter, field) else when (field) {
                                        FilterField.GENRE -> filter.copy(genre = value)
                                        FilterField.YEAR -> value.toUInt().let { y -> filter.copy(yearFrom = y, yearTo = y) }
                                        FilterField.GROUPING -> filter.copy(grouping = value)
                                        FilterField.MOOD -> filter.copy(mood = value)
                                        FilterField.RELEASE_TYPE -> filter.copy(releaseType = value)
                                        FilterField.COMPILATION -> filter.copy(compilation = value == "1")
                                        FilterField.FAVORITES -> filter
                                    }
                                    onChange(next)
                                    picking = null
                                },
                                divider = i < shown.lastIndex,
                                trailing = if (chosen) ({ Icon(Iconoir.Check, null, Modifier.size(18.dp), tint = scheme.primary) }) else null,
                            )
                        }
                    }
                }
            }
        }
        Spacer(Modifier.height(16.dp))
    }
}

private val BAR_TEXT @Composable get() = MaterialTheme.typography.labelLarge.copy(fontSize = 14.sp, fontWeight = FontWeight.Medium)

// The touch area extends into the page gutter so the first label lines up with the covers.
private val BarInset = 8.dp

/** An unfilled action with stronger ink for the selected order or filter. */
@Composable
private fun BarPill(raised: Boolean, onClick: () -> Unit, modifier: Modifier = Modifier, content: @Composable RowScope.() -> Unit) {
    val scheme = MaterialTheme.colorScheme
    val press = remember { androidx.compose.foundation.interaction.MutableInteractionSource() }
    CompositionLocalProvider(LocalContentColor provides if (raised) scheme.onSurface else scheme.onSurfaceVariant) {
        Row(
            modifier
                .remoteRing(PillShape)
                .clip(PillShape)
                .focusShown(press, scheme.onSurface)
                .clickable(interactionSource = press, indication = null, role = androidx.compose.ui.semantics.Role.Button, onClick = onClick)
                .height(34.dp)
                .padding(horizontal = BarInset),
            verticalAlignment = Alignment.CenterVertically,
            content = content,
        )
    }
}

/** The album orders in a [ListBar], with Favorites and metadata filters over any of them. */
@Composable
private fun AlbumBar(vm: AlbumsViewModel, shuffle: (() -> Unit)?, find: String, onFind: (String) -> Unit) {
    val sort by vm.sort.collectAsStateWithLifecycle()
    val reversed by vm.reversed.collectAsStateWithLifecycle()
    val favorites by vm.favorites.collectAsStateWithLifecycle()
    val filter by vm.filter.collectAsStateWithLifecycle()
    val facets by vm.facets.collectAsStateWithLifecycle()
    var filterOpen by remember { mutableStateOf(false) }
    val sorts = remember { dev.nori.music.ffi.library.albumSorts() }
    val names = remember(say) { sorts.map(say::albumSort) }
    val rules = LocalRules.current
    val chips = filterChips(filter, favorites, say)
    val described = rules.indexed && (facets?.let { !libraryFacetsEmpty(it) } == true || !libraryFilterEmpty(filter))
    ListBar(
        names, sorts.indexOf(sort).coerceAtLeast(0), dev.nori.music.ffi.library.sortWay(dev.nori.music.ffi.library.albumSortDirection(sort), reversed), { vm.pick(sorts[it]) },
        shuffle.takeIf { rules.account },
        metaOffered = rules.stars || described,
        metaChips = chips,
        onMetaOpen = { filterOpen = true },
        onMetaRemove = { if (it == FilterField.FAVORITES) vm.setFavorites(false) else vm.setFilter(removeFilterField(filter, it)) },
        find = find, onFind = onFind,
    )
    FilterSheet(
        filterOpen, albums = true, facets = facets.takeIf { described }, filter = filter, onChange = vm::setFilter, onClear = vm::clearFilter, onDismiss = { filterOpen = false },
        favorites = favorites.takeIf { rules.stars }, onFavorites = vm::setFavorites,
    )
}

@Composable
internal fun LibraryWaiting(wait: LibraryWait) {
    val nav = LocalNav.current
    Column(Modifier.fillMaxWidth(), horizontalAlignment = Alignment.CenterHorizontally) {
        when (wait) {
            LibraryWait.HOST -> EmptyNote(say.jamWaitingToJoin, icon = Iconoir.Community)
            LibraryWait.OWNER -> {
                EmptyNote(say.waitingForFiles, icon = Iconoir.Computer)
                TextAction(say.pairedDevices, { nav.settingsGroup(dev.nori.music.app.vm.YOUR_DEVICES) })
            }
            LibraryWait.PROFILE -> {
                var adding by androidx.compose.runtime.saveable.rememberSaveable { mutableStateOf(false) }
                val settings: dev.nori.music.app.vm.SettingsViewModel = appViewModel()
                NoriDialog(adding, { adding = false }, DialogStyle.Page) { LoginScreen(settings) { adding = false } }
                EmptyNote(say.nothingHere, icon = Iconoir.MusicNote)
                TextAction(say.addProfile, { adding = true })
            }
        }
    }
}

/** Library shortcuts sit beside the title. Only the selected tab loads its content. */
@Composable
fun LibraryScreen(actions: ActionsViewModel) {
    val rules = LocalRules.current
    val sections = remember(rules.sections) { dev.nori.music.ffi.library.librarySectionsShown(rules.sections) }
    val tabs = remember(sections) { sections.filter { it.onLibraryPage() } }
    val nav = LocalNav.current
    val shown = nav.libraryTab?.takeIf { it in tabs } ?: tabs.firstOrNull()
    val waits by actions.libraryWaits.collectAsStateWithLifecycle()
    Column {
        LargeTitle(say.library) {
            for (place in listOf(LibrarySection.FAVOURITES, LibrarySection.DOWNLOADS, LibrarySection.HISTORY)) {
                if (place in rules.sections) GlyphButton(sectionIcon(place), say.librarySection(place), iconSize = 21.dp) { nav.librarySection(place) }
            }
        }
        waits?.let {
            LibraryWaiting(it)
            return@Column
        }
        SectionStrip(tabs.map(say::librarySection), tabs.indexOf(shown), Modifier.bleedsToEdges().padding(top = 4.dp)) {
            nav.libraryTab = tabs[it]
        }
        // A profile with no section here (a provider's, signed out) is found through search.
        if (tabs.isEmpty()) EmptyNote(say.searchIsTheWayIn, icon = Iconoir.Search)
        // A section owns its scroll and local Find even after another section has been opened.
        val sectionsState = androidx.compose.runtime.saveable.rememberSaveableStateHolder()
        if (shown != null) Crossfade(shown, animationSpec = AppMotion.fadeIn(), label = "library section") { section ->
            sectionsState.SaveableStateProvider(section.name) {
                Column {
                    // Rows already have their own inset under the tabs.
                    val startsWithRows = section == LibrarySection.RADIO
                    if (!startsWithRows) Spacer(Modifier.height(LIST_GAP))
                    when (section) {
                        LibrarySection.ALL -> All(actions, { nav.libraryTab = it })
                        LibrarySection.ALBUMS -> Albums(viewModel()) { actions.shuffleAlbums() }
                        LibrarySection.ARTISTS -> Artists()
                        LibrarySection.SONGS -> SongsScreen(actions, shuffles = true)
                        LibrarySection.PLAYLISTS -> Playlists(actions)
                        LibrarySection.GENRES -> Genres()
                        LibrarySection.DECADES -> Decades()
                        LibrarySection.FOLDERS -> Folders()
                        LibrarySection.RADIO -> Radio(actions)
                        else -> Unit
                    }
                }
            }
        }
    }
}

/** Whether the section is a tab of the Library page, rather than a place or a page of its own. */
internal fun LibrarySection.onLibraryPage(): Boolean = when (this) {
    LibrarySection.FAVOURITES, LibrarySection.DOWNLOADS, LibrarySection.HISTORY, LibrarySection.SMART -> false
    else -> true
}

/**
 * The Library's All page: a shelf for each section the profile offers (the core decides which, and in what
 * order), the head of that section in the page's one order. A shelf's title opens its section ([onOpen]),
 * which keeps its own order.
 */
@Composable
private fun All(actions: ActionsViewModel, onOpen: (LibrarySection) -> Unit, vm: LibraryAllViewModel = viewModel()) {
    val load by vm.shelves.collectAsStateWithLifecycle()
    val order by vm.order.collectAsStateWithLifecycle()
    val chosen = order.order.toInt()
    val names = remember(vm, say) { vm.sorts.map(say::librarySort) }
    ListBar(
        names, chosen, dev.nori.music.ffi.library.sortWay(dev.nori.music.ffi.library.librarySortDirection(vm.sorts[chosen]), order.reversed),
        // The first shelf heading already supplies its own top gap.
        vm::pick, shuffle = null, bottomGap = 0.dp,
    )
    LoadBox(load, sketch = { PageSketch(dev.nori.music.ffi.library.Reading.HOME) }) { (shownOrder, shelves) ->
        // Back at the top when the reordered shelves arrive, keeping the place across refreshes and stars.
        val scroll = key(shownOrder) { rememberLazyListState() }
        LazyColumn(Modifier.remoteRestores().fadesUnderTitle(scroll), scroll, contentPadding = PaddingValues(bottom = Space.gutter + LocalChromeInset.current)) {
            if (shelves.isEmpty()) item(key = "none") { EmptyNote(Note.NOTHING_KEPT) }
            shelves.forEachIndexed { i, row ->
                val section = row.section
                val title = say.librarySection(section)
                val key = "shelf-" + section.name
                val more = { onOpen(section) }
                when (val items = row.items) {
                    is LibraryShelfItems.Playlists -> playlistShelf(title, items.v, vm, section.name, key, first = i == 0, more = more, covers = row.covers)
                    is LibraryShelfItems.Albums -> shelf(title, items.v, vm, section.name, key, first = i == 0, more = more)
                    is LibraryShelfItems.Artists -> artistShelf(title, items.v, vm, key, i == 0, more)
                    is LibraryShelfItems.Songs -> songColumns(title, items.v, vm, actions, ALL_SONGS, section.name, key, first = i == 0, more = more)
                    is LibraryShelfItems.Genres -> tileShelf(title, items.v, row.covers, vm, key, i == 0, more, { it.name }) { g, mosaic, modifier ->
                        val nav = LocalNav.current
                        GenreCard(g.name, g.songCount, vm.cover(g.coverArt, CoverSize.ROW), { nav.genre(g.name) }, modifier.opensFrom("genre/${g.name}", Radius.tile), mosaic)
                    }
                    is LibraryShelfItems.Decades -> tileShelf(title, items.v, row.covers, vm, key, i == 0, more, { it.start.toInt() }) { d, mosaic, modifier ->
                        val nav = LocalNav.current
                        GenreCard(remember(d.start, say) { say.decade(d.start.toInt()) }, d.songCount, null, { nav.decade(d.start.toInt()) }, modifier.opensFrom("decade/${d.start}", Radius.tile), mosaic)
                    }
                }
            }
        }
    }
}

/** What a queue played from the All page's songs carries: a shelf of its own, not the songs list in its order. */
private val ALL_SONGS = dev.nori.music.ffi.model.PageOrigin(OriginKind.SHELF, "library-songs")

/** An artist's portrait on a shelf of the All page: Search's size, so the names under them fit. */
internal val ARTIST_PRINT = 96.dp

/** An artist [size] across: how many albums under the name; it opens its page, a long press its menu. */
@Composable
internal fun ArtistPrint(a: Artist, vm: dev.nori.music.app.vm.NoriViewModel, size: Dp, modifier: Modifier = Modifier, nameLines: Int = 2) {
    val nav = LocalNav.current
    val cardMenu = LocalCardMenu.current
    ArtistCard(
        a.name, remember(a.albumCount, say) { a.albumCount?.takeIf { it > 0u }?.let { say.albums(it.toInt()) }.orEmpty() }, vm.cover(a.coverArt, CoverSize.ROW), size,
        onClick = { nav.artist(a.id, a) }, modifier = modifier, remote = a.isExternal,
        onLongClick = { cardMenu(dev.nori.music.app.vm.CardItem.OfArtist(a)) }, mark = a.source, nameLines = nameLines, opens = "artist/${a.id}",
    )
}

/** A shelf of artists (the All page's), round as everywhere. */
internal fun androidx.compose.foundation.lazy.LazyListScope.artistShelf(
    title: String, artists: List<Artist>, vm: dev.nori.music.app.vm.NoriViewModel, key: String, first: Boolean, more: () -> Unit,
) {
    item(key = key, contentType = "artist-shelf") {
        Column(itemMotion()) {
            SectionTitle(title, onMore = more, first = first)
            LazyRow(Modifier.remoteRestores().bleedsToEdges(), rememberShelfState(artists.firstOrNull()?.rowKey), contentPadding = edgePadding(horizontal = Space.gutter), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                items(artists, key = { it.rowKey }, contentType = { "artist" }) { a -> ArtistPrint(a, vm, ARTIST_PRINT, itemMotion()) }
            }
        }
    }
}

/**
 * The All page's genres and decades: Search's genre tiles, in two rows scrolled sideways as Home's tiles are,
 * each drawn by [tile] with its mosaic (the core's [covers], in the items' order), empty where its own cover stands.
 */
private fun <T> androidx.compose.foundation.lazy.LazyListScope.tileShelf(
    title: String, items: List<T>, covers: List<List<String>>, vm: dev.nori.music.app.vm.NoriViewModel, key: String, first: Boolean, more: () -> Unit,
    id: (T) -> Any, tile: @Composable (item: T, mosaic: List<String>, modifier: Modifier) -> Unit,
) {
    item(key = key, contentType = "genre-tiles") {
        val tiles = remember(items, covers) { items.mapIndexed { i, item -> item to covers.getOrNull(i) } }
        // One row for a single tile, so the shelf below follows close.
        val rows = if (items.size < 2) 1 else 2
        Column(itemMotion()) {
            SectionTitle(title, onMore = more, first = first)
            androidx.compose.foundation.lazy.grid.LazyHorizontalGrid(
                GridCells.Fixed(rows),
                Modifier.remoteRestores().bleedsToEdges().height(GENRE_TILE * rows + GRID_GAP * (rows - 1)),
                rememberGridShelfState(items.firstOrNull()?.let(id)),
                contentPadding = edgePadding(horizontal = Space.gutter),
                horizontalArrangement = Arrangement.spacedBy(GRID_GAP),
                verticalArrangement = Arrangement.spacedBy(GRID_GAP),
            ) {
                gridItems(tiles, key = { id(it.first) }, contentType = { "genre" }) { (item, ids) -> tile(item, mosaicUrls(ids, vm), itemMotion().width(GRID_MIN)) }
            }
        }
    }
}

/** [rememberShelfState] for a shelf of tiles in rows: it stays at its start when items come in ahead of its [first]. */
@Composable
private fun rememberGridShelfState(first: Any?): androidx.compose.foundation.lazy.grid.LazyGridState {
    val state = rememberLazyGridState()
    val shown = remember { arrayOf(first) }
    if (shown[0] != first) {
        if (state.firstVisibleItemIndex == 0 && state.firstVisibleItemScrollOffset == 0) state.requestScrollToItem(0)
        shown[0] = first
    }
    return state
}

/** The narrowest a card is on a wide screen, and the gap between cards: the grid of the Albums page and of a home row's full view. */
internal val GRID_MIN = 170.dp
internal val GRID_GAP = 12.dp

/** What each section is drawn with. */
@Composable
private fun sectionIcon(s: LibrarySection): androidx.compose.ui.graphics.vector.ImageVector = when (s) {
    LibrarySection.ALBUMS -> Iconoir.CompactDisc
    LibrarySection.FAVOURITES -> Kanji.Seal
    LibrarySection.ARTISTS -> Iconoir.User
    LibrarySection.SONGS -> Iconoir.MusicNote
    LibrarySection.PLAYLISTS -> Iconoir.Playlist
    LibrarySection.SMART -> Iconoir.MagicWand
    LibrarySection.HISTORY -> Iconoir.ClockRotateRight
    LibrarySection.GENRES -> Iconoir.ViewGrid
    LibrarySection.DECADES -> Iconoir.Calendar
    LibrarySection.FOLDERS -> Iconoir.Folder
    LibrarySection.RADIO -> Iconoir.AntennaSignal
    LibrarySection.DOWNLOADS -> Iconoir.Download
    LibrarySection.ALL -> Iconoir.AlbumList
}

/** One section of the library, a page of its own. Only it is composed, so only its view model loads anything. */
@Composable
fun LibrarySectionScreen(section: LibrarySection, actions: ActionsViewModel) {
    if (section == LibrarySection.DOWNLOADS) {
        Downloads(actions)
        return
    }
    val nav = LocalNav.current
    Column {
        LargeTitle(say.librarySection(section))
        val waits by actions.libraryWaits.collectAsStateWithLifecycle()
        waits?.let {
            LibraryWaiting(it)
            return@Column
        }
        when (section) {
            LibrarySection.ALL -> All(actions, nav::librarySection)
            LibrarySection.ALBUMS -> Albums(viewModel()) { actions.shuffleAlbums() }
            LibrarySection.ARTISTS -> Artists()
            LibrarySection.SONGS -> SongsScreen(actions, shuffles = true)
            LibrarySection.PLAYLISTS -> Playlists(actions)
            LibrarySection.SMART -> SmartList()
            LibrarySection.HISTORY -> HistoryList(actions)
            LibrarySection.FAVOURITES -> Favourites(actions)
            LibrarySection.GENRES -> Genres()
            LibrarySection.DECADES -> Decades()
            LibrarySection.RADIO -> Radio(actions)
            LibrarySection.FOLDERS -> Folders()
            LibrarySection.DOWNLOADS -> Unit
        }
    }
}

/** The albums, as a grid of prints or, sorted by Artist, a shelf per artist, under their [AlbumBar]. */
@Composable
internal fun Albums(vm: AlbumsViewModel, shuffle: (() -> Unit)?) {
    val albums by vm.albums.collectAsStateWithLifecycle()
    val sort by vm.sort.collectAsStateWithLifecycle()
    val none by vm.none.collectAsStateWithLifecycle()
    val favorites by vm.favorites.collectAsStateWithLifecycle()
    val filter by vm.filter.collectAsStateWithLifecycle()
    val filtered = !libraryFilterEmpty(filter)
    val find by vm.find.collectAsStateWithLifecycle()
    val foundFor by vm.foundFor.collectAsStateWithLifecycle()
    val shown = found(albums, find) { listOf(it.name, it.artist) }
    val failed by vm.failed.collectAsStateWithLifecycle()
    Column {
        // With no albums the bar stays only for the filter that emptied the grid, so it can be turned off.
        if (!none || favorites || filtered || find.isNotBlank() || foundFor.isNotBlank()) AlbumBar(vm, shuffle, find, vm::setFind)
        if (none) return@Column if (filtered || foundFor.isNotBlank()) EmptyNote(say.nothingMatchesFilter, icon = Iconoir.FilterList) else EmptyNote(if (favorites) Note.NO_FAVOURITE_ALBUMS else Note.NO_ALBUMS)
        // Until the first page is read, the grid's places.
        LoadBox(if (albums.isEmpty()) failed ?: Load.Loading else Load.Ready(Unit), sketch = { PageSketch(dev.nori.music.ffi.library.Reading.ALBUMS) }) { AlbumGrid(vm, shown, albums.size, sort, find) }
    }
}

/** [albums]: those Find keeps of the [read] so far. */
@Composable
private fun AlbumGrid(vm: AlbumsViewModel, albums: List<dev.nori.music.ffi.model.Album>, read: Int, sort: dev.nori.music.ffi.library.AlbumSort, find: String) {
    val nav = LocalNav.current
    Column {
        if (sort == dev.nori.music.ffi.library.AlbumSort.ARTIST_ROWS) {
            ArtistRows(vm, read, find)
            return@Column
        }
        // Ask for the covers just past the fold while the ones on screen are still arriving. The first row
        // is read by a snapshot observer, not here: read in composition, it recomposed the whole grid on
        // every row scrolled.
        val list = rememberLazyGridState()
        val context = androidx.compose.ui.platform.LocalContext.current
        LaunchedEffect(list, albums) {
            // With the cards' width, which their covers fill.
            androidx.compose.runtime.snapshotFlow { list.firstVisibleItemIndex to (list.layoutInfo.visibleItemsInfo.firstOrNull()?.size?.width ?: 0) }.collect { (first, side) ->
                val from = minOf(first + 6, albums.size)
                prefetchCovers(context, albums.subList(from, minOf(from + 12, albums.size)).map { vm.cover(it.coverArt, CoverSize.CARD) }, side)
            }
        }
        // The next page a screenful before the end, from a snapshot observer rather than from item composition.
        // Looked at again with every page: one Find keeps nothing of leaves the end where it was.
        LaunchedEffect(list, albums.size, read) {
            androidx.compose.runtime.snapshotFlow { (list.layoutInfo.visibleItemsInfo.lastOrNull()?.index ?: 0) >= albums.size - 12 }.collect { if (it) vm.loadMore() }
        }
        // Two columns, counted rather than measured: an adaptive grid gave a wide phone a third column,
        // and a cover a third of the way across the screen is too small to recognise a sleeve by, which
        // is the only reason to show covers instead of a list of names.
        // On its side the cards keep about the size they have upright (a little larger than Home's shelves,
        // which is the point of a grid of covers) and the row takes as many as fit.
        val wide = LocalWide.current
        LazyVerticalGrid(if (wide) GridCells.Adaptive(GRID_MIN) else GridCells.Fixed(2), Modifier.remoteRestores().fadesUnderTitle(list), state = list, contentPadding = PaddingValues(start = Space.gutter, end = Space.gutter, bottom = Space.gutter + LocalChromeInset.current), horizontalArrangement = Arrangement.spacedBy(GRID_GAP), verticalArrangement = Arrangement.spacedBy(GRID_GAP)) {
            items(albums, key = { it.rowKey }, contentType = { "album" }) { a ->
                AlbumCard(a, vm.cover(a.coverArt, CoverSize.CARD), 132.dp, { nav.album(a.id, a) }, Modifier.fillMaxWidth(), fill = true)
            }
        }
    }
}

/** The size of an album's print on an artist's shelf: a little under Home's, so the row reads as one that scrolls. */
private val ARTIST_COVER = 112.dp

/** The albums a shelf per artist: their name and how many, then their albums. */
@Composable
private fun ArtistRows(vm: AlbumsViewModel, read: Int, find: String) {
    val all by vm.rows.collectAsStateWithLifecycle()
    val rows = found(all, find) { row -> listOf(row.first().artist) + row.map { it.name } }
    val nav = LocalNav.current
    val list = rememberLazyListState()
    LaunchedEffect(list, rows.size, read) { snapshotFlow { (list.layoutInfo.visibleItemsInfo.lastOrNull()?.index ?: 0) >= rows.size - 8 }.collect { if (it) vm.loadMore() } }
    LazyColumn(Modifier.remoteRestores().fadesUnderTitle(list), state = list, contentPadding = PaddingValues(bottom = Space.gutter + LocalChromeInset.current)) {
        items(rows, key = { it.first().rowKey }, contentType = { "artist" }) { row ->
            val first = row.first()
            val artist = first.artistId
            val cardMenu = LocalCardMenu.current
            Column(Modifier.padding(bottom = 22.dp)) {
                Row(
                    Modifier.fillMaxWidth().then(
                        if (artist != null) Modifier.combinedClickable(
                            onClick = { nav.artist(artist, Artist(artist, first.artist, null, null, null, false, isExternal = first.isExternal, source = first.source)) },
                            onLongClick = { cardMenu(dev.nori.music.app.vm.CardItem.OfArtist(Artist(artist, first.artist, first.coverArt, null, row.size.toUInt(), false, isExternal = first.isExternal, source = first.source))) },
                        ) else Modifier,
                    )
                        .padding(horizontal = Space.gutter).padding(bottom = 12.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    // The name and its count share what the chevron leaves, so the chevron keeps to the edge.
                    Row(Modifier.weight(1f), verticalAlignment = Alignment.CenterVertically) {
                        Text(
                            first.artist, Modifier.weight(1f, fill = false),
                            style = MaterialTheme.typography.bodyLarge.copy(fontSize = 17.sp, fontWeight = FontWeight.SemiBold),
                            maxLines = 1, overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis,
                        )
                        Text(
                            remember(row.size, say) { say.albums(row.size) }, Modifier.padding(start = 8.dp),
                            style = MaterialTheme.typography.bodySmall.copy(fontSize = 12.5.sp), color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 1,
                        )
                    }
                    if (artist != null) Icon(
                        Iconoir.NavArrowRight, null, Modifier.size(20.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                LazyRow(Modifier.remoteRestores().bleedsToEdges(), contentPadding = edgePadding(horizontal = Space.gutter), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                    items(row, key = { it.rowKey }, contentType = { "cover" }) { a ->
                        val cardMenu = LocalCardMenu.current
                        CoverCard(a.name, if (a.year > 0u) "${a.year}" else "", vm.cover(a.coverArt, CoverSize.CARD), ARTIST_COVER, { nav.album(a.id, a) }, itemMotion(), remote = a.isExternal, onLongClick = { cardMenu(dev.nori.music.app.vm.CardItem.OfAlbum(a)) }, mark = a.source, opens = "album/${a.id}")
                    }
                }
            }
        }
    }
}

@Composable
internal fun Artists(vm: ArtistsViewModel = viewModel()) {
    val load by vm.artists.collectAsStateWithLifecycle()
    val sort by vm.sort.collectAsStateWithLifecycle()
    val reversed by vm.reversed.collectAsStateWithLifecycle()
    val nav = LocalNav.current
    var filter by rememberSaveable { mutableStateOf("") }
    val sorts = remember { dev.nori.music.ffi.library.artistSorts() }
    val names = remember(say) { sorts.map(say::artistSort) }
    val header: @Composable () -> Unit = {
        ListBar(
            names, sorts.indexOf(sort).coerceAtLeast(0),
            dev.nori.music.ffi.library.sortWay(dev.nori.music.ffi.library.artistSortDirection(sort), reversed),
            { vm.pick(sorts[it]) },
            shuffle = null,
            find = filter, onFind = { filter = it },
        )
    }
    LoadBox(load, sketch = { PageSketch(dev.nori.music.ffi.library.Reading.ARTISTS) { header() } }) { all ->
        val artists = found(all, filter) { listOf(it.name) }
        val scroll = rememberLazyListState()
        Column {
            header()
            LazyColumn(Modifier.remoteRestores().fadesUnderTitle(scroll), scroll, contentPadding = PaddingValues(bottom = LocalChromeInset.current)) {
                if (all.isEmpty()) item { EmptyNote(Note.NO_ARTISTS) }
                else if (artists.isEmpty()) item { EmptyNote(say.nothingMatches, icon = Iconoir.Search) }
                items(artists, key = { it.rowKey }, contentType = { "artist" }) { a ->
                    val cardMenu = LocalCardMenu.current
                    Column {
                        Row(Modifier.fillMaxWidth().combinedClickable(onClick = { nav.artist(a.id, a) }, onLongClick = { cardMenu(dev.nori.music.app.vm.CardItem.OfArtist(a)) }).padding(horizontal = Space.gutter, vertical = 7.dp), verticalAlignment = Alignment.CenterVertically) {
                            Cover(vm.cover(a.coverArt, CoverSize.ROW), 48.dp, Modifier.opensFrom("artist/${a.id}", 24.dp), radius = 24.dp, mark = a.source)
                            Column(Modifier.padding(start = 12.dp)) {
                                Text(a.name, style = MaterialTheme.typography.bodyLarge)
                                a.albumCount?.let { n -> Text(remember(n, say) { say.albums(n.toInt()) }, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant) }
                            }
                        }
                        Hairline(startIndent = Space.gutter + 60.dp, endIndent = Space.gutter)
                    }
                }
            }
        }
    }
}

/**
 * Every indexed song, sorted. Reads the offline index, or the server's
 * list in its own order where the profile keeps none (a jam guest's).
 */
@Composable
fun SongsScreen(actions: ActionsViewModel, shuffles: Boolean = false, vm: SongsViewModel = viewModel()) {
    val songs by vm.songs.collectAsStateWithLifecycle()
    val sort by vm.sort.collectAsStateWithLifecycle()
    val reversed by vm.reversed.collectAsStateWithLifecycle()
    val starred by vm.starredOnly.collectAsStateWithLifecycle()
    val filter by vm.filter.collectAsStateWithLifecycle()
    val facets by vm.facets.collectAsStateWithLifecycle()
    var filterOpen by remember { mutableStateOf(false) }
    val rows = rememberSongListState(actions)
    val list = rememberLazyListState()
    // Ask for the next page a screenful before the end, from a snapshot observer rather than from inside item composition.
    LaunchedEffect(list, songs.size) { snapshotFlow { (list.layoutInfo.visibleItemsInfo.lastOrNull()?.index ?: 0) >= songs.size - 40 }.collect { if (it) vm.loadMore() } }
    val rules = LocalRules.current
    val indexed = rules.indexed
    val read by vm.read.collectAsStateWithLifecycle()
    val described = indexed && (facets?.let { !libraryFacetsEmpty(it) } == true || !libraryFilterEmpty(filter))
    val chips = filterChips(filter, starred, say)
    val find by vm.find.collectAsStateWithLifecycle()
    val foundFor by vm.foundFor.collectAsStateWithLifecycle()
    // What is found starts at its top, wherever the list was.
    LaunchedEffect(list) { snapshotFlow { foundFor }.drop(1).collect { list.scrollToItem(0) } }
    Column {
        if (indexed) ListBar(
            remember(say) { SongSort.entries.map { say.songSort(it.name) } }, sort.ordinal, dev.nori.music.ffi.library.sortWay(dev.nori.music.ffi.library.songSortDirection(sort.name), reversed), { vm.pick(SongSort.entries[it]) },
            { actions.shuffleListed(starred, vm.narrowed()) }.takeIf { shuffles && rules.account },
            metaOffered = rules.stars || described,
            metaChips = chips,
            onMetaOpen = { filterOpen = true },
            onMetaRemove = { if (it == FilterField.FAVORITES) vm.setStarredOnly(false) else vm.setFilter(removeFilterField(filter, it)) },
            find = find, onFind = vm::setFind,
        )
        FilterSheet(
            filterOpen, albums = false, facets = facets.takeIf { described }, filter = filter, onChange = vm::setFilter, onClear = vm::clearFilter, onDismiss = { filterOpen = false },
            favorites = starred.takeIf { rules.stars }, onFavorites = vm::setStarredOnly,
        )
        val sealed = rememberSealed(found(songs, find) { listOf(it.title, it.artist, it.album) }, actions)
        val failed by vm.failed.collectAsStateWithLifecycle()
        LoadBox(if (read) Load.Ready(Unit) else failed ?: Load.Loading, sketch = { PageSketch(dev.nori.music.ffi.library.Reading.SONGS) }) {
            LazyColumn(Modifier.remoteRestores().fadesUnderTitle(list), state = list, contentPadding = PaddingValues(bottom = LocalChromeInset.current)) {
                // Said once the answer to what Find holds is in, not of the songs read before it.
                if (sealed.isEmpty() && indexed && foundFor.isBlank() == find.isBlank() && (find.isBlank() || foundFor == find)) item(key = "none") {
                    if (chips.isNotEmpty() || find.isNotBlank()) EmptyNote(say.nothingMatchesFilter, icon = Iconoir.FilterList) else EmptyNote(Note.NO_INDEX)
                }
                songRows(sealed, actions, rows, cover = { vm.cover(it.coverArt, CoverSize.ROW) }, from = LIBRARY_SONGS)
            }
        }
    }
}

@Composable
private fun Decades(vm: DecadesViewModel = viewModel()) {
    val load by vm.decades.collectAsStateWithLifecycle()
    val nav = LocalNav.current
    var oldestFirst by rememberSaveable { mutableStateOf(false) }
    var find by rememberSaveable { mutableStateOf("") }
    val order = dev.nori.music.ffi.library.DecadeSort.DECADE
    BarOverList(load, {
        DirectionBar(say.decadeSort(order), !oldestFirst, { oldestFirst = !oldestFirst }, find, if (oldestFirst) say.oldestFirst else say.newestFirst) { find = it }
    }) { all ->
        // The order and what Find takes (a year, a decade or the name shown) are the core's.
        val ordered = remember(all, oldestFirst) { dev.nori.music.ffi.library.sortDecades(all, order, oldestFirst) }
        val names = remember(ordered, say) { ordered.map { say.decade(it.start.toInt()) } }
        val decades = remember(ordered, names, find) { dev.nori.music.ffi.library.matchingDecades(ordered, names, find) }
        // Back at the top when the list turns around.
        val scroll = key(oldestFirst) { rememberLazyListState() }
        LazyColumn(Modifier.remoteRestores().fadesUnderTitle(scroll), scroll, contentPadding = PaddingValues(bottom = LocalChromeInset.current)) {
            if (all.isEmpty()) item { EmptyNote(say.noDatedSongs, icon = Iconoir.Calendar) }
            else if (decades.isEmpty()) item { EmptyNote(say.nothingMatches, icon = Iconoir.Search) }
            items(decades, key = { it.start.toInt() }) { d ->
                val year = d.start.toInt()
                NavRow(remember(year, say) { say.decade(year) }, { nav.decade(year) }, trailing = "${d.songCount}", chevron = true)
            }
        }
    }
}

/**
 * A list under its [bar], which is there while the list loads too: the rows start where their placeholders
 * were, and a Find opened early stays as it is when they arrive.
 */
@Composable
private fun <T> BarOverList(load: Load<T>, bar: @Composable () -> Unit, list: @Composable (T) -> Unit) = Column {
    if (load !is Load.Failed) bar()
    LoadBox(load, sketch = { PageSketch(dev.nori.music.ffi.library.Reading.GENRES) }, content = list)
}

/** The bar of a list with one order: a tap turns it around, and [way] tells a screen reader which way it runs. */
@Composable
private fun DirectionBar(label: String, reversed: Boolean, reverse: () -> Unit, find: String, way: String? = null, onFind: (String) -> Unit) {
    val sorted = say.sortByOrder(label)
    FindRow(find, onFind) {
        BarPill(true, reverse, Modifier.semantics { contentDescription = sorted; if (way != null) stateDescription = way }) {
            Text(label, style = BAR_TEXT)
            Icon(if (reversed) Iconoir.ArrowDown else Iconoir.ArrowUp, null, Modifier.padding(start = 4.dp).size(14.dp))
        }
    }
    Spacer(Modifier.height(LIST_GAP))
}

@Composable
private fun Folders(vm: FoldersViewModel = viewModel()) {
    val load by vm.roots.collectAsStateWithLifecycle()
    val reversed by vm.reversed.collectAsStateWithLifecycle()
    var find by rememberSaveable { mutableStateOf("") }
    BarOverList(load, { DirectionBar(say.name, reversed, { vm.reversed.value = !reversed }, find) { find = it } }) { roots ->
        val scroll = rememberLazyListState()
        val folders = found(roots, find) { listOf(it.name) }
        LazyColumn(Modifier.remoteRestores().fadesUnderTitle(scroll), scroll, contentPadding = PaddingValues(bottom = LocalChromeInset.current)) {
            if (roots.isEmpty()) item { EmptyNote(say.noFolders, icon = Iconoir.Folder) }
            else if (folders.isEmpty()) item { EmptyNote(say.nothingMatches, icon = Iconoir.Search) }
            folderRows(folders)
        }
    }
}

private fun androidx.compose.foundation.lazy.LazyListScope.folderRows(folders: List<Artist>) {
    items(folders, key = { "f-" + it.rowKey }) { f ->
        val nav = LocalNav.current
        val cardMenu = LocalCardMenu.current
        NavRow(
            say.folderTitle(f.name), { nav.folder(f.id, f.source) },
            leading = { Icon(Iconoir.Folder, null, Modifier.size(20.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant) },
            chevron = true, onLongClick = { cardMenu(dev.nori.music.app.vm.CardItem.OfFolder(f)) },
        )
    }
}

/** A directory is a library list like a decade. Find narrows the visible rows only:
 * tapping a match still plays from its position in the ordered folder. */
@Composable
fun FolderScreen(id: String, source: String?, actions: ActionsViewModel, vm: FolderViewModel = viewModel()) {
    LaunchedEffect(id, source) { vm.open(id, source) }
    val load by vm.ui.collectAsStateWithLifecycle()
    val order by vm.order.collectAsStateWithLifecycle()
    val list = rememberSongListState(actions)
    val cardMenu = LocalCardMenu.current
    val from = rememberOrigin(OriginKind.FOLDER, id, source)
    val find by vm.find.collectAsStateWithLifecycle()
    LoadBox(load, sketch = { PageSketch(dev.nori.music.ffi.library.Reading.SONGS) }) { (d, folders, rows) ->
        val self = remember(d.id, d.name, source) { Artist(d.id, d.name, null, null, 0u, false, isExternal = false, source = source) }
        val menu = { cardMenu(dev.nori.music.app.vm.CardItem.OfFolder(self)) }
        val songs = rememberSealed(d.songs, actions)
        val scroll = rememberLazyListState()
        Column {
            SectionTitle(say.folderTitle(d.name), Modifier.secondaryClick(menu).pointerInput(self) {
                detectTapGestures(onLongPress = { menu() })
            })
            if (d.songs.size > 1) {
                val sort = FolderSort.entries[order.order.toInt()]
                ListBar(
                    remember(say) { FolderSort.entries.map { if (it == FolderSort.ORIGINAL) say.folderOrder else say.songSort(it.name) } },
                    sort.ordinal, dev.nori.music.ffi.library.sortWay(dev.nori.music.ffi.library.songSortDirection(sort.name), order.reversed),
                    vm::pick, shuffle = null, find = find, onFind = { vm.find.value = it },
                )
            } else if (d.folders.size > 1) {
                DirectionBar(say.name, order.reversed, { vm.pick(0) }, find) { vm.find.value = it }
            } else if (d.folders.isNotEmpty() && d.songs.isNotEmpty()) {
                FindBar(find) { vm.find.value = it }
            }
            LazyColumn(Modifier.remoteRestores().fadesUnderTitle(scroll), scroll, contentPadding = PaddingValues(bottom = LocalChromeInset.current)) {
                if (folders.isEmpty() && (rows?.size ?: songs.size) == 0) item {
                    if (find.isBlank()) EmptyNote(say.noFolders, icon = Iconoir.Folder)
                    else EmptyNote(say.nothingMatches, icon = Iconoir.Search)
                }
                folderRows(folders)
                songRows(songs, actions, list, rows = rows, cover = { vm.cover(it.coverArt, CoverSize.ROW) }, from = from)
            }
        }
    }
}

@Composable
private fun Playlists(actions: ActionsViewModel, vm: PlaylistsViewModel = viewModel()) {
    val load by vm.playlists.collectAsStateWithLifecycle()
    val sort by vm.sort.collectAsStateWithLifecycle()
    val reversed by vm.reversed.collectAsStateWithLifecycle()
    val nav = LocalNav.current
    var creating by remember { mutableStateOf(false) }
    var importing by remember { mutableStateOf(false) }
    var linking by remember { mutableStateOf(false) }
    var link by remember { mutableStateOf("") }
    val sorts = remember { dev.nori.music.ffi.library.playlistSorts() }
    val sortNames = remember(say) { sorts.map(say::playlistSort) }
    var find by rememberSaveable { mutableStateOf("") }
    // A file holding several playlists (a Spotify data export) asks which one first.
    var fileLists by remember { mutableStateOf<List<dev.nori.music.ffi.library.ImportList>?>(null) }
    val pickFile = androidx.activity.compose.rememberLauncherForActivityResult(androidx.activity.result.contract.ActivityResultContracts.OpenDocument()) { uri ->
        if (uri != null) actions.readImportFile(uri) { lists ->
            if (lists.size == 1) nav.playlistImport(dev.nori.music.data.ImportSource.Of(lists[0])) else fileLists = lists
        }
    }
    NoriSheet(fileLists != null, { fileLists = null }) {
        SheetTitle(say.playlistsInFile)
        androidx.compose.foundation.lazy.LazyColumn {
            items(fileLists.orEmpty()) { list ->
                NavRow(remember(list, say) { say.importName(list) }, { fileLists = null; nav.playlistImport(dev.nori.music.data.ImportSource.Of(list)) }, subtitle = say.songs(list.songs.size), chevron = true)
            }
        }
    }
    // Where an import's songs come from: a Spotify link, or a file (an M3U, a Spotify data export).
    NoriSheet(importing, { importing = false }) {
        SheetTitle(say.importPlaylist)
        ActionRow(say.importFromLink, Iconoir.Globe, { importing = false; link = ""; linking = true })
        ActionRow(say.importFromFile, Iconoir.Download, { importing = false; pickFile.launchPicker(arrayOf("*/*")) }, divider = false)
    }
    NoriDialog(creating, { creating = false }) { NewPlaylistDialog("", { creating = false }) { actions.addToNewPlaylist(it, emptyList()); creating = false } }
    NoriDialog(linking, { linking = false }) {
        val start = { linking = false; nav.playlistImport(dev.nori.music.data.ImportSource.Link(link.trim())) }
        AlertCard(
            title = { Text(say.importFromSpotify) },
            text = { FormField(link, { link = it }, label = { Text(say.spotifyLink) }, singleLine = true, autofocus = true, onDone = { if (link.isNotBlank()) start() }) },
            confirmButton = { TextAction(say.import, start, enabled = link.isNotBlank()) },
            dismissButton = { TextAction(say.cancel, { linking = false }) },
        )
    }
    val smart = LibrarySection.SMART in LocalRules.current.sections
    // Smart playlists are playlists: theirs is a row here, as Apple keeps them among the others.
    val tools: @Composable () -> Unit = {
        GroupCard(Modifier.padding(bottom = LIST_GAP)) {
            if (smart) GroupRow(say.smartPlaylists, { nav.librarySection(LibrarySection.SMART) }, icon = Iconoir.MagicWand, chevron = true)
            GroupRow(say.newPlaylist, { creating = true }, icon = Iconoir.Plus)
            // An import's songs are found in the index or by the profile's search, which every profile has.
            GroupRow(say.importPlaylist, { importing = true }, icon = Iconoir.Download, divider = false)
        }
    }
    val sortBar: @Composable () -> Unit = {
        ListBar(
            sortNames, sorts.indexOf(sort).coerceAtLeast(0),
            dev.nori.music.ffi.library.sortWay(dev.nori.music.ffi.library.playlistSortDirection(sort), reversed),
            { vm.pick(sorts[it]) },
            shuffle = null,
            find = find, onFind = { find = it },
        )
    }
    LoadBox(load, sketch = { PageSketch(dev.nori.music.ffi.library.Reading.PLAYLISTS) { sortBar(); tools() } }) { all ->
        val split = all.copy(mine = found(all.mine, find) { listOf(it.name) }, shared = found(all.shared, find) { listOf(it.name, it.owner.orEmpty()) })
        val scroll = rememberLazyListState()
        val cardMenu = LocalCardMenu.current
        @Composable
        fun PlaylistRow(p: dev.nori.music.ffi.model.Playlist, showOwner: Boolean) {
            val menu = { cardMenu(dev.nori.music.app.vm.CardItem.OfPlaylist(p)) }
            val subtitle = remember(p.owner, p.songCount, p.duration, showOwner, say) {
                val caption = say.listCaption(p.songCount?.toInt() ?: 0, p.duration.toLong())
                val owner = p.owner?.trim().orEmpty().takeIf { showOwner && it.isNotEmpty() }
                listOfNotNull(owner, caption.ifEmpty { null }).joinToString(" · ").ifEmpty { null }
            }
            NavRow(
                p.name, { nav.playlist(p.id, p) }, onLongClick = menu,
                subtitle = subtitle,
                leading = { Cover(vm.cover(p.coverArt, CoverSize.ROW), 48.dp, Modifier.opensFrom("playlist/${p.id}", Radius.cover), mark = p.source) },
                action = { IconButton(menu, Modifier.size(40.dp)) { Icon(Iconoir.MoreHoriz, say.more, Modifier.size(20.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant) } },
            )
        }
        Column {
            sortBar()
            LazyColumn(Modifier.remoteRestores().fadesUnderTitle(scroll), scroll, contentPadding = PaddingValues(bottom = LocalChromeInset.current)) {
            item { tools() }
            if (split.mine.isEmpty() && split.shared.isEmpty()) item { EmptyNote(Note.NO_PLAYLISTS) }
            if (split.shared.isEmpty()) {
                items(split.mine, key = { it.rowKey }) { p -> PlaylistRow(p, false) }
            } else {
                if (split.mine.isNotEmpty()) {
                    item(key = "head-mine") { SectionTitle(say.myPlaylists) }
                    items(split.mine, key = { it.rowKey }) { p -> PlaylistRow(p, false) }
                }
                item(key = "head-shared") { SectionTitle(say.sharedPlaylists) }
                items(split.shared, key = { it.rowKey }) { p -> PlaylistRow(p, true) }
            }
            }
        }
    }
}

@Composable
private fun Favourites(actions: ActionsViewModel, vm: StarredViewModel = viewModel()) {
    val load by vm.starred.collectAsStateWithLifecycle()
    val nav = LocalNav.current
    val list = rememberSongListState(actions)
    var find by rememberSaveable { mutableStateOf("") }
    LoadBox(load, sketch = { PageSketch(dev.nori.music.ffi.library.Reading.FAVORITES, Modifier.pageToEdges(), pagePadding(0.dp)) }) { all ->
        val s = all.copy(
            albums = found(all.albums, find) { listOf(it.name, it.artist) },
            artists = found(all.artists, find) { listOf(it.name) },
            songs = found(all.songs, find) { listOf(it.title, it.artist, it.album) },
            playlists = found(all.playlists, find) { listOf(it.name, it.owner.orEmpty()) },
        )
        val scroll = rememberLazyListState()
        val sealed = rememberSealed(s.songs, actions)
        LazyColumn(Modifier.remoteRestores().pageToEdges().fadesUnderTitle(scroll), scroll, contentPadding = pagePadding(LocalChromeInset.current)) {
            item(key = "find") { FindBar(find) { find = it } }
            if (s.albums.isEmpty() && s.artists.isEmpty() && s.playlists.isEmpty() && s.songs.isEmpty()) item(key = "none") {
                if (find.isBlank()) EmptyNote(Note.NO_FAVOURITE_SONGS) else EmptyNote(say.nothingMatches, icon = Iconoir.Search)
            }
            if (s.albums.isNotEmpty()) item(key = "albums") {
                LazyRow(Modifier.remoteRestores().bleedsToEdges(), rememberShelfState(s.albums.firstOrNull()?.id), contentPadding = edgePadding(Space.gutter), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                    items(s.albums, key = { it.rowKey }) { a -> AlbumCard(a, vm.cover(a.coverArt, CoverSize.CARD), 120.dp, { nav.album(a.id, a) }, itemMotion()) }
                }
            }
            items(s.artists, key = { "ar" + it.rowKey }) { a ->
                val cardMenu = LocalCardMenu.current
                NavRow(
                    a.name, { nav.artist(a.id, a) }, chevron = true, onLongClick = { cardMenu(dev.nori.music.app.vm.CardItem.OfArtist(a)) },
                    leading = { Cover(vm.cover(a.coverArt, CoverSize.ROW), 44.dp, Modifier.opensFrom("artist/${a.id}", 22.dp), radius = 22.dp, mark = a.source) },
                )
            }
            // Others' playlists saved to the account's library, where the source keeps such.
            items(s.playlists, key = { "pl" + it.rowKey }) { p ->
                val cardMenu = LocalCardMenu.current
                NavRow(
                    p.name, { nav.playlist(p.id, p) }, chevron = true, onLongClick = { cardMenu(dev.nori.music.app.vm.CardItem.OfPlaylist(p)) },
                    leading = { Cover(vm.cover(p.coverArt, CoverSize.ROW), 44.dp, Modifier.opensFrom("playlist/${p.id}", Radius.cover), mark = p.source) },
                )
            }
            songRows(sealed, actions, list, cover = { vm.cover(it.coverArt, CoverSize.ROW) })
        }
    }
}

@Composable
private fun Genres(vm: GenresViewModel = viewModel()) {
    val load by vm.genres.collectAsStateWithLifecycle()
    val sort by vm.sort.collectAsStateWithLifecycle()
    val reversed by vm.reversed.collectAsStateWithLifecycle()
    val nav = LocalNav.current
    val sorts = remember { dev.nori.music.ffi.library.genreSorts() }
    val sortNames = remember(say) { sorts.map(say::genreSort) }
    var find by rememberSaveable { mutableStateOf("") }
    BarOverList(load, {
        ListBar(
            sortNames, sorts.indexOf(sort).coerceAtLeast(0),
            dev.nori.music.ffi.library.sortWay(dev.nori.music.ffi.library.genreSortDirection(sort), reversed),
            { vm.pick(sorts[it]) },
            shuffle = null,
            find = find, onFind = { find = it },
        )
    }) { all ->
        val genres = found(all, find) { listOf(it.name) }
        val scroll = key(sort, reversed) { rememberLazyListState() }
        LazyColumn(Modifier.remoteRestores().fadesUnderTitle(scroll), scroll, contentPadding = PaddingValues(bottom = LocalChromeInset.current)) {
            if (all.isEmpty()) item { EmptyNote(say.noGenres, icon = Iconoir.ViewGrid) }
            else if (genres.isEmpty()) item { EmptyNote(say.nothingMatches, icon = Iconoir.Search) }
            items(genres, key = { it.name }) { g ->
                NavRow(g.name, { nav.genre(g.name) }, trailing = "${g.songCount}", chevron = true)
            }
        }
    }
}

@Composable
private fun Radio(actions: ActionsViewModel, vm: RadioViewModel = viewModel()) {
    val load by vm.stations.collectAsStateWithLifecycle()
    val playing by vm.playing.collectAsStateWithLifecycle()
    var adding by remember { mutableStateOf(false) }
    var name by remember { mutableStateOf("") }
    var url by remember { mutableStateOf("") }
    var deleting by remember { mutableStateOf<dev.nori.music.ffi.model.RadioStation?>(null) }
    DeleteQuestion(deleting, { it.name }, { actions.deleteStation(it, vm::reread) }, { deleting = null })
    NoriDialog(adding, { adding = false }) {
        AlertCard(
            title = { Text(say.newStation) },
            text = { Column { FormField(name, { name = it }, label = { Text(say.name) }, singleLine = true, autofocus = true); Spacer(Modifier.height(10.dp)); FormField(url, { url = it }, label = { Text(say.streamUrl) }, singleLine = true, keyboardOptions = androidx.compose.foundation.text.KeyboardOptions(keyboardType = androidx.compose.ui.text.input.KeyboardType.Uri), onDone = { if (dev.nori.music.ffi.library.radioCanAdd(name, url)) { actions.addStation(name.trim(), url.trim(), vm::reread); adding = false } }) } },
            confirmButton = { TextAction(say.add, { actions.addStation(name.trim(), url.trim(), vm::reread); adding = false }, enabled = dev.nori.music.ffi.library.radioCanAdd(name, url)) },
            dismissButton = { TextAction(say.cancel, { adding = false }) },
        )
    }
    LoadBox(load, sketch = { PageSketch(dev.nori.music.ffi.library.Reading.GENRES) }) { stations ->
        val scroll = rememberLazyListState()
        LazyColumn(Modifier.remoteRestores().fadesUnderTitle(scroll), scroll, contentPadding = PaddingValues(bottom = LocalChromeInset.current)) {
            item { ActionRow(say.newStation, Iconoir.Plus, { name = ""; url = ""; adding = true }) }
            if (stations.isEmpty()) item { EmptyNote(Note.NO_STATIONS) }
            items(stations, key = { "${it.source} ${it.id}" }) { s ->
                val song = remember(s) { dev.nori.music.ffi.model.stationSong(s) }
                val on = playing?.takeIf { it.key == song.key }
                NavRow(
                    s.name, { vm.play(s) }, lit = on != null,
                    // What is on, while it plays and says so.
                    subtitle = on?.takeIf { it.title != s.name }?.let { "${it.title} · ${it.artist}" } ?: song.artist,
                    leading = {
                        Box(contentAlignment = Alignment.Center) {
                            Cover(vm.coverUrl(song.coverArt), 48.dp, mark = s.source)
                            if (on != null) Box(Modifier.size(48.dp).clip(androidx.compose.foundation.shape.RoundedCornerShape(Radius.cover)).background(Color.Black.copy(alpha = 0.55f)), Alignment.Center) { PlayingBars(Color.White, Modifier.size(18.dp)) }
                        }
                    },
                    action = { MoreButton(listOf(say.delete to { deleting = s })) },
                )
            }
        }
    }
}

/** What a queue played from the library's list of songs carries. */
private val LIBRARY_SONGS = dev.nori.music.ffi.model.PageOrigin(dev.nori.music.ffi.model.OriginKind.SONGS, "")

/** What a queue played from the downloaded songs carries. */
internal val DOWNLOADED_SONGS = dev.nori.music.ffi.model.PageOrigin(dev.nori.music.ffi.model.OriginKind.DOWNLOADS, "")

@Composable
private fun Downloads(actions: ActionsViewModel) {
    val done by actions.downloadedLibrary.collectAsStateWithLifecycle()
    val list = rememberSongListState(actions)
    val counts by actions.downloadQueueCounts.collectAsStateWithLifecycle()
    val marks = LocalDownloadMarks.current?.marks?.value
    val activeWork = remember(marks) { marks?.values?.any { it.phase == DownloadPhase.DOWNLOADING || it.phase.processing } == true }
    val waiting = counts?.waiting?.toInt() ?: 0
    val failed = counts?.failed?.toInt() ?: 0
    val hasActivity = waiting > 0 || failed > 0 || activeWork
    val nav = LocalNav.current
    val library = done
    val kinds = library?.kinds.orEmpty()
    var pickedName by rememberSaveable { mutableStateOf<String?>(null) }
    val active = pickedName?.let { runCatching { dev.nori.music.ffi.library.DownloadKind.valueOf(it) }.getOrNull() }?.takeIf { it in kinds }
    // Key the scroll state by the chosen kind so returning to All starts at the top rather than
    // anchoring on a shared album, playlist or song key and jumping past earlier sections.
    val scroll = key(active) { rememberLazyListState() }
    val shownSongs = when (active) {
        dev.nori.music.ffi.library.DownloadKind.SONGS -> library?.allSongs.orEmpty()
        null -> library?.songs.orEmpty()
        else -> emptyList()
    }
    val sealed = rememberSealed(shownSongs, actions)
    Column {
        LargeTitle(
            say.downloads,
            trailing = if (counts != null && !hasActivity) ({
                BarPill(false, nav::downloads, Modifier.padding(end = Space.gutter - Space.tight).testTag("downloads-queue-pill")) {
                    Icon(Iconoir.DataTransferDown, null, Modifier.size(16.dp))
                    Text(say.queue, Modifier.padding(start = 6.dp), style = BAR_TEXT, maxLines = 1)
                }
            }) else null,
        )
        AnimatedVisibility(hasActivity, enter = AppMotion.appear(), exit = AppMotion.vanish()) {
            DownloadsStatusCard(waiting, failed, activeWork, nav::downloads)
        }
        if (kinds.isNotEmpty()) {
            SectionStrip(
                listOf(say.searchAll) + kinds.map(say::downloadKind), kinds.indexOf(active) + 1,
                Modifier.bleedsToEdges().padding(vertical = 7.dp),
            ) { index ->
                pickedName = kinds.getOrNull(index - 1)?.takeUnless { it == active }?.name
            }
        }
        LazyColumn(Modifier.remoteRestores().fadesUnderTitle(scroll), scroll, contentPadding = PaddingValues(bottom = LocalChromeInset.current)) {
            // Until the songs are read there is nothing to say, not "nothing downloaded" for a frame.
            if (library != null && kinds.isEmpty()) item { EmptyNote(Note.NOTHING_DOWNLOADED) }
            if (active == null || active == dev.nori.music.ffi.library.DownloadKind.PLAYLISTS) {
                val playlists = library?.playlists.orEmpty()
                if (active == null && playlists.isNotEmpty()) item(key = "head-playlists") { SectionTitle(say.playlists) }
                items(playlists, key = { "pl-" + it.rowKey }) { p ->
                    val subtitle = remember(p.songCount, p.duration, say) { say.listCaption(p.songCount?.toInt() ?: 0, p.duration.toLong()).ifEmpty { null } }
                    NavRow(
                        p.name, { nav.downloadedPlaylist(p.id, p) },
                        subtitle = subtitle,
                        leading = { Cover(actions.cover(p.coverArt, CoverSize.ROW), 48.dp, Modifier.opensFrom("downloaded-playlist/${p.id}", Radius.cover), mark = p.source) },
                    )
                }
            }
            if (active == null || active == dev.nori.music.ffi.library.DownloadKind.ALBUMS) {
                val albums = library?.albums.orEmpty()
                if (active == null && albums.isNotEmpty() && library?.playlists.orEmpty().isNotEmpty()) item(key = "head-albums") { SectionTitle(say.albums) }
                items(albums.chunked(2), key = { it.first().rowKey }, contentType = { "albums" }) { row ->
                    Row(Modifier.fillMaxWidth().padding(horizontal = Space.gutter, vertical = 6.dp), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                        row.forEach { album ->
                            AlbumCard(album, actions.cover(album.coverArt, CoverSize.CARD), 132.dp, { nav.downloadedAlbum(album.id, album) }, Modifier.weight(1f), fill = true, menu = false, opens = "downloaded/${album.id}")
                        }
                        if (row.size == 1) Spacer(Modifier.weight(1f))
                    }
                }
            }
            if (active == dev.nori.music.ffi.library.DownloadKind.ARTISTS) {
                items(library?.artists.orEmpty(), key = { "ar-" + it.id + "-" + it.name + "-" + (it.source ?: "") }, contentType = { "artist" }) { a ->
                    Column {
                        Row(
                            Modifier.fillMaxWidth().clickable { nav.downloadedArtist(a.id, a) }.padding(horizontal = Space.gutter, vertical = 7.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Cover(actions.cover(a.coverArt, CoverSize.ROW), 48.dp, Modifier.opensFrom("downloaded-artist/${a.id.ifEmpty { a.name }}", 24.dp), radius = 24.dp, mark = a.source)
                            Column(Modifier.padding(start = 12.dp)) {
                                Text(a.name, style = MaterialTheme.typography.bodyLarge)
                                a.albumCount?.let { n -> Text(remember(n, say) { say.albums(n.toInt()) }, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant) }
                            }
                        }
                        Hairline(startIndent = Space.gutter + 60.dp, endIndent = Space.gutter)
                    }
                }
            }
            if (shownSongs.isNotEmpty()) {
                songRows(sealed, actions, list, cover = { actions.cover(it.coverArt, CoverSize.ROW) }, from = DOWNLOADED_SONGS)
            }
        }
    }
}

/** A new playlist's name asked, [name] in the field to start with; [onCreate] takes it trimmed. */
@Composable
internal fun NewPlaylistDialog(name: String, onDismiss: () -> Unit, onCreate: (String) -> Unit) {
    var text by remember { mutableStateOf(name) }
    val create = { if (text.isNotBlank()) onCreate(text.trim()) }
    AlertCard(
        title = { Text(say.newPlaylist) },
        text = { FormField(text, { text = it }, label = { Text(say.name) }, singleLine = true, autofocus = true, onDone = create) },
        confirmButton = { TextAction(say.create, create, enabled = text.isNotBlank()) },
        dismissButton = { TextAction(say.cancel, onDismiss) },
    )
}
