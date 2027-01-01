package io.github.northis.memsave.api

import org.json.JSONArray
import org.json.JSONObject

/** One image as the gallery shows it. */
data class GalleryImage(
    val id: Long,
    val url: String?,
    val thumbUrl: String?,
    val status: String,
    val category: String?,
    val tags: List<String>,
)

data class GalleryPage(
    val items: List<GalleryImage>,
    val total: Int,
    val hasMore: Boolean,
    val mode: String,
)

data class ServerVersion(val version: String, val commit: String?)

fun parseGallery(json: String): GalleryPage {
    val root = JSONObject(json)
    val array = root.optJSONArray("items") ?: JSONArray()
    return GalleryPage(
        items = (0 until array.length()).map { parseImage(array.getJSONObject(it)) },
        total = root.optInt("total", 0),
        hasMore = root.optBoolean("has_more", false),
        mode = root.optString("mode", "browse"),
    )
}

fun parseImage(object_json: JSONObject): GalleryImage {
    val tags = object_json.optJSONArray("tags")
    return GalleryImage(
        id = object_json.optLong("id"),
        url = if (object_json.isNull("url")) null else object_json.optString("url"),
        thumbUrl = if (object_json.isNull("thumb_url")) null else object_json.optString("thumb_url"),
        status = object_json.optString("status", "pending"),
        category = if (object_json.isNull("category")) null else object_json.optString("category"),
        tags = (0 until (tags?.length() ?: 0)).map { index ->
            tags!!.getJSONObject(index).optString("name")
        },
    )
}

fun parseImageDetail(json: String): GalleryImage = parseImage(JSONObject(json))

fun parseDetail(json: String): String? =
    try {
        JSONObject(json).optString("detail").ifEmpty { null }
    } catch (_: Exception) {
        null
    }

fun parseJobId(json: String): Long = JSONObject(json).optLong("job_id")

fun parseVersion(json: String): ServerVersion {
    val root = JSONObject(json)
    return ServerVersion(
        version = root.optString("version", ""),
        commit = if (root.isNull("commit")) null else root.optString("commit"),
    )
}

fun parseStats(json: String): Map<String, Int> {
    val root = JSONObject(json)
    val result = linkedMapOf<String, Int>()
    for (key in listOf("images", "bytes", "tags", "embeddings")) {
        result[key] = root.optInt(key, 0)
    }
    return result
}
