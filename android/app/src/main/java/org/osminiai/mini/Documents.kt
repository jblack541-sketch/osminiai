package org.osminiai.mini

import android.content.ContentResolver
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.provider.OpenableColumns
import androidx.core.content.FileProvider
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.io.File
import java.io.IOException

/** Reads a document the owner picked with the system file picker (any type, 8 MB at most). */
internal suspend fun readDocument(resolver: ContentResolver, uri: Uri): Picture = withContext(Dispatchers.IO) {
    var name = "document"
    var size = -1L
    resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE), null, null, null)?.use { c ->
        if (c.moveToFirst()) {
            c.getString(0)?.let { name = it }
            if (!c.isNull(1)) size = c.getLong(1)
        }
    }
    if (size > UploadRules.MAX_BYTES) throw IOException("$name is larger than 8 MB")
    val input = resolver.openInputStream(uri) ?: throw IOException("Can't open $name")
    val bytes = input.use { UploadRules.readLimited(it) }
    Picture(UploadRules.safeLocalName(name), bytes)
}

/** Writes [bytes] to a document the owner chose with the system "save as" picker. */
internal suspend fun writeDocument(resolver: ContentResolver, uri: Uri, bytes: ByteArray) = withContext(Dispatchers.IO) {
    val out = resolver.openOutputStream(uri) ?: throw IOException("Can't write the file")
    out.use { it.write(bytes) }
}

/** Shares a downloaded file through the Android share sheet using a private FileProvider URI. */
internal fun shareBytes(context: Context, name: String, mime: String, bytes: ByteArray) {
    val dir = File(context.cacheDir, "shared").apply { mkdirs() }
    // Only the file being shared right now stays in the cache.
    dir.listFiles()?.forEach { it.delete() }
    val file = File(dir, UploadRules.safeLocalName(name))
    file.writeBytes(bytes)
    val uri = FileProvider.getUriForFile(context, context.packageName + ".files", file)
    val send = Intent(Intent.ACTION_SEND).apply {
        type = mime
        putExtra(Intent.EXTRA_STREAM, uri)
        addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
    }
    context.startActivity(Intent.createChooser(send, name).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
}
