package io.github.northis.memsave.api

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class AnswersTest {
    @Test
    fun parsesGalleryPage() {
        val page = parseGallery(
            """
            {"items":[{"id":7,"url":"/images/a.jpg","thumb_url":"/thumbs/a.webp",
             "status":"ready","category":"meme","tags":[{"name":"кот"},{"name":"торт"}]}],
             "total":1,"has_more":false,"mode":"browse"}
            """.trimIndent()
        )
        assertEquals(1, page.total)
        assertFalse(page.hasMore)
        assertEquals("browse", page.mode)
        assertEquals(7L, page.items[0].id)
        assertEquals("/images/a.jpg", page.items[0].url)
        assertEquals(listOf("кот", "торт"), page.items[0].tags)
    }

    @Test
    fun missingOptionalFieldsBecomeNull() {
        val page = parseGallery("""{"items":[{"id":1,"status":"pending"}],"total":1}""")
        assertNull(page.items[0].thumbUrl)
        assertNull(page.items[0].category)
        assertTrue(page.items[0].tags.isEmpty())
    }

    @Test
    fun parsesJobIdAndDetail() {
        assertEquals(42L, parseJobId("""{"status":"queued","job_id":42}"""))
        assertEquals("image not found", parseDetail("""{"detail":"image not found"}"""))
        assertNull(parseDetail("not json"))
    }

    @Test
    fun parsesVersion() {
        val version = parseVersion("""{"version":"2.0.0","commit":"abc"}""")
        assertEquals("2.0.0", version.version)
        assertEquals("abc", version.commit)
    }
}
