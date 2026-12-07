package br.com.bezratech.mic

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.core.content.ContextCompat
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import br.com.bezratech.mic.service.MicService
import br.com.bezratech.mic.state.MicState
import br.com.bezratech.mic.state.Phase
import br.com.bezratech.mic.ui.Actions
import br.com.bezratech.mic.ui.MainScreen
import br.com.bezratech.mic.ui.PermissionScreen
import br.com.bezratech.mic.ui.theme.BezraTheme
import br.com.bezratech.mic.update.Updater

class MainActivity : ComponentActivity() {

    private var hasMic by mutableStateOf(false)
    private var startAfterGrant = false

    private val permissions = registerForActivityResult(ActivityResultContracts.RequestMultiplePermissions()) { res ->
        hasMic = res[Manifest.permission.RECORD_AUDIO] == true || micGranted()
        if (hasMic && startAfterGrant) MicService.start(this)
        startAfterGrant = false
    }

    private fun micGranted() =
        ContextCompat.checkSelfPermission(this, Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED

    private fun requestPermissions(thenStart: Boolean) {
        startAfterGrant = thenStart
        val list = mutableListOf(Manifest.permission.RECORD_AUDIO)
        if (Build.VERSION.SDK_INT >= 33) list += Manifest.permission.POST_NOTIFICATIONS
        permissions.launch(list.toTypedArray())
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge(
            statusBarStyle = SystemBarStyle.dark(0xFF141413.toInt()),
            navigationBarStyle = SystemBarStyle.dark(0xFF141413.toInt()),
        )
        super.onCreate(savedInstanceState)
        MicState.init(this)
        hasMic = micGranted()

        setContent {
            BezraTheme {
                val ui by MicState.ui.collectAsStateWithLifecycle()
                val level by MicState.level.collectAsStateWithLifecycle()
                val settings by MicState.settings.collectAsStateWithLifecycle()
                val update by Updater.state.collectAsStateWithLifecycle()
                val s = settings ?: return@BezraTheme

                LaunchedEffect(s.keepScreenOn, ui.phase) {
                    if (s.keepScreenOn && ui.phase != Phase.OFF) window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
                    else window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
                }

                if (!hasMic) {
                    PermissionScreen { requestPermissions(thenStart = false) }
                } else {
                    MainScreen(
                        ui, level, s,
                        Actions(
                            toggleActive = {
                                if (ui.phase == Phase.OFF) {
                                    if (micGranted()) MicService.start(this) else requestPermissions(thenStart = true)
                                } else {
                                    MicService.send(this, MicService.ACTION_STOP)
                                }
                            },
                            toggleMute = { MicService.send(this, MicService.ACTION_MUTE) },
                            newPin = { MicState.regeneratePin(this) },
                            updateSettings = { n ->
                                MicState.saveSettings(this, n)
                                MicService.send(this, MicService.ACTION_SETTINGS)
                            },
                            startUpdate = { Updater.start(this) },
                            allowUpdates = { Updater.openPermission(this) },
                            openDownloadPage = {
                                // sem navegador instalado, startActivity lança ActivityNotFoundException
                                runCatching { startActivity(Intent(Intent.ACTION_VIEW, Uri.parse("https://github.com/Davibzf/BezraMic/releases/latest/download/BezraMic-Android.apk"))) }
                            },
                        ),
                        update,
                    )
                }
            }
        }
    }

    override fun onResume() {
        super.onResume()
        hasMic = micGranted()
        Updater.onResume(this)
    }
}
