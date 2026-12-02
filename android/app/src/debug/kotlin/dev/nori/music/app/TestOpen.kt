package dev.nori.music.app

import android.content.ContentProvider
import android.content.ContentValues
import android.database.Cursor
import android.net.Uri
import java.io.File

/**
 * Debug builds only: an open of a profile fails, as a database that can't be read does, while
 * `files/fail-open` is there (`adb shell run-as dev.nori.music touch files/fail-open`): every profile's when
 * it is empty, else only that of the saved profile signed in as the user it holds. A provider, so the opener
 * is in place before the application builds the app's objects and opens the profile.
 */
class TestOpen : ContentProvider() {
    override fun onCreate(): Boolean {
        val context = checkNotNull(context)
        val fault = File(context.filesDir, "fail-open")
        dev.nori.music.Nori.opener = { path, server, session ->
            if (fault.exists() && fails(context, server, fault.readText().trim())) throw dev.nori.music.ffi.model.CoreException.Db("test: the profile does not open")
            dev.nori.music.ffi.Core(path, server, session)
        }
        return true
    }

    /** Whether the profile whose rows are kept under [server] fails to open for a fault naming [user] (empty: all). */
    private fun fails(context: android.content.Context, server: String, user: String): Boolean =
        user.isEmpty() || dev.nori.music.Nori.get(context).settings.value.servers.any { it.id == server && it.user == user }

    override fun query(uri: Uri, projection: Array<out String>?, selection: String?, selectionArgs: Array<out String>?, sortOrder: String?): Cursor? = null
    override fun getType(uri: Uri): String? = null
    override fun insert(uri: Uri, values: ContentValues?): Uri? = null
    override fun delete(uri: Uri, selection: String?, selectionArgs: Array<out String>?) = 0
    override fun update(uri: Uri, values: ContentValues?, selection: String?, selectionArgs: Array<out String>?) = 0
}
