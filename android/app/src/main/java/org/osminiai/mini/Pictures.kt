package org.osminiai.mini

import android.content.ContentResolver
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Matrix
import android.media.ExifInterface
import android.net.Uri
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.io.ByteArrayOutputStream

internal const val MAX_IMAGES = 4
internal const val MAX_BYTES = 7 * 1024 * 1024
private const val LIMIT = MAX_BYTES / MAX_IMAGES

internal class Selection(val picture: Picture, val thumbnail: Bitmap)

internal suspend fun preparePicture(resolver: ContentResolver, uri: Uri): Selection =
    withContext(Dispatchers.IO) {
        fun stream() = requireNotNull(resolver.openInputStream(uri))
        val options = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        stream().use { BitmapFactory.decodeStream(it, null, options) }
        require(options.outWidth > 0 && options.outHeight > 0)
        options.inJustDecodeBounds = false
        options.inSampleSize = 1
        while (maxOf(options.outWidth, options.outHeight) / options.inSampleSize > 2048) {
            options.inSampleSize *= 2
        }
        val original = requireNotNull(stream().use { BitmapFactory.decodeStream(it, null, options) })
        val orientation = runCatching {
            stream().use { ExifInterface(it).getAttributeInt(ExifInterface.TAG_ORIENTATION, 1) }
        }.getOrDefault(1)
        val matrix = Matrix().apply {
            when (orientation) {
                3, 4 -> setRotate(180f)
                6, 7 -> setRotate(90f)
                5, 8 -> setRotate(270f)
            }
            if (orientation in listOf(2, 4, 5, 7)) postScale(-1f, 1f)
        }
        val bitmap = Bitmap.createBitmap(original, 0, 0, original.width, original.height, matrix, true)
        if (bitmap !== original) original.recycle()
        try {
            val picture = encodePicture(bitmap, options.outMimeType == "image/png")
            val scale = minOf(1f, 192f / maxOf(bitmap.width, bitmap.height))
            val thumb = Bitmap.createScaledBitmap(bitmap, (bitmap.width * scale).toInt().coerceAtLeast(1),
                (bitmap.height * scale).toInt().coerceAtLeast(1), true)
            Selection(picture, if (thumb === bitmap) bitmap.copy(Bitmap.Config.ARGB_8888, false) else thumb)
        } finally {
            bitmap.recycle()
        }
    }

private fun encodePicture(bitmap: Bitmap, png: Boolean): Picture {
    val output = ByteArrayOutputStream()
    val name = "photo-" + java.util.UUID.randomUUID()
    if (png && bitmap.compress(Bitmap.CompressFormat.PNG, 100, output) && output.size() <= LIMIT) {
        return Picture("$name.png", output.toByteArray())
    }
    for (quality in listOf(85, 70, 50, 30, 10)) {
        output.reset()
        check(bitmap.compress(Bitmap.CompressFormat.JPEG, quality, output))
        if (output.size() <= LIMIT) return Picture("$name.jpg", output.toByteArray())
    }
    error("Picture too large")
}
