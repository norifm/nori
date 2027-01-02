package dev.nori.music.app.ui

import android.os.Bundle
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.rememberScrollableState
import androidx.compose.foundation.gestures.scrollable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.nestedscroll.NestedScrollConnection
import androidx.compose.ui.input.nestedscroll.NestedScrollSource
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.layout.layout
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.DEFAULT_ARGS_KEY
import androidx.lifecycle.HasDefaultViewModelProviderFactory
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewmodel.compose.LocalViewModelStoreOwner
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.CreationExtras
import androidx.lifecycle.viewmodel.MutableCreationExtras
import androidx.lifecycle.viewmodel.compose.viewModel
import dev.nori.music.app.vm.ActionsViewModel
import dev.nori.music.app.vm.AlbumsViewModel
import dev.nori.music.app.vm.ArtistsViewModel
import dev.nori.music.app.vm.Load
import dev.nori.music.app.vm.SCOPE_DECADE
import dev.nori.music.app.vm.SCOPE_GENRE
import dev.nori.music.app.vm.ScopePageViewModel
import dev.nori.music.app.vm.SongsViewModel
import dev.nori.music.ffi.library.ScopeSummary
import dev.nori.music.ffi.library.SongsView
import dev.nori.music.ffi.model.PageOrigin
import dev.nori.music.ffi.model.Song
import kotlin.math.roundToInt

/*
 * A genre's or a decade's page: its picture (its tile's on the All page), its name, Play and Shuffle
 * over all its songs, and the Library's own Albums, Artists or Songs list with the genre or the decade locked
 * in its filter (`browse::scoped`), each with the Library's bar, orders and Filter. With an index it stands so
 * from the start, its picture, counts and songs filling in once read, rather than as an album's page until
 * then. Without one the page lists its songs alone, as it always did.
 */

/** What a page is locked to, for the Library lists' view models it makes: a genre by name, or a decade by its first year. */
sealed class PageScope(val key: String, val args: Bundle) {
    class Genre(name: String) : PageScope("genre-$name", Bundle(1).apply { putString(SCOPE_GENRE, name) })
    class Decade(start: Int) : PageScope("decade-$start", Bundle(1).apply { putInt(SCOPE_DECADE, start) })
}

/** One of the Library lists' view models, made for the page locked to [scope] (`vm.scopeOf`): one per page and list. */
@Composable
internal inline fun <reified VM : ViewModel> scopedViewModel(scope: PageScope): VM {
    val owner = checkNotNull(LocalViewModelStoreOwner.current)
    val defaults = (owner as? HasDefaultViewModelProviderFactory)?.defaultViewModelCreationExtras ?: CreationExtras.Empty
    val extras = remember(scope.key, defaults) { MutableCreationExtras(defaults).apply { set(DEFAULT_ARGS_KEY, scope.args) } }
    return viewModel(key = "${VM::class.java.simpleName}-${scope.key}", extras = extras)
}

/**
 * The page titled [title], locked to [scope]: [vm] reads its head, [from] is the queue its Play starts, and
 * the save action uses the same songs regardless of the visible tab.
 */
@Composable
internal fun ScopeScreen(
    title: String, scope: PageScope, from: PageOrigin, actions: ActionsViewModel, vm: ScopePageViewModel,
) {
    val afterPlay: @Composable RowScope.(List<Song>) -> Unit = { songs ->
        if (LocalRules.current.playlists && songs.isNotEmpty()) {
            GlyphButton(Iconoir.PlusCircle, say.saveAsPlaylist) { actions.saveAsPlaylist(title, songs) }
        }
    }
    val load by vm.ui.collectAsStateWithLifecycle()
    val saved by vm.view.collectAsStateWithLifecycle()
    val page = (load as? Load.Ready)?.data
    val summary = page?.summary
    val views = remember(summary) { summary?.let { dev.nori.music.ffi.library.songsViews(it) }.orEmpty() }
    // Without an index, or read with neither albums nor artists: its songs, as the page always showed them.
    if (!LocalRules.current.indexed || load is Load.Failed || (page != null && views.isEmpty())) {
        LoadBox(if (page != null && page.songs == null) Load.Loading else load, sketch = { PageSketch(dev.nori.music.ffi.library.Reading.GROUPED) }) { SongsAlone(title, it.songs.orEmpty(), from, actions, vm, afterPlay) }
        return
    }
    // Until read: the list it was left on, reading its own items, under its name; the rest keeps its room.
    val view = remember(saved, summary) { summary?.let { dev.nori.music.ffi.library.songsViewShown(saved, it) } ?: saved }
    val list = rememberSongListState(actions)
    val covers = remember(summary) { summary?.covers.orEmpty().mapNotNull { vm.cover(it, CoverSize.CARD) } }
    val palette = if (LocalPapers.current.coversTint) rememberCoverPalette(covers.firstOrNull()) else null
    TintedTheme(palette) {
        PageTint(palette)
        val banner = rememberSaveable(scope.key, saver = BannerScroll.Saver) { BannerScroll() }
        val illustrated = !LocalWide.current
        if (LocalPageFront.current) SystemBarIcons(LocalLook.current) { illustrated && banner.fraction < 0.8f }
        Column(Modifier.fillMaxSize().heroBackground().then(if (illustrated) Modifier.nestedScroll(banner) else Modifier)) {
            if (illustrated) ScopeBanner(if (page == null) null else covers, banner)
            Text(
                title, Modifier.fillMaxWidth().windowInsetsPadding(pageRoom).padding(horizontal = Space.gutter).padding(top = 8.dp),
                style = titled(MaterialTheme.typography.headlineSmall.copy(fontSize = 27.sp)), textAlign = TextAlign.Center,
                maxLines = 2, overflow = TextOverflow.Ellipsis,
            )
            val songs = page?.songs.orEmpty()
            HeroPlayback(
                queue = remember(from) { dev.nori.music.ffi.library.PageQueue(from) },
                onPlay = if (songs.isEmpty()) null else { { actions.play(songs, from = from) } },
                onShuffle = if (songs.isEmpty()) null else { { actions.shuffle(songs, from) } },
                awaitingPlay = page?.songs == null,
            ) { afterPlay(songs) }
            ListHead(if (summary == null) "" else say.listCaption(summary.songs.toInt().takeIf { it > 0 }, summary.seconds.toLong()), {
                PageActionGlyphs(dev.nori.music.ffi.library.PageKind.Album, songs, list.downloaded, actions)
            }, null)
            if (summary != null) SongsViewTabs(views, view, summary, vm::pickView) else HeldTabs(view)
            when (view) {
                SongsView.ALBUMS -> Albums(scopedViewModel<AlbumsViewModel>(scope), shuffle = null)
                SongsView.ARTISTS -> Artists(scopedViewModel<ArtistsViewModel>(scope))
                SongsView.SONGS -> SongsScreen(actions, vm = scopedViewModel<SongsViewModel>(scope))
            }
        }
    }
}

// The lists own their scrolling. Take upward motion first and only reveal the picture
// once the list has returned to its first row. Keep the same position across tabs.
private class BannerScroll(initial: Float = 0f) : NestedScrollConnection {
    var fraction by mutableFloatStateOf(initial)
        private set
    var range = 0f

    fun move(delta: Float): Float {
        if (range <= 0f) return 0f
        val before = fraction
        fraction = (before - delta / range).coerceIn(0f, 1f)
        return (before - fraction) * range
    }

    override fun onPreScroll(available: Offset, source: NestedScrollSource) =
        Offset(0f, move(available.y.coerceAtMost(0f)))

    override fun onPostScroll(consumed: Offset, available: Offset, source: NestedScrollSource) =
        Offset(0f, move(available.y.coerceAtLeast(0f)))

    companion object {
        val Saver = androidx.compose.runtime.saveable.Saver<BannerScroll, Float>({ it.fraction }, { BannerScroll(it) })
    }
}

@Composable
private fun ScopeBanner(covers: List<String>?, banner: BannerScroll) {
    val room = pageRoom
    val drag = rememberScrollableState { banner.move(it) }
    // Draw through the status bar and let the soft edge overlap the title's top inset.
    Box(Modifier.fillMaxWidth().scrollable(drag, Orientation.Vertical).layout { measurable, constraints ->
        val top = room.getTop(this)
        val height = minOf(constraints.maxWidth / 3, 144.dp.roundToPx())
        banner.range = height.toFloat()
        val picture = measurable.measure(Constraints.fixed(constraints.maxWidth, height + top))
        val hidden = (height * banner.fraction).roundToInt()
        layout(picture.width, height - hidden) { picture.place(0, -hidden) }
    }.clipToBounds().graphicsLayer { alpha = 1f - banner.fraction }) {
        SoftSleeve(Modifier.fillMaxSize()) {
            // Before its covers are read, the room they take.
            if (covers == null) Box(Modifier.fillMaxSize().plate(androidx.compose.ui.graphics.RectangleShape))
            else Mosaic(covers, Modifier.fillMaxSize().graphicsLayer { translationY = banner.fraction * size.height * 0.25f })
        }
        Box(Modifier.fillMaxSize().drawWithCache {
            val shade = Brush.verticalGradient(0f to Color.Black.copy(alpha = stage.statusShade), stage.statusShadeTo to Color.Transparent)
            onDrawBehind { drawRect(shade) }
        })
    }
}

/** A page with no lists to choose: its songs under its hero, as genres' pages were before they had any. */
@Composable
private fun SongsAlone(title: String, songs: List<Song>, from: PageOrigin, actions: ActionsViewModel, vm: ScopePageViewModel, afterPlay: @Composable RowScope.(List<Song>) -> Unit) {
    val list = rememberSongListState(actions)
    val whole = rememberPageWhole(songs, list.downloaded)
    val sealed = rememberSealed(songs, actions)
    SongListPage(title, songs, list.downloaded, from, actions, afterPlay = { afterPlay(songs) }) {
        songRows(sealed, actions, list, cover = { vm.cover(it.coverArt, CoverSize.ROW) }, from = from, pageWhole = whole)
    }
}

/** The room of the views' tabs until their counts are read, [shown] the one it shows: none to pick yet. */
@Composable
private fun HeldTabs(shown: SongsView) {
    val views = SongsView.entries
    SectionStrip(
        listOf(say.albums, say.artists, say.songs), views.indexOf(shown),
        Modifier.padding(top = 8.dp).graphicsLayer { alpha = 0f }.clearAndSetSemantics {}, count = { 0 },
    ) {}
}

@Composable
private fun SongsViewTabs(views: List<SongsView>, shown: SongsView, summary: ScopeSummary, onPick: (SongsView) -> Unit) {
    val labels = views.map {
        when (it) {
            SongsView.ALBUMS -> say.albums
            SongsView.ARTISTS -> say.artists
            SongsView.SONGS -> say.songs
        }
    }
    SectionStrip(labels, views.indexOf(shown), Modifier.padding(top = 8.dp), count = {
        when (views[it]) {
            SongsView.ALBUMS -> summary.albums
            SongsView.ARTISTS -> summary.artists
            SongsView.SONGS -> summary.songs
        }.toInt()
    }) { onPick(views[it]) }
}
