package io.github.northis.memsave.settings

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ServerAddressTest {
    @Test
    fun acceptsHttpsAndLocalHttp() {
        assertEquals("https://memsave.example.com", ServerAddress.normalize("https://memsave.example.com/"))
        assertEquals("http://127.0.0.1:8780", ServerAddress.normalize("http://127.0.0.1:8780"))
        assertEquals("http://localhost:8780", ServerAddress.normalize(" http://localhost:8780 "))
    }

    @Test
    fun rejectsRemoteHttpAndNonHttp() {
        assertNull(ServerAddress.normalize("http://example.com"))
        assertNull(ServerAddress.normalize("ftp://example.com"))
        assertNull(ServerAddress.normalize("example.com"))
        assertNull(ServerAddress.normalize(""))
    }

    @Test
    fun tokenOnlyForHttps() {
        assertTrue(ServerAddress.allowsToken("https://memsave.example.com"))
        assertFalse(ServerAddress.allowsToken("http://localhost:8780"))
    }
}
