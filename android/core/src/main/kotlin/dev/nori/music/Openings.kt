package dev.nori.music

import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.filterNotNull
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

/**
 * A paired profile can be opened before its provider is installed, or installation can finish
 * before the failed open is reported. The current values decide, even on the first collection.
 */
internal fun readyProfiles(
    active: Flow<Pair<String, String>?>,
    missing: Flow<String?>,
    providers: Flow<Set<String>>,
): Flow<String> = combine(active, missing, providers) { profile, key, running ->
    key?.takeIf { profile != null && profile.first == it && profile.second in running }
}.distinctUntilChanged().filterNotNull()

/** Reuse the open member's client after a group reopens. While another profile is still
 * opening, its sign-in must never fall through to the active profile. */
internal fun <C : Any> viewedAccount(
    active: String, current: C?, members: Map<String, C>, editing: Pair<String, C?>?,
): Pair<String, C>? {
    val id = editing?.first ?: active
    val open = if (id == active) current else members[id]
    return (open ?: editing?.second)?.let { id to it }
}
