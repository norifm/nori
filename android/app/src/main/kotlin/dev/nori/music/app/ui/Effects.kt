package dev.nori.music.app.ui

import androidx.compose.runtime.Composable
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.NonRestartableComposable
import androidx.compose.runtime.ProduceStateScope
import androidx.compose.runtime.State
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.input.pointer.PointerInputScope
import androidx.compose.ui.input.pointer.pointerInput as composePointerInput
import dev.nori.music.caught
import dev.nori.music.logged
import kotlin.coroutines.CoroutineContext
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.coroutineScope

/*
 * Compose's effects, where one that throws (a core error, a panic in the core, a focus request to a field
 * just gone) is logged and ends alone. Every effect and remembered scope hangs off the window's one
 * recomposer job: androidx's own let a failure through to it, and it stops for good. The app crashes, or,
 * with an exception handler in the scope, stays up and never draws a change again. Files in this package use
 * these in place of androidx's (they don't import those).
 */

/** [block] as an effect's own, its failure logged, and that of a coroutine it launches. */
internal fun guarded(block: suspend CoroutineScope.() -> Unit): suspend CoroutineScope.() -> Unit = { logged("an effect failed") { coroutineScope { block() } } }

@Composable
@NonRestartableComposable
fun LaunchedEffect(key: Any?, block: suspend CoroutineScope.() -> Unit) = androidx.compose.runtime.LaunchedEffect(key, guarded(block))

@Composable
@NonRestartableComposable
fun LaunchedEffect(key1: Any?, key2: Any?, block: suspend CoroutineScope.() -> Unit) = androidx.compose.runtime.LaunchedEffect(key1, key2, guarded(block))

@Composable
@NonRestartableComposable
fun LaunchedEffect(key1: Any?, key2: Any?, key3: Any?, block: suspend CoroutineScope.() -> Unit) =
    androidx.compose.runtime.LaunchedEffect(key1, key2, key3, guarded(block))

@Composable
@NonRestartableComposable
fun LaunchedEffect(vararg keys: Any?, block: suspend CoroutineScope.() -> Unit) = androidx.compose.runtime.LaunchedEffect(*keys, block = guarded(block))

/** A scope gone with the page, whose coroutines fail one by one: a supervisor's, so a failure stays below the recomposer's job. */
@Composable
fun rememberCoroutineScope(): CoroutineScope {
    val page = androidx.compose.runtime.rememberCoroutineScope()
    return remember(page) { supervised(page.coroutineContext) }
}

internal fun supervised(page: CoroutineContext) = CoroutineScope(page + SupervisorJob(page[Job]) + caught)

private class Produced<T>(state: MutableState<T>, override val coroutineContext: CoroutineContext) : ProduceStateScope<T>, MutableState<T> by state {
    override suspend fun awaitDispose(onDispose: () -> Unit): Nothing = try { awaitCancellation() } finally { onDispose() }
}

/** The value stays what it was when [producer] throws. */
@Composable
fun <T> produceState(initial: T, vararg keys: Any?, producer: suspend ProduceStateScope<T>.() -> Unit): State<T> {
    val result = remember { mutableStateOf(initial) }
    LaunchedEffect(*keys) { Produced(result, coroutineContext).producer() }
    return result
}

/** Gestures, which run in the recomposer's job as well: one that throws ends, logged, until a key moves. */
fun Modifier.pointerInput(vararg keys: Any?, block: suspend PointerInputScope.() -> Unit): Modifier =
    composePointerInput(keys = keys) { logged("a gesture failed") { block() } }

/**
 * The focus asked for, and whether it was taken. Compose throws at a request to a field that is not on the
 * page (it went while an effect waited, or was never composed); there is then nothing to focus.
 */
fun FocusRequester.take(): Boolean = runCatching { requestFocus() }.getOrDefault(false)
