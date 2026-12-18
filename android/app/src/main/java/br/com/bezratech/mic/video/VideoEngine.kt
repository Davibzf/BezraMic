package br.com.bezratech.mic.video

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.SurfaceTexture
import android.hardware.camera2.CameraAccessException
import android.hardware.camera2.CameraCaptureSession
import android.hardware.camera2.CameraDevice
import android.hardware.camera2.CameraManager
import android.hardware.camera2.CameraMetadata
import android.hardware.camera2.CaptureRequest
import android.hardware.camera2.params.OutputConfiguration
import android.hardware.camera2.params.SessionConfiguration
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaFormat
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.HandlerThread
import android.os.Process
import android.os.SystemClock
import android.util.Log
import android.util.Range
import android.view.Surface
import br.com.bezratech.mic.net.Protocol
import java.util.concurrent.Executor
import kotlin.math.abs

/**
 * Câmera → codificador H.264 → pacotes do protocolo, com o mínimo de atraso:
 *
 * - Camera2 entrega direto na Surface de entrada do MediaCodec (zero cópia, sem passar pela CPU).
 * - H.264 Constrained Baseline, sem quadros B, quadro-chave a cada 2 s, prioridade de tempo real,
 *   modo de baixa latência quando o codificador oferece; SPS/PPS na frente de todo quadro-chave.
 * - Exposição automática com faixa de fps fixa (quadros em intervalo constante), foco contínuo
 *   de vídeo e estabilização digital desligada (ela segura quadros para analisar o movimento).
 *
 * Tudo roda em duas threads próprias: "bzmic-camera" (controle e Camera2) e "bzmic-encoder"
 * (saída do codificador). Nada aqui bloqueia a thread principal nem as de rede, e nenhum erro de
 * câmera escapa: vira um [Status] com estado de erro e mensagem.
 */
class VideoEngine(
    private val catalog: CameraCatalog,
    private val listener: Listener,
) {
    data class Request(val cameraId: String, val width: Int, val height: Int, val fps: Int, val kbps: Int, val torch: Boolean)

    data class Status(
        val state: Int,
        val camera: CameraCatalog.Camera?,
        val width: Int,
        val height: Int,
        val fps: Int,
        val kbps: Int,
        val torch: Boolean,
        val message: String,
    ) {
        val cameraId get() = camera?.id ?: ""
    }

    interface Listener {
        fun onStatus(s: Status)
        /** Bitrate alvo do codificador recém-configurado (kb/s). */
        fun onTargetKbps(kbps: Int)
        fun onConfig(packet: ByteArray)
        fun onFrame(packet: ByteArray, key: Boolean)
    }

    private val camThread = HandlerThread("bzmic-camera", Process.THREAD_PRIORITY_DISPLAY).apply { start() }
    private val cam = Handler(camThread.looper)
    private val encThread = HandlerThread("bzmic-encoder", Process.THREAD_PRIORITY_URGENT_DISPLAY).apply { start() }
    private val enc = Handler(encThread.looper)
    private val camExecutor = Executor { cam.post(it) }

    // ---- estado: só na thread "bzmic-camera"
    private var want: Request? = null
    private var camera: CameraCatalog.Camera? = null
    private var width = 0
    private var height = 0
    private var fps = 0
    private var kbps = 0
    private var torch = false
    private var device: CameraDevice? = null
    private var session: CameraCaptureSession? = null
    private var sessionTargets: List<Surface> = emptyList()
    @Volatile private var encoder: Encoder? = null
    private var gen = 0
    private var retries = 0
    private var previewTexture: SurfaceTexture? = null
    private var previewSurface: Surface? = null
    private var previewSurfaceOf: SurfaceTexture? = null
    private var previewBroken = false
    private var released = false
    /** A câmera foi tomada por outro app: volta sozinha assim que o Android avisar que ela está livre. */
    private var waitingAvailable = false
    private var failedAt = 0L
    /**
     * Número do último pedido de sessão. Recriar a sessão (ex.: a prévia aparece na tela logo que a
     * transmissão começa) fecha a anterior, mas o onConfigured dela ainda chega: sem este número,
     * ela era usada já fechada ("Session has been closed") e a câmera caía.
     */
    private var sessionReq = 0
    @Volatile var status = Status(Protocol.VIDEO_OFF, null, 0, 0, 0, 0, false, "")
        private set

    @Volatile private var deviceOrientation = 0

    /**
     * Avisos do Android de câmera livre (roda na thread "bzmic-camera"): quando o outro app solta
     * a câmera que o PC pediu, reabre na hora, sem esperar a próxima tentativa (nem depois de
     * esgotar as tentativas).
     */
    private val availability = object : CameraManager.AvailabilityCallback() {
        override fun onCameraAvailable(cameraId: String) {
            if (released || want == null || !waitingAvailable) return
            val c = camera ?: return
            if (cameraId != c.openId || device != null || encoder != null) return
            if (status.state != Protocol.VIDEO_ERROR) return
            // ignora o aviso causado pelo nosso próprio fechamento logo após a falha
            if (SystemClock.elapsedRealtime() - failedAt < 500) return
            Log.i("BezraMic", "vídeo: câmera ${c.openId} livre de novo, reabrindo")
            retries = 0
            startPipeline()
        }
    }

    init {
        runCatching { catalog.manager.registerAvailabilityCallback(availability, cam) }
            .onFailure { Log.w("BezraMic", "sem aviso de câmera livre: ${it.message}") }
    }

    // ------------------------------------------------------------- API (qualquer thread)

    /** Liga, troca ou (com `null`) desliga a câmera. Sempre responde com um [Status]. */
    fun apply(req: Request?) { cam.post { applyNow(req) } }

    /** Roda `block` na thread da câmera (consultas ao Camera2 fora da principal e da rede). */
    fun post(block: () -> Unit) { cam.post(block) }

    fun requestKeyframe() { enc.post { encoder?.requestKey() } }

    /** Ajuste fino de bitrate (controle de congestionamento): não muda o alvo. */
    fun setBitrateKbps(k: Int) { enc.post { encoder?.setBitrate(k) } }

    /** Giro do aparelho (0/90/180/270): muda a rotação informada ao PC sem reiniciar o codificador. */
    fun setDeviceOrientation(deg: Int) {
        if (deg == deviceOrientation) return
        deviceOrientation = deg
        cam.post { encoder?.let { it.rotation = rotationFor(it.camera) } }
    }

    /** Prévia na tela do celular (`null` = sem prévia). Reconfigura só a sessão da câmera. */
    fun setPreview(st: SurfaceTexture?) {
        cam.post {
            if (st === previewTexture) return@post
            previewTexture = st
            previewBroken = false
            if (device != null && encoder != null) createSession()
            else CameraPreview.engineUses(null)
        }
    }

    fun release() {
        cam.post {
            released = true
            want = null
            runCatching { catalog.manager.unregisterAvailabilityCallback(availability) }
            teardown()
            releasePreviewSurface()
            camThread.quitSafely()
            encThread.quitSafely()
        }
    }

    // ------------------------------------------------------------- controle

    private fun applyNow(req: Request?) {
        if (released) return
        if (req == null) {
            want = null
            teardown()
            emit(Protocol.VIDEO_OFF, "")
            return
        }
        want = req
        if (!catalog.hasPermission()) {
            teardown()
            emit(Protocol.VIDEO_ERROR, "Sem permissão de câmera: no celular, abra o Bezra Mic e toque em \"Permitir câmera\".", keepCamera = false)
            return
        }
        val c = (if (req.cameraId.isNotEmpty()) catalog.find(req.cameraId) else null) ?: catalog.cameras().firstOrNull()
        if (c == null) {
            teardown()
            emit(Protocol.VIDEO_ERROR, "Nenhuma câmera disponível neste celular.", keepCamera = false)
            return
        }
        val size = VideoMath.chooseSize(c.sizes, req.width, req.height) ?: return
        val f = VideoMath.chooseFps(req.fps, size.maxFps)
        val k = if (req.kbps > 0) req.kbps.coerceIn(200, 60_000) else VideoMath.autoKbps(size.width, size.height, f)
        val running = encoder != null && status.state != Protocol.VIDEO_ERROR
        if (running && camera?.id == c.id && width == size.width && height == size.height && fps == f) {
            // mesma câmera e formato: só bitrate/lanterna, sem reiniciar nada
            if (k != kbps) {
                kbps = k
                listener.onTargetKbps(k)
                setBitrateKbps(k)
            }
            if (req.torch != torch) {
                torch = req.torch
                startRepeating()
            }
            emit(status.state, status.message)
            return
        }
        camera = c
        width = size.width
        height = size.height
        fps = f
        kbps = k
        torch = req.torch
        retries = 0
        startPipeline()
    }

    /**
     * Cria o codificador e depois abre a câmera. (Abrir a câmera antes e criar o codificador dentro
     * do onOpened deixava a câmera ociosa por segundos em aparelhos lentos e a sessão fechava.)
     */
    private fun startPipeline() {
        teardown()
        waitingAvailable = false
        val c = camera ?: return
        val g = ++gen
        emit(Protocol.VIDEO_STARTING, "Abrindo ${c.label}…")
        if (startEncoder(c)) openCamera(c, g)
    }

    /** Câmera aberta: cria o codificador. `false` = falhou (o erro já foi avisado). */
    private fun startEncoder(c: CameraCatalog.Camera): Boolean {
        val e = try {
            Encoder.create(this, c, width, height, fps, kbps)
        } catch (t: Throwable) {
            Log.e("BezraMic", "codificador", t)
            null
        }
        if (e == null) {
            fail("O codificador de vídeo do celular não aceitou ${width}×$height a $fps fps. Tente uma resolução menor.", retry = false)
            return false
        }
        e.rotation = rotationFor(c)
        encoder = e
        listener.onTargetKbps(kbps)
        return true
    }

    @SuppressLint("MissingPermission") // conferida em applyNow (e de novo pelo próprio Android)
    private fun openCamera(c: CameraCatalog.Camera, g: Int) {
        try {
            catalog.manager.openCamera(c.openId, object : CameraDevice.StateCallback() {
                override fun onOpened(d: CameraDevice) {
                    if (g != gen || released) { runCatching { d.close() }; return }
                    device = d
                    createSession()
                }

                override fun onDisconnected(d: CameraDevice) {
                    runCatching { d.close() }
                    if (g == gen) lost("A câmera foi desconectada ou outro app passou a usá-la.", busy = true)
                }

                override fun onError(d: CameraDevice, error: Int) {
                    runCatching { d.close() }
                    if (g != gen) return
                    when (error) {
                        // bloqueio do aparelho: tentar de novo não adianta
                        CameraDevice.StateCallback.ERROR_CAMERA_DISABLED -> fail(cameraErrorText(error), retry = false)
                        CameraDevice.StateCallback.ERROR_CAMERA_IN_USE, CameraDevice.StateCallback.ERROR_MAX_CAMERAS_IN_USE ->
                            lost(cameraErrorText(error), busy = true)
                        else -> lost(cameraErrorText(error))
                    }
                }
            }, cam)
        } catch (e: SecurityException) {
            fail("O Android não deixou o Bezra Mic usar a câmera agora. Abra o app no celular e tente de novo.", retry = false)
        } catch (e: CameraAccessException) {
            when (e.reason) {
                CameraAccessException.CAMERA_DISABLED -> fail(accessErrorText(e), retry = false)
                CameraAccessException.CAMERA_IN_USE, CameraAccessException.MAX_CAMERAS_IN_USE, CameraAccessException.CAMERA_DISCONNECTED ->
                    lost(accessErrorText(e), busy = true)
                else -> lost(accessErrorText(e))
            }
        } catch (e: Exception) {
            lost("Não consegui abrir a câmera: ${e.javaClass.simpleName}: ${e.message}")
        }
    }

    private fun createSession() {
        val d = device ?: return
        val e = encoder ?: return
        val c = camera ?: return
        val g = gen
        val req = ++sessionReq
        val preview = if (previewBroken) null else previewSurfaceFor(c)
        val targets = listOfNotNull(e.surface, preview)
        val cb = object : CameraCaptureSession.StateCallback() {
            override fun onConfigured(s: CameraCaptureSession) {
                if (g != gen || device !== d || req != sessionReq) { runCatching { s.close() }; return }
                session = s
                sessionTargets = targets
                if (preview == null) {
                    runCatching { previewSurface?.release() }
                    previewSurface = null
                    previewSurfaceOf = null
                }
                CameraPreview.engineUses(if (preview != null) previewTexture else null)
                startRepeating()
            }

            override fun onConfigureFailed(s: CameraCaptureSession) {
                if (g != gen || req != sessionReq) return
                if (preview != null) {
                    // alguns aparelhos não aguentam as duas saídas: o PC vem primeiro, sem prévia
                    Log.w("BezraMic", "sessão com prévia recusada, seguindo sem prévia")
                    previewBroken = true
                    createSession()
                } else {
                    lost("A câmera recusou ${width}×$height a $fps fps neste celular.")
                }
            }
        }
        try {
            if (Build.VERSION.SDK_INT >= 28) {
                val outs = targets.map { s -> OutputConfiguration(s).apply { c.physicalId?.let { setPhysicalCameraId(it) } } }
                d.createCaptureSession(SessionConfiguration(SessionConfiguration.SESSION_REGULAR, outs, camExecutor, cb))
            } else {
                @Suppress("DEPRECATION")
                d.createCaptureSession(targets, cb, cam)
            }
        } catch (ex: Exception) {
            if (preview != null) { previewBroken = true; createSession(); return }
            lost("Não consegui configurar a câmera: ${ex.javaClass.simpleName}: ${ex.message}")
        }
    }

    private fun startRepeating() {
        val s = session ?: return
        val d = device ?: return
        val c = camera ?: return
        try {
            val b = d.createCaptureRequest(CameraDevice.TEMPLATE_RECORD)
            sessionTargets.forEach { b.addTarget(it) }
            VideoMath.chooseAeRange(c.aeRanges, fps)?.let { b.set(CaptureRequest.CONTROL_AE_TARGET_FPS_RANGE, Range(it.first, it.second)) }
            b.set(CaptureRequest.CONTROL_MODE, CameraMetadata.CONTROL_MODE_AUTO)
            if (c.afContinuousVideo) b.set(CaptureRequest.CONTROL_AF_MODE, CameraMetadata.CONTROL_AF_MODE_CONTINUOUS_VIDEO)
            if (c.stabilizationOff) b.set(CaptureRequest.CONTROL_VIDEO_STABILIZATION_MODE, CameraMetadata.CONTROL_VIDEO_STABILIZATION_MODE_OFF)
            if (c.torch) b.set(CaptureRequest.FLASH_MODE, if (torch) CameraMetadata.FLASH_MODE_TORCH else CameraMetadata.FLASH_MODE_OFF)
            s.setRepeatingRequest(b.build(), null, cam)
        } catch (e: Exception) {
            lost("A câmera parou de responder: ${e.javaClass.simpleName}: ${e.message}")
        }
    }

    /** Prévia: mesmo tamanho do vídeo se a tela aceitar, senão o menor com o mesmo formato. */
    private fun previewSurfaceFor(c: CameraCatalog.Camera): Surface? {
        val st = previewTexture ?: return null
        if (previewSurfaceOf === st) return previewSurface
        val aspect = width.toDouble() / height
        val sz = c.previewSizes.firstOrNull { it.width == width && it.height == height }
            ?: c.previewSizes.filter { abs(it.width.toDouble() / it.height - aspect) < 0.02 && it.width >= 320 && it.width <= 1920 }
                .minByOrNull { it.width * it.height }
            ?: return null
        return try {
            st.setDefaultBufferSize(sz.width, sz.height)
            previewSurface?.release()
            Surface(st).also { previewSurface = it; previewSurfaceOf = st }
        } catch (e: Exception) {
            null
        }
    }

    private fun releasePreviewSurface() {
        runCatching { previewSurface?.release() }
        previewSurface = null
        previewSurfaceOf = null
        CameraPreview.engineUses(null)
    }

    private fun teardown() {
        gen++
        runCatching { session?.close() }
        session = null
        sessionTargets = emptyList()
        runCatching { device?.close() }
        device = null
        encoder?.let { e ->
            encoder = null
            e.release()
        }
        CameraPreview.engineUses(null)
    }

    /**
     * Câmera caiu (outro app, desconectada, erro): avisa e tenta de novo a cada 3 s. Com `busy`
     * (outro app pegou a câmera), também reabre assim que o Android avisar que ela ficou livre.
     */
    private fun lost(msg: String, busy: Boolean = false) = fail(msg, retry = true, busy = busy)

    private fun fail(msg: String, retry: Boolean, busy: Boolean = false) {
        Log.w("BezraMic", "vídeo: $msg")
        teardown()
        waitingAvailable = busy && want != null
        failedAt = SystemClock.elapsedRealtime()
        emit(Protocol.VIDEO_ERROR, msg)
        if (retry && want != null && retries < MAX_RETRIES) {
            retries++
            val g = gen
            cam.postDelayed({ if (g == gen && want != null && !released) startPipeline() }, RETRY_MS)
        }
    }

    internal fun onFirstFrame(e: Encoder) {
        cam.post {
            if (encoder !== e) return@post
            retries = 0
            val c = camera ?: return@post
            emit(Protocol.VIDEO_STREAMING, c.label)
        }
    }

    internal fun onEncoderError(e: Encoder, t: Throwable) {
        cam.post {
            if (encoder !== e) return@post
            lost("O codificador de vídeo falhou (${t.javaClass.simpleName}). Reiniciando…")
        }
    }

    private fun emit(state: Int, message: String, keepCamera: Boolean = true) {
        val c = if (keepCamera) camera else null
        val s = if (state == Protocol.VIDEO_OFF) Status(state, null, 0, 0, 0, 0, false, message)
        else Status(state, c, if (c != null) width else 0, if (c != null) height else 0, if (c != null) fps else 0, kbps, torch, message)
        status = s
        listener.onStatus(s)
    }

    private fun rotationFor(c: CameraCatalog.Camera): Int {
        val dev = if (c.facing == Protocol.FACING_EXTERNAL) 0 else deviceOrientation
        return VideoMath.displayRotation(c.sensorOrientation, c.facing == Protocol.FACING_FRONT, dev)
    }

    private fun cameraErrorText(error: Int) = when (error) {
        CameraDevice.StateCallback.ERROR_CAMERA_IN_USE -> "A câmera está em uso por outro app."
        CameraDevice.StateCallback.ERROR_MAX_CAMERAS_IN_USE -> "Outro app está usando as câmeras do celular."
        CameraDevice.StateCallback.ERROR_CAMERA_DISABLED -> "A câmera está bloqueada neste celular (política do aparelho ou o app em segundo plano)."
        CameraDevice.StateCallback.ERROR_CAMERA_DEVICE -> "A câmera apresentou um erro. Tentando de novo…"
        CameraDevice.StateCallback.ERROR_CAMERA_SERVICE -> "O serviço de câmera do Android falhou. Tentando de novo…"
        else -> "Erro na câmera ($error)."
    }

    private fun accessErrorText(e: CameraAccessException) = when (e.reason) {
        CameraAccessException.CAMERA_IN_USE -> "A câmera está em uso por outro app."
        CameraAccessException.MAX_CAMERAS_IN_USE -> "Outro app está usando as câmeras do celular."
        CameraAccessException.CAMERA_DISABLED -> "A câmera está bloqueada neste celular (política do aparelho ou o app em segundo plano)."
        CameraAccessException.CAMERA_DISCONNECTED -> "A câmera foi desconectada."
        else -> "Não consegui abrir a câmera (${e.reason})."
    }

    // ------------------------------------------------------------- codificador

    /** Um codificador configurado; a saída roda na thread "bzmic-encoder". */
    internal class Encoder private constructor(
        private val engine: VideoEngine,
        val camera: CameraCatalog.Camera,
        val width: Int,
        val height: Int,
        val fps: Int,
    ) : MediaCodec.Callback() {
        lateinit var codec: MediaCodec
            private set
        lateinit var surface: Surface
            private set
        @Volatile var live = true
        @Volatile var rotation = 0
        private var csd: ByteArray? = null
        private var configRotation = -1
        private var seq = 0
        private var first = true
        private var lastKeyMs = 0L
        private var keyPending = false

        companion object {
            /** Chaves que algum codificador pode recusar, da que menos ajuda na latência à que mais ajuda. */
            private val OPTIONAL_KEYS = listOf(
                MediaFormat.KEY_OPERATING_RATE, MediaFormat.KEY_PRIORITY, "latency", "low-latency",
                MediaFormat.KEY_BITRATE_MODE, MediaFormat.KEY_PROFILE,
            )

            /** Tenta os codificadores (hardware primeiro) com configurações cada vez mais simples. */
            fun create(engine: VideoEngine, c: CameraCatalog.Camera, w: Int, h: Int, fps: Int, kbps: Int): Encoder? {
                val infos = Encoders.candidates()
                for (info in infos) {
                    val vc = runCatching { info.getCapabilitiesForType(MediaFormat.MIMETYPE_VIDEO_AVC) }.getOrNull() ?: continue
                    if (vc.videoCapabilities?.isSizeSupported(w, h) == false) continue
                    for (stage in 0..1) {
                        val e = Encoder(engine, c, w, h, fps)
                        if (e.configure(info.name, format(info, vc, w, h, fps, kbps, stage))) {
                            Log.i("BezraMic", "codificador ${info.name} (etapa $stage) ${w}x$h@$fps ${kbps}kb/s")
                            return e
                        }
                    }
                    // recusou: tira uma chave de cada vez para manter o máximo de baixa latência possível
                    // (cumulativo: do que menos importa para a latência ao que mais importa)
                    val skip = mutableSetOf<String>()
                    for (k in OPTIONAL_KEYS) {
                        skip += k
                        val e = Encoder(engine, c, w, h, fps)
                        if (e.configure(info.name, format(info, vc, w, h, fps, kbps, 1, skip))) {
                            Log.i("BezraMic", "codificador ${info.name} sem $skip ${w}x$h@$fps ${kbps}kb/s")
                            return e
                        }
                    }
                    val e = Encoder(engine, c, w, h, fps)
                    if (e.configure(info.name, format(info, vc, w, h, fps, kbps, 2))) {
                        Log.i("BezraMic", "codificador ${info.name} (mínimo) ${w}x$h@$fps ${kbps}kb/s")
                        return e
                    }
                }
                // reserva: o que o Android escolher para H.264
                val e = Encoder(engine, c, w, h, fps)
                return if (e.configure(null, baseFormat(w, h, fps, kbps))) e else null
            }

            private fun baseFormat(w: Int, h: Int, fps: Int, kbps: Int) = MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, w, h).apply {
                setInteger(MediaFormat.KEY_COLOR_FORMAT, MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface)
                setInteger(MediaFormat.KEY_BIT_RATE, kbps * 1000)
                setInteger(MediaFormat.KEY_FRAME_RATE, fps)
                setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 2)
            }

            /**
             * Etapa 0: tudo (inclusive chaves do fabricante e cabeçalho nos quadros-chave); 1: chaves
             * padrão de baixa latência; 2: o mínimo. Codificadores que não conhecem uma chave costumam ignorá-la,
             * mas alguns recusam a configuração inteira — daí as etapas.
             */
            private fun format(info: MediaCodecInfo, vc: MediaCodecInfo.CodecCapabilities, w: Int, h: Int, fps: Int, kbps: Int, stage: Int, skip: Set<String> = emptySet()): MediaFormat {
                val f = baseFormat(w, h, fps, kbps)
                fun put(k: String, v: Int) { if (k !in skip) f.setInteger(k, v) }
                if (stage >= 2) return f
                // CBR: tamanho de quadro estável (sem picos que atrasam a rede); VBR se não houver
                vc.encoderCapabilities?.let { ec ->
                    when {
                        ec.isBitrateModeSupported(MediaCodecInfo.EncoderCapabilities.BITRATE_MODE_CBR) ->
                            put(MediaFormat.KEY_BITRATE_MODE, MediaCodecInfo.EncoderCapabilities.BITRATE_MODE_CBR)
                        ec.isBitrateModeSupported(MediaCodecInfo.EncoderCapabilities.BITRATE_MODE_VBR) ->
                            put(MediaFormat.KEY_BITRATE_MODE, MediaCodecInfo.EncoderCapabilities.BITRATE_MODE_VBR)
                    }
                }
                val profiles = vc.profileLevels.map { it.profile }
                val constrained = 0x10000 // AVCProfileConstrainedBaseline (API 27)
                val profile = when {
                    // Constrained Baseline só na etapa 0: codificadores OMX costumam recusar o valor
                    // estendido; Baseline sem quadros B decodifica igual do lado do PC
                    stage == 0 && Build.VERSION.SDK_INT >= 27 && constrained in profiles -> constrained
                    MediaCodecInfo.CodecProfileLevel.AVCProfileBaseline in profiles -> MediaCodecInfo.CodecProfileLevel.AVCProfileBaseline
                    else -> null
                }
                if (profile != null && MediaFormat.KEY_PROFILE !in skip) {
                    // perfil sem nível é recusado pelo ACodec (erro -38): manda o maior nível suportado
                    val level = vc.profileLevels.filter { it.profile == profile }.maxOfOrNull { it.level }
                    if (level != null) {
                        f.setInteger(MediaFormat.KEY_PROFILE, profile)
                        f.setInteger(MediaFormat.KEY_LEVEL, level)
                    }
                }
                put(MediaFormat.KEY_PRIORITY, 0) // tempo real
                put(MediaFormat.KEY_OPERATING_RATE, fps)
                if (Build.VERSION.SDK_INT >= 29) {
                    put(MediaFormat.KEY_MAX_B_FRAMES, 0)
                    // SPS/PPS já vão na frente de todo quadro-chave por conta própria; esta chave só
                    // ajuda e é a que mais codificadores recusam (ACodec devolve -22), então fica na etapa 0
                    if (stage == 0) put(MediaFormat.KEY_PREPEND_HEADER_TO_SYNC_FRAMES, 1)
                }
                if (Build.VERSION.SDK_INT >= 30) {
                    // só se o codificador declarar suporte: os que não têm recusam a configuração inteira
                    if (vc.isFeatureSupported(MediaCodecInfo.CodecCapabilities.FEATURE_LowLatency)) put(MediaFormat.KEY_LOW_LATENCY, 1)
                    put(MediaFormat.KEY_LATENCY, 1)
                }
                if (stage == 0) {
                    val n = info.name.lowercase()
                    if (n.startsWith("c2.qti") || n.startsWith("omx.qcom")) put("vendor.qti-ext-enc-low-latency.enable", 1)
                }
                return f
            }
        }

        private fun configure(name: String?, fmt: MediaFormat): Boolean {
            val c = try {
                if (name != null) MediaCodec.createByCodecName(name) else MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_VIDEO_AVC)
            } catch (e: Exception) {
                return false
            }
            return try {
                c.setCallback(this, engine.enc)
                c.configure(fmt, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
                surface = c.createInputSurface()
                c.start()
                codec = c
                true
            } catch (e: Exception) {
                Log.w("BezraMic", "codificador ${name ?: "padrão"} recusou: ${e.javaClass.simpleName}: ${e.message}")
                runCatching { c.release() }
                false
            }
        }

        fun release() {
            live = false
            runCatching { codec.stop() }
            runCatching { codec.release() }
            runCatching { surface.release() }
        }

        /** Pedido de quadro-chave, no máximo um a cada 300 ms (pedidos no meio são agrupados). */
        fun requestKey() {
            if (!live) return
            val now = SystemClock.elapsedRealtime()
            val wait = 300 - (now - lastKeyMs)
            if (wait > 0) {
                if (!keyPending) {
                    keyPending = true
                    engine.enc.postDelayed({ keyPending = false; requestKey() }, wait)
                }
                return
            }
            lastKeyMs = now
            runCatching { codec.setParameters(Bundle().apply { putInt(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0) }) }
        }

        fun setBitrate(k: Int) {
            if (!live) return
            runCatching { codec.setParameters(Bundle().apply { putInt(MediaCodec.PARAMETER_KEY_VIDEO_BITRATE, k * 1000) }) }
        }

        override fun onInputBufferAvailable(c: MediaCodec, index: Int) = Unit // entrada pela Surface

        override fun onOutputFormatChanged(c: MediaCodec, format: MediaFormat) {
            // Codec2 também traz SPS/PPS no formato (csd-0/csd-1)
            val sps = format.getByteBuffer("csd-0") ?: return
            val pps = format.getByteBuffer("csd-1")
            val out = ByteArray(sps.remaining() + (pps?.remaining() ?: 0))
            sps.duplicate().get(out, 0, sps.remaining())
            pps?.duplicate()?.get(out, sps.remaining(), pps.remaining())
            setCsd(out)
        }

        private fun setCsd(b: ByteArray) {
            if (csd?.contentEquals(b) == true) return
            csd = b
            configRotation = -1 // manda VIDEO_CONFIG antes do próximo quadro
        }

        override fun onOutputBufferAvailable(c: MediaCodec, index: Int, info: MediaCodec.BufferInfo) {
            try {
                if (!live) return
                val buf = c.getOutputBuffer(index) ?: return
                if (info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG != 0) {
                    val b = ByteArray(info.size)
                    buf.position(info.offset)
                    buf.get(b)
                    setCsd(b)
                    return
                }
                if (info.size <= 0) return
                val key = info.flags and MediaCodec.BUFFER_FLAG_KEY_FRAME != 0
                if (csd == null && key) VideoMath.paramSets(buf, info.offset, info.size)?.let { setCsd(it) }
                val params = csd ?: return // sem SPS/PPS o PC não decodifica nada
                if (configRotation != rotation) {
                    configRotation = rotation
                    val mirror = camera.facing == Protocol.FACING_FRONT
                    engine.listener.onConfig(Protocol.videoConfig(width, height, configRotation, mirror, fps, params))
                    if (!key) { requestKey(); return } // o decodificador recomeça num quadro-chave
                }
                val prefix = if (key && !VideoMath.hasSpsBeforeSlice(buf, info.offset, info.size)) params else null
                buf.limit(info.offset + info.size)
                buf.position(info.offset)
                val pkt = Protocol.videoFrame(seq++, captureUs(info.presentationTimeUs), key, prefix, buf, info.size)
                engine.listener.onFrame(pkt, key)
                if (first) {
                    first = false
                    engine.onFirstFrame(this)
                }
            } catch (e: Exception) {
                if (live) Log.w("BezraMic", "saída do codificador: ${e.javaClass.simpleName}: ${e.message}")
            } finally {
                if (live) runCatching { c.releaseOutputBuffer(index, false) }
            }
        }

        override fun onError(c: MediaCodec, e: MediaCodec.CodecException) {
            if (live) engine.onEncoderError(this, e)
        }

        /**
         * Instante da captura no relógio do `CLOCK_REPLY` (elapsedRealtime, µs). O codificador herda
         * o carimbo do sensor: REALTIME já está nesse relógio; UNKNOWN costuma ser o monotônico
         * (sem o tempo dormindo), corrigido pela diferença atual entre os dois.
         */
        private fun captureUs(ptsUs: Long): Long {
            val nowUs = SystemClock.elapsedRealtimeNanos() / 1000
            val ts = if (camera.realtimeTimestamps) ptsUs
            else ptsUs + (SystemClock.elapsedRealtimeNanos() - System.nanoTime()) / 1000
            // carimbo absurdo (aparelho com relógio da câmera fora do padrão): usa a hora da saída
            return if (ts > nowUs + 1_000 || ts < nowUs - 2_000_000) nowUs else ts
        }
    }

    private companion object {
        const val RETRY_MS = 3_000L
        const val MAX_RETRIES = 40
    }
}
