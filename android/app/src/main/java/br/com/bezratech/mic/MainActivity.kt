package br.com.bezratech.mic

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.provider.Settings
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
import br.com.bezratech.mic.video.CameraCatalog

class MainActivity : ComponentActivity() {

    private var hasMic by mutableStateOf(false)
    private var startAfterGrant = false

    private val permissions = registerForActivityResult(ActivityResultContracts.RequestMultiplePermissions()) { res ->
        hasMic = res[Manifest.permission.RECORD_AUDIO] == true || micGranted()
        if (Manifest.permission.CAMERA in res) cameraAnswered(res[Manifest.permission.CAMERA] == true)
        if (hasMic && startAfterGrant) MicService.start(this)
        startAfterGrant = false
    }

    private val cameraPermission = registerForActivityResult(ActivityResultContracts.RequestPermission()) { cameraAnswered(it) }

    private fun micGranted() =
        ContextCompat.checkSelfPermission(this, Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED

    private fun cameraGranted() =
        ContextCompat.checkSelfPermission(this, Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED

    /** Microfone e câmera juntos (a câmera é opcional: negada, o app segue só como microfone). */
    private fun requestPermissions(thenStart: Boolean) {
        startAfterGrant = thenStart
        val list = mutableListOf(Manifest.permission.RECORD_AUDIO)
        if (CameraCatalog.hasAnyCamera(this) && !cameraGranted()) list += Manifest.permission.CAMERA
        if (Build.VERSION.SDK_INT >= 33) list += Manifest.permission.POST_NOTIFICATIONS
        permissions.launch(list.toTypedArray())
    }

    /** Botão "Permitir câmera": pergunta de novo, ou abre os ajustes se o Android não pergunta mais. */
    private fun requestCamera() {
        if (cameraDenied && !shouldShowRequestPermissionRationale(Manifest.permission.CAMERA)) {
            runCatching {
                startActivity(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.fromParts("package", packageName, null)))
            }
        } else {
            cameraPermission.launch(Manifest.permission.CAMERA)
        }
    }

    private var cameraDenied = false

    private fun cameraAnswered(granted: Boolean) {
        cameraDenied = !granted
        syncCamera()
    }

    /**
     * Atualiza o estado da câmera e, se a permissão chegou com o serviço ligado, avisa o serviço
     * agora (app na tela): só assim o Android 14+ deixa abrir a câmera depois, em segundo plano.
     */
    private fun syncCamera() {
        val granted = cameraGranted()
        val was = MicState.ui.value.cameraGranted
        MicState.update { it.copy(cameraGranted = granted, hasCamera = CameraCatalog.hasAnyCamera(this)) }
        if (granted && !was) MicService.send(this, MicService.ACTION_CAMERA_GRANTED)
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge(
            statusBarStyle = SystemBarStyle.dark(0xFF141413.toInt()),
            navigationBarStyle = SystemBarStyle.dark(0xFF141413.toInt()),
        )
        super.onCreate(savedInstanceState)
        MicState.init(this)
        hasMic = micGranted()
        syncCamera()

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
                            allowCamera = { requestCamera() },
                            switchCamera = { MicService.send(this, MicService.ACTION_SWITCH_CAMERA) },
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
        syncCamera()
        Updater.onResume(this)
    }
}
