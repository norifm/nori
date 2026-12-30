package dev.nori.music.playback

import android.content.ContentResolver
import android.content.ContentUris
import android.content.ContentValues
import android.content.Context
import android.database.sqlite.SQLiteDatabase
import android.database.sqlite.SQLiteOpenHelper
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.os.ParcelFileDescriptor
import android.os.storage.StorageManager
import android.provider.DocumentsContract
import android.provider.MediaStore
import android.provider.MediaStore.MediaColumns as Columns
import android.system.Os
import android.system.ErrnoException
import android.system.OsConstants
import android.system.StructStat
import androidx.annotation.RequiresApi
import androidx.media3.common.C
import androidx.media3.common.util.UnstableApi
import androidx.media3.datasource.DataSource
import androidx.media3.datasource.DataSpec
import androidx.media3.exoplayer.offline.DownloadRequest
import androidx.media3.exoplayer.offline.Downloader
import java.io.EOFException
import java.io.File
import java.io.IOException
import java.io.OutputStream

internal fun publicFolder(document: String): String? {
    if (document.substringBefore(':').isBlank()) return null
    val path = document.substringAfter(':', "")
    if (path.substringBefore('/') !in setOf("Music", "Download")) return null
    if (path.split('/').any { it.isBlank() || it == "." || it == ".." || '\\' in it || '\u0000' in it }) return null
    return path
}

internal fun publicFolderLabel(relative: String, volume: String?): String {
    val folders = relative.replace("/", " › ")
    return if (volume.isNullOrBlank()) folders else "$volume › $folders"
}

internal class InvalidDownloadRange : IOException("Invalid download range")

// Public transfers always ask for the entire tail. Never append a different range,
// even when its byte count happens to match the missing part.
internal fun checkDownloadRange(offset: Long, remaining: Long, header: String?): Long {
    val match = header?.let { Regex("""bytes (\d+)-(\d+)/(\d+|\*)""", RegexOption.IGNORE_CASE).matchEntire(it.trim()) }
        ?: throw InvalidDownloadRange()
    val (first, last, size) = match.destructured
    val end = last.toLongOrNull() ?: throw InvalidDownloadRange()
    if (first.toLongOrNull() != offset || end < offset || end == Long.MAX_VALUE ||
        remaining >= 0 && end - offset + 1 != remaining ||
        size != "*" && size.toLongOrNull() != end + 1) throw InvalidDownloadRange()
    return end - offset + 1
}

internal fun downloadLength(offset: Long, remaining: Long, expected: Long): Long {
    if (remaining < 0) return expected
    val total = offset + remaining
    if (total <= 0 || expected >= 0 && total != expected) throw IOException("Download length changed")
    return total
}

/** The sniffed bytes and the rest of the response go to the same pending descriptor. */
internal inline fun writeDownload(
    output: OutputStream, buffer: ByteArray, prefix: Int, offset: Long, length: Long,
    read: (ByteArray) -> Int, progress: (Long) -> Unit,
): Long {
    var written = offset + prefix
    if (length >= 0 && written > length) throw IOException("Download exceeded advertised size")
    output.write(buffer, 0, prefix)
    while (true) {
        val count = read(buffer)
        if (count == C.RESULT_END_OF_INPUT) break
        if (count <= 0 || length >= 0 && count > length - written) throw IOException("Invalid download response")
        output.write(buffer, 0, count)
        written += count
        progress(written)
    }
    if (written <= 0 || length >= 0 && written != length) throw EOFException("Incomplete download")
    return written
}

@UnstableApi
internal class PublicDownloads(private val context: Context) {
    private val resolver = context.contentResolver

    // Reuse a provider for adjacent calls only. A network transfer or a large
    // copy can outlive MediaProvider, so publication always gets a fresh client.
    @RequiresApi(30)
    private inline fun <T> withMediaProvider(block: (ContentResolver) -> T): T {
        val client = resolver.acquireUnstableContentProviderClient(MediaStore.AUTHORITY)
            ?: return block(resolver)
        return client.use { block(ContentResolver.wrap(it)) }
    }

    private val index = object : SQLiteOpenHelper(context, File(context.noBackupFilesDir, "public-downloads.db").path, null, 1) {
        init { setWriteAheadLoggingEnabled(true) }

        override fun onCreate(db: SQLiteDatabase) {
            db.execSQL("""CREATE TABLE items (
                name TEXT NOT NULL, folder TEXT NOT NULL, quality BLOB NOT NULL,
                uri TEXT PRIMARY KEY, generation INTEGER NOT NULL, expected INTEGER NOT NULL,
                path TEXT, modified INTEGER, removed INTEGER NOT NULL DEFAULT 0)""")
            db.execSQL("CREATE INDEX item_name ON items(name)")
            db.execSQL("CREATE INDEX published_folder ON items(folder) WHERE removed=0 AND path IS NOT NULL")
        }

        override fun onUpgrade(db: SQLiteDatabase, oldVersion: Int, newVersion: Int) = Unit
    }

    private data class Item(
        val key: String, val folder: String, val quality: ByteArray, val uri: Uri,
        val generation: Long, val expected: Long, val path: String?, val modified: Long,
    )

    private fun items(where: String, args: Array<String>?) = index.readableDatabase.rawQuery(
        "SELECT folder,quality,uri,generation,expected,path,name,modified FROM items WHERE $where ORDER BY rowid DESC", args,
    ).use { cursor ->
        buildList {
            while (cursor.moveToNext()) add(Item(cursor.getString(6), cursor.getString(0), cursor.getBlob(1),
                Uri.parse(cursor.getString(2)), cursor.getLong(3), cursor.getLong(4), cursor.getString(5), cursor.getLong(7)))
        }
    }

    private fun items(key: String) = items("name=? AND removed=0", arrayOf(key))

    fun keys(): Set<String> = index.readableDatabase.rawQuery(
        "SELECT DISTINCT name FROM items WHERE removed=0", null,
    ).use { cursor -> buildSet { while (cursor.moveToNext()) add(cursor.getString(0)) } }

    private data class Row(val generation: Long, val pending: Boolean, val file: File)

    // IDs can be reused after a rescan. Never follow a stale ID into someone else's file.
    @RequiresApi(30)
    private fun row(uri: Uri, provider: ContentResolver = resolver): Row? {
        val fields = arrayOf(Columns.OWNER_PACKAGE_NAME, Columns.GENERATION_ADDED, Columns.IS_PENDING, Columns.DATA)
        val cursor = provider.query(uri, fields, null, null, null)
            ?: if (provider !== resolver) return row(uri) else throw IOException("MediaStore unavailable")
        return cursor.use {
            if (!it.moveToFirst() || it.getString(0) != context.packageName || it.isNull(3)) null
            else Row(it.getLong(1), it.getInt(2) != 0, File(it.getString(3)))
        }
    }

    @RequiresApi(30)
    private fun StructStat.modifiedMillis() = st_mtim.tv_sec * 1000 + st_mtim.tv_nsec / 1_000_000

    @RequiresApi(30)
    private fun StructStat.matches(length: Long, modified: Long) = st_size == length && modifiedMillis() == modified

    @RequiresApi(30)
    private fun matches(path: String, length: Long, modified: Long) = try {
        Os.stat(path).matches(length, modified)
    } catch (_: ErrnoException) {
        false
    }

    @RequiresApi(30)
    private fun Item.lookup(target: Target, provider: ContentResolver = resolver): Row? {
        if (uri != ContentUris.withAppendedId(target.collection, ContentUris.parseId(uri))) return null
        return row(uri, provider)?.takeIf {
            it.generation == generation && it.file.path.startsWith(target.directory.path + "/") &&
                (path == null || !it.pending && path == it.file.path && matches(path, expected, modified))
        }
    }

    /** Locate by path first. The decoder verifies the media row and opened descriptor separately. */
    fun file(key: String): File? {
        if (Build.VERSION.SDK_INT < 30) return null
        return index.readableDatabase.rawQuery(
            "SELECT path,expected,modified FROM items WHERE name=? AND removed=0 AND path IS NOT NULL ORDER BY rowid DESC",
            arrayOf(key),
        ).use { cursor ->
            while (cursor.moveToNext()) {
                val file = File(cursor.getString(0))
                if (matches(file.path, cursor.getLong(1), cursor.getLong(2))) return@use file
            }
            null
        }
    }

    /** Opening by URI lets MediaProvider hand the decoder the underlying file descriptor. */
    fun open(key: String): Int {
        if (Build.VERSION.SDK_INT < 30) return -1
        // A wrapped resolver returns null if the provider dies. Recheck the
        // full identity with the system resolver before retrying the open.
        return withMediaProvider { open(key, it) } ?: open(key, resolver) ?: -1
    }

    @RequiresApi(30)
    private fun open(key: String, provider: ContentResolver): Int? {
        return index.readableDatabase.rawQuery(
            "SELECT uri,generation,path,expected,modified FROM items WHERE name=? AND removed=0 AND path IS NOT NULL ORDER BY rowid DESC",
            arrayOf(key),
        ).use { cursor ->
            while (cursor.moveToNext()) {
                val uri = Uri.parse(cursor.getString(0))
                val current = row(uri, provider) ?: continue
                if (current.pending || current.generation != cursor.getLong(1) || current.file.path != cursor.getString(2)) continue
                val descriptor = provider.openFileDescriptor(uri, "r") ?: return null
                descriptor.use { fd ->
                    if (Os.fstat(fd.fileDescriptor).matches(cursor.getLong(3), cursor.getLong(4))) return fd.detachFd()
                }
            }
            -1
        }
    }

    // Check when the app returns to the foreground. No observer, timer or storage scan
    // while playing in the background. Skip volumes whose media database hasn't changed.
    private val checked = mutableMapOf<String, Long>()
    private data class Published(
        val key: String, val uri: String, val generation: Long, val path: String, val expected: Long, val modified: Long,
    )

    @Synchronized
    fun reconcile(newProfile: Boolean, missing: (Set<String>) -> Set<String>) {
        if (Build.VERSION.SDK_INT < 30) return
        if (newProfile) checked.clear()
        val db = index.readableDatabase
        val folders = db.rawQuery("SELECT DISTINCT folder FROM items WHERE removed=0 AND path IS NOT NULL", null).use {
            buildList { while (it.moveToNext()) add(it.getString(0)) }
        }
        for (folder in folders) {
            val volume = target(context, Uri.parse(folder)) ?: continue
            val name = volume.volume.mediaStoreVolumeName ?: continue
            val generation = MediaStore.getGeneration(context, name)
            if (checked[folder] == generation) continue
            val absent = mutableListOf<Published>()
            val fields = arrayOf(Columns._ID, Columns.GENERATION_ADDED, Columns.DATA, Columns.SIZE, Columns.DATE_MODIFIED)
            val sql = "SELECT name,uri,generation,path,expected,modified FROM items WHERE folder=? AND removed=0 AND path IS NOT NULL"
            db.rawQuery(sql, arrayOf(folder)).use { rows ->
                while (!rows.isAfterLast) {
                    val candidates = mutableMapOf<Long, Published>()
                    while (candidates.size < 500 && rows.moveToNext()) {
                        val uri = rows.getString(1)
                        candidates[uri.substringAfterLast('/').toLong()] = Published(
                            rows.getString(0), uri, rows.getLong(2), rows.getString(3), rows.getLong(4), rows.getLong(5),
                        )
                    }
                    if (candidates.isEmpty()) break
                    val ids = candidates.keys.map { it.toString() }.toTypedArray()
                    val where = "${Columns._ID} IN (" + ids.joinToString(",") { "?" } + ")"
                    val cursor = resolver.query(volume.collection, fields, where, ids, null) ?: return
                    cursor.use {
                        while (it.moveToNext()) {
                            val item = candidates[it.getLong(0)] ?: continue
                            if (item.generation == it.getLong(1) && item.path == it.getString(2) &&
                                item.expected == it.getLong(3) && item.modified / 1000 == it.getLong(4)) {
                                candidates.remove(it.getLong(0))
                            }
                        }
                    }
                    for (item in candidates.values) {
                        // An index rebuild can reuse IDs. Never delete or play a
                        // replacement. An unavailable provider is not evidence of loss.
                        val gone = try {
                            !Os.stat(item.path).matches(item.expected, item.modified) ||
                                row(Uri.parse(item.uri))?.let { it.generation != item.generation || it.file.path != item.path } == true
                        } catch (e: ErrnoException) {
                            e.errno == OsConstants.ENOENT
                        }
                        if (gone) absent.add(item)
                    }
                }
            }
            if (absent.isNotEmpty()) {
                if (target(context, Uri.parse(folder)) == null) continue
                val lost = absent.mapTo(mutableSetOf()) { it.key }
                val stale = absent.mapTo(mutableSetOf()) { it.uri }
                for (batch in lost.toList().chunked(500)) {
                    val filter = batch.joinToString(",") { "?" }
                    db.rawQuery("SELECT name,uri FROM items WHERE name IN ($filter) AND removed=0 AND path IS NOT NULL",
                        batch.toTypedArray()).use {
                        while (it.moveToNext()) if (it.getString(1) !in stale) lost.remove(it.getString(0))
                    }
                }
                val settled = missing(lost)
                // Never delete an externally edited file. Only forget our stale association.
                db.beginTransactionNonExclusive()
                try {
                    for (item in absent) if (item.key in settled) {
                        db.delete("items", "uri=? AND generation=? AND removed=0", arrayOf(item.uri, item.generation.toString()))
                    }
                    db.setTransactionSuccessful()
                } finally {
                    db.endTransaction()
                }
            }
            checked[folder] = generation
        }
    }

    /** Sum the private ledger in batches. A removable volume is checked once per folder, never once per song. */
    fun bytes(names: Collection<String>? = null): Long {
        if (Build.VERSION.SDK_INT < 30) return 0
        val available = mutableMapOf<String, Boolean>()
        fun total(batch: List<String>?): Long {
            val filter = if (batch == null) "" else " AND name IN (" + batch.joinToString(",") { "?" } + ")"
            return index.readableDatabase.rawQuery(
                "SELECT folder,SUM(expected) FROM items WHERE removed=0 AND path IS NOT NULL$filter GROUP BY folder",
                batch?.toTypedArray(),
            ).use { cursor ->
                var bytes = 0L
                while (cursor.moveToNext()) {
                    val folder = cursor.getString(0)
                    if (available.getOrPut(folder) { directory(context, folder) != null }) bytes += cursor.getLong(1)
                }
                bytes
            }
        }
        return if (names == null) total(null) else names.chunked(500).sumOf(::total)
    }

    /** Commit the deletion intent first. Never hold a SQLite transaction across MediaStore calls. */
    @RequiresApi(30)
    private fun discard(batch: List<Item>, retry: Boolean = false) {
        if (batch.isEmpty()) return
        val db = index.writableDatabase
        fun update(rows: List<Item>, sql: String) {
            db.beginTransactionNonExclusive()
            try {
                for (item in rows) db.execSQL(sql, arrayOf<Any>(item.uri.toString(), item.generation))
                db.setTransactionSuccessful()
            } finally {
                db.endTransaction()
            }
        }
        if (!retry) update(batch, "UPDATE items SET removed=1 WHERE uri=? AND generation=?")
        val targets = mutableMapOf<String, Target?>()
        val removed = batch.filter { item ->
            try {
                if (item.folder !in targets) targets[item.folder] = target(context, Uri.parse(item.folder))
                val volume = targets[item.folder] ?: return@filter false
                val current = item.lookup(volume) ?: return@filter true
                val where = "${Columns.OWNER_PACKAGE_NAME}=? AND ${Columns.GENERATION_ADDED}=? AND ${Columns.DATA}=?"
                resolver.delete(item.uri, where, arrayOf(context.packageName, item.generation.toString(), current.file.path)) == 1
            } catch (_: IOException) {
                false // The volume disappeared between the mount check and the query.
            } catch (_: RuntimeException) {
                false // MediaProvider may reject requests while the volume is being detached.
            }
        }
        if (removed.isNotEmpty()) update(removed, "DELETE FROM items WHERE uri=? AND generation=? AND removed=1")
    }

    fun remove(key: String) = removeAll(listOf(key))

    fun removeAll(keys: Collection<String>) {
        if (Build.VERSION.SDK_INT < 30) return
        for (batch in keys.chunked(500)) {
            val filter = batch.joinToString(",") { "?" }
            discard(items("name IN ($filter) AND removed=0", batch.toTypedArray()))
        }
    }

    private data class Target(val directory: File, val relative: String, val collection: Uri, val volume: android.os.storage.StorageVolume)

    companion object {
        @RequiresApi(30)
        private fun target(context: Context, tree: Uri): Target? {
            if (tree.scheme != "content" || tree.authority != "com.android.externalstorage.documents" ||
                tree.pathSegments.size != 2 || !DocumentsContract.isTreeUri(tree)) return null
            val document = DocumentsContract.getTreeDocumentId(tree)
            val path = publicFolder(document) ?: return null
            val id = document.substringBefore(':')
            val storage = context.getSystemService(StorageManager::class.java) ?: return null
            val volume = storage.storageVolumes.firstOrNull {
                it.state == Environment.MEDIA_MOUNTED && if (it.isPrimary) id == "primary" else id.equals(it.uuid, true)
            } ?: return null
            val root = volume.directory ?: return null
            val name = volume.mediaStoreVolumeName ?: return null
            val collection = if (path.substringBefore('/') == "Music") MediaStore.Audio.Media.getContentUri(name)
                else MediaStore.Downloads.getContentUri(name)
            return Target(File(root, path), path, collection, volume)
        }

        fun destination(context: Context, tree: Uri): String? {
            if (Build.VERSION.SDK_INT < 30) return null
            val target = target(context, tree) ?: return null
            val volume = if (target.volume.isPrimary) null else target.volume.getDescription(context)
            return publicFolderLabel(target.relative, volume)
        }

        fun directory(context: Context, folder: String): File? =
            if (Build.VERSION.SDK_INT >= 30) target(context, Uri.parse(folder))?.directory else null
    }

    fun retryRemovals() {
        if (Build.VERSION.SDK_INT >= 30) items("removed=1", null).chunked(500).forEach { discard(it, retry = true) }
    }

    @RequiresApi(30)
    private fun create(
        key: String, folder: String, target: Target, quality: ByteArray, parts: List<String>, length: Long,
    ): Pair<Item, ParcelFileDescriptor> = withMediaProvider { provider ->
        if (parts.size != 3 || parts.any { it.isBlank() || it == "." || it == ".." || '/' in it || '\\' in it }) {
            throw IOException("Invalid download name")
        }
        val (artist, album, name) = parts
        val values = ContentValues().apply {
            put(Columns.DISPLAY_NAME, name)
            put(Columns.RELATIVE_PATH, "${target.relative}/$artist/$album/")
            put(Columns.IS_PENDING, 1)
            put(Columns.MIME_TYPE, when (name.substringAfterLast('.')) {
                "mp3" -> "audio/mpeg"
                "m4a" -> "audio/mp4"
                "mka" -> "audio/x-matroska"
                else -> "audio/${name.substringAfterLast('.')}"
            })
        }
        // MediaStore reserves a unique name, including when two tracks have identical tags.
        val uri = provider.insert(target.collection, values) ?: throw IOException("Cannot create download")
        val created = row(uri, provider)?.takeIf { it.pending } ?: throw IOException("Missing pending download")
        index.writableDatabase.insertOrThrow("items", null, ContentValues().apply {
            put("name", key)
            put("folder", folder)
            put("quality", quality)
            put("uri", uri.toString())
            put("generation", created.generation)
            put("expected", length)
        })
        val item = Item(key, folder, quality, uri, created.generation, length, null, 0)
        try {
            val fd = provider.openFileDescriptor(uri, "rw") ?: run {
                // A restart can invalidate the client after insert. Recheck
                // ownership and generation before reopening the same row.
                if (provider === resolver || item.lookup(target)?.pending != true) throw IOException("Missing pending download")
                resolver.openFileDescriptor(uri, "rw") ?: throw IOException("Cannot write download")
            }
            item to fd
        } catch (e: Exception) {
            discard(listOf(item))
            throw e
        }
    }

    @RequiresApi(30)
    private fun publish(item: Item, length: Long, target: Target, alreadyPublished: Row? = null) {
        val args = arrayOf(item.uri.toString())
        val db = index.writableDatabase
        if (item.expected != length) db.execSQL("UPDATE items SET expected=? WHERE uri=?", arrayOf<Any>(length, item.uri.toString()))
        val published = alreadyPublished ?: withMediaProvider { provider ->
            val values = ContentValues().apply { put(Columns.IS_PENDING, 0) }
            val where = "${Columns.OWNER_PACKAGE_NAME}=? AND ${Columns.GENERATION_ADDED}=? AND ${Columns.IS_PENDING}=1"
            if (provider.update(item.uri, values, where, arrayOf(context.packageName, item.generation.toString())) != 1) {
                throw IOException("Cannot publish download")
            }
            item.lookup(target, provider) ?: throw IOException("Missing download")
        }
        val file = published.file
        val stat = try {
            Os.stat(file.path)
        } catch (e: ErrnoException) {
            throw IOException("Cannot verify published download", e)
        }
        if (published.pending || stat.st_size != length || !file.canRead()) throw IOException("Incomplete download")
        val identity = ContentValues().apply {
            put("path", file.path)
            put("modified", stat.modifiedMillis())
        }
        if (db.update("items", identity, "uri=? AND removed=0", args) != 1) {
            throw IOException("Download removed")
        }
    }

    // Only retire earlier copies after the new path is committed. A cleanup failure
    // must never roll back a destination whose source may already be gone.
    @RequiresApi(30)
    private fun retireEarlier(item: Item) {
        discard(items(item.key).filter { it.uri != item.uri })
    }

    /** A move never opens the network, even when a cache fragment disappears mid-copy. */
    fun move(key: String, folder: String, files: List<File>, layout: (ByteArray) -> List<String>?) {
        if (Build.VERSION.SDK_INT < 30) throw IOException("Download storage unavailable")
        val target = target(context, Uri.parse(folder)) ?: throw IOException("Download storage unavailable")
        val earlier = items(key)
        val saved = earlier.firstOrNull { it.folder == folder && it.path != null && it.lookup(target) != null }
        if (saved != null) {
            if (earlier.size > 1) retireEarlier(saved)
            return
        }
        val length = files.sumOf { it.length() }
        if (length <= 0) throw IOException("Empty download")
        val prefix = ByteArray(minOf(4096L, length).toInt())
        var at = 0
        for (file in files) {
            if (at == prefix.size) break
            file.inputStream().use { input ->
                while (at < prefix.size) {
                    val count = input.read(prefix, at, prefix.size - at)
                    if (count < 0) break
                    at += count
                }
            }
        }
        val parts = layout(prefix) ?: throw IOException("Unknown download format")
        val (item, fd) = create(key, folder, target, byteArrayOf(), parts, length)
        try {
            ParcelFileDescriptor.AutoCloseOutputStream(fd).use { output ->
                val copied = files.sumOf { file -> file.inputStream().use { it.copyTo(output, 64 * 1024) } }
                if (copied != length) throw IOException("Incomplete download")
                output.fd.sync()
            }
            publish(item, length, target)
        } catch (e: Exception) {
            discard(listOf(item))
            throw e
        }
        if (earlier.isNotEmpty()) retireEarlier(item)
    }

    fun downloader(
        key: String, folder: String, request: DownloadRequest, network: DataSource.Factory,
        layout: (ByteArray) -> List<String>?,
    ): Downloader = object : Downloader {
        @Volatile private var canceled = false

        override fun cancel() { canceled = true }
        override fun remove() = this@PublicDownloads.remove(key)

        private fun checkCanceled() {
            if (canceled || Thread.currentThread().isInterrupted) throw InterruptedException()
        }

        override fun download(listener: Downloader.ProgressListener?) {
            if (Build.VERSION.SDK_INT < 30) throw IOException("Download storage unavailable")
            try {
                transfer(listener)
            } catch (e: RuntimeException) {
                throw IOException("Cannot save download", e)
            }
        }

        @RequiresApi(30)
        private fun transfer(listener: Downloader.ProgressListener?) {
            checkCanceled()
            val target = target(context, Uri.parse(folder)) ?: throw IOException("Download storage unavailable")
            val earlier = items(key)
            val previous = earlier.firstOrNull { it.folder == folder && it.quality.contentEquals(request.data) }
            val row = previous?.lookup(target)
            if (row != null && !row.pending) {
                checkNotNull(previous)
                if (previous.expected <= 0 || row.file.length() != previous.expected) throw IOException("Incomplete download")
                if (previous.path == null) publish(previous, previous.expected, target, row)
                if (earlier.size > 1) retireEarlier(previous)
                listener?.onProgress(previous.expected, previous.expected, 100f)
                return
            }
            val partial = previous?.takeIf { row?.pending == true }
            val offset = if (partial == null) 0L else resolver.openFileDescriptor(partial.uri, "r")?.use { it.statSize }
                ?: throw IOException("Cannot open partial download")
            if (offset < 0) throw IOException("Invalid partial download")
            if (partial != null && partial.expected >= 0 && offset > partial.expected) {
                discard(listOf(partial))
                throw IOException("Invalid partial download")
            }

            val source = network.createDataSource()
            try {
                val remaining = try {
                    source.open(DataSpec.Builder().setUri(request.uri).setKey(key).setPosition(offset).build())
                } catch (e: IOException) {
                    if (partial != null && (e is InvalidDownloadRange || MediaSources.pastEnd(e) != null)) {
                        discard(listOf(partial))
                    }
                    throw e
                }
                val length = try {
                    downloadLength(offset, remaining, partial?.expected ?: C.LENGTH_UNSET.toLong())
                } catch (e: IOException) {
                    // A retry must start over when the server now serves a different encoding.
                    if (partial != null) discard(listOf(partial))
                    throw e
                }
                val buffer = ByteArray(64 * 1024)
                var prefix = 0
                while (offset == 0L && prefix < 4096) {
                    checkCanceled()
                    val count = source.read(buffer, prefix, 4096 - prefix)
                    if (count == C.RESULT_END_OF_INPUT) break
                    if (count <= 0) throw IOException("Empty download response")
                    prefix += count
                }
                checkCanceled()
                val (item, fd) = if (offset > 0) {
                    checkNotNull(partial)
                    partial to (resolver.openFileDescriptor(partial.uri, "rw") ?: throw IOException("Cannot resume download"))
                } else {
                    if (prefix == 0) throw EOFException("Empty download")
                    val parts = layout(buffer.copyOf(prefix)) ?: throw IOException("Unknown download format")
                    create(key, folder, target, request.data, parts, length)
                }
                val total = ParcelFileDescriptor.AutoCloseOutputStream(fd).use { output ->
                    if (output.channel.size() != offset) throw IOException("Partial download changed")
                    output.channel.position(offset)
                    val buffered = output.buffered(64 * 1024)
                    // Flush the partial prefix on a network failure so the next attempt resumes at its end.
                    val written = try {
                        writeDownload(buffered, buffer, prefix, offset, length, { bytes ->
                            checkCanceled()
                            source.read(bytes, 0, bytes.size)
                        }) { size ->
                            listener?.onProgress(length, size, if (length > 0) size * 100f / length else C.PERCENTAGE_UNSET.toFloat())
                        }
                    } finally {
                        buffered.flush()
                    }
                    output.fd.sync()
                    written
                }
                checkCanceled()
                publish(item, total, target)
                if (earlier.any { it.uri != item.uri }) retireEarlier(item)
                listener?.onProgress(total, total, 100f)
            } finally {
                source.close()
            }
        }
    }
}
