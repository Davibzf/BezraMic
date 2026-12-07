package br.com.bezratech.mic.net

import android.os.Process
import android.util.Log
import java.io.OutputStream
import java.net.Socket
import java.util.concurrent.LinkedBlockingDeque
import java.util.concurrent.TimeUnit

/**
 * Saída de vídeo de uma sessão: guarda o último `VIDEO_CONFIG`, aplica a [VideoFlow] e escreve no
 * canal de vídeo autenticado (TCP 48652). O codificador nunca bloqueia: entrega o pacote e volta.
 * Um canal novo substitui o anterior (o PC reconectou o vídeo).
 */
class VideoSender(private val flow: VideoFlow = VideoFlow()) {

    /** Ganchos para o codificador (definidos pelo serviço). Chamados fora da thread do codificador. */
    interface Hooks {
        fun requestKeyframe()
        fun setBitrateKbps(kbps: Int)
    }

    @Volatile var hooks: Hooks? = null
    private val lock = Any()
    private var channel: Channel? = null
    private var lastConfig: ByteArray? = null
    @Volatile private var closed = false

    val sentFrames get() = flow.sent
    val droppedFrames get() = flow.dropped
    val connected get() = synchronized(lock) { channel?.alive == true }

    /** Novo canal de vídeo autenticado: manda a configuração atual e pede um quadro-chave. */
    fun attach(sock: Socket) {
        val old: Channel?
        val ch: Channel
        synchronized(lock) {
            if (closed) { runCatching { sock.close() }; return }
            old = channel
            ch = Channel(sock)
            channel = ch
            lastConfig?.let { ch.enqueue(it, flush = false) }
            flow.needKey()
        }
        old?.close()
        ch.start()
        Log.i("BezraMic", "canal de vídeo conectado (${sock.inetAddress?.hostAddress})")
        hooks?.requestKeyframe()
    }

    /** Alvo de bitrate do codificador atual (kb/s). */
    fun setTargetKbps(kbps: Int) = flow.reset(kbps)

    /** Codificador (re)iniciado: a configuração vai na frente de tudo e descarta o que era do anterior. */
    fun sendConfig(packet: ByteArray) {
        synchronized(lock) {
            lastConfig = packet
            flow.needKey()
            channel?.enqueue(packet, flush = true)
        }
    }

    fun sendFrame(packet: ByteArray, key: Boolean) {
        var d: VideoFlow.Decision? = null
        synchronized(lock) {
            val ch = channel ?: return
            if (!ch.alive) return
            d = flow.onFrame(ch.pending(), key).also { if (it.send) ch.enqueue(packet, it.flush) }
        }
        val dec = d ?: return
        if (dec.requestKey) hooks?.requestKeyframe()
        dec.newKbps?.let { k ->
            Log.i("BezraMic", "vídeo: rede lenta, bitrate → $k kb/s")
            hooks?.setBitrateKbps(k)
        }
    }

    /** O PC pediu um quadro-chave (KEYFRAME). */
    fun requestKeyframe() { hooks?.requestKeyframe() }

    fun close() {
        val ch = synchronized(lock) {
            closed = true
            channel.also { channel = null }
        }
        ch?.close()
    }

    private fun onWritten(ch: Channel, pendingAfter: Int) {
        val up = synchronized(lock) { if (channel === ch) flow.onSent(pendingAfter) else null } ?: return
        hooks?.setBitrateKbps(up)
    }

    private fun onBroken(ch: Channel) {
        synchronized(lock) { if (channel === ch) channel = null }
    }

    private inner class Channel(private val sock: Socket) {
        private val queue = LinkedBlockingDeque<ByteArray>()
        private val out: OutputStream = sock.getOutputStream()
        @Volatile var alive = true
        private val thread = Thread({ loop() }, "bzmic-video-send").apply { isDaemon = true }

        fun start() = thread.start()

        fun pending(): Int = queue.size

        /** Chamado com o `lock` do [VideoSender]: limpar e enfileirar não se misturam com outro produtor. */
        fun enqueue(p: ByteArray, flush: Boolean) {
            if (flush) queue.clear()
            queue.offerLast(p)
        }

        private fun loop() {
            Process.setThreadPriority(Process.THREAD_PRIORITY_DISPLAY)
            try {
                while (alive) {
                    val p = queue.pollFirst(500, TimeUnit.MILLISECONDS) ?: continue
                    out.write(p)
                    out.flush()
                    onWritten(this, pending())
                }
            } catch (e: Exception) {
                if (alive) Log.w("BezraMic", "canal de vídeo caiu: ${e.javaClass.simpleName}: ${e.message}")
            } finally {
                alive = false
                onBroken(this)
                runCatching { sock.close() }
            }
        }

        fun close() {
            alive = false
            queue.clear()
            runCatching { sock.close() }
        }
    }
}
