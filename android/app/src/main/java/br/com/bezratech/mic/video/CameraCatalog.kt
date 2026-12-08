package br.com.bezratech.mic.video

import android.Manifest
import android.content.Context
import android.content.pm.PackageManager
import android.graphics.SurfaceTexture
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraManager
import android.hardware.camera2.CameraMetadata
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaCodecList
import android.media.MediaFormat
import android.os.Build
import android.util.Log
import android.util.Size
import androidx.core.content.ContextCompat
import br.com.bezratech.mic.net.Protocol
import kotlin.math.atan

/**
 * Câmeras do celular (Camera2): frontais, traseiras, lentes físicas de câmeras múltiplas
 * (grande-angular, teleobjetiva) e externas (USB), com rótulo em português, lanterna e os
 * tamanhos/fps que o codificador H.264 do aparelho aguenta.
 */
class CameraCatalog(private val ctx: Context) {

    /** Uma câmera utilizável. `openId` é o que se abre; `physicalId` seleciona a lente física. */
    data class Camera(
        val id: String,
        val openId: String,
        val physicalId: String?,
        val facing: Int,
        val label: String,
        val torch: Boolean,
        val sizes: List<Protocol.SizeCap>,
        val sensorOrientation: Int,
        val realtimeTimestamps: Boolean,
        val aeRanges: List<Pair<Int, Int>>,
        val afContinuousVideo: Boolean,
        val stabilizationOff: Boolean,
        /** Tamanhos aceitos por SurfaceTexture (prévia na tela). */
        val previewSizes: List<Size>,
    ) {
        fun cap() = Protocol.CameraCap(id, facing, label, torch, sizes)
    }

    val manager = ctx.getSystemService(Context.CAMERA_SERVICE) as CameraManager

    fun hasPermission() = ContextCompat.checkSelfPermission(ctx, Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED

    @Volatile private var cached: List<Camera>? = null

    /** Lista as câmeras (refaz a consulta se `refresh`: câmeras externas entram e saem). */
    fun cameras(refresh: Boolean = false): List<Camera> {
        if (!refresh) cached?.let { return it }
        val list = runCatching { enumerate() }.onFailure { Log.w("BezraMic", "câmeras: ${it.message}") }.getOrDefault(emptyList())
        cached = list
        return list
    }

    fun find(id: String): Camera? = cameras().firstOrNull { it.id == id } ?: cameras(refresh = true).firstOrNull { it.id == id }

    /** Usa a lista já pronta (aquecida ao ligar o serviço): a enumeração do Camera2 pode levar segundos. */
    fun caps(): Protocol.MediaCaps {
        val cams = cameras().ifEmpty { cameras(refresh = true) }
        return Protocol.MediaCaps(hasPermission(), cams.isNotEmpty(), cams.map { it.cap() })
    }

    // ------------------------------------------------------------- enumeração

    private class Raw(val id: String, val openId: String, val physicalId: String?, val ch: CameraCharacteristics, val facing: Int, val fov: Double)

    private fun enumerate(): List<Camera> {
        val ids = manager.cameraIdList.toList()
        val raws = mutableListOf<Raw>()
        for (id in ids) {
            val ch = runCatching { manager.getCameraCharacteristics(id) }.getOrNull() ?: continue
            if (!backwardCompatible(ch)) continue
            raws += Raw(id, id, null, ch, facingOf(ch), fovOf(ch))
        }
        // Lentes físicas de uma câmera lógica (ex.: a traseira "0" junta principal + grande-angular
        // + tele). Só a partir do Android 10, onde abrir a lente física pela lógica é confiável.
        if (Build.VERSION.SDK_INT >= 29) {
            for (r in raws.toList()) {
                val caps = r.ch.get(CameraCharacteristics.REQUEST_AVAILABLE_CAPABILITIES) ?: continue
                if (CameraMetadata.REQUEST_AVAILABLE_CAPABILITIES_LOGICAL_MULTI_CAMERA !in caps) continue
                for (pid in r.ch.physicalCameraIds) {
                    if (pid in ids) continue // já listada como câmera independente
                    val pch = runCatching { manager.getCameraCharacteristics(pid) }.getOrNull() ?: continue
                    if (!backwardCompatible(pch)) continue
                    if (pch.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP) == null) continue
                    val fov = fovOf(pch)
                    // sem campo de visão não dá para dizer que lente é (nem nomear direito)
                    if (fov <= 0) continue
                    // a lente que a lógica já usa por padrão, ou outra igual já listada, não repete
                    val known = listOf(r.fov) + raws.filter { it.openId == r.openId && it.physicalId != null }.map { it.fov }
                    if (known.any { it > 0 && kotlin.math.abs(fov - it) / it < 0.08 }) continue
                    raws += Raw("${r.openId}:$pid", r.openId, pid, pch, r.facing, fov)
                }
            }
        }
        val encoder = Encoders.best()
        val out = mutableListOf<Camera>()
        val order = listOf(Protocol.FACING_BACK, Protocol.FACING_FRONT, Protocol.FACING_EXTERNAL)
        for (facing in order) {
            val group = raws.filter { it.facing == facing }
            if (group.isEmpty()) continue
            val mainFov = group.firstOrNull { it.physicalId == null }?.fov ?: group.first().fov
            val labels = mutableMapOf<String, Int>()
            for (r in group.sortedBy { g -> kindOrder(kind(g.fov, mainFov, g === group.first())) }) {
                val base = labelFor(facing, kind(r.fov, mainFov, r === group.first()), group.size)
                val n = (labels[base] ?: 0) + 1
                labels[base] = n
                val label = if (n == 1) base else "$base $n"
                build(r, label, encoder)?.let { out += it }
            }
        }
        return out.take(Protocol.MAX_CAMERAS)
    }

    private enum class Kind { MAIN, WIDE, TELE }

    private fun kind(fov: Double, mainFov: Double, first: Boolean): Kind = when {
        first || fov <= 0 || mainFov <= 0 -> Kind.MAIN
        fov > mainFov * 1.25 -> Kind.WIDE
        fov < mainFov / 1.25 -> Kind.TELE
        else -> Kind.MAIN
    }

    private fun kindOrder(k: Kind) = when (k) { Kind.MAIN -> 0; Kind.WIDE -> 1; Kind.TELE -> 2 }

    private fun labelFor(facing: Int, k: Kind, groupSize: Int): String = when (facing) {
        Protocol.FACING_FRONT -> when (k) {
            Kind.MAIN -> "Frontal"
            Kind.WIDE -> "Frontal · grande-angular"
            Kind.TELE -> "Frontal · teleobjetiva"
        }
        Protocol.FACING_BACK -> when (k) {
            Kind.MAIN -> if (groupSize > 1) "Traseira · principal" else "Traseira"
            Kind.WIDE -> "Traseira · grande-angular"
            Kind.TELE -> "Traseira · teleobjetiva"
        }
        else -> "Externa"
    }

    private fun backwardCompatible(ch: CameraCharacteristics): Boolean {
        val caps = ch.get(CameraCharacteristics.REQUEST_AVAILABLE_CAPABILITIES) ?: return true
        return CameraMetadata.REQUEST_AVAILABLE_CAPABILITIES_BACKWARD_COMPATIBLE in caps
    }

    private fun facingOf(ch: CameraCharacteristics) = when (ch.get(CameraCharacteristics.LENS_FACING)) {
        CameraMetadata.LENS_FACING_FRONT -> Protocol.FACING_FRONT
        CameraMetadata.LENS_FACING_BACK -> Protocol.FACING_BACK
        else -> Protocol.FACING_EXTERNAL
    }

    /** Campo de visão horizontal (graus) pela menor distância focal e o tamanho do sensor; 0 se não souber. */
    private fun fovOf(ch: CameraCharacteristics): Double {
        val f = ch.get(CameraCharacteristics.LENS_INFO_AVAILABLE_FOCAL_LENGTHS)?.minOrNull() ?: return 0.0
        val w = ch.get(CameraCharacteristics.SENSOR_INFO_PHYSICAL_SIZE)?.width ?: return 0.0
        if (f <= 0f || w <= 0f) return 0.0
        return Math.toDegrees(2 * atan(w / (2.0 * f)))
    }

    private fun build(r: Raw, label: String, encoder: MediaCodecInfo?): Camera? {
        val ch = r.ch
        val map = ch.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP) ?: return null
        val outSizes = runCatching { map.getOutputSizes(MediaCodec::class.java) }.getOrNull()?.toList()
            ?: runCatching { map.getOutputSizes(SurfaceTexture::class.java) }.getOrNull()?.toList()
            ?: return null
        val ae = ch.get(CameraCharacteristics.CONTROL_AE_AVAILABLE_TARGET_FPS_RANGES)
            ?.map { it.lower to it.upper }?.filter { it.second in 1..240 }.orEmpty()
        val videoCaps = encoder?.getCapabilitiesForType(MediaFormat.MIMETYPE_VIDEO_AVC)?.videoCapabilities

        fun fpsFor(sz: Size): Int {
            val minDur = runCatching { map.getOutputMinFrameDuration(MediaCodec::class.java, sz) }.getOrDefault(0L)
            val streamMax = if (minDur > 0) (1_000_000_000L / minDur).toInt() else 30
            var fps = VideoMath.maxFpsFor(streamMax, ae.ifEmpty { listOf(15 to 30) })
            // o codificador também precisa aguentar (o de software do emulador não faz 1080p60)
            if (videoCaps != null) {
                while (fps > 15 && !runCatching { videoCaps.areSizeAndRateSupported(sz.width, sz.height, fps.toDouble()) }.getOrDefault(false)) {
                    fps = if (fps > 30) 30 else fps - 5
                }
                if (!runCatching { videoCaps.isSizeSupported(sz.width, sz.height) }.getOrDefault(true)) return 0
            }
            return fps
        }

        val sizes = mutableListOf<Protocol.SizeCap>()
        for ((w, h) in VideoMath.PREFERRED_SIZES) {
            val sz = outSizes.firstOrNull { it.width == w && it.height == h } ?: continue
            val fps = fpsFor(sz)
            if (fps > 0) sizes += Protocol.SizeCap(w, h, fps)
        }
        if (sizes.isEmpty()) {
            // câmera sem os tamanhos comuns (ex.: webcam USB 800×600): até 6 tamanhos até 1080p
            outSizes.filter { it.width <= 1920 && it.height <= 1080 && it.width % 2 == 0 && it.height % 2 == 0 }
                .sortedByDescending { it.width * it.height }.take(6)
                .forEach { sz -> fpsFor(sz).takeIf { it > 0 }?.let { sizes += Protocol.SizeCap(sz.width, sz.height, it) } }
            sizes.sortBy { it.width * it.height }
        }
        if (sizes.isEmpty()) return null

        val afModes = ch.get(CameraCharacteristics.CONTROL_AF_AVAILABLE_MODES)?.toList().orEmpty()
        val stab = ch.get(CameraCharacteristics.CONTROL_AVAILABLE_VIDEO_STABILIZATION_MODES)?.toList().orEmpty()
        val preview = runCatching { map.getOutputSizes(SurfaceTexture::class.java)?.toList() }.getOrNull().orEmpty()
        return Camera(
            id = r.id,
            openId = r.openId,
            physicalId = r.physicalId,
            facing = r.facing,
            label = label,
            torch = r.physicalId == null && ch.get(CameraCharacteristics.FLASH_INFO_AVAILABLE) == true,
            sizes = sizes.take(Protocol.MAX_SIZES),
            sensorOrientation = ch.get(CameraCharacteristics.SENSOR_ORIENTATION) ?: 90,
            realtimeTimestamps = ch.get(CameraCharacteristics.SENSOR_INFO_TIMESTAMP_SOURCE) == CameraMetadata.SENSOR_INFO_TIMESTAMP_SOURCE_REALTIME,
            aeRanges = ae,
            afContinuousVideo = CameraMetadata.CONTROL_AF_MODE_CONTINUOUS_VIDEO in afModes,
            stabilizationOff = CameraMetadata.CONTROL_VIDEO_STABILIZATION_MODE_OFF in stab,
            previewSizes = preview,
        )
    }

    companion object {
        fun hasAnyCamera(ctx: Context) = ctx.packageManager.hasSystemFeature(PackageManager.FEATURE_CAMERA_ANY)
    }
}

/** Escolha do codificador H.264 (hardware primeiro, software como reserva). */
object Encoders {
    fun candidates(): List<MediaCodecInfo> = runCatching {
        MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos
            .filter { it.isEncoder && it.supportedTypes.any { t -> t.equals(MediaFormat.MIMETYPE_VIDEO_AVC, ignoreCase = true) } }
            .filter { info ->
                val caps = runCatching { info.getCapabilitiesForType(MediaFormat.MIMETYPE_VIDEO_AVC) }.getOrNull()
                caps?.colorFormats?.contains(MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface) == true
            }
            .sortedBy { if (isHardware(it)) 0 else 1 }
    }.getOrDefault(emptyList())

    fun best(): MediaCodecInfo? = candidates().firstOrNull()

    fun isHardware(info: MediaCodecInfo): Boolean {
        if (Build.VERSION.SDK_INT >= 29) return info.isHardwareAccelerated
        val n = info.name.lowercase()
        return !(n.startsWith("omx.google.") || n.startsWith("c2.android.") || n.contains(".sw."))
    }
}
