package dev.nori.music.app

import dev.nori.music.data.key
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.ui.platform.LocalContext
import androidx.navigation.NavHostController
import dev.nori.music.app.ui.Nav
import dev.nori.music.app.ui.PageNavigator
import dev.nori.music.app.ui.PlayerSheet
import dev.nori.music.app.vm.ActionsViewModel
import dev.nori.music.app.vm.PlayerViewModel
import dev.nori.music.app.vm.of
import dev.nori.music.app.vm.SettingsViewModel
import dev.nori.music.data.FoundLyrics
import dev.nori.music.ffi.model.Song
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import dev.nori.music.settings.server
import dev.nori.music.settings.loggedIn

/*
 * The debug build's side of the test bridge (TestBridge, TestHooks, TestActions): the handles a command
 * that came over adb reaches the app by. Release and perf builds have the empty twin of this file
 * (src/noTest), so none of it is in them. Main reads [TestDriver], [testLyrics] and [traceLyrics].
 */

/** Where the lyrics panel's words come from while a check has set them (TestHooks.lyrics); null: the real lookup. */
fun testLyrics(song: Song): Flow<FoundLyrics>? = TestHooks.lyrics?.invoke(song)

/** The lyrics panel logs every reading it takes (tag norilyrics) while a check has asked for it. */
val traceLyrics: Boolean get() = TestHooks.traceLyrics

/** The lyrics found that [now] shows for song [id], lines or none. */
private fun shownLyrics(now: dev.nori.music.ffi.lyrics.LyricsNow, id: dev.nori.music.ffi.model.ItemKey?): FoundLyrics? =
    (now as? dev.nori.music.ffi.lyrics.LyricsNow.Shown)?.takeIf { it.song == id }?.let { FoundLyrics(it.pick.lyrics, it.pick.origin) }

/** The test bridge's login, live on the logged-out screen too, where [TestDriver] is not composed. */
@Composable
fun TestLogin(settings: SettingsViewModel) {
    val scope = androidx.compose.runtime.rememberCoroutineScope()
    DisposableEffect(settings) {
        TestHooks.login = { spec ->
            val (url, user, pass) = spec.split("|").let { Triple(it[0], it.getOrElse(1) { "" }, it.getOrElse(2) { "" }) }
            // "kind:subsonic", "kind:jellyfin", "kind:local" or "kind:plugin:<id>" adds a profile of that kind (as [kindTag] says it) with nothing typed in.
            val kind = spec.removePrefix("kind:").takeIf { it != spec }?.let { k ->
                when {
                    k.startsWith("plugin:") -> dev.nori.music.ffi.settings.ServerKind.Plugin(k.removePrefix("plugin:"))
                    k == "jellyfin" -> dev.nori.music.ffi.settings.ServerKind.Jellyfin
                    k == "local" -> dev.nori.music.ffi.settings.ServerKind.Local
                    else -> dev.nori.music.ffi.settings.ServerKind.Subsonic
                }
            }
            val profile = if (kind != null) settings.newProfile().copy(kind = kind)
                else settings.newProfile().copy(url = url, user = user, password = pass)
            // Logins come back to back (the app's start, then a section's): one still busy would drop the next.
            scope.launch {
                settings.add.first { it.send !is dev.nori.music.ffi.AddSend.Sending }
                settings.login(profile)
            }
        }
        onDispose { TestHooks.login = null }
    }
}

/** The test bridge's handles, live for as long as the signed-in app is on screen. See TestHooks. */
@Composable
fun TestDriver(controller: NavHostController, nav: Nav, sheet: PlayerSheet, settings: SettingsViewModel, actions: ActionsViewModel, player: PlayerViewModel, devices: () -> Unit) {
    val context = LocalContext.current
    val player2 = player
    // On its side or upright, from the configuration the app lays itself out by (App's LocalWide).
    val config = androidx.compose.ui.platform.LocalConfiguration.current
    val wide by androidx.compose.runtime.rememberUpdatedState(dev.nori.music.app.ui.isWide(config.screenWidthDp, config.screenHeightDp))
    val scope = androidx.compose.runtime.rememberCoroutineScope()
    DisposableEffect(controller) {
        val pages = controller.navigatorProvider.getNavigator<PageNavigator>(PageNavigator.NAME)
        // "queue" is the player on its queue (where a jam's header is), "lyrics" on its lyrics, "devices" the devices sheet.
        val open = { route: String, inPlace: () -> Unit ->
            when (route) {
                "player" -> sheet.open()
                "queue" -> nav.player(dev.nori.music.app.ui.Panel.QUEUE)
                "lyrics" -> nav.player(dev.nori.music.app.ui.Panel.LYRICS)
                "devices" -> devices()
                "sign-in" -> settings.openSignInPage()
                else -> nav.go(route)
            }
            scope.launch {
                pages.transitions.first { it.isEmpty() }
                androidx.compose.runtime.snapshotFlow { sheet.restsOpen == sheet.isOpen }.first { it }
                inPlace()
            }
            Unit
        }
        val state = {
            val st = player2.state.value
            val p = settings.prefs.value
            // Asked on the main thread: nothing while the profile is not open.
            val speedEta = dev.nori.music.Nori.get(context).coreNow?.let { c -> runCatching { c.downloadSpeedEta() }.getOrNull() }.orEmpty()
            """{"route":"${if (sheet.isOpen) "player" else controller.currentBackStackEntry?.destination?.route}","wide":$wide,""" +
                """"playing":${st.playing},"advancing":${st.advancing},"buffering":${st.buffering},"displayMixing":${player2.mixing.value},"title":"${st.current?.title.orEmpty().replace("\"", "'")}","artist":"${st.current?.artist.orEmpty().replace("\"", "'")}",""" +
                """"positionMs":${player2.positionMs},"durationMs":${st.durationMs},"queue":${st.queue.size},"index":${st.index},"playingOn":"${st.playingOn.orEmpty()}",""" +
                // The next songs in the order they will play, and which of them were added by hand.
                st.order.drop(st.order.indexOf(st.index) + 1).take(8).let { up ->
                    """"upNext":"${up.joinToString(" ") { st.queue.getOrNull(it)?.id ?: "?" }}","upNextQueued":"${up.joinToString(" ") { if (it in st.queued) "1" else "0" }}","shuffle":${st.shuffle},"repeat":"${st.repeat}","""
                } +
                """"error":"${st.error?.name.orEmpty()}","bridging":${st.bridging},"parkedId":"${dev.nori.music.Nori.get(context).session.playlistBridgeState().parked?.id.orEmpty()}","songId":"${dev.nori.music.Nori.get(context).session.playlistBridgeState().current?.id.orEmpty()}","eq":${p.eqEnabled},"limiter":${p.limiter},"hiRes":${p.hiRes},""" +
                """"dspActive":${dev.nori.music.playback.Equalizer.inChain},"gainReductionDb":${dev.nori.music.playback.Equalizer.meterDb},"compressionDb":${dev.nori.music.playback.Equalizer.compressionDb},"soundBypass":${p.soundBypass},""" +
                """"output":"${settings.currentOutput.value}","offload":${p.offload},"offloadWanted":${dev.nori.music.playback.PlaybackService.offloadWanted},"autoMix":"${p.autoMix}","theme":"${p.theme}",""" +
                """"autoFill":"${p.autoFill?.name?.lowercase() ?: "off"}","scrobble":${p.servers.firstOrNull { it.id == p.activeServerId }?.scrobbleOff == false},"lyricsOnline":${p.lyricsOnline},""" +
                """"lyricsAnswerSong":"${TestActions.lastLyrics?.first.orEmpty()}","lyricsAnswerLines":${TestActions.lastLyrics?.second?.lyrics?.lines?.size ?: 0},""" +
                """"lyricsAnswerTiming":"${TestActions.lastLyrics?.second?.lyrics?.timing?.let(::timingWords).orEmpty()}",""" +
                // The timing of the words the player shows, whoever set it (`LyricsTiming`).
                """"lyricsShownTiming":"${shownLyrics(player2.lyrics.value.now, st.current?.key)?.lyrics?.timing?.let(::timingWords).orEmpty()}",""" +
                // The player answers from its own engine and output.
                dev.nori.music.playback.PlaybackService.rustPlayer.let { r ->
                    """"engine":"rust","mixing":${r?.mixing ?: false},"offloaded":${r?.offloaded ?: false},"""
                } +
                """"downloaded":${actions.downloads.value.doneCount},"downloading":${actions.downloads.value.pendingCount},"dlActive":${actions.downloadMarks.value.values.count { it.phase == dev.nori.music.downloads.DownloadPhase.DOWNLOADING }},"dlProgress":"${actions.downloadMarks.value.values.filter { it.phase == dev.nori.music.downloads.DownloadPhase.DOWNLOADING }.joinToString(" ") { "%.2f".format(it.progress.value) }}","dlSpeed":${speedEta.getOrElse(0) { 0L }},"dlEta":${speedEta.getOrElse(1) { 0L }},""" +
                """"sinkBytes":${dev.nori.music.playback.PlaybackService.rustPlayer?.bytesWritten ?: 0},""" +
                // A plugin's sleeve: how many loop players exist (nought without a loop on screen) and the artwork asked for this song.
                """"motionPlayers":${dev.nori.music.playback.MotionPlayer.live},"motionAt":${player2.motionAtMs},"artwork":"${player2.artwork.value?.artwork?.url.orEmpty()}","artworkLoops":${player2.artwork.value?.artwork?.looping ?: false},""" +
                // The song's cover as the notification and the lock screen open it, and how many covers were drawn for them.
                // A cover of another source than the profile's own (a group member's) names that source after a U+001F.
                """"cover":"${st.current?.coverArt.orEmpty().replace("\u001f", "\\u001f")}","coversDrawn":${dev.nori.music.app.car.CarArtProvider.coversDrawn},""" +
                // Everything the app's Java side has allocated since it started, for allocation checks.
                """"allocBytes":${android.os.Debug.getRuntimeStat("art.gc.bytes-allocated") ?: -1},""" +
                // What the app itself holds, KB (the perf report's memory line): the native heap allocated,
                // the Rust heap, the songs' bytes in memory, the beat model, the covers' Bitmaps.
                dev.nori.music.ffi.perf.perfRustMemory(dev.nori.music.playback.PlaybackService.rustPlayer?.memory().orEmpty()).let { r ->
                    val covers = dev.nori.music.data.CoverLoader.get(context)
                    """"memNative":${android.os.Debug.getNativeHeapAllocatedSize() / 1024},"memRust":${r.heapKb},"memSongs":${r.songsKb},"memSongLoaders":${r.songs},""" +
                        """"memSongsOnDisk":${r.songsOnDisk},"memModel":${r.modelKb},"memCovers":${covers.keptBytes() / 1024},"memCoverCount":${covers.keptCount()},"""
                } +
                dev.nori.music.Nori.get(context).dac.state.value.let { d ->
                    """"dac":"${d.device.orEmpty()}","bitPerfect":${d.bitPerfect},"dacModes":${d.modes.size},""" +
                        """"dacBlocked":"${d.blockedBy?.let { dev.nori.music.app.vm.dacBlockWords(context.resources, it) }.orEmpty()}","dacTrack":"${d.track?.let { dev.nori.music.app.vm.dacTrackWords(context.resources, it) }.orEmpty()}","""
                } +
                (TestActions.lastLyrics?.takeIf { it.first == st.current?.id }?.second ?: shownLyrics(player2.lyrics.value.now, st.current?.key))?.let { f ->
                    """"lyricsSong":"${st.current?.id.orEmpty()}","lyricLines":${f.lyrics.lines.size},"lyricsSynced":${f.lyrics.synced},""" +
                        """"lyricsWordTimed":${f.lyrics.wordTimed},"lyricsWordLines":${f.lyrics.lines.count { it.words.isNotEmpty() }},"lyricsSource":"${sourceName(f.source)}","""
                }.orEmpty() +
                // The player's seal as the screen shows it (the core's) - not the record the queue was painted
                // with, which a favourite toggled this session or elsewhere no longer agrees with.
                """"starred":${st.current?.let { player2.seal.value.of(it) } ?: false},""" +
                """"notification":"${dev.nori.music.Nori.get(context).player.sessionButtons}",""" +
                // The app's own update: the state's kind ("Available", "UpToDate", ...) and its line in About.
                settings.update.value.let { u ->
                    """"update":"${u::class.simpleName}","updateLine":"${dev.nori.music.app.vm.updateWords(context.resources, u, BuildConfig.VERSION_NAME, settings.installsUpdates).replace("\"", "'")}","""
                } +
                // The profile in use: its account (none for a group) and its members (a group's).
                """"user":"${p.server?.user.orEmpty()}","members":${p.server?.members?.size ?: 0},""" +
                """"loggedIn":${p.loggedIn},"server":"${p.server?.url.orEmpty()}","kind":"${p.server?.kind?.let { dev.nori.music.app.ui.kindTag(it) }.orEmpty()}","signInOffer":${settings.account.value.flow.shown is dev.nori.music.ffi.SignInShown.Offered},"signInPage":${settings.account.value.flow.shown is dev.nori.music.ffi.SignInShown.Page},"signInCode":"${(settings.account.value.flow.shown as? dev.nori.music.ffi.SignInShown.Code)?.code?.code.orEmpty()}","loginError":"${(settings.add.value.send as? dev.nori.music.ffi.AddSend.Failed)?.why?.let(dev.nori.music.app.ui.say::addFailure).orEmpty().replace("\"", "'")}"}"""
        }
        val handles = TestHooks.Handles(
            open = open,
            state = state,
            set = { name, value -> TestActions.setByName(context, settings, name, value) },
            play = { what -> TestActions.playByRef(context, actions, what) },
            act = { what -> TestActions.act(context, actions, what, player2, settings) },
        )
        TestHooks.install(handles)
        // An app crossfading out (a profile switched, a jam joined or left) takes only its own handles: the
        // newest content still alive keeps them, whichever of the two the crossfade kept.
        onDispose { TestHooks.remove(handles) }
    }
}

/** A lyrics timing as the state line says it: "yours:500", "auto:320", "unchecked". */
private fun timingWords(t: dev.nori.music.ffi.model.LyricsTiming): String = when (t) {
    dev.nori.music.ffi.model.LyricsTiming.NotChecked -> "unchecked"
    dev.nori.music.ffi.model.LyricsTiming.DoesNotFit -> "unfit"
    dev.nori.music.ffi.model.LyricsTiming.Unsure -> "unsure"
    is dev.nori.music.ffi.model.LyricsTiming.Automatic -> "auto:${t.ms}"
    is dev.nori.music.ffi.model.LyricsTiming.Yours -> "yours:${t.ms}"
}

/** A lyrics source as the device scripts read it: "SERVER", "LRCLIB", "BETTER_LYRICS", "PLUGIN". */
private fun sourceName(o: dev.nori.music.ffi.settings.LyricsOrigin): String =
    o::class.simpleName.orEmpty().replace(Regex("([a-z])([A-Z])"), "$1_$2").uppercase()
