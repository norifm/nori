package dev.nori.music.app.vm

import android.app.Application
import android.net.Uri
import dev.nori.music.Nori
import dev.nori.music.app.R
import dev.nori.music.ffi.WelcomeChoices
import dev.nori.music.ffi.welcomeChoices
import dev.nori.music.ffi.plugins.Offer
import dev.nori.music.ffi.plugins.PluginCard
import dev.nori.music.ffi.plugins.Refusal
import dev.nori.music.ffi.plugins.RepoAdd
import dev.nori.music.ffi.plugins.RepoFailure
import dev.nori.music.ffi.plugins.RepoProblem
import dev.nori.music.ffi.plugins.Value
import dev.nori.music.ffi.plugins.Noise
import dev.nori.music.ffi.plugins.PluginPreview
import dev.nori.music.ffi.plugins.Version
import dev.nori.music.ffi.plugins.offerFor
import dev.nori.music.ffi.plugins.offersFound
import dev.nori.music.ffi.plugins.offersToUpdate
import dev.nori.music.ffi.plugins.providerOffers
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.flowOn
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import dev.nori.music.logged
import kotlinx.coroutines.withContext

/** A repo being added: [looking] for it, then why it wasn't added. */
data class RepoAdding(val looking: Boolean = false, val problem: RepoProblem? = null)

/** What the repos offer: [loading] while they are asked, then the offers and the repos that couldn't be read. */
data class OffersUi(val loading: Boolean = false, val offers: List<Offer> = emptyList(), val failed: List<RepoFailure> = emptyList())

/** A single catalog snapshot keeps the progress row in place until the provider offers are filtered. */
data class WelcomeCatalog(val choices: WelcomeChoices, val offers: List<Offer>, val checking: Boolean, val problem: RepoProblem?)

/**
 * Settings › Plugins, its browser and repos: the installed plugins (the core's cards, in the plugins' own
 * words), what the repos offer, and each plugin's rows. Every call into the plugin host runs off the main thread.
 */
class PluginsViewModel(app: Application) : NoriViewModel(app) {
    private val host = nori.plugins
    private val res get() = dev.nori.music.app.ui.say.resources

    val cards = host.cards
    val repos = host.repos
    val status = host.status
    /** Each plugin's assets and where they stand. */
    val assets = host.assets
    val shown = host.shown
    val notice = host.notice

    // Null until the first request, distinct from a request that ended without a response.
    private val asking = MutableStateFlow<Boolean?>(null)
    val offers: StateFlow<OffersUi> = combine(host.offersRead, asking) { read, loading -> OffersUi(loading == true, read?.offers.orEmpty(), read?.failed.orEmpty()) }
        .stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), OffersUi(false, host.offersRead.value?.offers.orEmpty(), host.offersRead.value?.failed.orEmpty()))

    private val _query = MutableStateFlow("")
    /** What the browser's search says. */
    val query: StateFlow<String> = _query

    private val _repoShown = MutableStateFlow<String?>(null)
    /** The one repo the browser shows; null for all. */
    val repoShown: StateFlow<String?> = _repoShown

    /** The browser's offers: those found, by name. */
    val found: StateFlow<List<Offer>> = combine(offers, _query, _repoShown) { o, q, r -> logged("plugin offers found") { offersFound(o.offers, q, r) } ?: emptyList() }
        .flowOn(Dispatchers.Default).stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), emptyList())

    /** Plugins that would add a kind of profile if they were on. */
    val providerOffers: StateFlow<List<Offer>> = combine(offers, cards, nori.settings.prefs) { o, c, p -> logged("provider offers") { providerOffers(o.offers, c, p.pluginsOff) } ?: emptyList() }
        .flowOn(Dispatchers.Default).stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), emptyList())

    val welcomeCatalog by lazy {
        combine(host.providers, host.offersRead, asking, cards, nori.settings.prefs) { providers, read, loading, installed, prefs ->
            val offers = logged("welcome offers") { providerOffers(read?.offers.orEmpty(), installed, prefs.pluginsOff) }.orEmpty()
            val choices = welcomeChoices(providers.map { it.kind }, offers.map { it.id })
            val problem = if (read == null && loading == false) RepoProblem.UNREACHABLE else read?.failed?.firstOrNull()?.problem
            WelcomeCatalog(choices, offers, loading ?: (read == null), problem)
        }.flowOn(Dispatchers.Default).stateIn(
            viewModelScope, SharingStarted.WhileSubscribed(5_000),
            WelcomeCatalog(welcomeChoices(host.providers.value.map { it.kind }, emptyList()), emptyList(), true, null),
        )
    }

    /** Updates waiting for plugins not kept at their version. */
    val updates: StateFlow<List<Offer>> = combine(offers, cards) { o, c -> logged("plugin updates") { offersToUpdate(o.offers, c) } ?: emptyList() }
        .flowOn(Dispatchers.Default).stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), emptyList())

    /** What the repos hold of plugin [id]: from its own repo when installed. */
    fun offerOf(id: String, card: PluginCard?): Offer? = offerFor(offers.value.offers, id, card)

    fun search(query: String) { _query.value = query }

    fun showRepo(url: String?) { _repoShown.value = url }

    /** Plugin [id]'s icon as last read, if it was. */
    fun iconRead(id: String) = host.iconRead(id)

    suspend fun icon(id: String, offer: Offer?) = host.icon(id, offer)

    /** Plugin [id]'s README, empty without one. */
    suspend fun readme(id: String, offer: Offer?) = host.readme(id, offer)

    private val _refused = MutableStateFlow<String?>(null)
    /** Why the last install was refused, in words. */
    val refused: StateFlow<String?> = _refused

    private val _preview = MutableStateFlow<PluginPreview?>(null)
    /** A package read but not installed: its install sheet shows what it is and may reach. */
    val preview: StateFlow<PluginPreview?> = _preview

    /** The sheet put away: nothing is installed. */
    fun dropPreview() { _preview.value = null }

    /** Installs what the sheet showed, on when new; one that [needsBluetooth] asks for the permission. */
    fun installPreview() {
        val p = _preview.value ?: return
        _preview.value = null
        _installing.value = p.card.id
        // [refusing] catches the install's failure.
        viewModelScope.launch {
            if (refusing { host.installPreview(p) } != null && needsBluetooth(p.card) && !bluetoothAllowed()) _askBluetooth.value = true
            if (p.card.usb && _refused.value == null) allowUsb(p.card.id)
            _installing.value = null
            loadOffers()
        }
    }

    private val _installing = MutableStateFlow<String?>(null)
    /** The plugin whose install is on its way. */
    val installing: StateFlow<String?> = _installing

    private val _fetching = MutableStateFlow<String?>(null)

    /**
     * The plugin whose package is on its way, for its install sheet, or whose install is: no other version is
     * asked for meanwhile, so a tap again on a slow connection doesn't fetch it twice and show its sheet twice.
     */
    val busy: StateFlow<String?> = combine(_fetching, _installing) { f, i -> f ?: i }
        .stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), null)

    /** The connected devices plugins control. */
    val controlled = host.controlled

    fun setNoise(device: String, noise: Noise) = viewModelScope.launch { logged("plugins: setNoise") { host.setNoise(device, noise) } }

    private val _askBluetooth = MutableStateFlow(false)
    /** A plugin that [needsBluetooth] was just installed without the permission: it is asked for. */
    val askBluetooth: StateFlow<Boolean> = _askBluetooth

    /** Android's Bluetooth permission is for reaching devices, and for hearing an audio device connect (its wake). */
    fun needsBluetooth(card: PluginCard): Boolean = card.bluetooth || dev.nori.music.ffi.plugins.WakeEvent.BLUETOOTH_CONNECTED in card.wakes

    fun bluetoothAllowed(): Boolean = android.os.Build.VERSION.SDK_INT < 31 ||
        androidx.core.content.ContextCompat.checkSelfPermission(getApplication(), android.Manifest.permission.BLUETOOTH_CONNECT) == android.content.pm.PackageManager.PERMISSION_GRANTED

    fun bluetoothAnswered(granted: Boolean) {
        _askBluetooth.value = false
        if (!granted) return
        nori.outputs.readNames()
        viewModelScope.launch { logged("plugins: bluetoothGranted") { host.bluetoothGranted() } }
    }

    private val _usbWaits = MutableStateFlow<Set<String>>(emptySet())
    /** The plugins with a USB device attached that Android hasn't allowed yet, as last looked for. */
    val usbWaits: StateFlow<Set<String>> = _usbWaits

    /** Plugin [id]'s page came in sight: it offers to allow a device that waits. */
    fun lookForUsb(id: String) = viewModelScope.launch {
        logged("plugins: usbWaits") { host.usbWaits(id) }?.let { waits -> _usbWaits.update { if (waits) it + id else it - id } }
    }

    /** Android asks for plugin [id]'s attached devices. */
    fun allowUsb(id: String) = viewModelScope.launch {
        logged("plugins: askUsb") { host.askUsb(id) }
        lookForUsb(id)
    }

    /** The plugins whose rows show on the devices sheet too. */
    val deviceCards = host.deviceCards

    /** Rows set in the order they were set: a slider's steps must not land out of order. */
    private val writes = Dispatchers.IO.limitedParallelism(1)

    init {
        viewModelScope.launch { logged("plugins: refresh") { host.refresh() } }
    }

    fun loadOffers() {
        if (asking.value == true) return
        asking.value = true
        viewModelScope.launch { logged("plugin offers") { host.offers() }; asking.value = false }
    }

    /** Copies the picked package to the cache and shows its install sheet from there. */
    // The copy and [previewing] catch what fails.
    fun previewFile(uri: Uri) = viewModelScope.launch {
        val file = java.io.File(getApplication<Application>().cacheDir, "picked.noriplugin")
        val copied = withContext(Dispatchers.IO) {
            runCatching { getApplication<Application>().contentResolver.openInputStream(uri)?.use { i -> file.outputStream().use { i.copyTo(it) } } }.getOrNull() != null
        }
        if (!copied) { _refused.value = res.getString(R.string.plugins_refused_unreadable); return@launch }
        previewing { host.previewFile(file.path) }
    }

    /**
     * Installs [offer]'s newest version without its sheet and turns it on, for the first run's welcome where
     * picking it asked for it; one installed already only turns on. Whether it is on.
     */
    suspend fun installPicked(offer: Offer): Boolean {
        if (cards.value.none { it.id == offer.id }) {
            val version = offer.versions.firstOrNull() ?: return false
            refusing { host.installVersion(version) } ?: return false
        }
        return logged("plugins: turning ${offer.id} on") { host.turn(offer.id, true) } != null
    }

    /** Shows the install sheet of [offer]'s newest version. */
    fun previewOffer(offer: Offer) = offer.versions.firstOrNull()?.let { previewVersion(offer.id, it) }

    /** Shows the install sheet of plugin [id]'s [version], newer or older than the one here, unless one is [busy]. */
    fun previewVersion(id: String, version: Version) {
        if (_fetching.value != null || _installing.value != null) return
        _fetching.value = id
        // [previewing] catches the fetch's failure.
        viewModelScope.launch {
            previewing { host.previewVersion(version) }
            _fetching.value = null
        }
    }

    private suspend fun previewing(read: suspend () -> PluginPreview) {
        _preview.value = refusing(read)
    }

    fun hold(id: String, held: Boolean) = viewModelScope.launch { logged("plugins: hold") { host.hold(id, held) } }

    /** [step]'s answer; a refusal is said instead, and null. */
    private suspend fun <T> refusing(step: suspend () -> T): T? {
        _refused.value = null
        return try {
            step()
        } catch (e: Refusal) {
            _refused.value = refusalWords(e)
            null
        } catch (e: kotlinx.coroutines.CancellationException) {
            throw e
        } catch (e: Exception) {
            dev.nori.music.NoriLog.w("plugin install: ${e.message}")
            _refused.value = res.getString(R.string.plugins_refused_other)
            null
        }
    }

    private fun refusalWords(e: Refusal): String = when (e) {
        is Refusal.Unreadable -> res.getString(R.string.plugins_refused_unreadable)
        is Refusal.Api -> res.getString(R.string.plugins_refused_api)
        is Refusal.Needs -> res.getString(R.string.plugins_refused_needs, e.v1.joinToString(", "))
        is Refusal.Id -> res.getString(R.string.plugins_refused_id)
        is Refusal.UnknownKey -> res.getString(R.string.plugins_refused_key, e.v1)
        is Refusal.Signature -> res.getString(R.string.plugins_refused_signature)
        is Refusal.OtherKey -> res.getString(R.string.plugins_refused_other_key)
    }

    fun turn(id: String, on: Boolean) = viewModelScope.launch { logged("plugins: turn") { host.turn(id, on) } }

    /** The devices sheet shows (true) or went (false). */
    fun outputPicker(open: Boolean) { viewModelScope.launch(kotlinx.coroutines.Dispatchers.IO) { logged("plugins: outputPicker") { host.outputPicker(open) } } }

    /** The switch over every plugin: the setting, then the plugin host told. */
    fun allOff(settings: SettingsViewModel, off: Boolean) {
        if (settings.set("pluginsOff", off.toString())) viewModelScope.launch { logged("plugins: switched") { host.switched() } }
    }

    /** Moves plugin [id] by [by] places in the installed list. */
    fun move(id: String, by: Int) {
        val now = cards.value
        val at = now.indexOfFirst { it.id == id }.takeIf { it >= 0 } ?: return
        val to = (at + by).coerceIn(now.indices)
        if (to != at) viewModelScope.launch { logged("plugins: place") { host.place(id, to) } }
    }

    fun uninstall(id: String) = viewModelScope.launch { logged("plugins: uninstall") { host.uninstall(id) } }

    fun set(id: String, row: String, value: Value) = viewModelScope.launch(writes) { logged("plugins: set") { host.set(id, row, value) } }

    fun switchFlag(id: String, row: String, at: UInt) = viewModelScope.launch(writes) { logged("plugins: switchFlag") { host.switchFlag(id, row, at) } }

    fun act(id: String, row: String) = viewModelScope.launch { logged("plugins: act") { host.act(id, row) } }

    fun allowMobileAssets(id: String) = viewModelScope.launch { logged("plugins: allowMobileAssets") { host.allowMobileAssets(id) } }

    /** Lets [card]'s plugin connect to any website: an update that newly asks, allowed on its page. */
    fun allowAnyHost(card: PluginCard) = viewModelScope.launch { refusing { host.allowAnyHost(card) } }

    private val _repoAdding = MutableStateFlow(RepoAdding())
    /** The repo being added: looked for, or why it wasn't. */
    val repoAdding: StateFlow<RepoAdding> = _repoAdding

    /** The add sheet opened afresh. */
    fun addRepoAsked() { _repoAdding.value = RepoAdding() }

    /** Adds the repo [typed] names, then [added]. */
    fun addRepo(typed: String, added: () -> Unit) = viewModelScope.launch {
        if (_repoAdding.value.looking) return@launch
        _repoAdding.value = RepoAdding(looking = true)
        when (val r = logged("plugins: addRepo") { host.addRepo(typed) }) {
            is RepoAdd.Added -> { _repoAdding.value = RepoAdding(); added(); loadOffers() }
            is RepoAdd.Failed -> _repoAdding.value = RepoAdding(problem = r.problem)
            // Failed outright: the sheet asks again.
            null -> _repoAdding.value = RepoAdding()
        }
    }

    /**
     * Plugin [id] ready to install from its page, then [open]: when a profile sync brought plays from it,
     * the repo it came from on the other device is added here first if it is missing.
     */
    fun bring(id: String, open: () -> Unit) {
        viewModelScope.launch {
            logged("plugins: bring") {
                val repo = nori.sync.call { it.neededPlugins() }.firstOrNull { it.id == id }?.repo
                if (repo != null && repos.value.none { it.url == repo }) host.addRepo(repo)
                loadOffers()
            }
            open()
        }
    }

    fun renameRepo(url: String, name: String) = viewModelScope.launch { logged("plugins: renameRepo") { host.renameRepo(url, name) } }

    fun removeRepo(url: String) = viewModelScope.launch { logged("plugins: removeRepo") { host.removeRepo(url) }; loadOffers() }
}
