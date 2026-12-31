package dev.nori.music.app.vm

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import dev.nori.music.Nori
import dev.nori.music.caught
import dev.nori.music.ffi.SharedAt
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.launch

/** Kept with the pages when Android releases the hidden activity. Only a resumed screen takes the answer. */
internal class SharedLinks : ViewModel() {
    private val pending = MutableStateFlow<SharedAt?>(null)
    private var latest = 0L

    fun open(nori: Nori, link: String) {
        viewModelScope.launch(caught) { resolve { nori.sharedAt(link) } }
    }

    fun supersede() {
        latest++
        pending.value = null
    }

    // Main thread. Let older lookups finish their visitor profile cleanup, but only show the latest link.
    internal suspend fun resolve(lookup: suspend () -> SharedAt?) {
        supersede()
        val request = latest
        val at = lookup()
        if (request == latest) pending.value = at
    }

    suspend fun deliver(show: (SharedAt) -> Unit) {
        pending.collect { at ->
            if (at != null && pending.compareAndSet(at, null)) show(at)
        }
    }
}
