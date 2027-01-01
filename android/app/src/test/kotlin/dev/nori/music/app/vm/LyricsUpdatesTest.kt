package dev.nori.music.app.vm

import dev.nori.music.ffi.lyrics.LyricsNow
import dev.nori.music.ffi.lyrics.LyricsPick
import dev.nori.music.ffi.model.ItemKey
import dev.nori.music.ffi.model.LyricLine
import dev.nori.music.ffi.model.Lyrics
import dev.nori.music.ffi.model.LyricsTiming
import dev.nori.music.ffi.settings.LyricsOrigin
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.emptyFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.joinAll
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotSame
import org.junit.Assert.assertTrue
import org.junit.Test

class LyricsUpdatesTest {
    private val song = ItemKey(null, "a")
    private val line = LyricLine(1000, 2000, "words", emptyList(), null, false, "", emptyList(), 0u)
    private val words = Lyrics(true, false, listOf(line), LyricsTiming.NotChecked)
    private val shown = LyricsNow.Shown(song, LyricsPick(words, LyricsOrigin.Server))
    private var current = shown
    private val updates = LyricsUpdates { current }

    @Test fun reopeningWithIdenticalWordsRebindsTheSheetToTheNewCore() {
        class OpenCore {
            val edits = mutableListOf<Pair<LyricsNow.Shown, Int>>()
            fun edit(words: LyricsNow.Shown, dir: Int) { edits.add(words to dir) }
        }
        val old = OpenCore()
        val reopened = OpenCore()
        val sheet = MutableStateFlow(LyricsDisplay(shown, old::edit))
        // A cached answer can arrive before the sheet observes a loading state.
        sheet.value = LyricsDisplay(shown, reopened::edit)
        sheet.value.nudge(1)
        assertEquals(emptyList<Pair<LyricsNow.Shown, Int>>(), old.edits)
        assertEquals(listOf(shown to 1), reopened.edits)
    }

    @Test fun delayedEditNotificationReadsTheAnswerThatArrivedSince() = runBlocking {
        updates.nudge(shown) { pick ->
            current = LyricsNow.Shown(song, pick.copy(lyrics = words.copy(timing = LyricsTiming.Yours(100, null))))
            true
        }
        // The lookup replaces the accepted edit before its notification reaches the collector.
        val replacement = LyricsNow.Shown(song, LyricsPick(words, LyricsOrigin.Lrclib))
        current = replacement
        assertEquals(replacement, withTimeout(5_000) { updates.follow(emptyFlow()).first() })
    }

    @Test fun rapidTapsStartFromThePreviousEditEvenBeforeTheScreenUpdates() = runBlocking {
        val saved = mutableListOf<Long>()
        listOf(1, 1, 0, -1).map { dir ->
            launch(start = CoroutineStart.UNDISPATCHED) {
                updates.nudge(shown) { pick ->
                    val before = (pick.lyrics.timing as? LyricsTiming.Yours)?.ms ?: 0L
                    val next = if (dir == 0) 0L else before + dir * 100L
                    saved.add(next)
                    current = LyricsNow.Shown(song, pick.copy(lyrics = words.copy(timing = LyricsTiming.Yours(next, null))))
                    true
                }
            }
        }.joinAll()
        assertEquals(listOf(100L, 200L, 0L, -100L), saved)
    }

    @Test fun aQueuedTapDoesNotFollowAnotherSongSourceOrCorrection() = runBlocking {
        for (replacement in listOf(
            LyricsNow.Shown(ItemKey("other", song.id), shown.pick),
            LyricsNow.Shown(song, LyricsPick(words, LyricsOrigin.BetterLyrics)),
            LyricsNow.Shown(song, LyricsPick(words.copy(lines = listOf(line.copy(startMs = 1100))), shown.pick.origin)),
        )) {
            current = replacement
            updates.nudge(shown) { error("Saved a stale edit on $replacement") }
        }
    }

    @Test fun wholeWordsAreJoinedOffTheCallersThreadAndEditsKeepTheFoundWords() = runBlocking {
        val caller = Thread.currentThread()
        val joins = Channel<Lyrics>(Channel.UNLIMITED)
        val joined = words.copy(lines = listOf(line.copy(endMs = 3000)))
        val edits = mutableListOf<LyricsNow.Shown>()
        val answers = MutableSharedFlow<LyricsNow>(replay = 1)
        val whole = MutableStateFlow(false)
        val seen = Channel<LyricsDisplay>(Channel.UNLIMITED)
        suspend fun next() = withTimeout(5_000) { seen.receive() }
        val screen = launch {
            answers.displayed(whole, { shown, _ -> edits.add(shown) }) {
                assertNotSame(caller, Thread.currentThread())
                joins.trySend(it)
                joined.copy(timing = it.timing)
            }.collect { seen.send(it) }
        }
        // By the line or the syllable: the words as found, nothing joined.
        answers.emit(shown)
        assertEquals(null, next().joined)
        assertTrue(joins.tryReceive().isFailure)
        // Switching to whole words joins the answer already here.
        whole.value = true
        val display = next()
        assertEquals(shown, display.now)
        assertEquals(joined, display.joined)
        assertEquals(words, joins.tryReceive().getOrNull())
        display.nudge(1)
        assertEquals(listOf(shown), edits)
        // The follower says the same words again when its lookup ends; then the listener moves them.
        answers.emit(LyricsNow.Shown(song, shown.pick.copy(lyrics = words.copy())))
        val moved = words.copy(timing = LyricsTiming.Yours(100, null))
        answers.emit(LyricsNow.Shown(song, shown.pick.copy(lyrics = moved)))
        assertEquals(joined.copy(timing = moved.timing), next().joined)
        assertEquals(moved, joins.tryReceive().getOrNull())
        assertTrue(joins.tryReceive().isFailure)
        // The next song's loader has no words, and neither do the last song's stay with it.
        answers.emit(LyricsNow.Looking(ItemKey(null, "b")))
        assertEquals(null, next().joined)
        answers.emit(shown)
        assertEquals(joined, next().joined)
        whole.value = false
        assertEquals(null, next().joined)
        screen.cancel()
    }
}
