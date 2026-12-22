package dev.nori.music.app.ui

import androidx.compose.foundation.lazy.LazyItemScope
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.grid.GridItemSpan
import androidx.compose.foundation.lazy.grid.LazyGridItemScope
import androidx.compose.foundation.lazy.grid.LazyGridItemSpanScope
import androidx.compose.foundation.lazy.grid.LazyGridScope
import androidx.compose.runtime.Composable

/*
 * The lazy lists' `items`, keyed so a key never repeats. Compose throws, and the app goes down, when two
 * items of one list share a key; ours come from the server's ids, and a server may list one album or
 * artist twice. A key seen again gets its place among its repeats appended ("id", "id\u001e2", ...).
 * Files in this package use these in place of androidx's `items` (they don't import those), and
 * [keyedItems] where they'd call the scope's `items(count, ...)`.
 */

/** [keys] with each repeat made unique by its count. */
fun uniqueKeys(keys: List<Any>): List<Any> {
    val seen = HashMap<Any, Int>(keys.size)
    return keys.map { k ->
        val n = (seen[k] ?: 0) + 1
        seen[k] = n
        if (n == 1) k else "$k\u001e$n"
    }
}

private inline fun keysOf(count: Int, key: (Int) -> Any): List<Any> = uniqueKeys(List(count) { key(it) })

/**
 * The list's own `items(count, ...)` (a member, which an extension can't stand in for), keys made unique.
 * [apart]: no two of the keys can be the same however the items repeat (they carry a place or a count), so
 * only the rows near the screen are asked for theirs. Otherwise all are, every time the list's content runs.
 */
fun LazyListScope.keyedItems(
    count: Int,
    key: ((index: Int) -> Any)? = null,
    apart: Boolean = false,
    contentType: (index: Int) -> Any? = { null },
    itemContent: @Composable LazyItemScope.(index: Int) -> Unit,
) {
    if (apart) return items(count, key, contentType, itemContent)
    val keys = key?.let { keysOf(count, it) }
    items(count, keys?.let { k -> { i: Int -> k[i] } }, contentType, itemContent)
}

/** The grid's own `items(count, ...)`, keys made unique. */
fun LazyGridScope.keyedItems(
    count: Int,
    key: ((index: Int) -> Any)? = null,
    span: (LazyGridItemSpanScope.(index: Int) -> GridItemSpan)? = null,
    contentType: (index: Int) -> Any? = { null },
    itemContent: @Composable LazyGridItemScope.(index: Int) -> Unit,
) {
    val keys = key?.let { keysOf(count, it) }
    items(count, keys?.let { k -> { i: Int -> k[i] } }, span, contentType, itemContent)
}

fun <T> LazyListScope.items(
    items: List<T>,
    key: ((item: T) -> Any)? = null,
    contentType: (item: T) -> Any? = { null },
    itemContent: @Composable LazyItemScope.(item: T) -> Unit,
) = keyedItems(items.size, key?.let { k -> { i: Int -> k(items[i]) } }, contentType = { contentType(items[it]) }) { itemContent(items[it]) }

fun <T> LazyListScope.itemsIndexed(
    items: List<T>,
    key: ((index: Int, item: T) -> Any)? = null,
    contentType: (index: Int, item: T) -> Any? = { _, _ -> null },
    itemContent: @Composable LazyItemScope.(index: Int, item: T) -> Unit,
) = keyedItems(items.size, key?.let { k -> { i: Int -> k(i, items[i]) } }, contentType = { contentType(it, items[it]) }) { itemContent(it, items[it]) }

fun <T> LazyGridScope.items(
    items: List<T>,
    key: ((item: T) -> Any)? = null,
    span: (LazyGridItemSpanScope.(item: T) -> GridItemSpan)? = null,
    contentType: (item: T) -> Any? = { null },
    itemContent: @Composable LazyGridItemScope.(item: T) -> Unit,
) {
    keyedItems(
        items.size,
        key?.let { k -> { i: Int -> k(items[i]) } },
        span?.let { s -> { i: Int -> s(items[i]) } },
        { contentType(items[it]) },
    ) { itemContent(items[it]) }
}

/** [LazyGridScope.items] under the name the list files use beside the list's own `items`. */
fun <T> LazyGridScope.gridItems(
    items: List<T>,
    key: ((item: T) -> Any)? = null,
    span: (LazyGridItemSpanScope.(item: T) -> GridItemSpan)? = null,
    contentType: (item: T) -> Any? = { null },
    itemContent: @Composable LazyGridItemScope.(item: T) -> Unit,
) = items(items, key, span, contentType, itemContent)
