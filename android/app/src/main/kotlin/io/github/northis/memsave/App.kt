package io.github.northis.memsave

import android.app.Application
import io.github.northis.memsave.settings.Settings

class App : Application() {
    lateinit var settings: Settings
        private set

    override fun onCreate() {
        super.onCreate()
        settings = Settings(this)
    }
}
