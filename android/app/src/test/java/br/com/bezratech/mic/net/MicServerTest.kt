package br.com.bezratech.mic.net

import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import java.io.DataInputStream
import java.io.EOFException
import java.io.IOException
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.Socket

/** Servidor real na JVM (loopback): autenticação, bloqueio e entradas hostis antes do PIN. */
class MicServerTest {
    private val pin = "482913"
    private lateinit var server: MicServer
    @Volatile private var connected = 0

    @Before fun setUp() {
        server = MicServer(
            deviceId = ByteArray(8) { 1 },
            name = { "Teste" },
            pin = { pin },
            redundancy = { false },
            listener = object : MicServer.Listener {
                override fun onClientConnected(session: ClientSession) { connected++ }
                override fun onClientDisconnected(reason: String) {}
                override fun onMuteRequested(muted: Boolean) {}
                override fun onAuthFailed(lockedSeconds: Int) {}
                override fun onServerError(message: String) = throw AssertionError(message)
            },
        )
        server.start()
    }

    @After fun tearDown() = server.stop()

    private fun connect() = Socket().apply {
        connect(InetSocketAddress(InetAddress.getLoopbackAddress(), Protocol.TCP_PORT), 2000)
        soTimeout = 3000
    }

    /** Lê o HELLO e devolve o nonce do celular. */
    private fun hello(input: DataInputStream): ByteArray {
        val (f, len) = Protocol.readFrame(input, ByteArray(4), ByteArray(1024))
        assertEquals(Protocol.HELLO, f[0].toInt())
        return Protocol.Reader(f, 1 + 2 + 2 + 8, len).bytes(16)
    }

    private fun auth(tryPin: String): Pair<Int, Socket> {
        val s = connect()
        val input = DataInputStream(s.getInputStream())
        val ns = hello(input)
        val nc = ByteArray(16) { 5 }
        s.getOutputStream().write(
            Protocol.Writer(Protocol.AUTH, 128).u16(Protocol.VERSION).bytes(nc)
                .bytes(Protocol.clientMac(tryPin, ns, nc)).u8(Protocol.TRANSPORT_TCP).str8("PC").finish()
        )
        val (f, _) = Protocol.readFrame(input, ByteArray(4), ByteArray(1024))
        return (f[0].toInt() and 0xFF) to s
    }

    @Test fun correctPinAuthenticates() {
        val (type, s) = auth(pin)
        assertEquals(Protocol.AUTH_OK, type)
        s.close()
    }

    @Test fun lockoutAfterFiveWrongPinsBlocksEvenTheRightOne() {
        repeat(4) { val (t, s) = auth("000000"); assertEquals(Protocol.AUTH_FAIL, t); s.close() }
        val (t5, s5) = auth("000000"); assertEquals(Protocol.AUTH_FAIL, t5); s5.close()
        // bloqueado: nem o PIN certo entra
        val s = connect()
        val input = DataInputStream(s.getInputStream())
        val ns = hello(input)
        val nc = ByteArray(16)
        s.getOutputStream().write(
            Protocol.Writer(Protocol.AUTH, 128).u16(Protocol.VERSION).bytes(nc)
                .bytes(Protocol.clientMac(pin, ns, nc)).u8(Protocol.TRANSPORT_TCP).str8("PC").finish()
        )
        val (f, len) = Protocol.readFrame(input, ByteArray(4), ByteArray(1024))
        assertEquals(Protocol.AUTH_FAIL, f[0].toInt())
        assertEquals(Protocol.FAIL_LOCKED, Protocol.Reader(f, 1, len).u8())
        s.close()
        assertEquals(0, connected)
    }

    @Test fun oversizedFrameBeforeAuthIsRejected() {
        val s = connect()
        val input = DataInputStream(s.getInputStream())
        hello(input)
        val header = ByteArray(4); Protocol.writeU32(header, 0, 60_000) // < MAX_FRAME, > MAX_AUTH_FRAME
        s.getOutputStream().write(header)
        assertTrue("o celular deve fechar a conexão", closedByPeer(s))
    }

    @Test fun pendingHandshakesAreBounded() {
        val idle = List(MicServer.MAX_PENDING_HANDSHAKES) { connect().also { hello(DataInputStream(it.getInputStream())) } }
        // vagas esgotadas: a próxima conexão é fechada sem HELLO
        val extra = connect()
        assertTrue(closedByPeer(extra))
        idle.forEach { it.close() }
        Thread.sleep(200)
        // vagas devolvidas
        val (t, s) = auth(pin)
        assertEquals(Protocol.AUTH_OK, t)
        s.close()
    }

    private fun closedByPeer(s: Socket): Boolean = try {
        val r = s.getInputStream().read()
        r < 0
    } catch (e: EOFException) { true } catch (e: IOException) {
        e !is java.net.SocketTimeoutException
    } finally { s.close() }

    @Test fun localPeerFilter() {
        fun ip(s: String) = InetAddress.getByName(s)
        listOf("127.0.0.1", "192.168.0.10", "10.1.2.3", "172.20.0.1", "169.254.1.1", "100.100.1.1", "::1", "fe80::1", "fd12::1")
            .forEach { assertTrue(it, Protocol.isLocalPeer(ip(it))) }
        listOf("8.8.8.8", "100.128.0.1", "2001:db8::1", "200.1.2.3")
            .forEach { assertFalse(it, Protocol.isLocalPeer(ip(it))) }
    }

    @Test fun samePrefixMasks() {
        val a = byteArrayOf(192.toByte(), 0, 2, 2)
        assertTrue(Protocol.samePrefix(a, byteArrayOf(192.toByte(), 0, 2, 200.toByte()), 24))
        assertFalse(Protocol.samePrefix(a, byteArrayOf(192.toByte(), 0, 3, 2), 24))
        assertTrue(Protocol.samePrefix(a, byteArrayOf(192.toByte(), 0, 3, 2), 22))
        assertFalse(Protocol.samePrefix(a, byteArrayOf(8, 8, 8, 8), 8))
    }
}
