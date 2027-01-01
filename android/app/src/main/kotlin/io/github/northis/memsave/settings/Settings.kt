package io.github.northis.memsave.settings

import android.content.Context
import java.net.URI

/** A server address the app will talk to; http is only for local servers. */
object ServerAddress {
    private val localHosts = setOf("localhost", "127.0.0.1", "10.0.2.2")

    fun normalize(raw: String): String? {
        val value = raw.trim().trimEnd('/')
        if (!value.startsWith("http://") && !value.startsWith("https://")) return null
        val uri = try {
            URI(value)
        } catch (_: Exception) {
            return null
        }
        val host = uri.host?.lowercase() ?: return null
        if (value.startsWith("http://") && host !in localHosts) return null
        return value
    }

    /** Whether the token may be sent to this server. */
    fun allowsToken(baseUrl: String): Boolean = baseUrl.startsWith("https://")
}

/** The server URL and the Cloudflare Access token, in private storage. */
class Settings(context: Context) {
    private val prefs = context.getSharedPreferences("memsave", Context.MODE_PRIVATE)

    var serverUrl: String
        get() = prefs.getString("server_url", "") ?: ""
        set(value) {
            prefs.edit().putString("server_url", value).apply()
        }

    var token: String
        get() = prefs.getString("token", "") ?: ""
        set(value) {
            prefs.edit().putString("token", value).apply()
        }

    fun serverOrNull(): String? = ServerAddress.normalize(serverUrl)
}
