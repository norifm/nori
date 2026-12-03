package dev.nori.music

import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.transformLatest

/**
 * The profile [active] names, by its key and its core, each time it is open as [opened] reports it: as it
 * first opens (a group with its members) and each time it opens anew under the same key (a member added or
 * removed). While it is not open, [open] is asked to open it; nothing comes until it does.
 */
@OptIn(ExperimentalCoroutinesApi::class)
fun <C : Any> openings(active: Flow<String>, opened: Flow<Pair<String, C>?>, open: suspend () -> Unit): Flow<Pair<String, C>> =
    combine(active.distinctUntilChanged(), opened) { key, o -> key to o?.takeIf { it.first == key }?.second }
        .transformLatest { (key, core) -> if (core != null) emit(key to core) else open() }
        .distinctUntilChanged()
