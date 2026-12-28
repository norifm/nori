package dev.nori.music.app.ui

import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.Crossfade
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.fadeIn
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.positionChange
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.zIndex
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.systemBarsPadding
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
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
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import dev.nori.music.app.vm.PluginsViewModel
import dev.nori.music.app.vm.SettingsViewModel
import androidx.compose.runtime.DisposableEffect
import androidx.lifecycle.compose.LifecycleStartEffect
import androidx.compose.foundation.pager.HorizontalPager
import androidx.compose.foundation.pager.rememberPagerState
import dev.nori.music.ffi.plugins.Category
import dev.nori.music.ffi.plugins.categoriesShown
import dev.nori.music.ffi.plugins.Offer
import dev.nori.music.ffi.plugins.OfferState
import kotlinx.coroutines.launch
import dev.nori.music.ffi.plugins.ReadmeBlock
import dev.nori.music.ffi.plugins.Repo
import dev.nori.music.ffi.plugins.RepoProblem
import dev.nori.music.ffi.plugins.repoCalled
import dev.nori.music.ffi.plugins.PluginCard
import dev.nori.music.ffi.plugins.PluginRow
import dev.nori.music.ffi.plugins.RowKind
import dev.nori.music.ffi.plugins.Stopped
import dev.nori.music.ffi.plugins.Value
import dev.nori.music.ffi.plugins.Glyph
import dev.nori.music.plugins.RowRef
import dev.nori.music.text.Fmt

private const val DIMMED = 0.38f

/** A repo as its rows name it: nori's own by its word, the others as the core calls them. */
private fun Repo.called(): String = name ?: say.pluginRepoOfficial

/** The repo at [url] as its rows name it, among [repos]. */
@Composable
private fun repoName(url: String, repos: List<Repo>): String = remember(url, repos) { repoCalled(url, repos) } ?: say.pluginRepoOfficial

/** Why a repo couldn't be read or added. */
private fun RepoProblem.words(): String = when (this) {
    RepoProblem.UNREACHABLE -> say.pluginRepoUnreachable
    RepoProblem.NOT_FOUND -> say.pluginRepoNotFound
    RepoProblem.NOT_A_REPO -> say.pluginRepoNotARepo
    else -> say.pluginRepoUnreachable
}

/** What a card is, in words: its extension points and whether it changes nori's values. */
private fun PluginCard.kinds() = say.pluginKinds(points, overrides.isNotEmpty())

/**
 * [offers] on a page per category, filling [modifier]'s room, swiped between anywhere on it or picked
 * from the tabs above; each page scrolls on its own and [page] draws one category's. Offers of one
 * category alone are one page with no tabs.
 */
@Composable
private fun CategoryPages(offers: List<Offer>, modifier: Modifier, page: @Composable (List<Offer>) -> Unit) {
    val categories = remember(offers) { categoriesShown(offers.map { it.category }) }
    if (categories.size < 2) {
        Column(modifier.verticalScroll(rememberScrollState())) {
            page(offers)
            Spacer(Modifier.height(Space.section + LocalChromeInset.current))
        }
        return
    }
    val pager = rememberPagerState { categories.size }
    val scope = rememberCoroutineScope()
    Column(modifier) {
        SectionStrip(
            categories.map(say::pluginCategory), pager.currentPage, Modifier.padding(vertical = 5.dp),
            tabModifier = { Modifier.testTag("plugins-category-${categories[it].name.lowercase()}") },
        ) { i ->
            scope.launch { pager.animateScrollToPage(i, animationSpec = AppMotion.page()) }
        }
        HorizontalPager(pager, Modifier.fillMaxWidth().weight(1f), verticalAlignment = Alignment.Top) { i ->
            Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState())) {
                page(offers.filter { it.category == categories[i] })
                Spacer(Modifier.height(Space.section + LocalChromeInset.current))
            }
        }
    }
}

/** How the plugin pages reach each other. */
class PluginPages(val open: (String) -> Unit, val browser: () -> Unit, val repos: () -> Unit)

fun Nav.pluginPages() = PluginPages(::plugin, ::pluginBrowser, ::pluginRepos)

/** A preview already fetches executable code. Consent covers only this action on this page. */
@Composable
internal fun rememberPluginDownload(): (() -> Unit) -> Unit {
    if (!dev.nori.music.app.BuildConfig.STORE) return { download -> download() }
    var pending by remember { mutableStateOf<(() -> Unit)?>(null) }
    val cancel = { pending = null }
    NoriDialog(pending != null, cancel) {
        AlertCard(
            title = { Text(say.pluginDownloadTitle) },
            text = { Text(say.pluginDownloadWarning) },
            confirmButton = {
                TextAction(say.word(dev.nori.music.app.R.string.download_mobile_yes), {
                    val download = pending
                    pending = null
                    download?.invoke()
                }, Modifier.testTag("plugin-download-confirm"))
            },
            dismissButton = { TextAction(say.cancel, cancel) },
        )
    }
    return { download -> pending = download }
}

private const val BROWSER = "browser"
private const val REPOS = "repos"

/**
 * Settings › Plugins and the pages it opens, for where there is no navigation of the app's yet (the first
 * profile's form): a stack of its own, back going down it.
 */
@Composable
fun PluginsPages(vm: PluginsViewModel, sound: SettingsViewModel) {
    var stack by remember { mutableStateOf(listOf<String>()) }
    val back = { stack = stack.dropLast(1) }
    val pages = PluginPages({ stack = stack + it }, { stack = stack + BROWSER }, { stack = stack + REPOS })
    BackHandler(stack.isNotEmpty(), back)
    when (val page = stack.lastOrNull()) {
        null -> PluginsScreen(vm, sound, pages)
        BROWSER -> PluginBrowser(vm, pages)
        REPOS -> PluginRepos(vm)
        else -> PluginPage(vm, sound, page, back)
    }
}

/**
 * Settings › Plugins: updates waiting, the installed plugins in their order (each opening its page), and
 * the switch over them all. The title's plus opens the [PluginBrowser].
 */
@Composable
fun PluginsScreen(vm: PluginsViewModel, sound: SettingsViewModel, pages: PluginPages) {
    SoundPage(sound)
    val cards by vm.cards.collectAsStateWithLifecycle()
    val offers by vm.offers.collectAsStateWithLifecycle()
    val refused by vm.refused.collectAsStateWithLifecycle()
    LaunchedEffect(Unit) { vm.loadOffers() }
    val updates by vm.updates.collectAsStateWithLifecycle()
    val busy by vm.busy.collectAsStateWithLifecycle()
    val requestDownload = rememberPluginDownload()
    val prefs by sound.prefs.collectAsStateWithLifecycle()
    val off = prefs.pluginsOff
    val strength by animateFloatAsState(if (off) DIMMED else 1f, label = "plugins off")
    Column(Modifier.verticalScroll(rememberScrollState())) {
        LargeTitle(say.plugins, trailing = {
            if (cards.isNotEmpty()) {
                val every = say.pluginsEvery
                NoriSwitch(!off, { on -> vm.allOff(sound, !on) }, Modifier.testTag("plugins-every").semantics { contentDescription = every })
            }
            GlyphButton(Iconoir.Plus, say.pluginsGet, Modifier.testTag("plugins-browse"), onClick = pages.browser)
        })
        Refused(refused)
        if (cards.isEmpty()) {
            Column(Modifier.padding(horizontal = Space.gutter, vertical = 12.dp), verticalArrangement = Arrangement.spacedBy(16.dp)) {
                Quiet(say.pluginsEmpty)
                PillButton(say.pluginsGet, null, pages.browser, Modifier.fillMaxWidth(), prominent = true)
            }
        } else {
            if (updates.isNotEmpty()) {
                GroupLabel(say.pluginsUpdates)
                GroupCard {
                    updates.forEachIndexed { i, o ->
                        val to = o.versions.firstOrNull()?.version.orEmpty()
                        PluginLine(vm, o.id, o, o.name, null, say.pluginUpdateLine(o.installed.orEmpty(), to), i < updates.lastIndex, Modifier.testTag("update-${o.id}"), { pages.open(o.id) }) {
                            TextAction(if (busy == o.id) say.pluginInstalling else say.pluginUpdate, { requestDownload { vm.previewOffer(o) } }, enabled = busy == null)
                        }
                    }
                }
            }
            GroupLabel(say.pluginsInstalled)
            val ids = cards.map { it.id }
            val drag = remember(ids) { QueueDrag().apply { size = ids.size } }
            val move = { from: Int, to: Int -> vm.move(ids[from], to - from) }
            GroupCard(Modifier.alpha(strength)) {
                cards.forEachIndexed { i, c ->
                    val reason = c.stopped?.let(say::pluginStopped)
                    val line = if (c.stopped == Stopped.INCOMPATIBLE) c.version else reason ?: listOfNotNull(c.kinds().takeIf { it.isNotEmpty() }, c.version).joinToString(" · ")
                    val held = drag.from == i
                    val shift by animateFloatAsState(drag.step(i), AppMotion.settle(), label = "plugin position")
                    val row = Modifier.testTag("plugin-${c.id}").onSizeChanged { if (i == 0) drag.rowHeight = it.height.toFloat() }
                        .zIndex(if (held) 1f else 0f)
                        .graphicsLayer { translationY = if (held) drag.offset.floatValue else if (drag.from == null) 0f else shift }
                    val surface = if (held) row.background(MaterialTheme.colorScheme.surfaceContainerHigh) else row
                    PluginLine(vm, c.id, remember(offers, c) { vm.offerOf(c.id, c) }, c.name, reason.takeIf { c.stopped == Stopped.INCOMPATIBLE }, line, i < cards.lastIndex, surface, { pages.open(c.id) }) {
                        if (cards.size > 1) ReorderHandle(i, cards.size, move, Modifier.pointerInput(drag, i) {
                            awaitEachGesture {
                                val down = awaitFirstDown()
                                if (drag.from != null) return@awaitEachGesture
                                down.consume()
                                drag.from = i
                                try {
                                    while (true) {
                                        val change = awaitPointerEvent().changes.singleOrNull() ?: break
                                        if (change.id != down.id || change.isConsumed) break
                                        drag.moveBy(change.positionChange().y)
                                        change.consume()
                                        if (!change.pressed) {
                                            drag.target()?.takeIf { it != i }?.let { move(i, it) }
                                            break
                                        }
                                    }
                                } finally {
                                    drag.clear()
                                }
                            }
                        })
                        if (c.canRestart) TextAction(say.pluginRestart, { vm.turn(c.id, true) }, Modifier.testTag("plugin-restart-${c.id}"), enabled = !off)
                        else NoriSwitch(c.enabled, { on -> vm.turn(c.id, on) }, Modifier.testTag("plugin-on-${c.id}"), enabled = !off)
                    }
                }
            }
        }
        Spacer(Modifier.height(Space.section + LocalChromeInset.current))
    }
    InstallSheet(vm)
    BluetoothAsk(vm, row = false)
}

/**
 * What the repos offer: searched, narrowed to one repo when there are several, each row opening the
 * plugin's page. The title holds the repos and installing from a file.
 */
@Composable
fun PluginBrowser(vm: PluginsViewModel, pages: PluginPages) {
    val offers by vm.offers.collectAsStateWithLifecycle()
    val found by vm.found.collectAsStateWithLifecycle()
    val query by vm.query.collectAsStateWithLifecycle()
    val shown by vm.repoShown.collectAsStateWithLifecycle()
    val repos by vm.repos.collectAsStateWithLifecycle()
    val refused by vm.refused.collectAsStateWithLifecycle()
    val busy by vm.busy.collectAsStateWithLifecycle()
    val requestDownload = rememberPluginDownload()
    val pick = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri -> if (uri != null) vm.previewFile(uri) }
    LaunchedEffect(Unit) { vm.loadOffers() }
    Column(Modifier.fillMaxSize()) {
        LargeTitle(say.pluginsGet, trailing = {
            GlyphButton(Iconoir.FolderPlus, say.pluginsInstallFile, Modifier.testTag("plugin-install-file")) { pick.launchPicker(arrayOf("*/*")) }
            GlyphButton(Iconoir.Server, say.pluginRepos, Modifier.testTag("plugin-repos"), onClick = pages.repos)
        })
        SearchField(query, vm::search, say.pluginsSearch, Modifier.padding(horizontal = Space.gutter, vertical = 8.dp), testTag = "plugin-search")
        if (repos.size > 1) {
            SectionStrip(listOf(say.pluginsAll) + repos.map { it.called() }, repos.indexOfFirst { it.url == shown } + 1) {
                vm.showRepo(repos.getOrNull(it - 1)?.url)
            }
        }
        Refused(refused)
        offers.failed.forEach { f ->
            Quiet("${f.repo.called()} · ${f.problem.words()}", Modifier.padding(horizontal = Space.gutter, vertical = 4.dp))
        }
        if (found.isEmpty()) {
            Quiet(if (offers.loading) say.pluginsAsking else say.pluginsNoneFound, Modifier.padding(horizontal = Space.gutter, vertical = 16.dp))
        }
        CategoryPages(found, Modifier.weight(1f)) { shown ->
            shown.forEach { o ->
                val version = o.versions.firstOrNull()?.version.orEmpty()
                PluginLine(vm, o.id, o, o.name, o.about, say.pluginOfferLine(version, o.repo.called()), true, Modifier.testTag("offer-${o.id}"), { pages.open(o.id) }, Space.gutter) {
                    when (o.state) {
                        OfferState.NEW -> TextAction(if (busy == o.id) say.pluginInstalling else say.pluginInstall, { requestDownload { vm.previewOffer(o) } }, enabled = busy == null)
                        OfferState.UPDATE -> TextAction(if (busy == o.id) say.pluginInstalling else say.pluginUpdate, { requestDownload { vm.previewOffer(o) } }, enabled = busy == null)
                        OfferState.INSTALLED -> Quiet(say.pluginUpToDate)
                    }
                }
            }
        }
    }
    InstallSheet(vm)
    BluetoothAsk(vm, row = false)
}

/** The repos plugins come from, what each offers, adding one with the title's plus, and renaming one added. */
@Composable
fun PluginRepos(vm: PluginsViewModel) {
    val repos by vm.repos.collectAsStateWithLifecycle()
    val offers by vm.offers.collectAsStateWithLifecycle()
    var adding by remember { mutableStateOf(false) }
    var renaming by remember { mutableStateOf<Repo?>(null) }
    LaunchedEffect(Unit) { vm.loadOffers() }
    Column(Modifier.verticalScroll(rememberScrollState())) {
        LargeTitle(say.pluginRepos, trailing = { GlyphButton(Iconoir.Plus, say.pluginAddRepo, Modifier.testTag("plugin-add-repo")) { vm.addRepoAsked(); adding = true } })
        Spacer(Modifier.height(8.dp))
        GroupCard {
            repos.forEachIndexed { i, r ->
                val line = offers.failed.firstOrNull { it.repo.url == r.url }?.problem?.words() ?: when {
                    offers.loading && offers.offers.none { it.repo.url == r.url } -> say.pluginsAsking
                    else -> say.pluginRepoCount(offers.offers.count { it.repo.url == r.url })
                }
                GroupRow(
                    r.called(), onClick = if (r.official) null else ({ renaming = r }), modifier = Modifier.testTag("repo-${r.url}"),
                    subtitle = listOfNotNull(r.url.takeIf { !r.official }, line).joinToString("\n"), divider = i < repos.lastIndex,
                    trailing = if (r.official) null else ({ TextAction(say.remove, { vm.removeRepo(r.url) }, destructive = true) }),
                )
            }
        }
        Spacer(Modifier.height(Space.section + LocalChromeInset.current))
    }
    AddRepoSheet(vm, adding) { adding = false }
    NoriDialog(renaming, { renaming = null }) { r -> RenameDialog(r.called(), r.called(), { renaming = null }) { name -> vm.renameRepo(r.url, name); renaming = null } }
}

/** Why an install was refused, under what it was asked from. */
@Composable
private fun Refused(refused: String?) {
    refused?.let { Text(it, Modifier.padding(horizontal = Space.gutter, vertical = 4.dp).testTag("plugin-refused"), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error) }
}

/** A plugin's mark on a tile: its icon in ink, or its first letter without one. */
@Composable
internal fun PluginTile(vm: PluginsViewModel, id: String, offer: Offer?, name: String, side: Dp, shape: androidx.compose.ui.graphics.Shape = TileShape) {
    val ink = MaterialTheme.colorScheme.onSurface
    val icon by produceState(vm.iconRead(id), id) { value = java.util.Optional.ofNullable(vm.icon(id, offer)) }
    Box(Modifier.size(side).background(MaterialTheme.colorScheme.surfaceContainerHighest, shape), Alignment.Center) {
        Crossfade(icon, label = "plugin icon") { shown ->
            val bitmap = shown?.orElse(null)
            when {
                bitmap != null -> Image(bitmap.asImageBitmap(), null, Modifier.size(side * 0.6f), colorFilter = ColorFilter.tint(ink))
                shown != null -> Text(name.take(1).uppercase(), style = MaterialTheme.typography.titleMedium.copy(fontSize = (side.value * 0.42f).sp, fontWeight = FontWeight.SemiBold))
            }
        }
    }
}

/** A plugin as a provider to choose: its tile, name and about. */
@Composable
fun ProviderLine(vm: PluginsViewModel, id: String, offer: Offer?, name: String, about: String?, divider: Boolean, modifier: Modifier, trailing: @Composable () -> Unit = {}, open: () -> Unit) {
    val installing = vm.installing.collectAsStateWithLifecycle().value == id
    TiledLine({ PluginTile(vm, id, offer, name, 44.dp) }, name, about, say.pluginInstalling.takeIf { installing }, divider, modifier, open, GROUP_INSET) {
        if (installing) LoadingDots(dot = 5.dp) else trailing()
    }
}

/** The provider nori has without a plugin: as [ProviderLine], with [glyph] on its tile. */
@Composable
fun ProviderLine(glyph: ImageVector, name: String, about: String?, divider: Boolean, modifier: Modifier, trailing: @Composable () -> Unit = {}, open: () -> Unit) {
    TiledLine({
        Box(Modifier.size(44.dp).background(MaterialTheme.colorScheme.surfaceContainerHighest, TileShape), Alignment.Center) { Icon(glyph, null, Modifier.size(26.dp)) }
    }, name, about, null, divider, modifier, open, GROUP_INSET, trailing)
}

/** A plugin in a list: its tile, name, what it is on up to two lines, a quiet [line], and what ends the row. */
@Composable
private fun PluginLine(vm: PluginsViewModel, id: String, offer: Offer?, name: String, about: String?, line: String, divider: Boolean, modifier: Modifier, open: () -> Unit, inset: Dp = GROUP_INSET, trailing: @Composable () -> Unit) =
    TiledLine({ PluginTile(vm, id, offer, name, 44.dp) }, name, about, line, divider, modifier, open, inset, trailing)

@Composable
private fun TiledLine(tile: @Composable () -> Unit, name: String, about: String?, line: String?, divider: Boolean, modifier: Modifier, open: () -> Unit, inset: Dp, trailing: @Composable () -> Unit) {
    Column(modifier.fillMaxWidth()) {
        Row(Modifier.fillMaxWidth().clickable(onClick = open).padding(horizontal = inset, vertical = 12.dp), Arrangement.spacedBy(12.dp), Alignment.CenterVertically) {
            tile()
            Column(Modifier.weight(1f)) {
                Text(name, style = MaterialTheme.typography.bodyLarge, maxLines = 1, overflow = TextOverflow.Ellipsis)
                about?.let { Quiet(it, lines = 2) }
                if (line != null) Text(line, style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
            trailing()
        }
        if (divider) Hairline(startIndent = inset + 44.dp + 12.dp)
    }
}

/** A line in the quiet ink. */
@Composable
private fun Quiet(text: String, modifier: Modifier = Modifier, lines: Int = Int.MAX_VALUE) = Text(
    text, modifier, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant,
    maxLines = lines, overflow = TextOverflow.Ellipsis,
)

/** A sheet's paper: a title, what it says, then its buttons at the end, their words in line with the text. */
@Composable
private fun SheetPage(title: String, buttons: @Composable () -> Unit, content: @Composable ColumnScope.() -> Unit) {
    Column(Modifier.windowInsetsPadding(gestureBarRoom)) {
        SheetTitle(title)
        Column(Modifier.padding(horizontal = Space.gutter), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            content()
            Row(Modifier.align(Alignment.End).offset(x = 12.dp), Arrangement.spacedBy(4.dp)) { buttons() }
        }
    }
}

/**
 * A repo's address, asked under the warning that it isn't nori's: Add is the user agreeing. The sheet
 * stays while the repo is looked for, and says why one isn't added.
 */
@Composable
private fun AddRepoSheet(vm: PluginsViewModel, visible: Boolean, close: () -> Unit) {
    val adding by vm.repoAdding.collectAsStateWithLifecycle()
    NoriSheet(visible, close) {
        var typed by remember { mutableStateOf("") }
        val add = { if (typed.isNotBlank()) vm.addRepo(typed, close) }
        SheetPage(say.pluginAddRepo, {
            TextAction(say.cancel, close)
            TextAction(say.add, add, Modifier.testTag("repo-add"), enabled = typed.isNotBlank() && !adding.looking)
        }) {
            Quiet(say.pluginRepoWarning)
            FormField(
                typed, { typed = it }, Modifier.fillMaxWidth().testTag("repo-url"), label = { Text(say.pluginRepoUrl) },
                placeholder = { Text(say.pluginRepoHint) },
                supportingText = {
                    Crossfade(adding, label = "repo adding") { a ->
                        when {
                            a.looking -> Text(say.pluginRepoLooking, Modifier.testTag("repo-looking"))
                            a.problem != null -> Text(a.problem.words(), Modifier.testTag("repo-problem"), color = MaterialTheme.colorScheme.error)
                            else -> Text("")
                        }
                    }
                },
                singleLine = true, keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri), autofocus = true, onDone = add,
            )
        }
    }
}

/**
 * A plugin read but not installed, from a file or a repo: what it is and everything it may reach, before
 * Install. A new install lands on.
 */
@Composable
private fun InstallSheet(vm: PluginsViewModel) {
    val preview by vm.preview.collectAsStateWithLifecycle()
    val repos by vm.repos.collectAsStateWithLifecycle()
    // One asking to reach any website installs once the dialog after the sheet allows it.
    var askAnyHost by remember { mutableStateOf<String?>(null) }
    AnyHostDialog(askAnyHost, { askAnyHost = null }) { askAnyHost = null; vm.installPreview() }
    NoriSheet(preview, vm::dropPreview) { p ->
        val c = p.card
        SheetPage(c.name, {
            TextAction(say.cancel, vm::dropPreview)
            TextAction(say.pluginInstall, { if (c.anyHost != null) askAnyHost = c.name else vm.installPreview() }, Modifier.testTag("install-confirm"))
        }) {
            c.about?.let { Text(it) }
            Quiet(listOfNotNull(say.pluginVersion(c.version), c.kinds().takeIf { it.isNotEmpty() }, p.repo?.let { repoName(it, repos) }, say.pluginUnsigned.takeIf { p.key == null }).joinToString(" · "))
            val may = say.pluginMay(c)
            if (may.isNotEmpty()) Text(say.pluginMayTitle, style = MaterialTheme.typography.titleSmall)
            may.forEach { Text("· $it") }
        }
    }
}

/**
 * Asks for the Bluetooth permission a plugin needs ([PluginsViewModel.needsBluetooth]): at once after installing one (the
 * view model says so), and as a row on its page while it is missing.
 */
@Composable
private fun BluetoothAsk(vm: PluginsViewModel, modifier: Modifier = Modifier, row: Boolean = true) {
    if (android.os.Build.VERSION.SDK_INT < 31) return
    var allowed by remember { mutableStateOf(vm.bluetoothAllowed()) }
    val ask = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { granted -> allowed = granted; vm.bluetoothAnswered(granted) }
    val asked by vm.askBluetooth.collectAsStateWithLifecycle()
    LaunchedEffect(asked) { if (asked) ask.launch(android.Manifest.permission.BLUETOOTH_CONNECT) }
    if (row && !allowed) GroupCard(modifier) { GroupRow(say.allowBluetooth, { ask.launch(android.Manifest.permission.BLUETOOTH_CONNECT) }, icon = Iconoir.Bluetooth, chevron = true, divider = false) }
}

/** A row on plugin [id]'s page while a USB device of its waits for Android's permission. */
@Composable
private fun UsbAsk(vm: PluginsViewModel, id: String, modifier: Modifier = Modifier) {
    LifecycleStartEffect(id) { vm.lookForUsb(id); onStopOrDispose { } }
    val waits by vm.usbWaits.collectAsStateWithLifecycle()
    if (id in waits) GroupCard(modifier) { GroupRow(say.allowUsb, { vm.allowUsb(id) }, icon = Iconoir.Headset, chevron = true, divider = false) }
}

/** Asks whether plugin [name] may reach any website; null: not asking. */
@Composable
private fun AnyHostDialog(name: String?, close: () -> Unit, allow: () -> Unit) {
    NoriDialog(name != null, close) {
        AlertCard(
            title = { Text(say.allowAnyHostTitle(name.orEmpty())) },
            text = { Text(say.anyHostReach) },
            confirmButton = { TextAction(say.allow, allow, Modifier.testTag("any-host-allow")) },
            dismissButton = { TextAction(say.cancel, close) },
        )
    }
}

/** Removing a plugin, asked first. */
@Composable
private fun RemoveSheet(card: PluginCard?, close: () -> Unit, remove: (PluginCard) -> Unit) {
    NoriSheet(card, close) { c ->
        SheetPage(say.pluginRemoveTitle(c.name), {
            TextAction(say.cancel, close)
            TextAction(say.remove, { remove(c) }, Modifier.testTag("remove-confirm"), destructive = true)
        }) { Quiet(say.pluginRemoveText) }
    }
}

/**
 * A plugin's page, installed or only offered by a repo: what it is, the way to install or update it, its
 * switches and rows, its README, what it may do, the versions its repo offers. The header's menu moves and
 * removes it.
 */
@Composable
fun PluginPage(vm: PluginsViewModel, sound: SettingsViewModel, id: String, back: () -> Unit) {
    SoundPage(sound)
    val cards by vm.cards.collectAsStateWithLifecycle()
    val notice by vm.notice.collectAsStateWithLifecycle()
    val offers by vm.offers.collectAsStateWithLifecycle()
    val refused by vm.refused.collectAsStateWithLifecycle()
    val busy by vm.busy.collectAsStateWithLifecycle()
    val requestDownload = rememberPluginDownload()
    var removing by remember { mutableStateOf<PluginCard?>(null) }
    LaunchedEffect(Unit) { vm.loadOffers() }
    val card = cards.firstOrNull { it.id == id }
    val offer = remember(offers, card) { vm.offerOf(id, card) }
    val readme by produceState(emptyList<ReadmeBlock>(), id, offer?.readme) { value = vm.readme(id, offer) }
    val newest = offer?.versions?.firstOrNull()
    Column(Modifier.verticalScroll(rememberScrollState())) {
        val name = card?.name ?: offer?.name ?: return@Column
        Row(Modifier.padding(start = Space.gutter, end = Space.tight, top = 8.dp), Arrangement.spacedBy(14.dp), Alignment.CenterVertically) {
            PluginTile(vm, id, offer, name, 64.dp)
            Column(Modifier.weight(1f)) {
                Text(name, style = titled(MaterialTheme.typography.headlineSmall), maxLines = 2, overflow = TextOverflow.Ellipsis)
                val repos by vm.repos.collectAsStateWithLifecycle()
                val repo = (card?.repo ?: offer?.repo?.url.takeIf { card == null })?.let { repoName(it, repos) }
                Quiet(listOfNotNull(card?.stopped?.let(say::pluginStopped), card?.version ?: newest?.version, card?.kinds()?.takeIf { it.isNotEmpty() }, repo, say.pluginFromFile.takeIf { card != null && card.repo == null }).joinToString(" · "))
            }
            if (card?.canRestart == true) TextAction(say.pluginRestart, { vm.turn(id, true) }, Modifier.testTag("plugin-restart"))
            else if (card != null) {
                val named = say.pluginOn
                NoriSwitch(card.enabled, { on -> vm.turn(id, on) }, Modifier.testTag("plugin-on").semantics { contentDescription = named })
            }
            if (card != null) MoreButton(listOf(say.remove to { removing = card }))
        }
        Column(Modifier.padding(horizontal = Space.gutter, vertical = 10.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            (card?.about ?: offer?.about)?.let { Text(it, style = MaterialTheme.typography.bodyMedium) }
            notice?.takeIf { it.plugin == id }?.let { n ->
                Text(n.line, style = MaterialTheme.typography.bodySmall, color = if (n.problem) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant)
            }
            if (card == null && newest != null) PillButton(
                if (busy == id) say.pluginInstalling else say.pluginInstall, null, { requestDownload { vm.previewVersion(id, newest) } },
                Modifier.fillMaxWidth().testTag("plugin-install"), prominent = true, enabled = busy == null,
            )
            if (offer?.state == OfferState.UPDATE && newest != null) PillButton(
                if (busy == id) say.pluginInstalling else say.pluginUpdateTo(newest.version), null, { requestDownload { vm.previewVersion(id, newest) } },
                Modifier.fillMaxWidth().testTag("plugin-update"), prominent = true, enabled = busy == null,
            )
            refused?.let { Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error, modifier = Modifier.testTag("plugin-refused")) }
        }
        if (card != null) {
            if (vm.needsBluetooth(card) && card.enabled) BluetoothAsk(vm, Modifier.padding(top = Space.section))
            if (card.usb && card.enabled) UsbAsk(vm, id, Modifier.padding(top = Space.section))
            // An update that newly asks to reach any website waits for the user here.
            if (card.anyHost == false && card.packageId != null) {
                var asking by remember { mutableStateOf(false) }
                AnyHostDialog(card.name.takeIf { asking }, { asking = false }) { asking = false; vm.allowAnyHost(card) }
                GroupCard(Modifier.padding(top = Space.section)) { GroupRow(say.allowAnyHost, { asking = true }, icon = Iconoir.Globe, chevron = true, divider = false) }
            }
            // A device's settings are on the device's own page.
            PluginRows(vm, card, null) { "device-control" !in card.points || !it.onDevicePage() }
            PluginAssets(vm, id)
        }
        AnimatedVisibility(readme.isNotEmpty(), enter = fadeIn()) { Readme(readme) }
        val may = card?.let(say::pluginMay).orEmpty()
        if (may.isNotEmpty()) {
            GroupLabel(say.pluginMayTitle)
            GroupCard {
                may.forEachIndexed { i, line ->
                    Text(line, Modifier.padding(horizontal = GROUP_INSET, vertical = 12.dp), style = MaterialTheme.typography.bodyMedium)
                    if (i < may.lastIndex) Hairline(startIndent = GROUP_INSET)
                }
            }
        }
        if (offer != null || card?.repo != null) {
            val uri = androidx.compose.ui.platform.LocalUriHandler.current
            val versions = offer?.versions.orEmpty()
            GroupLabel(say.pluginVersions)
            GroupCard {
                if (card?.repo != null) Toggle(say.pluginKeepVersion, "", card.held, divider = versions.isNotEmpty() || offer?.source != null) { held -> vm.hold(id, held) }
                versions.forEachIndexed { i, v ->
                    GroupRow(
                        v.version, minHeight = 44.dp, value = v.released, divider = i < versions.lastIndex || offer?.source != null,
                        trailing = {
                            if (v.version != (card?.version ?: newest?.version)) TextAction(say.pluginInstall, { requestDownload { vm.previewVersion(id, v) } }, Modifier.padding(start = 8.dp), enabled = busy == null)
                        },
                    )
                }
                offer?.source?.let { src -> GroupRow(say.pluginSource, { runCatching { uri.openUri(src) } }, minHeight = 44.dp, value = android.net.Uri.parse(src).host, chevron = true, divider = false) }
            }
        }
        Spacer(Modifier.height(Space.section + LocalChromeInset.current))
    }
    InstallSheet(vm)
    RemoveSheet(removing, { removing = null }) { c -> vm.uninstall(c.id); removing = null; back() }
}

/** A plugin's README under its label. */
@Composable
private fun Readme(blocks: List<ReadmeBlock>) {
    val type = MaterialTheme.typography
    Column {
        GroupLabel(say.pluginAbout)
        Column(Modifier.padding(horizontal = Space.gutter), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            blocks.forEach { b ->
                when (b) {
                    is ReadmeBlock.Heading -> Text(b.text, Modifier.padding(top = 6.dp), style = if (b.level <= 2u) type.titleMedium else type.titleSmall)
                    is ReadmeBlock.Text -> Text(b.text, style = type.bodyMedium)
                    is ReadmeBlock.Item -> Row { Text("•", Modifier.padding(end = 8.dp), style = type.bodyMedium); Text(b.text, style = type.bodyMedium) }
                    is ReadmeBlock.Code -> Text(
                        b.text, Modifier.fillMaxWidth().background(MaterialTheme.colorScheme.surfaceContainer, TileShape).horizontalScroll(rememberScrollState()).padding(10.dp),
                        style = type.bodySmall.copy(fontFamily = androidx.compose.ui.text.font.FontFamily.Monospace), softWrap = false,
                    )
                }
            }
        }
    }
}

/** A plugin's assets as status lines, with the way to fetch them on mobile data while one waits for Wi-Fi. */
@Composable
private fun PluginAssets(vm: PluginsViewModel, id: String) {
    val all by vm.assets.collectAsStateWithLifecycle()
    val assets = all[id].orEmpty()
    if (assets.isEmpty()) return
    Spacer(Modifier.height(Space.section))
    GroupCard {
        assets.forEachIndexed { i, a -> GroupRow(say.pluginAsset(a), minHeight = 44.dp, divider = i < assets.lastIndex) }
        if (assets.any { it.state is dev.nori.music.ffi.plugins.AssetState.WaitingForWifi }) GroupRow(say.pluginAssetsOnMobile, { vm.allowMobileAssets(id) }, minHeight = 44.dp, divider = false)
    }
}

/**
 * A plugin turned on or a row changed is heard at once while this page is in sight: it is a sound page
 * tuned from its first look, so even the first change does not wait for the deep buffer to drain. [sound]
 * is the app's one SettingsViewModel, which counts every sound page in sight: a page coming in sight
 * starts before the one it covers stops.
 */
@Composable
private fun SoundPage(sound: SettingsViewModel) {
    LifecycleStartEffect(sound) { sound.soundPageShown(dev.nori.music.ffi.queue.SoundPage.PLUGIN, true); onStopOrDispose { sound.soundPageShown(dev.nori.music.ffi.queue.SoundPage.PLUGIN, false) } }
}

private val PluginCard.canRestart get() = stopped != null && stopped != Stopped.INCOMPATIBLE

/** The plugins’ own rows, immediately after the outputs. */
@Composable
fun PluginDeviceSections(vm: PluginsViewModel, sound: SettingsViewModel) {
    val cards by vm.deviceCards.collectAsStateWithLifecycle()
    // With plugins' rows on it, the sheet is a sound page: what they change is heard at once.
    if (cards.any { it.stopped == null }) DisposableEffect(sound) { sound.soundPageShown(dev.nori.music.ffi.queue.SoundPage.PLUGIN, true); onDispose { sound.soundPageShown(dev.nori.music.ffi.queue.SoundPage.PLUGIN, false) } }
    cards.forEach { c ->
        val stopped = c.stopped
        if (stopped == null) PluginRows(vm, c, null, flat = true)
        else DeviceRow(c.name, Iconoir.InfoCircle, say.pluginStopped(stopped), enabled = false, wraps = true) {}
    }
}

/**
 * [card]'s rows in cards as nori's own settings pages draw theirs: each section row the label over the card
 * after it. With [title] (a page of nori's own showing them), every label starts with it and the rows before
 * the first section are under it alone; without, those rows are under a gap. Rows its plugin hides are left out.
 */
/** Whether a device-controlling plugin's row is a setting of the device, rather than about the plugin. */
internal fun PluginRow.onDevicePage() = dev.nori.music.ffi.plugins.rowOnDevicePage(kind)

@Composable
fun PluginRows(vm: PluginsViewModel, card: PluginCard, title: String?, page: String? = null, flat: Boolean = false, only: (PluginRow) -> Boolean = { true }) {
    val status by vm.status.collectAsStateWithLifecycle()
    val shown by vm.shown.collectAsStateWithLifecycle()
    var opened by remember { mutableStateOf<String?>(null) }
    val groups = mutableListOf<Pair<String?, MutableList<PluginRow>>>(title to mutableListOf())
    card.rows.filter { it.page == page && only(it) && shown[RowRef(card.id, it.id)]?.shown != false }.forEach { r ->
        if (r.kind == RowKind.SECTION) groups += (title?.let { say.pluginSection(it, r.label) } ?: r.label) to mutableListOf() else groups.last().second += r
    }
    groups.filter { it.second.isNotEmpty() }.forEach { (label, rows) ->
        val content: @Composable () -> Unit = {
            rows.forEachIndexed { i, r ->
                val enabled = shown[RowRef(card.id, r.id)]?.enabled != false
                PluginRowView(card, r, status[RowRef(card.id, r.id)], enabled, !flat && i < rows.lastIndex, vm) { opened = r.id }
            }
        }
        if (flat) content() else {
            if (label != null) GroupLabel(label) else Spacer(Modifier.height(Space.section))
            GroupCard { content() }
        }
    }
    NoriDialog(opened?.let { o -> card.rows.firstOrNull { it.id == o } }, { opened = null }, DialogStyle.Page) { p -> PluginSubpage(vm, card, p) }
}

/** One of a plugin's pages ([RowKind.PAGE]) over the whole screen: its name, its hint, the rows on it. */
@Composable
private fun PluginSubpage(vm: PluginsViewModel, card: PluginCard, page: PluginRow) {
    androidx.compose.material3.Surface(Modifier.fillMaxSize()) {
        Column(Modifier.systemBarsPadding().verticalScroll(rememberScrollState())) {
            LargeTitle(page.label, Modifier.padding(top = 16.dp))
            page.hint?.let { Quiet(it, Modifier.padding(horizontal = Space.gutter, vertical = 4.dp)) }
            PluginRows(vm, card, null, page.id)
            Spacer(Modifier.height(Space.section))
        }
    }
}

/** A plugin's glyph as the app's own icon. */
@Composable
internal fun pluginGlyph(g: Glyph): ImageVector = when (g) {
    Glyph.SPARKLE -> Iconoir.Sparks
    Glyph.INFO -> Iconoir.InfoCircle
    Glyph.SHARE -> Iconoir.ShareIos
    Glyph.LINK -> Iconoir.ShareAndroid
    Glyph.SEARCH -> Iconoir.Search
    Glyph.HEART -> Kanji.Seal
    Glyph.DOWNLOAD -> Iconoir.Download
    Glyph.ADD -> Iconoir.PlusCircle
    Glyph.PLAY -> Iconoir.Play
    Glyph.TUNE -> Iconoir.ControlSlider
    Glyph.HEADPHONES -> Iconoir.Headset
    Glyph.SPEAKER -> Iconoir.SoundHigh
    Glyph.BATTERY -> Iconoir.Battery
    Glyph.TOUCH -> Iconoir.Tap
    Glyph.TIMER -> Iconoir.Timer
    Glyph.GAUGE -> Iconoir.DashboardSpeed
    Glyph.WAVE -> Iconoir.SineWave
    Glyph.BLUETOOTH -> Iconoir.Bluetooth
    Glyph.GEAR -> Iconoir.Settings
    Glyph.GLOBE -> Iconoir.Globe
    Glyph.KEY -> Iconoir.Key
    Glyph.PERSON -> Iconoir.User
}

@Composable
private fun PluginRowView(card: PluginCard, r: PluginRow, status: String?, enabled: Boolean, divider: Boolean, vm: PluginsViewModel, open: () -> Unit) {
    val dim = Modifier.alpha(if (enabled) 1f else DIMMED)
    val icon = r.glyph?.let { pluginGlyph(it) }
    when (r.kind) {
        RowKind.SWITCH -> Toggle(r.label, r.hint.orEmpty(), (r.value as? Value.Switch)?.v1 == true, enabled = enabled, divider = divider) { vm.set(card.id, r.id, Value.Switch(it)) }
        RowKind.CHOICE -> {
            var open by remember { mutableStateOf(false) }
            val chosen = (r.value as? Value.Choice)?.v1?.toInt()
            val selected = chosen?.let(r.options::getOrNull)
            val searchable = remember(r.options.size) { dev.nori.music.ffi.library.filterSearchOffered(r.options.size.toUInt()) }
            val pick = { i: Int ->
                if (i != chosen) vm.set(card.id, r.id, Value.Choice(i.toUInt()))
                open = false
            }
            GroupRow(
                r.label, if (enabled) ({ open = true }) else null, dim, icon = icon, chevron = true, divider = divider,
                subtitle = if (searchable) selected else r.hint, value = if (searchable) null else selected,
                trailing = {
                    if (!searchable) NoriPopover(open, { open = false }) {
                        r.options.forEachIndexed { i, o -> PopoverItem(o, chosen = i == chosen) { pick(i) } }
                    }
                },
            )
            if (searchable) NoriSheet(open, { open = false }) {
                var query by remember { mutableStateOf("") }
                val shown = remember(r.options, query) { dev.nori.music.ffi.library.matchingChoices(r.options, query) }
                val list = rememberLazyListState(initialFirstVisibleItemIndex = ((chosen ?: 0) - 3).coerceAtMost(r.options.lastIndex).coerceAtLeast(0))
                SheetTitle(r.label)
                Column(Modifier.padding(horizontal = Space.gutter).windowInsetsPadding(gestureBarRoom), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    r.hint?.let { Quiet(it) }
                    SearchField(query, { query = it; list.requestScrollToItem(0) }, say.filterValues)
                    GroupCard {
                        LazyColumn(Modifier.remoteRestores().height(360.dp), state = list) {
                            if (shown.isEmpty()) item { Quiet(say.nothingMatches, Modifier.padding(16.dp)) }
                            items(shown.size) { position ->
                                val i = shown[position].toInt()
                                PopoverItem(r.options[i], chosen = i == chosen) { pick(i) }
                            }
                        }
                    }
                }
            }
        }
        RowKind.FLAGS -> {
            val on = (r.value as? Value.Flags)?.v1 ?: 0uL
            Chips(r, dim, divider, { i -> on and (1uL shl i) != 0uL }) { i -> if (enabled) vm.switchFlag(card.id, r.id, i.toUInt()) }
        }
        RowKind.SEGMENTS -> {
            val chosen = (r.value as? Value.Choice)?.v1?.toInt()
            Chips(r, dim, divider, { it == chosen }) { i -> if (enabled && i != chosen) vm.set(card.id, r.id, Value.Choice(i.toUInt())) }
        }
        RowKind.METER -> {
            val v = (r.value as? Value.Level)?.v1
            val (min, max) = (r.min ?: 0.0) to (r.max ?: 1.0)
            val shownValue = v?.let { Fmt.fixed(it, r.decimals.toInt()).let { t -> r.unit?.let { u -> say.pluginUnit(t, u) } ?: t } }
            GroupRow(r.label, modifier = dim, subtitle = r.hint, value = shownValue, icon = icon, divider = v == null && divider)
            if (v != null) {
                Meter(((v - min) / (max - min).takeIf { it > 0.0 }.let { it ?: 1.0 }).toFloat(), dim.padding(start = if (icon != null) GROUP_INSET * 2 + GROUP_ICON else GROUP_INSET, end = GROUP_INSET, bottom = 12.dp))
                if (divider) Hairline(startIndent = GROUP_INSET)
            }
        }
        RowKind.PAGE -> GroupRow(r.label, if (enabled) open else null, dim.testTag("page-${r.id}"), subtitle = r.hint, icon = icon, chevron = true, divider = divider)
        RowKind.LEVEL -> {
            val min = (r.min ?: 0.0).toFloat()
            // A plugin's own numbers: one that names its ends the wrong way round gets a slider that stands still.
            val max = (r.max ?: 1.0).toFloat().coerceAtLeast(min)
            val step = r.step?.toFloat()?.takeIf { it > 0f }
            val value = ((r.value as? Value.Level)?.v1 ?: r.min ?: 0.0).toFloat()
            val shownValue = Fmt.fixed(value.toDouble(), r.decimals.toInt()).let { v -> r.unit?.let { say.pluginUnit(v, it) } ?: v }
            Text(say.pluginLevel(r.label, shownValue), dim.padding(start = GROUP_INSET, end = GROUP_INSET, top = 10.dp), style = MaterialTheme.typography.bodySmall)
            r.hint?.let { Quiet(it, dim.padding(horizontal = GROUP_INSET)) }
            NoriSlider(value, min..max, { v ->
                val snapped = step?.let { s -> (min + kotlin.math.round((v - min) / s) * s).coerceIn(min, max) } ?: v
                if (snapped != value) vm.set(card.id, r.id, Value.Level(snapped.toDouble()))
            }, Modifier.padding(horizontal = GROUP_INSET).testTag("level-${r.id}"), enabled = enabled, step = step)
            if (divider) Hairline(startIndent = GROUP_INSET)
        }
        RowKind.TEXT, RowKind.SECRET -> {
            val stored = (r.value as? Value.Text)?.v1.orEmpty()
            var text by remember(stored) { mutableStateOf(stored) }
            val changed = text != stored
            Column(dim) {
                GroupField(
                    text, { text = it }, label = r.label, placeholder = say.notSet, supporting = r.hint, enabled = enabled, divider = divider && !changed,
                    visualTransformation = if (r.kind == RowKind.SECRET) PasswordVisualTransformation() else androidx.compose.ui.text.input.VisualTransformation.None,
                    onDone = { if (changed) vm.set(card.id, r.id, Value.Text(text)) },
                )
                if (changed) {
                    TextAction(say.save, { vm.set(card.id, r.id, Value.Text(text)) }, Modifier.padding(start = GROUP_INSET - 12.dp), enabled = enabled)
                    if (divider) Hairline(startIndent = GROUP_INSET)
                }
            }
        }
        RowKind.ACTION -> GroupRow(r.label, if (enabled) ({ vm.act(card.id, r.id) }) else null, dim, subtitle = r.hint, icon = icon, divider = divider)
        RowKind.STATUS -> GroupRow(r.label, modifier = dim, subtitle = r.hint, value = status, icon = icon, divider = divider)
        RowKind.NOTE -> {
            Text(r.label, Modifier.padding(horizontal = GROUP_INSET, vertical = 8.dp), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
            if (divider) Hairline(startIndent = GROUP_INSET)
        }
        RowKind.LINK -> {
            val uri = androidx.compose.ui.platform.LocalUriHandler.current
            GroupRow(
                r.label, r.url?.takeIf { enabled }?.let { u -> { runCatching { uri.openUri(u) } } }, dim,
                subtitle = r.hint, value = r.url?.let { android.net.Uri.parse(it).host }, icon = icon, chevron = true, divider = divider,
            )
        }
        RowKind.SECTION -> {}
    }
}

/** A row whose options are chips sharing its width ([RowKind.FLAGS], [RowKind.SEGMENTS]), [lit] the ones on. */
@Composable
private fun Chips(r: PluginRow, modifier: Modifier, divider: Boolean, lit: (Int) -> Boolean, onClick: (Int) -> Unit) {
    Column(modifier.fillMaxWidth().padding(horizontal = GROUP_INSET, vertical = 12.dp)) {
        Text(r.label, style = MaterialTheme.typography.bodyLarge)
        r.hint?.let { Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant) }
        ChipRow(r.options, lit, multiple = r.kind == RowKind.FLAGS, onClick = onClick)
    }
    if (divider) Hairline(startIndent = GROUP_INSET)
}

/** How full a [RowKind.METER] is, 0 to 1: the seek bar's track and fill. */
@Composable
private fun Meter(full: Float, modifier: Modifier) {
    val ink = MaterialTheme.colorScheme.onSurface
    Box(modifier.fillMaxWidth().height(4.dp).background(ink.copy(alpha = 0.22f), PillShape)) {
        Box(Modifier.fillMaxWidth(full.coerceIn(0f, 1f)).height(4.dp).background(ink, PillShape))
    }
}
