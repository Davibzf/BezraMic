package br.com.bezratech.mic.video

import android.content.Context
import android.os.Handler
import android.os.Looper
import android.util.Log
import android.view.OrientationEventListener
import br.com.bezratech.mic.net.ClientSession
import br.com.bezratech.mic.net.Protocol
import br.com.bezratech.mic.net.VideoSender
import br.com.bezratech.mic.state.VideoUi

/**
 * Liga o [VideoEngine] à sessão do PC: responde MEDIA_QUERY/MEDIA_SET, manda VIDEO_STATUS a cada
 * mudança, encaminha os pacotes ao canal de vídeo e acompanha o giro do aparelho.
 * Métodos públicos: thread principal.
 */
class VideoController(ctx: Context, private val onUi: (VideoUi) -> Unit) : VideoEngine.Listener {

    val catalog = CameraCatalog(ctx.applicationContext)
    private val engine = VideoEngine(catalog, this)
    private val main = Handler(Looper.getMainLooper())
    @Volatile private var session: ClientSession? = null
    private var request: VideoEngine.Request? = null
    private var orientation = 0

    private val orientationListener = object : OrientationEventListener(ctx.applicationContext) {
        override fun onOrientationChanged(deg: Int) {
            val snapped = VideoMath.snapOrientation(if (deg == ORIENTATION_UNKNOWN) -1 else deg, orientation)
            if (snapped != orientation) {
                orientation = snapped
                engine.setDeviceOrientation(snapped)
            }
        }
    }

    private val hooks = object : VideoSender.Hooks {
        override fun requestKeyframe() = engine.requestKeyframe()
        override fun setBitrateKbps(kbps: Int) = engine.setBitrateKbps(kbps)
    }

    init {
        CameraPreview.observe { st -> engine.setPreview(st) }
        // aquece a lista de câmeras fora da thread principal: o MEDIA_QUERY do PC responde na hora
        engine.post { runCatching { catalog.cameras() } }
    }

    val videoActive get() = request != null

    fun bind(s: ClientSession) {
        session = s
        s.video.hooks = hooks
    }

    /** Sessão encerrada: libera a câmera. */
    fun unbind() {
        session?.video?.hooks = null
        session = null
        stop()
    }

    /** MEDIA_QUERY: a consulta às câmeras roda na thread da câmera. */
    fun sendCaps(s: ClientSession) {
        engine.post {
            val caps = runCatching { catalog.caps() }.getOrElse {
                Log.w("BezraMic", "MEDIA_CAPS: ${it.message}")
                Protocol.MediaCaps(catalog.hasPermission(), false, emptyList())
            }
            s.sendControl(Protocol.mediaCaps(caps))
        }
    }

    fun onMediaSet(m: Protocol.MediaSet) {
        if (m.video) start(VideoEngine.Request(m.cameraId, m.width, m.height, m.fps, m.kbps, m.torch)) else stop()
    }

    /** Atalho "trocar câmera" no celular: próxima câmera (prefere o outro lado), mesmo formato. */
    fun switchCamera() {
        val r = request ?: return
        engine.post {
            val cams = catalog.cameras()
            if (cams.size < 2) return@post
            val cur = cams.indexOfFirst { it.id == engine.status.cameraId }.coerceAtLeast(0)
            val curFacing = cams[cur].facing
            val next = (1 until cams.size).map { cams[(cur + it) % cams.size] }
                .firstOrNull { it.facing != curFacing } ?: cams[(cur + 1) % cams.size]
            main.post {
                val st = engine.status
                val nr = r.copy(cameraId = next.id, width = st.width.takeIf { it > 0 } ?: r.width, height = st.height.takeIf { it > 0 } ?: r.height)
                start(nr)
            }
        }
    }

    fun release() {
        CameraPreview.observe(null)
        orientationListener.disable()
        engine.release()
    }

    private fun start(r: VideoEngine.Request) {
        request = r
        if (orientationListener.canDetectOrientation()) orientationListener.enable()
        engine.apply(r)
    }

    private fun stop() {
        request = null
        orientationListener.disable()
        engine.apply(null)
    }

    // ------------------------------------------------------------- VideoEngine.Listener

    override fun onStatus(s: VideoEngine.Status) {
        session?.sendControl(Protocol.videoStatus(Protocol.VideoStatus(s.state, s.cameraId, s.width, s.height, s.fps, s.message)))
        val c = s.camera
        val ui = VideoUi(
            state = s.state,
            cameraId = s.cameraId,
            label = c?.label ?: "",
            width = s.width,
            height = s.height,
            fps = s.fps,
            message = s.message,
            sensorOrientation = c?.sensorOrientation ?: 90,
            front = c?.facing == Protocol.FACING_FRONT,
            torch = s.torch,
            canSwitch = catalog.cameras().size > 1,
        )
        main.post { onUi(ui) }
    }

    override fun onTargetKbps(kbps: Int) { session?.video?.setTargetKbps(kbps) }

    override fun onConfig(packet: ByteArray) { session?.video?.sendConfig(packet) }

    override fun onFrame(packet: ByteArray, key: Boolean) { session?.video?.sendFrame(packet, key) }
}
