package br.com.bezratech.mic.state

import android.content.Context
import android.os.Build
import android.provider.Settings as AndroidSettings
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import java.security.SecureRandom

/** Fonte de captura (mapeada para `MediaRecorder.AudioSource` em CaptureEngine). */
enum class AudioSourceKind(val id: Int, val label: String, val description: String) {
    VOICE(0, "Voz natural", "Equilíbrio entre clareza e naturalidade. Recomendado."),
    RAW(1, "Estúdio (sem processamento)", "Som cru do microfone, máxima fidelidade. Ideal para gravação."),
    CALL(2, "Chamada", "Cancelamento de eco e ruído do próprio celular. Bom para ambientes barulhentos."),
    CAMCORDER(3, "Ambiente", "Microfone de vídeo, capta o ambiente com mais abertura.");

    companion object {
        fun from(id: Int) = entries.firstOrNull { it.id == id } ?: VOICE
    }
}

data class MicSettings(
    val deviceName: String,
    val source: AudioSourceKind = AudioSourceKind.VOICE,
    val noiseSuppression: Boolean = false,
    val autoGain: Boolean = false,
    val gainDb: Float = 0f,
    val redundancy: Boolean = true,
    val keepScreenOn: Boolean = false,
    /**
     * Mostrar o nome real deste celular na rede. A descoberta e o HELLO não são autenticados:
     * qualquer aparelho da rede local vê esse nome. Desligado (padrão desde 1.3.3), o celular
     * aparece como "Bezra Mic · abcd" (4 primeiros dígitos do id aleatório do app).
     */
    val showNameOnNetwork: Boolean = false,
)

/** Nome divulgado na descoberta e no HELLO (antes do PIN, visível para a rede local). */
fun networkName(s: MicSettings?, deviceId: ByteArray): String {
    if (s != null && s.showNameOnNetwork) return s.deviceName
    val tag = deviceId.take(2).joinToString("") { "%02x".format(it) }
    return "Bezra Mic · $tag"
}

data class NetAddress(val label: String, val address: String)

enum class Phase { OFF, LISTENING, STREAMING }

/** Situação da câmera (espelha o VIDEO_STATUS enviado ao PC). `state` usa Protocol.VIDEO_*. */
data class VideoUi(
    val state: Int = 0,
    val cameraId: String = "",
    val label: String = "",
    val width: Int = 0,
    val height: Int = 0,
    val fps: Int = 0,
    val message: String = "",
    val sensorOrientation: Int = 90,
    val front: Boolean = false,
    val torch: Boolean = false,
    /** Há outra câmera para "trocar câmera". */
    val canSwitch: Boolean = false,
) {
    val on get() = state == 1 || state == 2
    val live get() = state == 2
    val error get() = state == 3
}

data class UiState(
    val phase: Phase = Phase.OFF,
    val pin: String = "------",
    val addresses: List<NetAddress> = emptyList(),
    val clientName: String? = null,
    val clientAddress: String? = null,
    val transport: String? = null,
    val muted: Boolean = false,
    val error: String? = null,
    val lockedSeconds: Int = 0,
    val streamedSeconds: Long = 0,
    /** Microfone ligado na sessão (o PC pode pedir só câmera). */
    val audioOn: Boolean = true,
    val video: VideoUi = VideoUi(),
    val hasCamera: Boolean = false,
    val cameraGranted: Boolean = false,
)

/** Estado do processo, compartilhado entre o serviço e a interface. */
object MicState {
    private val _ui = MutableStateFlow(UiState())
    val ui: StateFlow<UiState> = _ui.asStateFlow()

    /** Nível do microfone 0..1 (atualizado ~30×/s pela thread de captura). */
    private val _level = MutableStateFlow(0f)
    val level: StateFlow<Float> = _level.asStateFlow()

    private val _settings = MutableStateFlow<MicSettings?>(null)
    val settings: StateFlow<MicSettings?> = _settings.asStateFlow()

    fun update(f: (UiState) -> UiState) = _ui.update(f)
    fun setLevel(v: Float) { _level.value = v }

    // ------------------------------------------------------------- preferências

    private const val PREFS = "bezra_mic"

    fun init(ctx: Context) {
        if (_settings.value != null) return
        val p = ctx.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        if (!p.contains("pin")) p.edit().putString("pin", newPin()).apply()
        if (!p.contains("device_id")) {
            val id = ByteArray(8).also { SecureRandom().nextBytes(it) }
            p.edit().putString("device_id", id.joinToString("") { "%02x".format(it) }).apply()
        }
        _settings.value = MicSettings(
            deviceName = p.getString("device_name", null) ?: defaultName(ctx),
            source = AudioSourceKind.from(p.getInt("source", 0)),
            noiseSuppression = p.getBoolean("ns", false),
            autoGain = p.getBoolean("agc", false),
            gainDb = p.getFloat("gain", 0f),
            redundancy = p.getBoolean("redundancy", true),
            keepScreenOn = p.getBoolean("keep_screen", false),
            showNameOnNetwork = p.getBoolean("show_name_on_network", false),
        )
        _ui.update { it.copy(pin = p.getString("pin", "000000")!!) }
    }

    fun saveSettings(ctx: Context, s: MicSettings) {
        _settings.value = s
        ctx.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit()
            .putString("device_name", s.deviceName.trim().ifEmpty { defaultName(ctx) })
            .putInt("source", s.source.id)
            .putBoolean("ns", s.noiseSuppression)
            .putBoolean("agc", s.autoGain)
            .putFloat("gain", s.gainDb)
            .putBoolean("redundancy", s.redundancy)
            .putBoolean("keep_screen", s.keepScreenOn)
            .putBoolean("show_name_on_network", s.showNameOnNetwork)
            .apply()
    }

    fun regeneratePin(ctx: Context) {
        val pin = newPin()
        ctx.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit().putString("pin", pin).apply()
        _ui.update { it.copy(pin = pin) }
    }

    fun deviceId(ctx: Context): ByteArray {
        val hex = ctx.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getString("device_id", "0000000000000000")!!
        return ByteArray(8) { i -> hex.substring(i * 2, i * 2 + 2).toInt(16).toByte() }
    }

    private fun newPin(): String {
        val r = SecureRandom()
        return (1..6).joinToString("") { r.nextInt(10).toString() }
    }

    private fun defaultName(ctx: Context): String {
        val user = runCatching { AndroidSettings.Global.getString(ctx.contentResolver, "device_name") }.getOrNull()
        if (!user.isNullOrBlank()) return user
        val m = Build.MODEL ?: "Android"
        val brand = Build.MANUFACTURER?.replaceFirstChar { it.uppercase() } ?: ""
        return if (m.startsWith(brand, ignoreCase = true)) m else "$brand $m".trim()
    }
}
