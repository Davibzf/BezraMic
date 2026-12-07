package br.com.bezratech.mic.net

import org.junit.Assert.assertEquals
import org.junit.Assume.assumeTrue
import org.junit.Test
import java.io.File
import java.net.Inet4Address
import java.net.NetworkInterface
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.concurrent.TimeUnit
import kotlin.math.PI
import kotlin.math.sin

/**
 * Teste cruzado: o servidor REAL do app (MicServer/ClientSession) na JVM, gerando um tom,
 * e o cliente REAL do desktop (núcleo Rust, `examples/probe`) conectando nele.
 * Roda quando BEZRA_PROBE aponta para o binário da sonda (o CI faz isso).
 */
class CrossLanguageTest {

    private fun lanAddress(): String? = NetworkInterface.getNetworkInterfaces().asSequence()
        .filter { it.isUp && !it.isLoopback }
        .flatMap { it.inetAddresses.asSequence() }
        .firstOrNull { it is Inet4Address }?.hostAddress

    private fun runProbe(host: String, transport: String) {
        val probe = System.getenv("BEZRA_PROBE").orEmpty()
        assumeTrue("defina BEZRA_PROBE para rodar", probe.isNotEmpty() && File(probe).canExecute())

        val muted = java.util.concurrent.atomic.AtomicBoolean(false)
        var gen: Thread? = null
        val server = MicServer(
            deviceId = ByteArray(8) { 0x42 },
            name = { "Servidor Android (JVM)" },
            pin = { "482913" },
            redundancy = { true },
            listener = object : MicServer.Listener {
                override fun onClientConnected(session: ClientSession) {
                    session.sendControl(Protocol.state(false, 77, 0))
                    gen = Thread {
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
                                session.sendAudio(seq, if (muted.get()) null else pcm)
                                seq++
                            }
                            Thread.sleep(2)
                        }
                    }.apply { isDaemon = true; start() }
                }
                override fun onClientDisconnected(reason: String) {}
                override fun onMuteRequested(m: Boolean) {
                    // como o app: aplica e confirma o estado ao PC
                    muted.set(m)
                    server().active?.sendControl(Protocol.state(m, 77, 0))
                }
                override fun onAuthFailed(lockedSeconds: Int) {}
                override fun onServerError(message: String) = throw AssertionError(message)
            },
        )
        serverRef = server
        server.start()
        try {
            val secs = System.getenv("BEZRA_PROBE_SECS")?.toIntOrNull() ?: 3
            val p = ProcessBuilder(probe, "$host:${Protocol.TCP_PORT}", "482913", transport, secs.toString())
                .redirectErrorStream(true).start()
            val out = p.inputStream.bufferedReader().readText()
            p.waitFor(secs + 20L, TimeUnit.SECONDS)
            println("---- sonda Rust ($transport via $host) ----\n$out")
            assertEquals("a sonda Rust deveria validar o áudio:\n$out", 0, p.exitValue())

            // PIN errado é recusado
            val bad = ProcessBuilder(probe, "$host:${Protocol.TCP_PORT}", "000000", transport, "1").redirectErrorStream(true).start()
            val badOut = bad.inputStream.bufferedReader().readText()
            bad.waitFor(10, TimeUnit.SECONDS)
            println(badOut)
            assertEquals(2, bad.exitValue())
        } finally {
            server.stop()
            gen?.join(500)
        }
    }

    private var serverRef: MicServer? = null
    private fun server() = serverRef!!

    @Test fun rustClientOverUdp() = runProbe(lanAddress() ?: "127.0.0.1", "udp")

    @Test fun rustClientOverTcpLikeUsb() = runProbe("127.0.0.1", "tcp")
}
