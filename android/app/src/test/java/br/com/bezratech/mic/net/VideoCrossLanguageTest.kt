package br.com.bezratech.mic.net

import org.junit.Assert.assertEquals
import org.junit.Assume.assumeTrue
import org.junit.Test
import java.io.File
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.math.PI
import kotlin.math.sin

/**
 * Teste cruzado do vídeo: o servidor REAL do app na JVM, com um codificador falso (VIDEO_CONFIG +
 * VIDEO_FRAME a 30 fps, quadro-chave a cada 1 s ou quando pedido), e a sonda de vídeo do desktop
 * (Rust) conectando por TCP como no cabo USB. Roda quando BEZRA_VIDEO_PROBE aponta para a sonda.
 */
class VideoCrossLanguageTest {

    @Test fun rustVideoProbeOverTcp() {
        val probe = System.getenv("BEZRA_VIDEO_PROBE").orEmpty()
        assumeTrue("defina BEZRA_VIDEO_PROBE para rodar", probe.isNotEmpty() && File(probe).canExecute())

        val threads = mutableListOf<Thread>()
        val server = MicServer(
            deviceId = ByteArray(8) { 0x42 },
            name = { "Servidor Android (JVM)" },
            pin = { "482913" },
            redundancy = { false },
            capabilities = { Protocol.CAP_VIDEO },
            clockUs = { System.nanoTime() / 1000 },
            listener = object : MicServer.Listener {
                override fun onClientConnected(session: ClientSession) {
                    threads += tone(session)
                    threads += fakeEncoder(session)
                }
                override fun onClientDisconnected(reason: String) {}
                override fun onMuteRequested(muted: Boolean) {}
                override fun onAuthFailed(lockedSeconds: Int) {}
                override fun onServerError(message: String) = throw AssertionError(message)
                override fun onMediaQuery(session: ClientSession) {
                    session.sendControl(Protocol.mediaCaps(Protocol.MediaCaps(true, true, listOf(
                        Protocol.CameraCap("0", Protocol.FACING_BACK, "Traseira · principal", true, listOf(Protocol.SizeCap(640, 480, 30), Protocol.SizeCap(1280, 720, 30))),
                        Protocol.CameraCap("1", Protocol.FACING_FRONT, "Frontal", false, listOf(Protocol.SizeCap(640, 480, 30))),
                    ))))
                }
                override fun onMediaSet(session: ClientSession, set: Protocol.MediaSet) {
                    val st = if (set.video) Protocol.VIDEO_STREAMING else Protocol.VIDEO_OFF
                    session.sendControl(Protocol.videoStatus(Protocol.VideoStatus(st, if (set.video) "0" else "", 640, 480, 30, "")))
                }
            },
        )
        server.start()
        try {
            val p = ProcessBuilder(probe, "127.0.0.1:${Protocol.TCP_PORT}", "482913", "tcp", "3", "--no-decode")
                .redirectErrorStream(true).start()
            val out = p.inputStream.bufferedReader().readText()
            p.waitFor(40, TimeUnit.SECONDS)
            println("---- sonda de vídeo Rust ----\n$out")
            assertEquals("a sonda Rust deveria validar o vídeo:\n$out", 0, p.exitValue())
        } finally {
            server.stop()
            threads.forEach { it.join(500) }
        }
    }

    private fun tone(session: ClientSession) = Thread {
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
                    bb.putShort((sin(2 * PI * 440 * t) * 12000).toInt().toShort())
                }
                session.sendAudio(seq, pcm)
                seq++
            }
            Thread.sleep(2)
        }
    }.apply { isDaemon = true; start() }

    /** "Codificador" que emite unidades de acesso Annex B plausíveis (sem decodificação real). */
    private fun fakeEncoder(session: ClientSession): Thread {
        val wantKey = AtomicBoolean(true)
        session.video.hooks = object : VideoSender.Hooks {
            override fun requestKeyframe() = wantKey.set(true)
            override fun setBitrateKbps(kbps: Int) {}
        }
        val sps = byteArrayOf(0, 0, 0, 1, 0x67, 0x42, 0xC0.toByte(), 0x1E, 0x8C.toByte(), 0x8D.toByte(), 0x40, 0x50, 0x1E, 0xD0.toByte(), 0x0F, 0x08, 0x84.toByte(), 0x6A)
        val pps = byteArrayOf(0, 0, 0, 1, 0x68, 0xCE.toByte(), 0x3C, 0x80.toByte())
        val params = sps + pps
        session.video.setTargetKbps(2000)
        session.video.sendConfig(Protocol.videoConfig(640, 480, 90, mirror = false, fps = 30, spsPps = params))
        return Thread {
            var seq = 0
            val t0 = System.nanoTime()
            while (!session.closed) {
                val key = wantKey.getAndSet(false) || seq % 30 == 0
                val body = ByteArray(if (key) 6000 else 1200) { (it * 31 + seq).toByte() }
                body[0] = 0; body[1] = 0; body[2] = 0; body[3] = 1
                body[4] = if (key) 0x65 else 0x41
                for (i in 5 until body.size) if (body[i].toInt() == 0) body[i] = 1 // sem códigos de início falsos
                val pkt = Protocol.videoFrame(seq, System.nanoTime() / 1000, key, if (key) params else null, ByteBuffer.wrap(body), body.size)
                session.video.sendFrame(pkt, key)
                seq++
                val next = t0 + seq * 33_333_333L
                val sleep = (next - System.nanoTime()) / 1_000_000
                if (sleep > 0) Thread.sleep(sleep)
            }
        }.apply { isDaemon = true; start() }
    }
}
