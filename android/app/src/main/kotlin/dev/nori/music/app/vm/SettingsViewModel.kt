package dev.nori.music.app.vm

import android.app.Application
import dev.nori.music.ffi.model.IngestStats
import dev.nori.music.logged
import dev.nori.music.net.said
import dev.nori.music.playback.DacState
import dev.nori.music.playback.DeviceSound
import dev.nori.music.playback.Outputs
import dev.nori.music.ffi.settings.StoredPrefs
import dev.nori.music.ffi.settings.SavedServer
import dev.nori.music.ffi.settings.ProfilePlace
import dev.nori.music.ffi.settings.MemberUnder
import dev.nori.music.ffi.settings.PlaybackChoice
import dev.nori.music.ffi.settings.ServerKind
import dev.nori.music.app.ui.say
import dev.nori.music.ffi.cert.CertException
import dev.nori.music.net.describeConnectionError
import dev.nori.music.ffi.model.MusicFolder
import dev.nori.music.ffi.settings.SoundBand
import dev.nori.music.ffi.devices.ChoiceKind
import dev.nori.music.ffi.devices.deviceRows
import dev.nori.music.ffi.settings.eqPresets
import dev.nori.music.ffi.settings.SoundTool
import dev.nori.music.ffi.settings.EqLevel
import dev.nori.music.ffi.settings.SettingChange
import dev.nori.music.ffi.settings.newServerId
import dev.nori.music.ffi.settings.soundFromJson
import dev.nori.music.ffi.settings.storageIndexFiles
import dev.nori.music.ffi.model.NamedPreset
import dev.nori.music.ffi.model.AutoEqEntry
import dev.nori.music.ffi.settings.SoundException
import dev.nori.music.ffi.model.SoundProfile
import dev.nori.music.settings.serverList
import dev.nori.music.settings.sound
import dev.nori.music.settings.withSound
import dev.nori.music.downloads.DownloadMove
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.flow.combine
import dev.nori.music.settings.label
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.drop
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.flowOn
import kotlinx.coroutines.flow.merge
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import dev.nori.music.settings.server
import dev.nori.music.update.Updates

/** settings_store.rs `CACHE_LIMIT`: the stream cache size changed. */
private const val CACHE_LIMIT = 32u

/** The welcome as it opens. */
private val WELCOME = dev.nori.music.ffi.WelcomeFlow(dev.nori.music.ffi.WelcomePage.Picking, emptyList(), emptyList(), emptyList())


/**
 * The account of the profile in use, for a provider that signs it in apart from its form
 * (`ProviderInfo.sign_in`): where it stands (null until asked), and what is shown for signing in with the
 * last sign-in (the core's `SignInFlow`, one dialog at a time).
 */
data class AccountUi(
    val account: dev.nori.music.ffi.AccountState? = null,
    /** Those the signed-in account may act as, when its provider has them; empty until read. */
    val identities: List<dev.nori.music.ffi.Identity> = emptyList(),
    val flow: dev.nori.music.ffi.SignInFlow = dev.nori.music.ffi.SignInFlow(dev.nori.music.ffi.SignInShown.Closed, dev.nori.music.ffi.SignInAttempt.Idle),
    /** The kind of the profile whose account this is, when it isn't the one open (an edit page's); its sign-in is that kind's. */
    val apart: dev.nori.music.ffi.settings.ServerKind? = null,
) {
    val busy: Boolean get() = flow.attempt == dev.nori.music.ffi.SignInAttempt.Busy
    val failed: dev.nori.music.ffi.SignInResult? get() = (flow.attempt as? dev.nori.music.ffi.SignInAttempt.Failed)?.result
}

/**
 * The first run's questions (the core's `setup_steps`): the one shown, as [steps] index, and the answers
 * given so far, so going back shows them.
 */
data class SetupUi(
    val steps: List<dev.nori.music.ffi.settings.SetupStep>,
    val at: Int = 0,
    val answers: Map<dev.nori.music.ffi.settings.SetupStep, dev.nori.music.ffi.settings.SetupAnswer> = emptyMap(),
)

/**
 * The AutoEQ list: how many headphones it holds, the query and
 * its hits, and whether the query is still too short to search (the core's `autoeq_too_short`).
 */
data class AutoEqUi(
    val count: Int = 0,
    val query: String = "",
    val hits: List<AutoEqEntry> = emptyList(),
    val tooShort: Boolean = true,
    /** The list's download or a curve being applied: one at a time, with how the last one ended. */
    val task: AutoEqTask = AutoEqTask.Idle,
) {
    val busy: Boolean get() = task is AutoEqTask.Downloading || task is AutoEqTask.Applying
    val applied: String? get() = when (val t = task) {
        is AutoEqTask.Applied -> t.name
        is AutoEqTask.Applying -> t.applied
        is AutoEqTask.Downloading -> t.applied
        AutoEqTask.Idle, is AutoEqTask.Failed -> null
    }
    val error: String? get() = (task as? AutoEqTask.Failed)?.error
}

/** While one is under way, the curve applied before it is still said. */
sealed interface AutoEqTask {
    data object Idle : AutoEqTask
    data class Downloading(val applied: String?) : AutoEqTask
    data class Applying(val applied: String?) : AutoEqTask
    data class Applied(val name: String) : AutoEqTask
    data class Failed(val error: String) : AutoEqTask
}

/** Keep the output and choice across language changes. Resolve their display names in the current locale. */
data class DeviceRow(
    val output: String,
    val port: dev.nori.music.ffi.devices.OutputPort,
    /** What the user renamed it to, else the name it reports. */
    val givenName: String?,
    val current: Boolean,
    val choice: DeviceSound.Choice,
) {
    val name: String get() = say.outputName(port, givenName)
    val kind: String? get() = say.outputKind(port)
    val sound: String get() = when (choice) {
        DeviceSound.Choice.Automatic -> say.automatic
        DeviceSound.Choice.Quiet -> say.leaveAsIs
        DeviceSound.Choice.Flat -> say.flat
        DeviceSound.Choice.Bypass -> say.noProcessing
        is DeviceSound.Choice.Profile -> choice.name
        is DeviceSound.Choice.Curve -> choice.entry.name
    }
}

/** A line for the snackbar about the device that just connected, with the one thing it offers to do. */
data class EqNotice(val message: String, val action: String, val notice: DeviceSound.Notice) {
    val source get() = notice.source
}

data class SyncUi(val running: Boolean = false, val indexed: IngestStats = IngestStats(0u, 0u, 0u, 0u), val error: String? = null)

/** What lives on the phone: streamed music, covers, lyrics found online, finished downloads and the library index. */
data class StorageUi(
    val downloadVolumes: Map<String, String>? = null,
    val streamBytes: Long = 0L,
    val coverBytes: Long = 0L,
    val lyricsBytes: Long = 0L,
    /** Every profile's downloads: they share the phone's download cache. */
    val downloadBytes: Long = 0L,
    val allDownloadSongs: Int = 0,
    val hasDownloads: Boolean = false,
    /** Each profile with downloads (the id its rows are kept under) and what they hold. */
    val profileDownloads: List<Pair<String, Long>> = emptyList(),
    val indexBytes: Long = 0L,
    val busy: Boolean = false,
    /** Changes waiting for the server, and dropped unsent. */
    val unsentWaiting: Int = 0,
    val unsentDropped: Int = 0,
)

class SettingsViewModel(app: Application) : NoriViewModel(app) {
    val prefs: StateFlow<StoredPrefs> = nori.settings.prefs

    /**
     * The saved profile each of the open profile's sources is, by the id its items carry (null: the
     * profile's own), for the mark a group member's item shows (the core's
     * `source_profile`).
     */
    val sourceProfiles: StateFlow<Map<String?, SavedServer>> = nori.settings.prefs
        .map { p -> logged("source profiles") { p.servers.map { it.id }.plus<String?>(null).associateWith { dev.nori.music.ffi.settings.sourceProfile(p.servers, p.activeServerId, it) } } ?: emptyMap() }
        .map { all -> all.filterValues { it != null }.mapValues { it.value!! } }
        .flowOn(kotlinx.coroutines.Dispatchers.Default)
        .stateIn(viewModelScope, kotlinx.coroutines.flow.SharingStarted.Eagerly, emptyMap())

    /** [sourceProfiles] of the members whose marks the open profile's covers show ([sourceMarksShown]). */
    val sourceMarks: StateFlow<Map<String, SavedServer>> = combine(nori.settings.prefs, sourceProfiles) { p, profiles ->
        val shown = logged("source marks") { dev.nori.music.ffi.settings.sourceMarksShown(dev.nori.music.ffi.settings.ServerList(p.servers, p.activeServerId)) } ?: false
        if (shown) profiles.entries.mapNotNull { (id, profile) -> id?.let { it to profile } }.toMap() else emptyMap()
    }.stateIn(viewModelScope, kotlinx.coroutines.flow.SharingStarted.Eagerly, emptyMap())

    /** What each of [sourceProfiles] is called ([sourceName]). */
    val sourceNames: StateFlow<Map<String?, String>> = combine(nori.settings.prefs, sourceProfiles, nori.plugins.names) { prefs, profiles, names ->
        profiles.mapValues { (_, p) -> sourceName(prefs, p, names) }
    }.stateIn(viewModelScope, kotlinx.coroutines.flow.SharingStarted.Eagerly, emptyMap())

    /** The settings in effect, with what enabled plugins override: what screens other than the settings wear and do. */
    val effective: StateFlow<StoredPrefs> = nori.settings.effective

    /** The palette worn where the season's is [palette] (at night when [dark]): a plugin's season of its own, or null for the season's. */
    suspend fun look(palette: dev.nori.music.ffi.look.Palette, dark: Boolean): dev.nori.music.ffi.look.Palette? =
        kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.IO) { nori.session.look(palette, null, dark) }.takeIf { it != palette }

    /** What the limiter is pulling back now, in dB, read on the meter's beat while collected. */
    val limiterDb = meter { dev.nori.music.playback.Equalizer.meterDb }

    /** What the compressor is taking off now, in dB, read on the meter's beat while collected. */
    val compressionDb = meter { dev.nori.music.playback.Equalizer.compressionDb }

    private fun meter(read: () -> Float) = kotlinx.coroutines.flow.flow {
        val beat = dev.nori.music.ffi.stage().meterMs
        while (true) {
            emit(read())
            kotlinx.coroutines.delay(beat)
        }
    }
    val dac: StateFlow<DacState> = nori.dac.state
    /** Adding or editing a profile: the page shown and the profile on its way (the core's `AddFlow`). */
    private val _add = MutableStateFlow(dev.nori.music.ffi.AddFlow(dev.nori.music.ffi.AddPage.Choosing, dev.nori.music.ffi.AddSend.Idle))
    val add: StateFlow<dev.nori.music.ffi.AddFlow> = _add
    private val _added = kotlinx.coroutines.flow.MutableSharedFlow<Unit>(extraBufferCapacity = 1)
    /** A profile sent was saved: the form closes. */
    val added: kotlinx.coroutines.flow.SharedFlow<Unit> = _added
    private val _sync = MutableStateFlow(SyncUi())
    val sync: StateFlow<SyncUi> = _sync

    /** The first run's welcome: the sources picked, their plugins installing, their sign-ins (the core's `WelcomeFlow`). */
    private val _welcome = MutableStateFlow(WELCOME)
    val welcome: StateFlow<dev.nori.music.ffi.WelcomeFlow> = _welcome

    /** Takes [event] on the welcome; says what to do next. Once a profile is in, the questions start and the welcome is over. */
    fun welcomeOn(event: dev.nori.music.ffi.WelcomeEvent): dev.nori.music.ffi.WelcomeDo {
        val step = dev.nori.music.ffi.welcomeOn(_welcome.value, event)
        _welcome.value = step.flow
        if (step.then == dev.nori.music.ffi.WelcomeDo.Questions) {
            _setup.value = SetupUi(dev.nori.music.ffi.settings.setupSteps(mobileData, pairs = !nori.sync.paired.value))
            loadSetupCovers()
            _welcome.value = WELCOME
        }
        return step.then
    }

    /** The first run's questions, asked once its first profile is in; null outside a first run. */
    private val _setup = MutableStateFlow<SetupUi?>(null)
    val setup: StateFlow<SetupUi?> = _setup

    /** Whether this device streams over a mobile network. */
    private val mobileData = app.packageManager.hasSystemFeature(android.content.pm.PackageManager.FEATURE_TELEPHONY)

    /** [answer] given to the question shown: its settings changed (the core's `setup_settings`). */
    fun setupAnswer(answer: dev.nori.music.ffi.settings.SetupAnswer) {
        dev.nori.music.ffi.settings.setupSettings(answer).forEach { set(it.name, it.value) }
        _setup.update { s -> s?.copy(answers = s.answers + (s.steps[s.at] to answer)) }
    }

    /** The covers the AutoMix question plays (the core's `setup_covers`), decoded. */
    private val _setupCovers = MutableStateFlow<List<android.graphics.Bitmap>>(emptyList())
    val setupCovers: StateFlow<List<android.graphics.Bitmap>> = _setupCovers

    private fun loadSetupCovers() = viewModelScope.launch {
        _setupCovers.value = logged("setup covers") {
            withContext(Dispatchers.Default) {
                dev.nori.music.ffi.settings.setupCovers().mapNotNull { android.graphics.BitmapFactory.decodeByteArray(it, 0, it.size) }
            }
        } ?: return@launch
    }

    /** The next question; past the last, the first run is over. */
    fun setupNext() = _setup.update { s -> s?.takeIf { it.at < it.steps.lastIndex }?.copy(at = s.at + 1) }

    fun setupBack() = _setup.update { s -> s?.copy(at = (s.at - 1).coerceAtLeast(0)) }

    // This model lives as long as the app: the index is counted again as a sync in the background fills it and
    // as another profile opens, or what needs indexed songs stays off (#456).
    init {
        viewModelScope.launch {
            combine(nori.library.indexVersion, prefs.map { it.activeServerId }.distinctUntilChanged()) { _, _ -> }.collect {
                // The pictures an update could not read are its own count, not the index's.
                runCatching { nori.library.indexSize() }.onSuccess { n -> _sync.update { it.copy(indexed = n.copy(picturesFailed = it.indexed.picturesFailed)) } }
            }
        }
    }

    fun update(change: (StoredPrefs) -> StoredPrefs) = nori.settings.update(change)

    // ---- the settings screen (SettingsPages.kt), on the core's settings model (nori-settings, settings_model.rs) ----

    /** The groups the root of Settings lists, in [res]'s language. */
    fun settingsGroups(res: android.content.res.Resources): List<SettingsGroup> = dev.nori.music.app.vm.settingsGroups(res, nori.rules)

    /** Use the same profile rules and output state as the pages the results open. */
    fun settingsSearch(res: android.content.res.Resources, p: StoredPrefs, facts: SettingsFacts): SettingsSearch =
        SettingsSearch(res, p, nori.settings.core.settingsState(facts.dac.bitPerfect, facts.dac.device != null), facts, nori.rules)

    /**
     * One group's page for settings [p] and [facts], in [res]'s language: one call into the core for what
     * its rules make of the settings, asked only when they or [facts] change.
     */
    fun settingsPage(id: String, p: StoredPrefs, facts: SettingsFacts, res: android.content.res.Resources): SettingsPage? =
        settingsPage(res, id, p, facts, nori.settings.core.settingsState(facts.dac.bitPerfect, facts.dac.device != null), nori.rules)

    /** Whether the settings action [action] asks first, and what it says; null for one done at once. */
    fun actionAsks(action: String, res: android.content.res.Resources): ActionAsk? = settingsActionAsks(res, action, settingsFacts.value)

    /** Files a paired device serves. Switching sync off does not move them onto the phone. */
    val librariesElsewhere = prefs.map { p -> p.servers.filter { it.kind == dev.nori.music.ffi.settings.ServerKind.Local }.map { it.id } }
        .distinctUntilChanged()
        .map { ids -> if (ids.isEmpty()) emptySet() else logged("file profiles") { nori.sync.call { it.librariesElsewhere().toSet() } } ?: emptySet() }
        .stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), emptySet())

    /** What a settings page depends on besides the settings, from this platform. */
    val settingsFacts: StateFlow<SettingsFacts> by lazy {
        combine(combine(dac, _sync, _storage, _folders, librariesElsewhere, ::factsOf), update, nori.plugins.names, _backup) { f, u, names, b -> f.copy(update = u, installsUpdates = nori.updates.installs, pluginNames = names, backup = b) }
            .combine(combine(nori.onboard.view, nori.outputs.labels) { v, labels -> (labels[v.output] ?: v.name).takeIf { v.onDevice } }) { facts, on -> facts.copy(eqOn = on) }
            .stateIn(
                viewModelScope, SharingStarted.WhileSubscribed(5_000),
                factsOf(dac.value, _sync.value, _storage.value, _folders.value, librariesElsewhere.value).copy(update = update.value, installsUpdates = nori.updates.installs, pluginNames = nori.plugins.names.value, backup = _backup.value),
            )
    }

    private fun factsOf(d: DacState, s: SyncUi, st: StorageUi, folders: List<MusicFolder>, elsewhere: Set<String>) = SettingsFacts(
        dac = d,
        sync = s,
        storage = st,
        folders = folders,
        librariesElsewhere = elsewhere,
    )

    /** A row's setting changed: its name and the value picked, which the core reads and applies; false for a name or value it does not take. */
    fun set(name: String, value: String): Boolean {
        val before = nori.settings.value.autoMix
        val change = nori.settings.core.settingSet(name, value) ?: return false
        apply(change)
        if (name == "musicFolders" && change.server) nori.syncWhenDue()
        nori.downloads.offerOnSwitch(before, change.prefs.autoMix)
        // The devices button shows while nori may look for speakers and TVs to cast to.
        if (name == "castDevices") viewModelScope.launch { logged("plugins: outputs") { nori.plugins.findsOutputsAgain() } }
        return true
    }

    /** A lyrics service picked up and dropped at place [to] of its list (the core's `lyricsPlace`); whether the core took it. */
    fun placeRanked(row: SettingRow.Ranked, to: Int): Boolean {
        val change = nori.settings.core.settingSet("lyricsPlace", "${row.id}:$to") ?: return false
        apply(change)
        return true
    }

    private fun apply(change: SettingChange) {
        took(change)
        if (change.server) change.prefs.server?.let { nori.serverUpdated(it.id) }
    }

    private fun took(change: SettingChange) {
        nori.settings.took(change)
        if ((change.effect and CACHE_LIMIT) != 0u) applyCacheLimit()
    }

    private val _backup = kotlinx.coroutines.flow.MutableStateFlow<BackupUi>(BackupUi.Idle)
    val backup: StateFlow<BackupUi> = _backup

    /** Saves a backup sealed with [password] into the file the user picked at [uri]. */
    fun makeBackup(uri: android.net.Uri, password: String) = backupStep(false) {
        val file = nori.plugins.backup(password)
        kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.IO) {
            getApplication<Application>().contentResolver.openOutputStream(uri, "wt")?.use { it.write(file) } ?: throw java.io.IOException("no stream for $uri")
        }
        BackupUi.Saved
    }

    /**
     * Restores the backup at [uri] with [password], then takes in the settings it brought back. With no profile
     * here before (the welcome's), the backup's profile is in use now and opens the app.
     */
    fun restoreBackup(uri: android.net.Uri, password: String, restorePlugins: Boolean) = backupStep(true) {
        val file = kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.IO) {
            getApplication<Application>().contentResolver.openInputStream(uri)?.use { readAtMost(it, PICKED_MOST) } ?: throw java.io.IOException("no stream for $uri")
        }
        val r = nori.plugins.restore(file, password, restorePlugins)
        took(r.settings)
        // The backup brings its sync and sync server settings, never the pairing.
        nori.sync.settingsChanged()
        if (r.settings.server) r.settings.prefs.server?.let(nori::activate)
        BackupUi.Restored(r)
    }

    private fun backupStep(restore: Boolean, step: suspend () -> BackupUi) = viewModelScope.launch {
        _backup.value = BackupUi.Working(restore)
        _backup.value = try {
            step()
        } catch (e: dev.nori.music.ffi.backup.BackupException) {
            BackupUi.Failed(restore, e)
        } catch (e: kotlinx.coroutines.CancellationException) {
            throw e
        } catch (e: Throwable) {
            // The file (I/O, a permission taken back), or the core failing outright; an Error too, or the
            // page would say it is working until the app is started again.
            dev.nori.music.NoriLog.w("backup", e)
            BackupUi.Failed(restore, null)
        }
    }

    /** A button on a settings row. */
    fun act(action: String) {
        when (action) {
            "sync-library" -> syncLibrary()
            "clear-downloads" -> clearDownloads()
            "clear-stream" -> clearStreamCache()
            "clear-covers" -> clearCovers()
            "clear-lyrics" -> clearLyrics()
            "update-check" -> checkForUpdates()
            "update-go" -> updateNow()
            "update-cancel" -> cancelUpdate()
        }
    }

    // ---- the app's own updates (core update/Updates.kt over nori-core update.rs) ----

    /** Where an update stands: About's row and the banner both draw it. */
    val update: StateFlow<Updates.State> = nori.updates.state

    /** Whether this build installs updates; a debug or perf build only points at the release. */
    val installsUpdates: Boolean get() = nori.updates.installs

    fun checkForUpdates() = nori.updates.checkNow()

    /**
     * The row's or the banner's main button, whatever it says now: download and install (a release build), the
     * release's page (any other build, or a release with no APK for this phone), Android's "install unknown
     * apps" page while that is what is missing, or another try after a failure.
     */
    fun updateNow() {
        val u = nori.updates
        when (val s = update.value) {
            is Updates.State.Available -> if (u.installs) u.update(s.update) else u.openPage(s.update.page)
            is Updates.State.Failed -> if ((s.why as? Updates.Failure.Install)?.conflict == true) u.openPage(s.update.page) else u.update(s.update)
            is Updates.State.NeedsPermission -> u.allowInstalls()
            is Updates.State.NoApk -> u.openPage(s.page)
            else -> u.checkNow()
        }
    }

    /** "Later": this version is not brought up again by itself. */
    fun updateLater() = nori.updates.later()

    fun cancelUpdate() = nori.updates.cancel()

    private val _changelog = MutableStateFlow<String?>(null)
    /** The notes of the update just installed, the first time the app is opened after it. */
    val changelog: StateFlow<String?> = _changelog

    init { viewModelScope.launch(Dispatchers.IO) { _changelog.value = runCatching { nori.updates.changelog() }.getOrNull() } }

    fun changelogSeen() { _changelog.value = null }

    /** Applies "Space for streamed music" at once instead of at the next track. */
    fun applyCacheLimit() = viewModelScope.launch(Dispatchers.IO) { logged("cache limit") { nori.applyCacheLimit() } }

    // ---- storage ----

    private val _storage = MutableStateFlow(StorageUi())
    val storage: StateFlow<StorageUi> = _storage
    private val storageMeasure = Mutex()
    internal val downloadMove = nori.downloads.move

    /** Measures storage when the Data page opens, volumes change, or a move finishes. */
    fun watchStorage() = viewModelScope.launch(Dispatchers.IO) {
        nori.downloads.storageChanges.collect { refreshStorage() }
    }

    /** Measures what is on the phone; the caches answer from their index, the rest is weighed. */
    private suspend fun refreshStorage() = withContext(Dispatchers.IO) {
        storageMeasure.withLock {
            logged("storage") { weighStorage() } ?: _storage.update { it.copy(busy = false) }
        }
    }

    private fun weighStorage() {
        val app = getApplication<Application>()
        // Which files are the index is the core's rule; weighing them is the file system's.
        val files = app.filesDir.listFiles().orEmpty()
        val index = storageIndexFiles(files.map { it.name })
        val unsent = runCatching { nori.client.unsent() }.getOrNull()
        val profiles = runCatching { nori.core.downloadsByProfile() }.getOrDefault(emptyList())
        _storage.value = StorageUi(
            downloadVolumes = nori.sources.downloadVolumes(),
            streamBytes = nori.sources.streamBytes(),
            coverBytes = dirBytes(java.io.File(app.cacheDir, dev.nori.music.data.CoverLoader.DIR)),
            lyricsBytes = runCatching { nori.core.lyricsCacheBytes() }.getOrDefault(0L),
            downloadBytes = nori.sources.downloadBytes(),
            allDownloadSongs = profiles.sumOf { it.files.size },
            hasDownloads = nori.core.hasDownloads(),
            profileDownloads = profiles.map { it.profile to nori.sources.downloadBytes(it.files) },
            indexBytes = index.sumOf { dirBytes(files[it.toInt()]) },
            unsentWaiting = unsent?.waiting?.toInt() ?: 0,
            unsentDropped = unsent?.dropped?.toInt() ?: 0,
        )
    }

    internal suspend fun prepareDownloadLocation(path: String, label: String?): DownloadLocationChange? {
        val folders = prefs.value.downloadFolders
        if (path == folders.selected.orEmpty() || downloadMove.value is DownloadMove.Running) return null
        // A picker result has no trusted volume label. Validate it even if the URI is malformed.
        val publicLabel = if (label == null || path.isPublicDownloadFolder()) {
            withContext(Dispatchers.IO) {
                logged("check download folder") { nori.sources.publicDestination(android.net.Uri.parse(path)) }
            } ?: return DownloadLocationChange.Unsupported
        } else null
        val files = withContext(Dispatchers.IO) { nori.downloads.filesToMove() } ?: return null
        if (files.isNotEmpty()) return DownloadLocationChange.Move(path, files, publicLabel)
        if (publicLabel != null) return DownloadLocationChange.Keep(path, publicLabel)
        changeDownloadLocation(path)
        return null
    }

    internal fun changeDownloadLocation(path: String, files: List<String> = emptyList(), publicLabel: String? = null) {
        if (publicLabel != null) _storage.update { it.copy(downloadVolumes = it.downloadVolumes.orEmpty() + (path to publicLabel)) }
        viewModelScope.launch(Dispatchers.IO) { nori.downloads.changeLocation(path, files) }
    }

    private fun clearDownloads() {
        val owner = nori.coreNow ?: return
        _storage.update { it.copy(busy = true) }
        viewModelScope.launch(Dispatchers.IO) {
            logged("clearing downloads") { nori.downloads.clear(owner) }
            refreshStorage()
        }
    }

    /** Empties the streamed-music cache; downloads, covers and the index stay. */
    fun clearStreamCache() = viewModelScope.launch(Dispatchers.IO) {
        _storage.update { it.copy(busy = true) }
        logged("clearing the stream cache") { nori.sources.clearStream() }
        nori.cachedChanged()
        refreshStorage()
    }

    /** Empties the cover cache; pictures are fetched again as they are shown. */
    fun clearCovers() = viewModelScope.launch(Dispatchers.IO) {
        _storage.update { it.copy(busy = true) }
        logged("clearing the covers") { dev.nori.music.data.CoverLoader.get(getApplication()).clearDisk() }
        refreshStorage()
    }

    /** Forgets the lyrics found online (the core's `lyrics_cache_clear`); they are looked up again when opened. */
    fun clearLyrics() = viewModelScope.launch(Dispatchers.IO) {
        _storage.update { it.copy(busy = true) }
        runCatching { nori.core.lyricsCacheClear() }
        refreshStorage()
    }

    private fun dirBytes(f: java.io.File): Long {
        if (f.isFile) return f.length()
        return f.listFiles()?.sumOf(::dirBytes) ?: 0L
    }

    /** A blank profile for the "add server" form, with a fresh id from the core. */
    fun newProfile() = dev.nori.music.settings.newServer(newServerId())

    /** The kinds of profile that can be added here, and how each is added and signed in (the core's `Kinds::providers`). */
    val providers: StateFlow<List<dev.nori.music.ffi.ProviderInfo>> = nori.plugins.providers

    fun provider(kind: dev.nori.music.ffi.settings.ServerKind): dev.nori.music.ffi.ProviderInfo? = providers.value.firstOrNull { it.kind == kind }

    /** Installed plugins' names by id, which name their kinds of profile. */
    val pluginNames: StateFlow<Map<String, String>> = nori.plugins.names

    /** A plugin's cast while one runs: the devices sheet lists its device. */
    val pluginCast = nori.plugins.cast

    /** The devices plugins can cast to now. */
    val pluginTargets = nori.plugins.castTargets

    /** The music goes to [target], from whatever played it. */
    fun castTo(target: dev.nori.music.ffi.plugins.CastTarget) {
        viewModelScope.launch { logged("cast to ${target.name}") { nori.plugins.castTo(target) } }
    }

    /** The music comes back to this phone: the plugin casting ends its cast. */
    fun endCast() {
        viewModelScope.launch { logged("ending the cast") { nori.plugins.castButton(dev.nori.music.ffi.plugins.CastButton.STOP) } }
    }

    /** The installed plugins, for a plugin kind's about. */
    val pluginCards = nori.plugins.cards

    init {
        viewModelScope.launch { logged("plugins refresh") { nori.plugins.refresh() } }
    }

    /**
     * What the profile in use waits for before it opens: its plugin (the core's `Kinds::waits`); null when it
     * opens. Asked again when a plugin is installed, turned on, or starts running (the providers offered:
     * a safe start ending runs plugins whose switches were on all along).
     */
    val profileWait: StateFlow<dev.nori.music.ffi.ProfileWait?> =
        combine(prefs.map { it.server to it.pluginsOff }.distinctUntilChanged(), nori.plugins.cards, nori.plugins.providers) { (server, _), _, _ -> server }
            .map { server -> server?.let { logged("profile wait") { withContext(Dispatchers.IO) { nori.plugins.kinds.waits(it) } } } }
            .stateIn(viewModelScope, SharingStarted.Eagerly, null)

    /** Why the profile in use did not open, in words (its database could not be read); null while it opens. */
    val unopened: StateFlow<String?> = nori.unopened.map { u -> u?.let { say.pageFailure(it.error) } }
        .stateIn(viewModelScope, SharingStarted.Eagerly, nori.unopened.value?.let { say.pageFailure(it.error) })

    /** Opens the profile in use again after it did not open. */
    fun retryOpen() = nori.retryOpen()

    /** Counts what sync brought ([dev.nori.music.Nori.syncs]). */
    val syncs: StateFlow<Int> = nori.syncs

    /** What each saved profile that doesn't open here waits for, by its id: a list shows those unavailable. */
    val profileWaits: StateFlow<Map<String, dev.nori.music.ffi.ProfileWait>> =
        combine(prefs.map { it.servers to it.pluginsOff }.distinctUntilChanged(), nori.plugins.cards, nori.plugins.providers) { (servers, _), _, _ -> servers }
            .map { servers -> logged("profile waits") { withContext(Dispatchers.IO) { servers.mapNotNull { s -> nori.plugins.kinds.waits(s)?.let { s.id to it } }.toMap() } } ?: emptyMap() }
            .stateIn(viewModelScope, SharingStarted.Eagerly, emptyMap())

    /** Whether the add form [p] can be sent (its provider's say). */
    suspend fun serverReady(p: SavedServer): Boolean = logged("server ready") { withContext(Dispatchers.IO) { nori.plugins.kinds.serverReady(p) } } ?: false

    /** Whether a [kind] sign-in page showing [address], holding [cookies], is done (its provider's say). */
    suspend fun signInDone(kind: dev.nori.music.ffi.settings.ServerKind, address: String, cookies: String): Boolean =
        logged("sign-in done") { withContext(Dispatchers.IO) { nori.plugins.kinds.signInDone(kind, address, cookies) } } ?: false

    private val _account = MutableStateFlow(AccountUi())
    val account: StateFlow<AccountUi> = _account

    /** A sign-in profile sync refused, being to another account than the profile syncs with. */
    val otherAccount: StateFlow<dev.nori.music.OtherAccount?> = nori.otherAccount

    /** The open profile's rules as its core reports them; [rules] reads them. */
    val reportedRules = nori.reportedRules

    fun rules() = nori.rules

    /**
     * Takes [event] on the account's sign-in; false for an answer not to send (one is on its way). A code
     * asked for starts a code sign-in, which runs only while the flow checks its code.
     */
    private fun signInOn(event: dev.nori.music.ffi.SignInEvent): Boolean {
        val step = dev.nori.music.ffi.signInFlowOn(_account.value.flow, event)
        _account.update { it.copy(flow = step.flow) }
        if (!step.checksCode) stopCode()
        if (event is dev.nori.music.ffi.SignInEvent.Code && step.send) startCode()
        return step.send
    }

    /** The code sign-in running while the code step shows. */
    private var code: dev.nori.music.ffi.CodeSignIn? = null

    private fun startCode() {
        stopCode()
        var mine: dev.nori.music.ffi.CodeSignIn? = null
        mine = logged("code sign-in") {
            nori.signInWithCode { event ->
                viewModelScope.launch {
                    if (code !== mine) return@launch
                    if (event is dev.nori.music.ffi.SignInEvent.Answered) logged("code sign-in") {
                        val account = nori.account()
                        _account.update { it.copy(account = account) }
                    }
                    logged("code sign-in step") { signInOn(event) }
                }
            }
        }
        code = mine
    }

    private fun stopCode() {
        code?.let { it.stop(); it.close() }
        code = null
    }

    override fun onCleared() {
        stopCode()
        super.onCleared()
    }

    // A provider's plugin asks for its sign-in page (its `sign-in.open`): the page opens at that address, on the
    // account of the profile it serves (a group's member is looked at apart from the profile open).
    init {
        viewModelScope.launch {
            nori.plugins.signIns.collect { (profile, url) ->
                prefs.value.servers.firstOrNull { it.id == profile && it.id != prefs.value.activeServerId }?.let { accountOf(it).join() }
                logged("plugin sign-in page") { signInOn(dev.nori.music.ffi.SignInEvent.Open(url)) }
            }
        }
    }

    private val _refusedLogin = MutableStateFlow<SavedServer?>(null)

    /** The profile whose server came to refuse its login, until the question to sign in again is answered. */
    val refusedLogin: StateFlow<SavedServer?> = _refusedLogin

    fun refusedLoginAnswered() {
        _refusedLogin.value = null
    }

    // Each time the open profile's rules change (it opened, or its account changed under it), a session the
    // provider ended offers to sign in again, until told not to, and closes once it is back (the core's `sign_in_due`);
    // the profile keeps the account's picture as it is now. A provider that came to refuse to play without an
    // account offers to sign in, once.
    init {
        viewModelScope.launch {
            var before: Pair<String, dev.nori.music.ffi.library.ProfileRules>? = null
            nori.reportedRules.collect { reported ->
                val last = before?.takeIf { it.first == reported?.first }?.second
                val known = last?.signedOut.orEmpty()
                val needs = reported?.second?.needsAccount.orEmpty().firstOrNull { it !in last?.needsAccount.orEmpty() }
                before = reported
                val signedOut = reported?.second?.signedOut.orEmpty()
                val refused = signedOut.firstOrNull { it !in known }
                if (refused != null) _refusedLogin.value = prefs.value.servers.firstOrNull { it.id == refused }
                else _refusedLogin.update { asked -> asked?.takeIf { it.id in signedOut } }
                if (reported != null) {
                    logged("sign-in due") { nori.signInDue(null)?.let(::signInOn) }
                    logged("account picture") { nori.keepAccountPicture() }
                }
                if (needs != null) offerAccount(needs)
            }
        }
    }

    /** The profile whose page shows its account: the account calls stay on it while it does. */
    private var accountPage: SavedServer? = null

    /** The account part of [profile]'s page shows it (null: it left the screen), and an offer that waited for that. */
    fun accountPage(profile: SavedServer?) {
        accountPage = profile
        accountOf(profile)
        if (profile == null) nori.reportedRules.value?.second?.needsAccount.orEmpty().firstOrNull { it == waitingOffer }?.let { viewModelScope.launch { offerAccount(it) } }
    }

    private var waitingOffer: String? = null

    /** Offers to sign in to profile [id], the one open or a group's member, unless a sign-in shows. */
    private suspend fun offerAccount(id: String) {
        waitingOffer = id.takeIf { accountPage != null && accountPage?.id != id }
        if (waitingOffer != null) return
        val shown = _account.value.flow.shown
        if (shown is dev.nori.music.ffi.SignInShown.Page || shown is dev.nori.music.ffi.SignInShown.Code) return
        accountOf(prefs.value.servers.firstOrNull { it.id == id && it.id != prefs.value.activeServerId }).join()
        logged("sign-in offer") { signInOn(nori.signInOffer()) }
    }

    /** The ended session's offer no longer comes back at start. */
    fun stopReminding() {
        signInOn(dev.nori.music.ffi.SignInEvent.Close)
        viewModelScope.launch { logged("stop reminding") { nori.stopReminding() } }
    }

    /** One at a time, off the main thread: a client apart opens the database. */
    private val accountLane = Dispatchers.IO.limitedParallelism(1)

    /** The account part shows [profile]'s account (null: it left the screen); see `Nori.lookAtAccountOf`. */
    fun accountOf(profile: SavedServer?) = viewModelScope.launch(accountLane) {
        runCatching { nori.lookAtAccountOf(profile) }
            .onSuccess {
                _account.update { it.copy(apart = profile?.takeIf { p -> p.id != prefs.value.activeServerId }?.kind) }
                if (profile != null) lookAtAccount()
            }
            .onFailure {
                _account.value = AccountUi()
                dev.nori.music.NoriLog.w("the profile's account could not be opened", it)
            }
    }

    fun lookAtAccount() {
        viewModelScope.launch {
            val account = runCatching { nori.account() }.getOrNull()
            _account.update { it.copy(account = account) }
            // Its own reads are caught: the page's state alone.
            if (account == dev.nori.music.ffi.AccountState.SIGNED_IN) readIdentities()
        }
    }

    private suspend fun readIdentities() {
        val identities = runCatching { nori.identities() }.getOrDefault(emptyList())
        _account.update { it.copy(identities = identities) }
    }

    /** The account acts as [identities]' entry [index] from now on. */
    fun chooseIdentity(index: Int) {
        // Chosen at once on the page; the provider's list says so once it has switched.
        _account.update { a -> a.copy(identities = a.identities.mapIndexed { i, id -> id.copy(chosen = i == index) }) }
        viewModelScope.launch {
            runCatching { nori.chooseIdentity(index) }
            readIdentities()
        }
    }

    /** Signs the profile in use in with [answer]: a sign-in page's cookies, or what was pasted. */
    fun signIn(answer: String) {
        if (!signInOn(dev.nori.music.ffi.SignInEvent.Sent)) return
        viewModelScope.launch {
            val r = logged("sign-in") { nori.signIn(answer) } ?: dev.nori.music.ffi.SignInResult.Unreachable("")
            logged("sign-in answer") {
                val account = runCatching { nori.account() }.getOrNull()
                _account.update { it.copy(account = account, flow = dev.nori.music.ffi.signInFlowOn(it.flow, dev.nori.music.ffi.SignInEvent.Answered(r)).flow) }
                if (account == dev.nori.music.ffi.AccountState.SIGNED_IN) readIdentities()
            }
        }
    }

    fun signOut() {
        viewModelScope.launch {
            logged("sign-out") { nori.signOut() } ?: return@launch
            // Still the same profile's account: signing in again goes to its provider.
            _account.update { AccountUi(account = dev.nori.music.ffi.AccountState.SIGNED_OUT, apart = it.apart) }
        }
    }

    /** The proxy the sign-in page goes through: the account's profile's. */
    fun signInProxy() = nori.accountProxy()

    /** Opens the provider's sign-in page, from the account's row. */
    fun openSignInPage() { signInOn(dev.nori.music.ffi.SignInEvent.Open(null)) }

    /** Opens the provider's first way to sign in elsewhere (its code or its page), from the offer. */
    fun openSignIn() = viewModelScope.launch { logged("sign-in offer") { nori.signInOpen()?.let(::signInOn) } }

    /** The code step, or a new code there. */
    fun signInWithCode() { signInOn(dev.nori.music.ffi.SignInEvent.Code) }

    fun closeSignInPage() { signInOn(dev.nori.music.ffi.SignInEvent.Close) }

    /** Leaves the sign-in page's failure for a fresh page. */
    fun retrySignIn() { signInOn(dev.nori.music.ffi.SignInEvent.Retry) }

    fun skipSignIn() { signInOn(dev.nori.music.ffi.SignInEvent.Close) }

    /** Takes [event] on the pages of adding a profile; says what to do next. */
    fun addOn(event: dev.nori.music.ffi.AddEvent): dev.nori.music.ffi.AddDo {
        if (event is dev.nori.music.ffi.AddEvent.Edit) editingSaved = true else if (event is dev.nori.music.ffi.AddEvent.Start) editingSaved = false
        val step = dev.nori.music.ffi.addFlowOn(_add.value, event)
        _add.value = step.flow
        return step.then
    }

    /** The form opens: a new profile chooses its kind first; [editing] a saved one shows its form. */
    fun openLogin(editing: SavedServer?) {
        addOn(if (editing == null) dev.nori.music.ffi.AddEvent.Start else dev.nori.music.ffi.AddEvent.Edit(editing.kind))
    }

    /** The permission local files need, asked for as one is added. */
    val musicPermission: String get() = dev.nori.music.data.MediaLibrary.permission

    /** Whether the device's music may be read. */
    fun musicAllowed(): Boolean = dev.nori.music.data.MediaLibrary.granted(getApplication())

    /**
     * [kind] chosen on the first screen, once its provider is listed (a plugin just turned on comes a
     * moment later). One that asks nothing is sent at once, as [profile].
     */
    fun chooseKind(kind: dev.nori.music.ffi.settings.ServerKind, profile: () -> SavedServer) {
        viewModelScope.launch {
            val info = providers.map { all -> all.firstOrNull { it.kind == kind } }.filterNotNull().first()
            logged("choosing $kind") { if (addOn(dev.nori.music.ffi.AddEvent.Chose(info)) == dev.nori.music.ffi.AddDo.Connect) login(profile()) }
        }
    }

    fun login(profile: SavedServer, afterAdding: dev.nori.music.ffi.AfterAdding = dev.nori.music.ffi.AfterAdding.REMIND) {
        if (_add.value.send is dev.nori.music.ffi.AddSend.Sending) return
        viewModelScope.launch {
            try {
                val (ready, adds) = withContext(Dispatchers.IO) {
                    nori.plugins.kinds.serverReady(profile) to nori.plugins.kinds.addsProfile(prefs.value.serverList(), profile)
                }
                if (addOn(dev.nori.music.ffi.AddEvent.Send(ready, afterAdding.takeIf { adds })) !is dev.nori.music.ffi.AddDo.Send) return@launch
                // A saved profile's form is saved over it.
                val how = if (editingSaved) dev.nori.music.ffi.settings.SignIn.EDITED else dev.nori.music.ffi.settings.SignIn.ADDED
                val accepted = nori.login(profile, how)
                val opened = addOn(dev.nori.music.ffi.AddEvent.Accepted) as? dev.nori.music.ffi.AddDo.Open
                val added = opened?.added?.takeUnless { accepted.playbackProvider }
                // A new profile, in use now: the account shown so far was the last one's.
                if (added != null) _account.value = AccountUi()
                nori.signInDue(added)?.let(::signInOn)
                if (_welcome.value.page == dev.nori.music.ffi.WelcomePage.SigningIn) welcomeOn(dev.nori.music.ffi.WelcomeEvent.Added(profile.kind))
                _added.tryEmit(Unit)
                if (adds && accepted.playbackProvider) _pairing.value = accepted.id
            } catch (e: kotlinx.coroutines.CancellationException) {
                throw e
            } catch (e: Exception) {
                dev.nori.music.NoriLog.w("adding a profile", e)
                val message = if (e is CertException) say.certError(e) else describeConnectionError(e)
                logged("the add form") { addOn(dev.nori.music.ffi.AddEvent.Refused(message)) }
            }
        }
    }

    fun switchServer(profile: SavedServer) = nori.activate(profile)

    /** What dropping saved profile [id] on [onto] does (the core's `profile_drop`); null where it isn't offered. */
    fun profileDrop(id: String, onto: String): dev.nori.music.ffi.ProfileDrop? = dev.nori.music.ffi.profileDrop(prefs.value.servers, id, onto)

    /** Every group is closed on the page. Only dropping directly on a group joins it. */
    fun profileSlot(id: String, above: Int): dev.nori.music.ffi.ProfileSlot? {
        val servers = prefs.value.servers
        return dev.nori.music.ffi.profileSlot(servers, servers.filter { it.kind == ServerKind.Group }.map { it.id }, id, above.toUInt(), false)
    }

    /** Where saved profile [id]'s Move to group offers to put it (the core's `profile_places`). */
    fun profilePlaces(id: String): List<ProfilePlace> = dev.nori.music.ffi.profilePlaces(prefs.value.servers, id)

    /** The groups putting saved profile [id] at [to] leaves without members, removed once the user agrees. */
    fun placeEmpties(id: String, to: ProfilePlace): List<SavedServer> = dev.nori.music.ffi.settings.profilePlaceEmpties(prefs.value.servers, id, to)

    /** Saved profile or group [id] put at [to] when it empties the groups [agreed] ([placeEmpties]), which are removed; [unmoved] when nothing moved. */
    fun placeProfile(id: String, to: ProfilePlace, agreed: List<String>, unmoved: () -> Unit = {}) = profilesChange {
        if (!nori.profilePlaced(id, to, agreed)) unmoved()
    }

    /** Whether saved profile [id] only plays and is in no group: it can be paired with a library. */
    fun unpaired(id: String) = prefs.map { it.servers }.distinctUntilChanged().map { servers ->
        servers.none { id in it.members } && nori.plugins.kinds.profileRoles(servers).any { it.id == id && it.playbackProvider }
    }.distinctUntilChanged().flowOn(Dispatchers.IO)

    /** A playback-only profile and the libraries and groups it can play for, the one in use first; none until one is added. */
    data class Pairing(val profile: SavedServer, val targets: List<SavedServer>)

    private val _pairing = MutableStateFlow<String?>(null)
    /** The profile asked about ([askPairing]), until it is paired or put off. */
    val pairing: StateFlow<Pairing?> = combine(_pairing, prefs.map { it.serverList() }.distinctUntilChanged()) { id, list ->
        val profile = id?.let { list.servers.firstOrNull { s -> s.id == id } } ?: return@combine null
        Pairing(profile, dev.nori.music.ffi.playbackTargets(nori.plugins.kinds.profileRoles(list.servers), id, list.activeServerId))
    }.flowOn(Dispatchers.IO).stateIn(viewModelScope, SharingStarted.WhileSubscribed(), null)

    /** Asks which library playback-only profile [id] plays for; null stops asking. */
    fun askPairing(id: String?) { _pairing.value = id }

    /** Profile [id] paired with [target], a new group called [name] when that is a library in none. */
    fun pair(id: String, target: String, name: String) {
        // Closed at once: a second tap must not pair it again.
        askPairing(null)
        profilesChange { if (!nori.playbackPaired(id, target, name)) askPairing(id) }
    }

    private val _profilesUnsaved = kotlinx.coroutines.flow.MutableSharedFlow<String>(extraBufferCapacity = 1)
    /** A change to the saved profiles couldn't be written, so nothing changed: what to say. */
    val profilesUnsaved: kotlinx.coroutines.flow.SharedFlow<String> = _profilesUnsaved

    /** [change] to the saved profiles, written off the main thread; a failed write is said ([profilesUnsaved]). */
    private fun profilesChange(change: suspend () -> Unit) = viewModelScope.launch {
        try {
            change()
        } catch (e: kotlinx.coroutines.CancellationException) {
            throw e
        } catch (e: Exception) {
            dev.nori.music.NoriLog.w("could not save the profiles", e)
            _profilesUnsaved.emit(say.profilesUnsaved)
        }
    }

    /** Saved profiles [onto] and [id], in no group, as a new group called [name] in [onto]'s place. */
    fun groupProfiles(onto: String, id: String, name: String) =
        nori.sourcesChanged { list -> dev.nori.music.ffi.settings.serversGrouped(list, onto, id, name.trim()) }

    /** A new group called [name], an empty folder after the profiles. */
    fun newGroup(name: String) {
        val group = dev.nori.music.ffi.settings.groupNew(name, emptyList())
        nori.sourcesChanged { list -> list.copy(servers = list.servers + group) }
    }

    private fun changeProfile(id: String, change: (SavedServer) -> SavedServer) {
        nori.sourcesChanged { list -> list.copy(servers = list.servers.map { if (it.id == id) change(it) else it }) }
    }

    /** The form open changes a saved profile ([dev.nori.music.ffi.AddEvent.Edit]) rather than adding one. */
    private var editingSaved = false

    fun setProfileIcon(profile: SavedServer, icon: dev.nori.music.ffi.settings.ProfileIcon) = nori.setProfileIcon(profile, icon)

    /** Where the profiles' own pictures are kept (`profile_picture`), the app's files. */
    val dataDir: String = app.filesDir.path

    private val _pictureFailed = MutableStateFlow<dev.nori.music.ffi.covers.PictureException?>(null)
    /** Why the last picture picked was not taken, until shown. */
    val pictureFailed: StateFlow<dev.nori.music.ffi.covers.PictureException?> = _pictureFailed
    fun pictureFailedShown() { _pictureFailed.value = null }

    /**
     * [profile]'s circle showing the picture picked at [uri], made square and small by the core
     * (`profile_picture_kept`), off the main thread: the file may come from a cloud provider; then [kept].
     */
    fun choosePicture(profile: SavedServer, uri: android.net.Uri, kept: () -> Unit) {
        viewModelScope.launch {
            val picked = withContext(Dispatchers.IO) {
                try {
                    val bytes = getApplication<Application>().contentResolver.openInputStream(uri)?.use { readAtMost(it, dev.nori.music.ffi.covers.pictureReadMost().toInt()) }
                        ?: throw dev.nori.music.ffi.covers.PictureException.Unreadable()
                    Result.success(dev.nori.music.ffi.covers.profilePictureKept(dataDir, profile.id, bytes))
                } catch (e: dev.nori.music.ffi.covers.PictureException) {
                    Result.failure(e)
                } catch (e: java.io.IOException) {
                    Result.failure(dev.nori.music.ffi.covers.PictureException.Unreadable())
                } catch (e: SecurityException) {
                    Result.failure(dev.nori.music.ffi.covers.PictureException.Unreadable())
                }
            }
            picked.onSuccess { name -> prefs.value.servers.firstOrNull { it.id == profile.id }?.let { nori.setProfilePicture(it, name) }; kept() }
                .onFailure { e -> _pictureFailed.value = e as dev.nori.music.ffi.covers.PictureException }
        }
    }

    /**
     * Adding a scrobbling account: signing in, why the last try failed, and the token to allow on the
     * service's page, once asked for.
     */
    data class ScrobblerAdd(val busy: Boolean = false, val failed: String? = null, val approval: dev.nori.music.ffi.ScrobblerApproval? = null)

    private val _scrobblerAdd = MutableStateFlow(ScrobblerAdd())
    val scrobblerAdd: StateFlow<ScrobblerAdd> = _scrobblerAdd

    /**
     * Signs in to the account [form] describes, with the token allowed on the service's page if one was
     * asked for, and keeps it in [profile]; then [added].
     */
    fun addScrobbler(profile: SavedServer, form: dev.nori.music.ffi.ScrobblerForm, added: () -> Unit) {
        val approval = _scrobblerAdd.value.approval
        _scrobblerAdd.value = ScrobblerAdd(busy = true, approval = approval)
        viewModelScope.launch {
            runCatching { withContext(Dispatchers.IO) { nori.signInScrobbler(form.copy(approved = approval?.token.orEmpty())) } }
                .onSuccess { a -> _scrobblerAdd.value = ScrobblerAdd(); logged("keeping the scrobbler") { putScrobbler(profile, a) }; added() }
                .onFailure { e -> _scrobblerAdd.value = ScrobblerAdd(failed = dev.nori.music.net.Failures.describe(e), approval = approval) }
        }
    }

    /** Asks for a token to allow nori with on the service's page, which the sheet then opens. */
    fun askScrobblerApproval(form: dev.nori.music.ffi.ScrobblerForm) {
        _scrobblerAdd.value = ScrobblerAdd(busy = true)
        viewModelScope.launch {
            runCatching { withContext(Dispatchers.IO) { nori.scrobblerApproval(form) } }
                .onSuccess { _scrobblerAdd.value = ScrobblerAdd(approval = it) }
                .onFailure { e -> _scrobblerAdd.value = ScrobblerAdd(failed = dev.nori.music.net.Failures.describe(e)) }
        }
    }

    fun scrobblerAddReset() { _scrobblerAdd.value = ScrobblerAdd() }

    /** [profile] saved with [account] in place of its namesake, or added. */
    fun putScrobbler(profile: SavedServer, account: dev.nori.music.ffi.settings.SavedScrobbler) =
        nori.editProfile(profile.id) { dev.nori.music.ffi.settings.profileScrobblerPut(it, account) }

    /**
     * Whether [profile] is told what plays itself, so its scrobbling list starts with it: the open
     * profile's rules as its core reports them, another's as the core reads them from the saved profile.
     */
    fun scrobblesItself(profile: SavedServer): Boolean =
        if (profile.id == nori.settings.value.activeServerId) nori.rules.scrobbles else nori.plugins.rulesOf(profile, false).scrobbles

    /** [profile] saved with its server told what plays, or not. */
    fun switchServerScrobble(profile: SavedServer, on: Boolean) =
        nori.editProfile(profile.id) { dev.nori.music.ffi.settings.profileScrobbleSwitched(it, on) }

    /** [profile] saved without account [id]. */
    fun removeScrobbler(profile: SavedServer, id: String) =
        nori.editProfile(profile.id) { dev.nori.music.ffi.settings.profileScrobblerRemoved(it, id) }
    fun renameProfile(profile: SavedServer, name: String) = nori.renameProfile(profile, name)

    /** Group [profile]'s items showing the member each comes from, or not. */
    fun showSources(profile: SavedServer, on: Boolean) = nori.showSources(profile, on)

    val libraryProfiles = prefs.map { it.servers }.distinctUntilChanged().map {
        dev.nori.music.ffi.settings.libraryProfiles(nori.plugins.kinds.profileRoles(it))
    }.flowOn(Dispatchers.IO)

    data class Member(val profile: SavedServer, val choice: PlaybackChoice, val detail: MemberUnder, val places: List<ProfilePlace>)
    data class Group(val profile: SavedServer, val members: List<Member>, val candidates: List<SavedServer>)

    /** Read the sheet in one pass so roles, names and available destinations agree. */
    fun groupProfiles(id: String) = prefs.map { it.servers }.distinctUntilChanged().map { saved ->
        val servers = nori.plugins.kinds.profileRoles(saved)
        val group = servers.firstOrNull { it.id == id && it.kind == ServerKind.Group } ?: return@map null
        val members = dev.nori.music.ffi.settings.groupMembers(servers, group)
        val choices = dev.nori.music.ffi.settings.groupPlaybackChoices(servers, group)
        Group(group, members.zip(choices) { member, choice ->
            Member(member, choice, dev.nori.music.ffi.settings.memberUnder(members, member), dev.nori.music.ffi.profilePlaces(servers, member.id))
        }, dev.nori.music.ffi.groupCandidates(servers, id))
    }.flowOn(Dispatchers.IO)

    /** The core maps this row's position among its peers back to the full group order. */
    fun reorderMember(group: String, member: String, index: Int) = profilesChange {
        val place = withContext(Dispatchers.IO) {
            dev.nori.music.ffi.settings.groupMemberPlace(nori.plugins.kinds.profileRoles(prefs.value.servers), group, member, index.toUInt())
        }
        if (place != null) nori.profilePlaced(member, place, emptyList())
    }

    fun playbackOnly(group: String, member: String, on: Boolean) = nori.sourcesChanged { list ->
        dev.nori.music.ffi.settings.serversPlaybackOnly(list, group, member, on) ?: list
    }

    fun removeServer(id: String) = profilesChange { nori.removeServer(id) }

    /**
     * [profile] with the picked PKCS#12 file as its client certificate, opened with [password]: checked and kept by
     * the core (`cert::import_client_cert`), off the main thread: the document may come from a cloud provider,
     * and the key is decrypted. Throws its CertException when it is not taken.
     */
    suspend fun importClientCert(profile: SavedServer, uri: android.net.Uri, password: String): SavedServer = kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.IO) {
        val app = getApplication<Application>()
        val p12 = try {
            app.contentResolver.openInputStream(uri)?.use { readAtMost(it, PICKED_MOST) } ?: throw CertException.ReadFile()
        } catch (e: Exception) {
            if (e !is java.io.IOException && e !is SecurityException) throw e
            dev.nori.music.NoriLog.w("client certificate input", e)
            throw CertException.ReadFile()
        }
        dev.nori.music.ffi.cert.importClientCert(app.filesDir.path, profile, p12, password)
    }

    private val _folders = MutableStateFlow<List<MusicFolder>>(emptyList())
    val musicFolders: StateFlow<List<MusicFolder>> = _folders
    fun loadMusicFolders() = viewModelScope.launch { logged("music folders") { nori.library.musicFolders() }?.let { _folders.value = it } }

    // ---- equalizer ----

    /** Moves one home shelf up or down the page (the core's `home_rows_moved`). */
    fun moveHomeRow(from: Int, to: Int) = update { p ->
        p.copy(homeRows = dev.nori.music.ffi.settings.homeRowsMoved(p.homeRows, from.toUInt(), to.toUInt()))
    }

    /**
     * A report of a problem (core `Report`) under [header], written to a file of its own - a day of log is a
     * megabyte or two, more than a share's text or the clipboard carries - and handed to [share] as the
     * address others may read it at; null when it could not be written. Older reports go.
     */
    fun reportProblem(header: String, share: (android.net.Uri?) -> Unit) {
        val app = getApplication<Application>()
        val position = nori.player.positionMs
        viewModelScope.launch {
            val uri = kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.IO) {
                runCatching {
                    val dir = app.cacheDir.resolve("reports").apply { deleteRecursively(); mkdirs() }
                    val stamp = java.time.LocalDateTime.now().format(java.time.format.DateTimeFormatter.ofPattern("yyyyMMdd-HHmmss"))
                    val file = dir.resolve("nori-report-$stamp.txt")
                    file.writeText(dev.nori.music.Report.write(app, header, position))
                    androidx.core.content.FileProvider.getUriForFile(app, "${app.packageName}.reports", file)
                }.getOrNull()
            }
            share(uri)
        }
    }

    /** The built-in curves, straight from the core so the numbers live in one place. */
    val presets: List<NamedPreset> by lazy { eqPresets() }

    // The edits themselves (a preset's pre-amp of 0 meaning automatic, the new band's defaults, the
    // graphic bands coming back when the last one goes) are the core's (settings.rs), made where it keeps
    // the settings (settings_store::settings_sound_tool).
    suspend fun presetIndex(p: StoredPrefs): Int? = withContext(Dispatchers.Default) {
        dev.nori.music.ffi.settings.eqPresetIndex(p.eqMode, p.eqGraphic, p.eqBands)?.toInt()
    }

    fun applyPreset(p: NamedPreset) { nori.settings.soundTool(SoundTool.Preset(p)) }

    /** One band changed, held in the equalizer's ranges by the core; on every step of a drag, so edited in place there. */
    fun setBand(index: Int, band: SoundBand) = nori.settings.setBand(index, band)

    /** Pre-amp, balance, limiter ceiling or volume boost moved; the core holds it in range and snaps it, in place like a band. */
    fun setLevel(level: EqLevel, value: Float) = nori.settings.setLevel(level, value)

    /** One graphic equalizer slider moved; in place in the core, like a band. */
    fun setGraphic(index: Int, value: Float) = nori.settings.setGraphic(index, value)

    /** The graphic or the parametric equalizer plays; each keeps its own settings. */
    fun setEqMode(mode: dev.nori.music.ffi.settings.EqMode) { set("eqMode", mode.name) }

    /** How many graphic bands (5, 10, 15 or 31): the core draws the same curve on the new layout. */
    fun setEqLayout(count: Int) { set("eqLayout", count.toString()) }

    /** The automatic pre-amp on or off; off starts from the level it was at. */
    fun setAutoPreamp(automatic: Boolean) { nori.settings.soundTool(SoundTool.AutoPreamp(automatic)) }
    fun addBand(freq: Float, gainDb: Float) { nori.settings.soundTool(SoundTool.AddBand(freq, gainDb)) }
    fun removeBand(index: Int) { nori.settings.soundTool(SoundTool.RemoveBand(index.toUInt())) }
    fun resetBands() { nori.settings.soundTool(SoundTool.ResetBands) }

    /** The sound pages in sight (`nori_core::tuning`): one coming in sight can start before the one it covers stops. */
    private val tuning = dev.nori.music.ffi.queue.SoundTuning()
    private var touchWatch: Job? = null

    /**
     * Sound page [page] (the equalizer, AutoEQ, the sound settings, a plugin's) came in sight ([on]) or left
     * it. The core says when the deep buffer is traded for one heard at once and back, and when to watch
     * for a setting or a plugin's layer changing.
     */
    fun soundPageShown(page: dev.nori.music.ffi.queue.SoundPage, on: Boolean) = tuned(if (on) tuning.shown(page) else tuning.left())

    private fun tuned(step: dev.nori.music.ffi.queue.TuningStep) {
        step.set?.let { nori.player.tuning(it == dev.nori.music.ffi.queue.Buffer.SHALLOW) }
        if (!step.watch) {
            touchWatch?.cancel(); touchWatch = null
        } else if (touchWatch == null) {
            // Waits for a change of its own flows; nothing here throws.
            touchWatch = viewModelScope.launch {
                merge(prefs.drop(1).map { }, nori.settings.effects.map { }).first()
                touchWatch = null
                tuned(tuning.edited())
            }
        }
    }

    /** AutoEQ "ParametricEQ.txt" / Equalizer APO text. Returns how many filters were found. */
    fun importPreset(text: String): Int = try { import(text) } catch (e: SoundException) { 0 }

    /** Switches the preset in [text] on; throws, saying why, when it has no filters in it. */
    private fun import(text: String): Int = nori.settings.soundTool(SoundTool.Import(text))

    // ---- saved profiles and the AutoEQ database ----

    private val devices = nori.deviceSound
    val profiles: StateFlow<List<SoundProfile>> = devices.profiles
    val currentOutput: StateFlow<String> = nori.outputs.current
    /** The names the user gave Bluetooth outputs ([dev.nori.music.playback.Outputs.look]). */
    val outputLabels: StateFlow<Map<String, String>> = nori.outputs.labels

    fun outputNamesAllowed(): Boolean = nori.outputs.namesAllowed()
    fun readOutputNames() = nori.outputs.readNames()

    internal val onboard = nori.onboard

    /** Whether the playing device's equalizer is heard, alone or with nori's; null while it isn't read. */
    internal val onboardStatus = combine(onboard.view, prefs.map { it.eqEnabled to it.soundBypass }.distinctUntilChanged(), dac.map { it.bitPerfect }.distinctUntilChanged()) { v, (on, bypass), bitPerfect ->
        (v.read as? dev.nori.music.ffi.devices.OnboardRead.Ready)?.let { dev.nori.music.ffi.devices.onboardEqStatus(it.active, on, bitPerfect, bypass) }
    }.flowOn(Dispatchers.Default).stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), null)

    /** Takes the curve the device was [read] with into nori's equalizer, switched off: the device plays on. */
    internal fun copyOnboard(read: dev.nori.music.ffi.devices.OnboardRead.Ready) {
        if (!read.canCopy || onboard.view.value.read != read) return
        update { it.copy(eqEnabled = false, eqMode = dev.nori.music.ffi.settings.EqMode.PARAMETRIC, eqBands = read.curve.bands, eqPreampDb = read.curve.preampDb) }
    }

    init { refreshProfiles() }
    private fun refreshProfiles() = viewModelScope.launch { logged("sound profiles") { devices.refresh() } }

    /** Every output seen, the one playing now first, each with the sound it gets. */
    val deviceRows: StateFlow<List<DeviceRow>> = combine(nori.outputs.known, currentOutput, profiles, devices.quiet, outputLabels, ::deviceRowsOf)
        // Filled from the start, so the list is there on the screen's first frame rather than popping in.
        .stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), deviceRowsOf(nori.outputs.known.value, currentOutput.value, profiles.value, devices.quiet.value, outputLabels.value))

    /** The rows are the core's (nori_player::device::rows). */
    private fun deviceRowsOf(known: List<String>, current: String, profiles: List<SoundProfile>, quiet: List<String>, labels: Map<String, String>): List<DeviceRow> =
        (logged("device rows") { deviceRows(known, current, profiles, quiet) } ?: emptyList()).map { r ->
            val choice = when (r.choice) {
                ChoiceKind.AUTOMATIC -> DeviceSound.Choice.Automatic
                ChoiceKind.QUIET -> DeviceSound.Choice.Quiet
                ChoiceKind.FLAT -> DeviceSound.Choice.Flat
                ChoiceKind.BYPASS -> DeviceSound.Choice.Bypass
                ChoiceKind.PROFILE -> DeviceSound.Choice.Profile(r.profile.orEmpty())
            }
            DeviceRow(r.output, r.port, labels[r.output] ?: r.name, r.current, choice)
        }

    private val _assigning = MutableStateFlow<String?>(null)
    /** The device whose sound is being fetched and saved right now (an AutoEQ curve is a download). */
    val assigning: StateFlow<String?> = _assigning
    private val _assignError = MutableStateFlow<String?>(null)
    val assignError: StateFlow<String?> = _assignError

    /** Gives [output] its own sound; [onDone] runs once it is saved (and loaded, if that device is playing). */
    fun assignDevice(output: String, choice: DeviceSound.Choice, onDone: () -> Unit = {}) = viewModelScope.launch {
        _assigning.value = output
        _assignError.value = null
        try {
            devices.assign(output, choice, currentOutput.value)
            onDone()
        } catch (e: kotlinx.coroutines.CancellationException) {
            throw e
        } catch (e: Exception) {
            dev.nori.music.NoriLog.w("device sound", e)
            _assignError.value = describeConnectionError(e)
        } finally {
            _assigning.value = null
        }
    }

    fun clearAssignError() { _assignError.value = null }

    /** Takes a device out of the list, with whatever was chosen for it. */
    fun forgetDevice(output: String) = viewModelScope.launch {
        logged("forgetting $output") {
            devices.forget(output)
            nori.outputs.forget(output)
        }
    }

    /** What repairing the app's damaged data did, until the user has closed it; null when nothing was repaired. */
    val repair: StateFlow<dev.nori.music.ffi.db.Repair?> = nori.settings.repair

    /** The user closed what the repair said: it is not said again. */
    fun repairShown() {
        viewModelScope.launch(Dispatchers.IO) { nori.settings.repairSaid() }
    }

    private val _unpaired = MutableStateFlow<String?>(null)
    /** The device that unpaired this one (the core's `unpaired_by`): said until the user closes it or pairs again. */
    val unpaired: StateFlow<String?> = _unpaired

    // Read again whenever sync says something changed or happened: being unpaired, or paired again.
    init {
        viewModelScope.launch {
            merge(nori.sync.changes, nori.sync.events).collect { _unpaired.value = logged("unpaired notice") { nori.sync.call { it.unpairedBy() } } }
        }
    }

    /** The user closed the notice that another device unpaired this one: it is not said again. */
    fun unpairedShown() {
        _unpaired.value = null
        nori.sync.post { it.unpairedSeen() }
    }

    /** What to say about the device that just connected; only while it is still the one playing. */
    val eqNotice: StateFlow<EqNotice?> = combine(devices.notice, currentOutput) { notice, current ->
        // Only about the device still playing; the words are Say's.
        val (output, text) = when (val n = notice?.source) {
            is dev.nori.music.ffi.devices.CurveNotice.Offer -> n.output to dev.nori.music.app.ui.say.deviceNotice(true, n.entry.name)
            is dev.nori.music.ffi.devices.CurveNotice.Applied -> n.output to dev.nori.music.app.ui.say.deviceNotice(false, n.curve)
            null -> null to null
        }
        if (notice == null || text == null || output != current) null else EqNotice(text.first, text.second, notice)
    }.stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), null)

    /** The notice is on screen now, so it is not shown again. */
    fun eqNoticeShown(n: EqNotice) = devices.consume(n.notice)

    /** "Apply" on an offer, "Undo" on a curve applied without asking. */
    fun eqNoticeAction(n: EqNotice) = viewModelScope.launch {
        when (n.source) {
            is dev.nori.music.ffi.devices.CurveNotice.Offer -> try {
                devices.answer(n.notice)
            } catch (e: kotlinx.coroutines.CancellationException) {
                throw e
            } catch (e: Exception) {
                dev.nori.music.NoriLog.w("AutoEQ offer", e)
                _autoEq.update { it.copy(task = AutoEqTask.Failed(describeConnectionError(e))) }
            }
            is dev.nori.music.ffi.devices.CurveNotice.Applied -> logged("AutoEQ undo") { devices.answer(n.notice) }
        }
    }

    /**
     * Saves the sound settings as they are now under [name]; [onSaved] hears null once the profile is kept,
     * or why it was not, so the dialog naming it can stay open.
     */
    fun saveProfile(name: String, onSaved: (String?) -> Unit = {}) = viewModelScope.launch {
        val sound = prefs.value.sound()
        val why = try {
            // Saving over a profile keeps the devices it is chosen for (the core's profile_save_sound).
            withContext(Dispatchers.IO) { nori.core.profileSaveSound(name, sound) }
            null
        } catch (e: kotlinx.coroutines.CancellationException) {
            throw e
        } catch (e: Exception) {
            dev.nori.music.NoriLog.w("sound profile save", e)
            // The core's reason when it gave one (the database).
            (e as? SoundException)?.let(dev.nori.music.net.Failures::known) ?: say.soundProfileNotSaved
        }
        if (why == null) refreshProfiles()
        onSaved(why)
    }

    fun applyProfile(p: SoundProfile) = soundFromJson(p.json)?.let { s -> update { it.withSound(s) } }
    fun deleteProfile(name: String) = profilesChange {
        withContext(Dispatchers.IO) { nori.core.profileDelete(name) }
        refreshProfiles()
    }

    private val _autoEq = MutableStateFlow(AutoEqUi())
    val autoEq: StateFlow<AutoEqUi> = _autoEq

    init { viewModelScope.launch(Dispatchers.IO) { val n = runCatching { nori.core.autoeqCount() }.getOrDefault(0u); _autoEq.update { it.counted(n) } } }

    private fun AutoEqUi.counted(n: UInt) = copy(count = n.toInt())

    /** A manual download for local search works on any network, even with automatic suggestions off. */
    fun downloadAutoEqIndex() = viewModelScope.launch {
        if (_autoEq.value.busy) return@launch
        _autoEq.update { it.copy(task = AutoEqTask.Downloading(it.applied)) }
        try {
            val n = withContext(Dispatchers.IO) { nori.client.autoeqUpdate(true, nori.http.metered) }
            _autoEq.value = AutoEqUi().counted(n ?: withContext(Dispatchers.IO) { nori.core.autoeqCount() })
        } catch (e: kotlinx.coroutines.CancellationException) {
            throw e
        } catch (e: Exception) {
            dev.nori.music.NoriLog.w("AutoEQ list", e)
            // The list held before stays.
            _autoEq.update { it.copy(task = AutoEqTask.Failed(describeConnectionError(e))) }
        }
    }

    fun searchAutoEq(query: String) = viewModelScope.launch {
        _autoEq.update { it.copy(query = query) }
        // Too short a query, the limit and the lines under each hit are the core's (autoeq_browse).
        val found = withContext(Dispatchers.IO) { runCatching { nori.core.autoeqBrowse(query) }.getOrNull() }
        _autoEq.update { if (it.query == query) it.copy(hits = found?.hits.orEmpty(), tooShort = found?.tooShort ?: true) else it }
    }

    /**
     * What an output device might be in the AutoEQ database, best first: "Bluetooth: LE_WH-1000XM5" finds
     * "Sony WH-1000XM5". Empty when the index is not downloaded or the name says nothing (the speaker, a
     * generic "USB Audio").
     */
    suspend fun autoEqFor(output: String): List<AutoEqEntry> = devices.curvesFor(output)

    /** Fetches one headphone's parametric preset and makes it the current curve. */
    fun applyAutoEq(entry: AutoEqEntry) = viewModelScope.launch {
        if (_autoEq.value.busy) return@launch
        _autoEq.update { it.copy(task = AutoEqTask.Applying(it.applied)) }
        try {
            // The parametric preset, or the graphic curve fitted with parametric filters when that is all
            // AutoEQ has (the core's autoeq_curve and parse_eq_preset); null when it has neither.
            val text = withContext(Dispatchers.IO) { nori.client.autoeqCurve(entry) }
            if (text == null) {
                // The core has taken it out of the list: the search and the count say so at once.
                val n = withContext(Dispatchers.IO) { runCatching { nori.core.autoeqCount() }.getOrDefault(0u) }
                _autoEq.update { it.counted(n).copy(task = AutoEqTask.Failed(dev.nori.music.app.ui.say.autoeqNoCurve)) }
                searchAutoEq(_autoEq.value.query)
                return@launch
            }
            withContext(Dispatchers.IO) { import(text) }
            _autoEq.update { it.copy(task = AutoEqTask.Applied(entry.name)) }
        } catch (e: kotlinx.coroutines.CancellationException) {
            throw e
        } catch (e: Exception) {
            dev.nori.music.NoriLog.w("AutoEQ curve", e)
            _autoEq.update { it.copy(task = AutoEqTask.Failed(describeConnectionError(e))) }
        }
    }

    // ---- downloads ----

    /** Fills the offline search index with the whole library. Optional: the app works without it. */
    fun syncLibrary() {
        if (_sync.value.running) return
        _sync.update { it.copy(running = true, error = null) }
        viewModelScope.launch {
            try {
                val failed = nori.library.sync().picturesFailed
                _sync.value = SyncUi(indexed = nori.library.indexSize().copy(picturesFailed = failed))
            } catch (e: kotlinx.coroutines.CancellationException) {
                _sync.update { it.copy(running = false) }
                throw e
            } catch (e: Exception) {
                dev.nori.music.NoriLog.w("library sync", e)
                _sync.update { it.copy(running = false, error = e.said) }
            }
        }
    }
}

/** What saved profile [p] is called as a source of the profile in use ([memberName] among the group's members). */
fun sourceName(prefs: StoredPrefs, p: SavedServer, pluginNames: Map<String, String>): String {
    val members = prefs.servers.firstOrNull { it.id == prefs.activeServerId }?.let { dev.nori.music.ffi.settings.groupMembers(prefs.servers, it) }.orEmpty()
    return memberName(members, p, pluginNames)
}

/** What [member] is called among [members], its group's (the core's `member_label`), else its provider's name ([pluginNames] for a plugin's). */
fun memberName(members: List<SavedServer>, member: SavedServer, pluginNames: Map<String, String>): String =
    dev.nori.music.ffi.settings.memberLabel(members, member).ifBlank {
        dev.nori.music.app.ui.say.provider(member.kind, (member.kind as? dev.nori.music.ffi.settings.ServerKind.Plugin)?.let { pluginNames[it.id] ?: dev.nori.music.ffi.settings.pluginCalled(member) }).name
    }

/** The most read of a file picked to be restored or imported: a video picked by mistake is no backup, cut short or whole. */
internal const val PICKED_MOST = 32 * 1024 * 1024

/** [stream]'s bytes up to [most]. */
internal fun readAtMost(stream: java.io.InputStream, most: Int): ByteArray {
    val out = java.io.ByteArrayOutputStream()
    val buffer = ByteArray(64 * 1024)
    while (out.size() < most) {
        val n = stream.read(buffer, 0, minOf(buffer.size, most - out.size()))
        if (n < 0) break
        out.write(buffer, 0, n)
    }
    return out.toByteArray()
}
