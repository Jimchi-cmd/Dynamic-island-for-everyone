package io.github.jimchi_cmd.islet

import android.content.ContentResolver
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.net.Uri
import islet.protocol.PHOTO_PART
import java.io.ByteArrayOutputStream

/** Photos for the computer: made smaller (at most 2048 px on the long side), as JPEG, in parts. */
object Photos {
    /** The longest side sent (px), and the largest file (bytes). */
    const val LONGEST = 2048
    const val MAX_BYTES = 8 * 1024 * 1024

    /** How much to shrink while decoding: the largest power of two that keeps the long side at `LONGEST` or more. */
    fun sampleSize(width: Int, height: Int, longest: Int = LONGEST): Int {
        var k = 1
        while (maxOf(width, height) / (k * 2) >= longest) k *= 2
        return k
    }

    /** The photo at `uri` as a JPEG no larger than it needs to be, or null if it can't be read. */
    fun shrink(resolver: ContentResolver, uri: Uri): ByteArray? = try {
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        resolver.openInputStream(uri)?.use { BitmapFactory.decodeStream(it, null, bounds) }
        if (bounds.outWidth <= 0 || bounds.outHeight <= 0) {
            null
        } else {
            val opts = BitmapFactory.Options().apply { inSampleSize = sampleSize(bounds.outWidth, bounds.outHeight) }
            val decoded = resolver.openInputStream(uri)?.use { BitmapFactory.decodeStream(it, null, opts) }
            decoded?.let { b ->
                val k = minOf(1f, LONGEST.toFloat() / maxOf(b.width, b.height))
                val scaled = if (k < 1f) Bitmap.createScaledBitmap(b, (b.width * k).toInt(), (b.height * k).toInt(), true) else b
                val out = ByteArrayOutputStream()
                scaled.compress(Bitmap.CompressFormat.JPEG, 85, out)
                if (scaled !== b) scaled.recycle()
                b.recycle()
                out.toByteArray().takeIf { it.size <= MAX_BYTES }
            }
        }
    } catch (e: Exception) {
        null
    }

    /** The bytes in base64 parts of at most `PHOTO_PART` bytes each. */
    fun parts(bytes: ByteArray): List<String> {
        val enc = java.util.Base64.getEncoder()
        return (bytes.indices step PHOTO_PART).map { enc.encodeToString(bytes.copyOfRange(it, minOf(bytes.size, it + PHOTO_PART))) }
    }
}
