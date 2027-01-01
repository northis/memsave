package io.github.northis.memsave

import android.app.Activity
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.net.Uri
import android.os.Bundle
import android.provider.MediaStore
import android.text.Editable
import android.text.TextWatcher
import android.view.Gravity
import android.view.View
import android.widget.Button
import android.widget.EditText
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import android.widget.Toast
import io.github.northis.memsave.api.Api
import io.github.northis.memsave.api.parseGallery
import io.github.northis.memsave.api.parseImage
import io.github.northis.memsave.settings.ServerAddress
import java.util.concurrent.Executors

class MainActivity : Activity() {
    private val worker = Executors.newSingleThreadExecutor { Thread(it, "memsave-worker").apply { isDaemon = true } }
    private lateinit var settings: io.github.northis.memsave.settings.Settings
    private lateinit var api: Api
    private lateinit var gallery: LinearLayout
    private lateinit var query: EditText
    private lateinit var status: TextView

    private val openPicker = 1001

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        settings = (application as App).settings
        api = Api(settings.serverUrl) { settings.token }
        setContentView(buildScreen())
        if (settings.serverOrNull() == null) {
            showSettings()
        } else {
            loadImages()
            handleShare(intent)
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        handleShare(intent)
    }

    /** Save an image or a link shared from another app. */
    private fun handleShare(intent: Intent?) {
        if (intent?.action != Intent.ACTION_SEND) return
        if (settings.serverOrNull() == null) return
        val type = intent.type ?: return
        when {
            type.startsWith("image/") -> {
                @Suppress("DEPRECATION")
                val uri: Uri = intent.getParcelableExtra(Intent.EXTRA_STREAM) ?: return
                val bytes = contentResolver.openInputStream(uri)?.use { it.readBytes() } ?: return
                worker.execute {
                    try {
                        api.upload(bytes, uri.lastPathSegment ?: "shared.jpg")
                        runOnUiThread { loadImages() }
                    } catch (error: Exception) {
                        runOnUiThread { toast("Ошибка: ${error.message}") }
                    }
                }
            }
            type == "text/plain" -> {
                val text = intent.getStringExtra(Intent.EXTRA_TEXT) ?: return
                worker.execute {
                    try {
                        api.saveLink(text.trim())
                        runOnUiThread { toast("Ссылка сохранена") }
                    } catch (error: Exception) {
                        runOnUiThread { toast("Ошибка: ${error.message}") }
                    }
                }
            }
        }
    }

    private fun buildScreen(): View {
        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(16, 16, 16, 16)
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.MATCH_PARENT,
            )
        }

        val top = LinearLayout(this).apply { orientation = LinearLayout.HORIZONTAL }

        query = EditText(this).apply {
            hint = "Поиск"
            layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
            addTextChangedListener(object : TextWatcher {
                override fun beforeTextChanged(s: CharSequence?, start: Int, count: Int, after: Int) = Unit
                override fun onTextChanged(s: CharSequence?, start: Int, before: Int, count: Int) = Unit
                override fun afterTextChanged(s: Editable?) {
                    removeCallbacks(searchRunnable)
                    postDelayed(searchRunnable, 300)
                }
            })
        }
        val upload = Button(this).apply {
            text = "Загрузить"
            setOnClickListener { pickImage() }
        }
        val settingsButton = Button(this).apply {
            text = "⋮"
            setOnClickListener { showSettings() }
        }
        top.addView(query)
        top.addView(upload)
        top.addView(settingsButton)
        root.addView(top)

        status = TextView(this).apply { text = "" }
        root.addView(status)

        gallery = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        val scroll = ScrollView(this).apply {
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT,
                1f,
            )
            addView(gallery)
        }
        root.addView(scroll)
        return root
    }

    private val searchRunnable = Runnable { loadImages() }

    private fun loadImages() {
        if (settings.serverOrNull() == null) return
        val text = query.text.toString()
        worker.execute {
            try {
                val json = api.images(text, null, 0, 40)
                val page = parseGallery(json)
                runOnUiThread {
                    status.text = "${page.total} изображений"
                    render(page)
                }
            } catch (error: Exception) {
                runOnUiThread { toast("Ошибка: ${error.message}") }
            }
        }
    }

    private fun render(page: io.github.northis.memsave.api.GalleryPage) {
        gallery.removeAllViews()
        for (item in page.items) {
            val row = LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.CENTER_VERTICAL
                setPadding(0, 8, 0, 8)
            }
            val thumb = ImageView(this).apply {
                layoutParams = LinearLayout.LayoutParams(96, 96)
                scaleType = ImageView.ScaleType.CENTER_CROP
            }
            val label = TextView(this).apply {
                text = listOfNotNull(item.category, *item.tags.toTypedArray()).joinToString(" ")
                    .ifEmpty { item.status }
                setPadding(16, 0, 0, 0)
                layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
            }
            row.addView(thumb)
            row.addView(label)
            row.setOnClickListener { viewItem(item.id) }
            gallery.addView(row)
            if (item.thumbUrl != null) loadThumb(thumb, item.thumbUrl)
        }
    }

    private fun loadThumb(target: ImageView, url: String) {
        worker.execute {
            try {
                val data = api.bytes(url)
                val bitmap: Bitmap? = BitmapFactory.decodeByteArray(data, 0, data.size)
                if (bitmap != null) {
                    runOnUiThread { target.setImageBitmap(bitmap) }
                }
            } catch (_: Exception) {
                // A missing thumbnail leaves the placeholder in place.
            }
        }
    }

    private fun viewItem(id: Long) {
        worker.execute {
            try {
                val detail = parseImage(org.json.JSONObject(api.image(id)))
                val text = listOfNotNull(
                    detail.category,
                    detail.tags.joinToString(", "),
                    detail.status,
                ).joinToString("\n")
                runOnUiThread { toast(text) }
            } catch (error: Exception) {
                runOnUiThread { toast("Ошибка: ${error.message}") }
            }
        }
    }

    private fun pickImage() {
        val intent = Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
            addCategory(Intent.CATEGORY_OPENABLE)
            type = "image/*"
        }
        @Suppress("DEPRECATION")
        startActivityForResult(intent, openPicker)
    }

    @Deprecated("Uses the platform result callback")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        super.onActivityResult(requestCode, resultCode, data)
        if (requestCode != openPicker || resultCode != RESULT_OK) return
        val uri: Uri = data?.data ?: return
        val bytes = contentResolver.openInputStream(uri)?.use { it.readBytes() } ?: return
        worker.execute {
            try {
                val filename = uri.lastPathSegment ?: "upload.jpg"
                api.upload(bytes, filename)
                runOnUiThread {
                    toast("Загружено")
                    loadImages()
                }
            } catch (error: Exception) {
                runOnUiThread { toast("Ошибка: ${error.message}") }
            }
        }
    }

    private fun showSettings() {
        val dialog = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(32, 32, 32, 32)
        }
        val url = EditText(this).apply {
            hint = "https://memsave.example.com"
            setText(settings.serverUrl)
        }
        val token = EditText(this).apply {
            hint = "Cloudflare Access token"
            setText(settings.token)
        }
        val save = Button(this).apply { text = "Сохранить" }
        dialog.addView(TextView(this).apply { text = "Адрес сервера" })
        dialog.addView(url)
        dialog.addView(TextView(this).apply { text = "Токен (необязательно)" })
        dialog.addView(token)
        dialog.addView(save)

        val window = android.app.AlertDialog.Builder(this).setView(dialog).create()
        save.setOnClickListener {
            val normalized = ServerAddress.normalize(url.text.toString())
            if (normalized == null) {
                toast("Нужен http(s) адрес; http только для localhost")
                return@setOnClickListener
            }
            settings.serverUrl = normalized
            settings.token = token.text.toString()
            api = Api(normalized) { settings.token }
            window.dismiss()
            loadImages()
        }
        window.show()
    }

    private fun toast(message: String) {
        Toast.makeText(this, message, Toast.LENGTH_SHORT).show()
    }
}
