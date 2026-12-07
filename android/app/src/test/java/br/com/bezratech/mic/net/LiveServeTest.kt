package br.com.bezratech.mic.net

import org.junit.Assume.assumeTrue
import org.junit.Test
import java.io.File
import java.nio.ByteBuffer
import java.nio.ByteOrder
import kotlin.math.PI
import kotlin.math.sin

/**
 * Ferramenta de diagnóstico (não roda no CI): sobe o servidor REAL do app por N segundos
 * (BEZRA_SERVE_SECS) para conectar o app de PC de verdade nele. Registra conexões e quedas
 * em BEZRA_SERVE_LOG.
 */
class LiveServeTest {
    @Test
    fun serve() {
        val secs = System.getenv("BEZRA_SERVE_SECS")?.toIntOrNull() ?: 0
        assumeTrue(secs > 0)
        val log = File(System.getenv("BEZRA_SERVE_LOG") ?: "/tmp/bezra-serve.log")
        fun note(s: String) = log.appendText("${System.currentTimeMillis()} $s\n")
        var server: MicServer? = null
        server = MicServer(
            deviceId = ByteArray(8) { 0x42 },
            name = { "Celular de teste" },
            pin = { "482913" },
            redundancy = { true },
            listener = object : MicServer.Listener {
                override fun onClientConnected(session: ClientSession) {
                    note("CONECTOU ${session.clientName} transporte=${session.transport}")
                    session.sendControl(Protocol.state(false, 77, 0))
                    Thread {
                        val pcm = ByteArray(Protocol.FRAME_BYTES)
                        val bb = ByteBuffer.wrap(pcm).order(ByteOrder.LITTLE_ENDIAN)
                        var seq = 0
                        val t0 = System.nanoTime()
                        while (!session.closed) {
                            val due = ((System.nanoTime() - t0) / 10_000_000L).toInt()
                            while (seq <= due) {
                                bb.clear()
                                for (i in 0 until Protocol.FRAME_SAMPLES) {
                                    val t = (seq * Protocol.FRAME_SAMPLES + i).toDouble() / Protocol.SAMPLE_RATE
                                    bb.putShort((sin(2 * PI * 440 * t) * 8000).toInt().toShort())
                                }
                                session.sendAudio(seq, pcm)
                                seq++
                            }
                            Thread.sleep(2)
                        }
                    }.apply { isDaemon = true; start() }
                }
                override fun onClientDisconnected(reason: String) = note("CAIU: $reason")
                override fun onMuteRequested(muted: Boolean) { server?.active?.sendControl(Protocol.state(muted, 77, 0)) }
                override fun onAuthFailed(lockedSeconds: Int) = note("PIN ERRADO")
                override fun onServerError(message: String) = note("ERRO: $message")
            },
        )
        server.start()
        note("SERVIDOR NO AR")
        Thread.sleep(secs * 1000L)
        server.stop()
    }
}
