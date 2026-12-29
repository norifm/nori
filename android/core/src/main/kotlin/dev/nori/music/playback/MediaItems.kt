package dev.nori.music.playback

import android.net.Uri
import android.os.Bundle
import androidx.media3.common.MediaItem
import androidx.media3.common.MediaMetadata
import dev.nori.music.data.key
import dev.nori.music.ffi.queue.Hand
import dev.nori.music.ffi.model.OriginKind
import dev.nori.music.ffi.model.PageOrigin
import dev.nori.music.ffi.model.ItemKey
import dev.nori.music.ffi.model.Song
import dev.nori.music.ffi.model.itemKeyTexts
import dev.nori.music.ffi.model.itemKeysOf

/**
 * The artwork size asked for on the lock screen and in the notification. The same number the
 * full-screen player uses, so the server renders and caches one large rendition per cover rather than
 * one for each place it is shown - each new size costs a slow first fetch on a real library.
 */
const val NOTIFICATION_ART = 800


/** Audio is addressed as nori://song/<media id>; the real URL is decided when the bytes are needed. */
const val SONG_SCHEME = "nori"

fun songUri(id: String): Uri = Uri.Builder().scheme(SONG_SCHEME).authority("song").appendPath(id).build()

/** The keys of songs' items, from their media ids (the core's `ItemKey::text`). */
fun List<MediaItem>.keys(): List<ItemKey> = itemKeysOf(map { it.mediaId })
val MediaItem.key: ItemKey get() = itemKeysOf(listOf(mediaId)).single()

/**
 * What the player itself carries for a song: its key as text ([mediaId]), and what the system's
 * notification and lock screen show. Everything else about it (ReplayGain, the transition planner's
 * window, the queue as the app lists it, the queue saved for next time) the core keeps by key - see
 * [toMediaItems], which hands the songs to it, and crates/queue/src/queue.rs.
 */
private fun Song.toMediaItem(mediaId: String, coverUrl: String?): MediaItem = MediaItem.Builder()
    .setMediaId(mediaId)
    .setUri(songUri(mediaId))
    .setMediaMetadata(
        MediaMetadata.Builder()
            .setTitle(title).setArtist(artist).setAlbumTitle(album)
            .setArtworkUri(coverUrl?.let(Uri::parse))
            .setDurationMs(duration.toLong() * 1000)
            .setTrackNumber(track.toInt()).setGenre(genre)
            .setMediaType(MediaMetadata.MEDIA_TYPE_MUSIC).setIsPlayable(true).setIsBrowsable(false)
            .build()
    )
    .build()

/** Songs about to be queued: handed to the queue [session] in one call, and made into the player's items. */
fun List<Song>.toMediaItems(session: dev.nori.music.ffi.queue.Session, coverUrl: (Song) -> String?): List<MediaItem> {
    if (isNotEmpty()) session.queueRegister(this)
    return heldMediaItems(coverUrl)
}

/**
 * Songs the core handed out for the queue itself and already keeps (the saved queue, autofill, the
 * offline bridge): made into the player's items without crossing back.
 */
fun List<Song>.heldMediaItems(coverUrl: (Song) -> String?): List<MediaItem> =
    zip(itemKeyTexts(map { it.key })) { song, id -> song.toMediaItem(id, coverUrl(song)) }

const val RADIO_PREFIX = "radio:"

/** A station's item: a live stream to the system, not a song. */
fun MediaItem.asStation(): MediaItem = buildUpon()
    .setMediaMetadata(mediaMetadata.buildUpon().setDurationMs(null).setMediaType(MediaMetadata.MEDIA_TYPE_RADIO_STATION).build())
    .build()

val Song.isRadio get() = id.startsWith(RADIO_PREFIX)
val MediaItem.isRadio get() = mediaId.startsWith(RADIO_PREFIX)

/** What a song of a public link's id starts with (the core's `is_shared`). */
private const val SHARED_PREFIX = "share:"

/** Whether it can be marked a favorite (the core's `song_starrable`): no station, and no song of a public link. */
val Song.starrable get() = !isRadio && !id.startsWith(SHARED_PREFIX)

/**
 * Songs added by hand carry how they came across the controller: [Hand.NEXT] (Play next) or [Hand.LAST]
 * (Add to queue), and songs the queue added itself [Hand.AUTO]. Where that puts them is the core's
 * (nori_player::playlist::Playlist::take); once in, both by hand count alike as hand-added.
 */
private const val QUEUED = "queued"
fun MediaItem.queuedAs(): Hand? = mediaMetadata.extras?.getString(QUEUED)?.let { runCatching { Hand.valueOf(it) }.getOrNull() }
fun MediaItem.queued(how: Hand): MediaItem = withExtra { putString(QUEUED, how.name) }

/**
 * A song taken out of the queue and put back by its undo: the core puts it where it was - its turn under
 * shuffle and its mark as added by hand included (nori-queue `playlist_restore`) - rather than where an
 * insert at its index would.
 */
private const val RESTORED = "restored"
fun MediaItem.isRestored(): Boolean = mediaMetadata.extras?.getBoolean(RESTORED) == true
fun MediaItem.restored(): MediaItem = withExtra { putBoolean(RESTORED, true) }

/** Android Auto sets a queue and its shuffle mode in one request. A receiver must not
 * shuffle its old queue while waiting for the new items to arrive. */
private const val RECEIVER_SHUFFLE = "receiverShuffle"
internal fun MediaItem.receiverShuffle(): Boolean? =
    mediaMetadata.extras?.takeIf { it.containsKey(RECEIVER_SHUFFLE) }?.getBoolean(RECEIVER_SHUFFLE)
internal fun List<MediaItem>.withReceiverShuffle(on: Boolean): List<MediaItem> =
    toMutableList().also { it[0] = it[0].withExtra { putBoolean(RECEIVER_SHUFFLE, on) } }

private const val KEPT = "kept"
/**
 * The song playing, in a new queue made around it (a tap on it in its album's list): the player takes
 * the new list and carries on with the song where it is instead of starting it again.
 */
fun MediaItem.isKept(): Boolean = mediaMetadata.extras?.getBoolean(KEPT) == true
fun MediaItem.kept(): MediaItem = withExtra { putBoolean(KEPT, true) }

/** A jam's song, [jam] ("Jam · Filip") its subtitle: the notification says it under the song. */
fun MediaItem.inJam(jam: String?): MediaItem =
    if (jam == null) this else buildUpon().setMediaMetadata(mediaMetadata.buildUpon().setSubtitle(jam).build()).build()

/**
 * The order a list plays in (positions in it: a weighted shuffle, which the player's own shuffle would
 * undo, or a saved queue's), marked on its first item so the core shuffles the list into it (nori-queue
 * `playlist_set_shuffled`).
 */
private const val SHUFFLED = "shuffled"
fun MediaItem.shuffledAs(): IntArray? = mediaMetadata.extras?.getIntArray(SHUFFLED)
fun MediaItem.shuffled(order: IntArray): MediaItem = withExtra { putIntArray(SHUFFLED, order) }

/**
 * The page a new queue is started from (nori-queue `playlist_set`'s origin), marked on its first item so
 * the service hands it to the core with the songs: that page's Play then reads Pause while the queue
 * plays, and no other page's does. A list without it (radio, a car, a selection) is from no page.
 */
private const val ORIGIN_KIND = "originKind"
private const val ORIGIN_ID = "originId"
private const val ORIGIN_SOURCE = "originSource"
fun MediaItem.origin(): PageOrigin? {
    val extras = mediaMetadata.extras ?: return null
    val kind = extras.getString(ORIGIN_KIND)?.let { runCatching { OriginKind.valueOf(it) }.getOrNull() } ?: return null
    return PageOrigin(kind, extras.getString(ORIGIN_ID).orEmpty(), extras.getString(ORIGIN_SOURCE))
}
fun MediaItem.from(origin: PageOrigin): MediaItem = withExtra {
    putString(ORIGIN_KIND, origin.kind.name)
    putString(ORIGIN_ID, origin.id)
    putString(ORIGIN_SOURCE, origin.source)
}

/** [items] with [origin] marked on the first. */
fun startedFrom(items: List<MediaItem>, origin: PageOrigin?): List<MediaItem> =
    if (origin == null || items.isEmpty()) items else listOf(items.first().from(origin)) + items.drop(1)

private inline fun MediaItem.withExtra(put: Bundle.() -> Unit): MediaItem =
    buildUpon().setMediaMetadata(mediaMetadata.buildUpon().setExtras(Bundle(mediaMetadata.extras ?: Bundle.EMPTY).apply(put)).build()).build()

/** A controller's items arrive without their URI; put it back. */
fun MediaItem.playable(): MediaItem =
    buildUpon().setUri(requestMetadata.mediaUri ?: songUri(mediaId)).build()

