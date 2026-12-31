package dev.nori.music.app.vm

import android.app.Application
import dev.nori.music.ffi.Cadence
import dev.nori.music.ffi.Stamp
import dev.nori.music.ffi.SupportChoice
import dev.nori.music.ffi.SupportCurrency
import dev.nori.music.ffi.SupportPick
import dev.nori.music.net.lifted
import dev.nori.music.net.said
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import dev.nori.music.logged

/** What paying is doing: nothing, asking the service, or a checkout page for the screen to open in the browser. */
sealed interface Paying {
    data object Idle : Paying
    data object Starting : Paying
    data class Take(val url: String) : Paying
    data class Failed(val message: String, val otherCurrency: Boolean) : Paying
}

/** The Support page: the stamp book (the core's `support_stamps`) and paying (the core's support service calls). */
class SupportViewModel(app: Application) : NoriViewModel(app) {
    /** This build has a support service; without one there is no page. */
    val offered: Boolean = dev.nori.music.ffi.supportOffered()

    private val currencies: List<SupportCurrency> = dev.nori.music.ffi.supportCurrencies()
    private val southern = dev.nori.music.ffi.look.southern(java.util.TimeZone.getDefault().id)

    val stamps: StateFlow<List<Stamp>> = nori.settings.prefs
        .map { logged("support stamps") { dev.nori.music.ffi.supportStamps(it.support.paid, southern) } ?: emptyList() }
        .stateIn(viewModelScope, SharingStarted.Eagerly, emptyList())

    /** The season a payment made now is stamped in: the kanji the book's empty place shows. */
    val nextSeason: dev.nori.music.ffi.look.Season =
        dev.nori.music.ffi.supportStamps(listOf(System.currentTimeMillis() / 1000), southern).first().season

    /** The monthly payment: none, running, or set to stop. */
    val monthly: StateFlow<Monthly> = nori.settings.prefs
        .map { p -> p.support.ends?.let { Monthly.Ends(it) } ?: if (p.support.monthly) Monthly.Running else Monthly.None }
        .stateIn(viewModelScope, SharingStarted.Eagerly, Monthly.None)

    private val _thanked = MutableStateFlow<Int?>(null)
    /** The months a monthly payment just stopped paid for, thanked for in its sheet. */
    val thanked: StateFlow<Int?> = _thanked

    private val _asking = MutableStateFlow(false)
    /** Stopping or keeping the monthly payment is being asked of the service. */
    val asking: StateFlow<Boolean> = _asking

    private val first = dev.nori.music.ffi.supportFirstChoice(java.util.Locale.getDefault().country)
    private val currency = MutableStateFlow(first.currency.code)
    private val cadence = MutableStateFlow(first.cadence)
    private val pick = MutableStateFlow(first.pick)
    private val other = MutableStateFlow(first.other)

    /** What is chosen and what it comes to (the core's `support_choice`). */
    val choice: StateFlow<SupportChoice> = combine(currency, cadence, pick, other) { c, k, p, o -> logged("support choice") { dev.nori.music.ffi.supportChoice(c, k, p, o) } ?: first }
        .stateIn(viewModelScope, SharingStarted.Eagerly, first)

    val allCurrencies: List<SupportCurrency> get() = currencies

    private val _paying = MutableStateFlow<Paying>(Paying.Idle)
    val paying: StateFlow<Paying> = _paying

    fun pickCurrency(c: SupportCurrency) { currency.value = c.code }
    fun pickCadence(k: Cadence) { cadence.value = k }
    fun pickOffered(i: Int) { pick.value = SupportPick.Offered(i.toUInt()) }
    fun pickOther() { pick.value = SupportPick.Other }
    fun type(text: String) { other.value = text }

    /** How many payments the app knows of. */
    val paid: Int get() = nori.settings.prefs.value.support.paid.size

    /**
     * Asks the service what this app has paid. With a payment given in the browser when there were [given]
     * seals, or after the browser's button back here, it asks again until its seal comes, a minute at most
     * (the core's `support_look_again_ms`): a bank can confirm one a little late. Cancelled off the screen.
     */
    suspend fun look(given: Int?) {
        val had = given ?: if (returned) paid else null
        returned = false
        var again = 0u
        while (true) {
            // Whole once begun: an answer the core kept and this never took would not be told of again.
            withContext(NonCancellable) {
                runCatching { lifted { client().supportRefresh() } }.onSuccess { c -> logged("support paid") { c?.let(nori.settings::took) } }
            }
            if (had == null || paid > had) return
            delay((dev.nori.music.ffi.supportLookAgainMs(again++) ?: return).toLong())
        }
    }

    /** Starts paying what is chosen, on Stripe's checkout page in the browser. */
    fun pay() {
        val c = choice.value
        val amount = c.amount ?: return
        if (_paying.value == Paying.Starting) return
        _paying.value = Paying.Starting
        viewModelScope.launch {
            _paying.value = runCatching { lifted { client().supportStart(c.currency.code, amount, c.cadence, southern, getApplication<Application>().packageName) } }.fold(
                { s -> logged("support paid") { s.change?.let(nori.settings::took) }; Paying.Take(s.url) },
                { e -> Paying.Failed(e.said ?: e.javaClass.simpleName, (e as? dev.nori.music.net.HttpStatusException)?.status == 409) },
            )
        }
    }

    /** The checkout page went to the browser, or no browser would open it. */
    fun taken() { _paying.value = Paying.Idle }

    /** Stripe's page for the monthly payment's card and receipts, for [open]. */
    fun manage(open: (String) -> Unit) {
        viewModelScope.launch {
            runCatching { lifted { client().supportManage() } }.onSuccess(open).onFailure(::failed)
        }
    }

    /** Stops the monthly payment at the end of the month paid for. */
    fun stop() = ask {
        val s = lifted { client().supportStop() }
        s.change?.let(nori.settings::took)
        _thanked.value = s.months.toInt()
    }

    /** Keeps a monthly payment set to stop going. */
    fun keep() = ask {
        lifted { client().supportKeep() }?.let(nori.settings::took)
        _thanked.value = null
    }

    private fun ask(call: suspend () -> Unit) {
        if (_asking.value) return
        _asking.value = true
        viewModelScope.launch {
            runCatching { call() }.onFailure(::failed)
            _asking.value = false
        }
    }

    private fun failed(e: Throwable) {
        _paying.value = Paying.Failed(e.said ?: e.javaClass.simpleName, false)
    }

    companion object {
        /** The browser's button back to nori was tapped, and the page has yet to look. Main thread. */
        var returned = false
    }
}

/** A monthly payment: none, running, or set to stop at [Ends.s] (Unix seconds), which can still be kept going. */
sealed interface Monthly {
    data object None : Monthly
    data object Running : Monthly
    data class Ends(val s: Long) : Monthly
}
