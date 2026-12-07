package br.com.bezratech.mic.net

import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import java.io.DataInputStream
import java.io.EOFException
import java.io.IOException
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.Socket
import java.nio.ByteBuffer
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger

/**
 * Canal de vídeo (TCP 48652) no servidor real, na JVM: autenticação pelo mac_v da sessão ativa,
 * substituição do canal e mensagens de controle novas. A "câmera" é uma fonte falsa de pacotes.
 */
class VideoChannelTest {
    private val pin = "482913"
    private lateinit var server: MicServer
    @Volatile private var session: ClientSession? = null
    private val mediaSets = LinkedBlockingQueue<Protocol.MediaSet>()
    private val queries = AtomicInteger()
    private val keyRequests = AtomicInteger()

    @Before fun setUp() {
        server = MicServer(
            deviceId = ByteArray(8) { 1 },
            name = { "Teste" },
            pin = { pin },
            redundancy = { false },
            listener = object : MicServer.Listener {
                override fun onClientConnected(session: ClientSession) {
                    session.video.hooks = object : VideoSender.Hooks {
                        override fun requestKeyframe() { keyRequests.incrementAndGet() }
                        override fun setBitrateKbps(kbps: Int) {}
                    }
                    this@VideoChannelTest.session = session
                }
                override fun onClientDisconnected(reason: String) {}
                override fun onMuteRequested(muted: Boolean) {}
                override fun onAuthFailed(lockedSeconds: Int) {}
                override fun onServerError(message: String) = throw AssertionError(message)
                override fun onMediaQuery(session: ClientSession) { queries.incrementAndGet() }
                override fun onMediaSet(session: ClientSession, set: Protocol.MediaSet) { mediaSets.add(set) }
            },
            capabilities = { Protocol.CAP_VIDEO },
            clockUs = { 123_456_789L },
        )
        server.start()
    }

    @After fun tearDown() = server.stop()

    private class Control(val sock: Socket, val input: DataInputStream, val nonceCel: ByteArray, val noncePc: ByteArray, val sessionId: Int, val helloFlags: Int)

    private fun control(): Control {
        val s = Socket().apply {
            connect(InetSocketAddress(InetAddress.getLoopbackAddress(), Protocol.TCP_PORT), 2000)
            soTimeout = 3000
        }
        val input = DataInputStream(s.getInputStream())
        val (h, hl) = Protocol.readFrame(input, ByteArray(4), ByteArray(1024))
        assertEquals(Protocol.HELLO, h[0].toInt())
        val hr = Protocol.Reader(h, 1, hl)
        hr.u16()
        val flags = hr.u16()
        hr.bytes(8)
        val ns = hr.bytes(16)
        val nc = ByteArray(16) { 9 }
        s.getOutputStream().write(
            Protocol.Writer(Protocol.AUTH, 128).u16(Protocol.VERSION).bytes(nc)
                .bytes(Protocol.clientMac(pin, ns, nc)).u8(Protocol.TRANSPORT_TCP).str8("PC").finish()
        )
        val (f, len) = Protocol.readFrame(input, ByteArray(4), ByteArray(1024))
        assertEquals(Protocol.AUTH_OK, f[0].toInt() and 0xFF)
        val sid = Protocol.Reader(f, 1 + 32, len).u32()
        waitFor { session?.sessionId == sid }
        return Control(s, input, ns, nc, sid, flags)
    }

    private fun video(sessionId: Int, mac: ByteArray): Socket = Socket().apply {
        connect(InetSocketAddress(InetAddress.getLoopbackAddress(), Protocol.VIDEO_PORT), 2000)
        soTimeout = 3000
        getOutputStream().write(Protocol.videoHello(sessionId, mac))
    }

    private fun goodVideo(c: Control) = video(c.sessionId, Protocol.videoMac(pin, c.nonceCel, c.noncePc, c.sessionId))

    private fun waitFor(ms: Long = 3000, cond: () -> Boolean) {
        val end = System.currentTimeMillis() + ms
        while (!cond()) {
            if (System.currentTimeMillis() > end) throw AssertionError("tempo esgotado")
            Thread.sleep(10)
        }
    }

    private fun closedByPeer(s: Socket): Boolean = try {
        s.getInputStream().read() < 0
    } catch (e: EOFException) { true } catch (e: IOException) {
        e !is java.net.SocketTimeoutException
    } finally { s.close() }

    private val config = Protocol.videoConfig(640, 480, 90, mirror = false, fps = 30, spsPps = byteArrayOf(0, 0, 0, 1, 0x67, 0, 0, 0, 1, 0x68))
    private fun frame(seq: Int, key: Boolean) =
        Protocol.videoFrame(seq, 1000L * seq, key, null, ByteBuffer.wrap(byteArrayOf(0, 0, 0, 1, if (key) 0x65 else 0x41, seq.toByte())), 6)

    private fun readVideo(input: DataInputStream) = Protocol.readFrame(input, ByteArray(4), ByteArray(1024), Protocol.MAX_VIDEO_FRAME)

    @Test fun helloAdvertisesVideo() {
        val c = control()
        assertEquals(Protocol.CAP_VIDEO, c.helloFlags)
        c.sock.close()
    }

    @Test fun goodMacIsAcceptedAndReceivesConfigThenFrames() {
        val c = control()
        val sess = session!!
        sess.video.sendConfig(config) // antes do canal: guardado e enviado ao conectar
        val v = goodVideo(c)
        waitFor { sess.video.connected }
        waitFor { keyRequests.get() >= 1 } // canal novo pede quadro-chave
        sess.video.sendFrame(frame(0, key = false), key = false) // sem referência ainda: descartado
        sess.video.sendFrame(frame(1, key = true), key = true)
        sess.video.sendFrame(frame(2, key = false), key = false)
        val input = DataInputStream(v.getInputStream())
        val (f0, l0) = readVideo(input)
        assertEquals(Protocol.VIDEO_CONFIG, f0[0].toInt())
        assertArrayEquals(config.copyOfRange(4, config.size), f0.copyOfRange(0, l0))
        val (f1, l1) = readVideo(input)
        assertEquals(Protocol.VIDEO_FRAME, f1[0].toInt())
        val r1 = Protocol.Reader(f1, 1, l1)
        assertEquals(1, r1.u32())
        assertEquals(1000L, r1.u64())
        assertEquals(Protocol.VFRAME_KEY, r1.u8())
        val (f2, l2) = readVideo(input)
        assertEquals(2, Protocol.Reader(f2, 1, l2).u32())
        assertEquals(1L, sess.video.droppedFrames)
        v.close()
        c.sock.close()
    }

    @Test fun badMacIsClosedWithoutAnswer() {
        val c = control()
        val v = video(c.sessionId, Protocol.videoMac("000000", c.nonceCel, c.noncePc, c.sessionId))
        assertTrue(closedByPeer(v))
        assertFalse(session!!.video.connected)
        c.sock.close()
    }

    @Test fun wrongSessionIsClosed() {
        val c = control()
        val other = c.sessionId xor 0x55
        val v = video(other, Protocol.videoMac(pin, c.nonceCel, c.noncePc, other))
        assertTrue(closedByPeer(v))
        assertFalse(session!!.video.connected)
        c.sock.close()
    }

    @Test fun garbageAndSilenceAreClosed() {
        val c = control()
        val g = Socket().apply {
            connect(InetSocketAddress(InetAddress.getLoopbackAddress(), Protocol.VIDEO_PORT), 2000)
            soTimeout = 3000
            getOutputStream().write(ByteArray(40) { 0x41 })
        }
        assertTrue(closedByPeer(g))
        // sem sessão ativa, nem o mac certo entra
        c.sock.close()
        waitFor { server.active == null }
        val v = video(c.sessionId, Protocol.videoMac(pin, c.nonceCel, c.noncePc, c.sessionId))
        assertTrue(closedByPeer(v))
    }

    @Test fun newChannelReplacesOld() {
        val c = control()
        val sess = session!!
        val a = goodVideo(c)
        waitFor { sess.video.connected }
        val b = goodVideo(c)
        assertTrue("o canal antigo deve ser fechado", closedByPeer(a))
        waitFor { sess.video.connected }
        sess.video.sendConfig(config)
        val (f, _) = readVideo(DataInputStream(b.getInputStream()))
        assertEquals(Protocol.VIDEO_CONFIG, f[0].toInt())
        b.close()
        c.sock.close()
    }

    @Test fun clockMediaQueryMediaSetAndKeyframe() {
        val c = control()
        val out = c.sock.getOutputStream()
        out.write(Protocol.clock(42L))
        out.write(Protocol.mediaQuery())
        out.write(Protocol.mediaSet(Protocol.MediaSet(Protocol.MEDIA_VIDEO, "1", 1280, 720, 30, 0, 0)))
        out.write(Protocol.Writer(Protocol.MEDIA_SET, 4).u8(3).u8(200).finish()) // malformado: ignorado
        out.write(Protocol.keyframe())
        out.write(Protocol.Writer(0x7E, 4).u8(1).finish()) // tipo desconhecido: ignorado
        out.flush()
        var reply: Pair<Long, Long>? = null
        while (reply == null) {
            val (f, len) = Protocol.readFrame(c.input, ByteArray(4), ByteArray(1024))
            if (f[0].toInt() == Protocol.CLOCK_REPLY) Protocol.Reader(f, 1, len).let { reply = it.u64() to it.u64() }
        }
        assertEquals(42L to 123_456_789L, reply)
        val set = mediaSets.poll(2, TimeUnit.SECONDS)
        assertNotNull(set)
        assertEquals(Protocol.MediaSet(2, "1", 1280, 720, 30, 0, 0), set)
        waitFor { queries.get() == 1 && keyRequests.get() == 1 }
        // a sessão segue viva
        out.write(Protocol.Writer(Protocol.PING).u64(7).finish())
        var pong = false
        while (!pong) {
            val (f, _) = Protocol.readFrame(c.input, ByteArray(4), ByteArray(1024))
            pong = f[0].toInt() == Protocol.PONG
        }
        assertTrue(mediaSets.isEmpty())
        c.sock.close()
    }
}
