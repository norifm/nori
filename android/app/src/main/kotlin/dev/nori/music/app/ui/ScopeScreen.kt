package dev.nori.music.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.os.bundleOf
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
import dev.nori.music.app.vm.SCOPE_DECADE
import dev.nori.music.app.vm.SCOPE_GENRE
import dev.nori.music.app.vm.ScopePageViewModel
import dev.nori.music.app.vm.SongsViewModel
import dev.nori.music.ffi.library.ScopeSummary
import dev.nori.music.ffi.library.SongsView
import dev.nori.music.ffi.model.PageOrigin
import dev.nori.music.ffi.model.Song

/*
 * A genre's or a decade's page: its picture (its tile's on the All page), its name, Play and Shuffle
 * over all its songs, and the Library's own Albums, Artists or Songs list with the genre or the decade locked
 * in its filter (`browse::scoped`), each with the Library's bar, orders and Filter. Without an offline index
 * the page lists its songs alone, as it always did.
 */

/** What a page is locked to, for the Library lists' view models it makes: a genre by name, or a decade by its first year. */
sealed class PageScope(val key: String, val args: android.os.Bundle) {
    class Genre(name: String) : PageScope("genre-$name", bundleOf(SCOPE_GENRE to name))
    class Decade(start: Int) : PageScope("decade-$start", bundleOf(SCOPE_DECADE to start))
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
    LoadBox(load, sketch = { PageSketch(dev.nori.music.ffi.library.Reading.GROUPED) }) { page ->
        val summary = page.summary
        val views = remember(summary) { summary?.let { dev.nori.music.ffi.library.songsViews(it) }.orEmpty() }
        // Without an index, or with neither albums nor artists: its songs, as the page always showed them.
        if (summary == null || views.isEmpty()) return@LoadBox SongsAlone(title, page.songs, from, actions, vm, afterPlay)
        val view = remember(saved, summary) { dev.nori.music.ffi.library.songsViewShown(saved, summary) }
        val list = rememberSongListState(actions)
        val covers = remember(summary) { summary.covers.mapNotNull { vm.cover(it, CoverSize.CARD) } }
        val palette = if (LocalPapers.current.coversTint) rememberCoverPalette(covers.firstOrNull()) else null
        TintedTheme(palette) {
            PageTint(palette)
            Column(Modifier.windowInsetsPadding(pageRoom)) {
                ScopeHead(title, covers, page.songs) {
                    PageActionGlyphs(dev.nori.music.ffi.library.PageKind.Album, page.songs, list.downloaded, actions)
                }
                val songs = page.songs
                HeroPlayback(
                    queue = remember(from) { dev.nori.music.ffi.library.PageQueue(from) },
                    onPlay = if (songs.isEmpty()) null else { { actions.play(songs, from = from) } },
                    onShuffle = if (songs.isEmpty()) null else { { actions.shuffle(songs, from) } },
                ) { afterPlay(songs) }
                SongsViewTabs(views, view, summary, vm::pickView)
                when (view) {
                    SongsView.ALBUMS -> Albums(scopedViewModel<AlbumsViewModel>(scope), shuffle = null)
                    SongsView.ARTISTS -> Artists(scopedViewModel<ArtistsViewModel>(scope))
                    SongsView.SONGS -> SongsScreen(actions, shuffle = null, vm = scopedViewModel<SongsViewModel>(scope))
                }
            }
        }
    }
}

/** How tall the page's picture stands beside its name. */
private val SCOPE_PICTURE = 80.dp

@Composable
private fun ScopeHead(title: String, covers: List<String>, songs: List<Song>, pageActions: @Composable () -> Unit) {
    val seconds = remember(songs) { songs.sumOf { it.duration.toLong() } }
    Row(Modifier.fillMaxWidth().padding(start = Space.gutter, end = Space.tight, top = 8.dp), verticalAlignment = Alignment.CenterVertically) {
        Box(Modifier.size(SCOPE_PICTURE).clip(RoundedCornerShape(Radius.cover)).background(MaterialTheme.colorScheme.surfaceContainer)) {
            if (covers.isEmpty()) Cover(null, SCOPE_PICTURE, radius = 0.dp) else MixCovers(covers, SCOPE_PICTURE)
        }
        Column(Modifier.weight(1f).padding(start = 16.dp)) {
            Text(title, style = titled(MaterialTheme.typography.headlineSmall.copy(fontSize = 26.sp)), maxLines = 2, overflow = TextOverflow.Ellipsis)
            Spacer(Modifier.height(4.dp))
            Text(say.listCaption(songs.size, seconds), style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
        pageActions()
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
