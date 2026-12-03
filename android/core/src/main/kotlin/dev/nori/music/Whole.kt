package dev.nori.music

import java.io.File
import java.io.IOException
import java.io.OutputStream

/**
 * Writes this file whole with [write]: into a new file beside it, renamed over it once written, so a reader
 * never sees half of it and a failure (a full disk, [write] throwing) leaves the file that was there as it was.
 */
fun File.writeWhole(write: (OutputStream) -> Unit) {
    val dir = parentFile ?: throw IOException("$path has no folder")
    dir.mkdirs()
    val part = File.createTempFile("part-$name", null, dir)
    try {
        part.outputStream().use(write)
        if (!part.renameTo(this)) throw IOException("could not keep $path")
    } finally {
        part.delete()
    }
}
