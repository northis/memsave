package io.github.northis.memsave.api

import java.io.File
import java.io.IOException
import java.net.HttpURLConnection
import java.net.URL

/** The session ended or the server wants a login. */
class UnauthorizedException : IOException("UNAUTHORIZED")

/** Something answered, but not a memsave server that let us in. */
class ServerException(message: String) : IOException(message)

/**
 * Client of one memsave server. Blocks, so do not call it on the main thread.
 * [token] is asked for each request: the user can log in again meanwhile.
 */
class Api(private val baseUrl: String, private val token: () -> String?) {

    /** JSON for [parseGallery]. */
    fun images(query: String, tag: String?, offset: Int, limit: Int): String {
        val params = buildList {
            add("offset=$offset")
            add("limit=$limit")
            if (query.isNotBlank()) add("q=${encode(query)}")
            if (tag != null) add("tag=${encode(tag)}")
        }.joinToString("&")
        return text("/api/images?$params")
    }

    /** JSON of the image detail. */
    fun image(imageId: Long): String = text("/api/images/$imageId")

    /** Upload a picked image. Returns the JSON response. */
    fun upload(bytes: ByteArray, filename: String): String {
        val connection = open("/api/images", "POST")
        try {
            connection.doOutput = true
            connection.setRequestProperty("Content-Type", "application/octet-stream")
            connection.setRequestProperty("X-Memsave-Source", "upload")
            connection.setRequestProperty("X-Memsave-Filename", encode(filename))
            connection.outputStream.use { it.write(bytes) }
            return readResponse(connection)
        } finally {
            connection.disconnect()
        }
    }

    /** Ask the server to fetch a shared link. Returns the JSON with the job id. */
    fun saveLink(url: String): String {
        val body = """{"url":${quote(url)}}"""
        val connection = open("/api/links", "POST")
        try {
            connection.doOutput = true
            connection.setRequestProperty("Content-Type", "application/json")
            connection.outputStream.use { it.write(body.toByteArray(Charsets.UTF_8)) }
            return readResponse(connection)
        } finally {
            connection.disconnect()
        }
    }

    fun job(jobId: Long): String = text("/api/jobs/$jobId")

    fun remove(imageId: Long): String = text("/api/images/$imageId", "DELETE")

    fun version(): String = text("/api/version")

    /** Raw bytes of a `/images/...` or `/thumbs/...` path. */
    fun bytes(path: String): ByteArray = open(path, "GET") { connection ->
        connection.inputStream.readBytes()
    }

    fun stats(): String = text("/api/stats")

    private fun text(path: String, method: String = "GET"): String = open(path, method) { readResponse(it) }

    private fun open(path: String, method: String = "GET"): HttpURLConnection {
        if (!path.startsWith("/")) throw ServerException("unexpected path")
        val connection = URL(baseUrl + path).openConnection() as HttpURLConnection
        connection.requestMethod = method
        // The server takes a write only with this header.
        if (method != "GET") connection.setRequestProperty("X-Memsave-Request", "1")
        connection.connectTimeout = 10_000
        connection.readTimeout = 30_000
        connection.instanceFollowRedirects = false
        connection.setRequestProperty("User-Agent", "memsave-android")
        // Without it Cloudflare Access redirects to its login page instead of 401.
        connection.setRequestProperty("X-Requested-With", "XMLHttpRequest")
        // The token must not travel without encryption.
        if (baseUrl.startsWith("https://")) {
            token()?.let { connection.setRequestProperty("Cookie", "CF_Authorization=$it") }
        }
        return connection
    }

    private fun <T> open(path: String, method: String, read: (HttpURLConnection) -> T): T =
        open(path, method).let { connection ->
            try {
                read(connection)
            } finally {
                connection.disconnect()
            }
        }

    private fun readResponse(connection: HttpURLConnection): String =
        when (val code = connection.responseCode) {
            HttpURLConnection.HTTP_OK, HttpURLConnection.HTTP_CREATED,
            HttpURLConnection.HTTP_ACCEPTED -> connection.inputStream.bufferedReader().readText()
            HttpURLConnection.HTTP_UNAUTHORIZED -> throw UnauthorizedException()
            else -> throw ServerException(refusal(connection, code))
        }

    private fun refusal(connection: HttpURLConnection, code: Int): String {
        val body = connection.errorStream?.bufferedReader()?.readText().orEmpty()
        return listOfNotNull("HTTP $code", parseDetail(body)).joinToString(": ")
    }

    private fun encode(value: String): String =
        java.net.URLEncoder.encode(value, "UTF-8")

    private fun quote(value: String): String =
        "\"" + value.replace("\\", "\\\\").replace("\"", "\\\"") + "\""
}
