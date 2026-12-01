package io.github.jimchi_cmd.islet

import islet.protocol.PHOTO_PART
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class PhotosTest {
    @Test
    fun big_photos_shrink_while_decoding_and_go_in_parts() {
        assertEquals(1, Photos.sampleSize(1080, 2400))
        assertEquals(1, Photos.sampleSize(4000, 3000))
        assertEquals(2, Photos.sampleSize(5000, 3000))
        assertEquals(4, Photos.sampleSize(8192, 6144))
        val bytes = ByteArray(PHOTO_PART * 2 + 10) { (it % 251).toByte() }
        val parts = Photos.parts(bytes)
        assertEquals(3, parts.size)
        val back = parts.flatMap { java.util.Base64.getDecoder().decode(it).toList() }
        assertTrue(back.toByteArray().contentEquals(bytes))
    }
}
