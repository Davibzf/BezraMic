package br.com.bezratech.mic.net

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.ByteArrayInputStream
import java.io.DataInputStream

/** Garante compatibilidade byte a byte com o núcleo Rust do desktop. */
class ProtocolTest {
    private fun hex(b: ByteArray) = b.joinToString("") { "%02x".format(it) }

    @Test fun hmacMatchesRustKnownVector() {
        val ns = ByteArray(16) { it.toByte() }
        val nc = ByteArray(16) { (0xF0 or it).toByte() }
        // mesmo vetor de desktop/core/src/auth.rs (known_vector)
        assertEquals("03418ebce5925342afcfdddc3b2ed71d96c15671c006e56c7c52c7a80454ed6a", hex(Protocol.clientMac("123456", ns, nc)))
        assertTrue(Protocol.verifyClient("123456", ns, nc, Protocol.clientMac("123456", ns, nc)))
        assertTrue(!Protocol.verifyClient("123457", ns, nc, Protocol.clientMac("123456", ns, nc)))
    }

    @Test fun helloLayout() {
        val f = Protocol.hello(ByteArray(8) { 7 }, ByteArray(16) { 9 }, "Pixel")
        // len = 1 tipo + 2 ver + 2 flags + 8 id + 16 nonce + 1 + 5 nome = 35
        assertEquals(35, Protocol.readU32(f, 0))
        assertEquals(Protocol.HELLO, f[4].toInt())
        assertEquals(1, f[5].toInt())
        assertEquals(5, f[4 + 1 + 2 + 2 + 8 + 16].toInt())
    }

    @Test fun authOkLayout() {
        val f = Protocol.authOk(ByteArray(32) { 1 }, 0x01020304, true)
        assertEquals(1 + 32 + 4 + 4 + 1 + 2 + 1 + 1, Protocol.readU32(f, 0))
        val r = Protocol.Reader(f, 5 + 32, f.size)
        assertEquals(0x01020304, r.u32())
        assertEquals(48000, r.u32())
        assertEquals(1, r.u8())
        assertEquals(480, r.u16())
        assertEquals(0, r.u8())
        assertEquals(1, r.u8())
    }

    @Test fun readFrameRoundTrip() {
        val pong = Protocol.pong(123456789L)
        val (frame, len) = Protocol.readFrame(DataInputStream(ByteArrayInputStream(pong)), ByteArray(4), ByteArray(64))
        assertEquals(9, len)
        assertEquals(Protocol.PONG, frame[0].toInt())
        assertEquals(123456789L, Protocol.Reader(frame, 1, len).u64())
    }

    @Test fun discoveryReplyLayout() {
        val r = Protocol.discoveryReply(ByteArray(8) { 3 }, "Moto", busy = true)
        assertArrayEquals("BZD!".toByteArray(), r.copyOfRange(0, 4))
        assertEquals(48650, (r[6].toInt() and 0xFF) or ((r[7].toInt() and 0xFF) shl 8))
        assertEquals(1, r[8].toInt())
        assertEquals(4, r[17].toInt())
    }

    @Test fun utf8TruncationKeepsWholeChars() {
        val s = "ção".repeat(100)
        val b = Protocol.truncateUtf8(s, 255)
        assertTrue(b.size <= 255)
        String(b, Charsets.UTF_8).forEach { assertTrue(it != '�') }
    }
}
