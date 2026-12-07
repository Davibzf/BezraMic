package br.com.bezratech.mic.net

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.ByteArrayInputStream
import java.io.DataInputStream
import java.io.EOFException
import java.nio.ByteBuffer

/** Mensagens de câmera (desde 1.3.0): vetores byte a byte, iguais aos do núcleo Rust. */
class VideoProtocolTest {
    private fun hex(b: ByteArray) = b.joinToString("") { "%02x".format(it) }
    private fun unhex(s: String) = s.replace(" ", "").chunked(2).map { it.toInt(16).toByte() }.toByteArray()

    /** Vetor cruzado: o teste do lado Rust confere o mesmo valor. */
    @Test fun videoMacKnownVector() {
        val mac = Protocol.videoMac("482913", ByteArray(16) { 0x11 }, ByteArray(16) { 0x22 }, 0x01020304)
        assertEquals("1bf7025b804c4baf9b805401303bdbd6e209d8dfdbbed24c83c19cca4903b74e", hex(mac))
        // PIN com espaços nas pontas vale o mesmo (como no handshake)
        assertArrayEquals(mac, Protocol.videoMac(" 482913 ", ByteArray(16) { 0x11 }, ByteArray(16) { 0x22 }, 0x01020304))
        // sessão faz parte da prova
        assertFalse(mac.contentEquals(Protocol.videoMac("482913", ByteArray(16) { 0x11 }, ByteArray(16) { 0x22 }, 0x01020305)))
    }

    @Test fun videoHelloLayout() {
        val h = Protocol.videoHello(0x01020304, ByteArray(32) { 0x7F })
        assertEquals(40, h.size)
        assertEquals("42 5a 56 31 04 03 02 01".replace(" ", ""), hex(h.copyOfRange(0, 8)))
        assertTrue(h.copyOfRange(8, 40).all { it == 0x7F.toByte() })
    }

    @Test fun helloAndDiscoveryAdvertiseVideo() {
        val f = Protocol.hello(ByteArray(8), ByteArray(16), "P", Protocol.CAP_VIDEO)
        assertEquals(1, Protocol.Reader(f, 5 + 2, f.size).u16())
        val old = Protocol.hello(ByteArray(8), ByteArray(16), "P")
        assertEquals(0, Protocol.Reader(old, 5 + 2, old.size).u16())
        assertEquals(0x02, Protocol.discoveryReply(ByteArray(8), "x", busy = false, video = true)[8].toInt())
        assertEquals(0x03, Protocol.discoveryReply(ByteArray(8), "x", busy = true, video = true)[8].toInt())
        assertEquals(0x01, Protocol.discoveryReply(ByteArray(8), "x", busy = true)[8].toInt())
    }

    @Test fun emptyMessages() {
        assertEquals("0100000040", hex(Protocol.mediaQuery()))
        assertEquals("0100000044", hex(Protocol.keyframe()))
    }

    @Test fun mediaSetVector() {
        val m = Protocol.MediaSet(3, "0", 1280, 720, 30, 0, 1)
        val f = Protocol.mediaSet(m)
        assertEquals("0c000000" + "42" + "03" + "0130" + "0005" + "d002" + "1e" + "0000" + "01", hex(f))
        val (frame, len) = Protocol.readFrame(DataInputStream(ByteArrayInputStream(f)), ByteArray(4), ByteArray(64))
        val p = Protocol.parseMediaSet(frame, len)
        assertEquals(m, p)
        assertTrue(p.audio && p.video && p.torch)
        val camOnly = Protocol.parseMediaSet(unhex("42 02 03 303a32 8007 3804 3c e803 00"), 14)
        assertEquals(Protocol.MediaSet(2, "0:2", 1920, 1080, 60, 1000, 0), camOnly)
        assertFalse(camOnly.audio)
        assertFalse(camOnly.torch)
    }

    @Test(expected = EOFException::class)
    fun truncatedMediaSetIsRejected() {
        val f = Protocol.mediaSet(Protocol.MediaSet(3, "front", 640, 480, 30, 0, 0))
        Protocol.parseMediaSet(f.copyOfRange(4, f.size - 2), f.size - 6)
    }

    @Test fun videoStatusVector() {
        val f = Protocol.videoStatus(Protocol.VideoStatus(Protocol.VIDEO_STREAMING, "1", 640, 480, 30, "ok"))
        assertEquals("0c000000" + "43" + "02" + "0131" + "8002" + "e001" + "1e" + "026f6b", hex(f))
        assertEquals(Protocol.VideoStatus(2, "1", 640, 480, 30, "ok"), Protocol.parseVideoStatus(f.copyOfRange(4, f.size), f.size - 4))
    }

    @Test fun mediaCapsVectorAndRoundTrip() {
        val caps = Protocol.MediaCaps(
            cameraPermission = true, videoAvailable = true,
            cameras = listOf(
                Protocol.CameraCap("0", Protocol.FACING_BACK, "T", torch = true, sizes = listOf(Protocol.SizeCap(1280, 720, 60))),
            ),
        )
        val f = Protocol.mediaCaps(caps)
        assertEquals("0f000000" + "41" + "03" + "01" + "0130" + "01" + "0154" + "01" + "01" + "0005d0023c", hex(f))
        assertEquals(caps, Protocol.parseMediaCaps(f.copyOfRange(4, f.size), f.size - 4))

        // limites: 16 câmeras × 12 tamanhos, rótulos longos com acento cabem no quadro
        val big = Protocol.MediaCaps(false, true, List(20) { i ->
            Protocol.CameraCap("id$i".repeat(60), i % 3, "Traseira · grande-angular ".repeat(20), i % 2 == 0, List(15) { Protocol.SizeCap(640 + it, 480, 30) })
        })
        val fb = Protocol.mediaCaps(big)
        assertTrue(fb.size - 4 <= Protocol.MAX_FRAME)
        val back = Protocol.parseMediaCaps(fb.copyOfRange(4, fb.size), fb.size - 4)
        assertEquals(16, back.cameras.size)
        assertTrue(back.cameras.all { it.sizes.size == 12 && it.id.toByteArray().size <= 255 && it.label.toByteArray().size <= 255 })
        assertFalse(back.cameraPermission)
    }

    @Test fun clockReplyVector() {
        assertEquals("09000000450807060504030201", hex(Protocol.clock(0x0102030405060708L)))
        assertEquals(
            "1100000046" + "0807060504030201" + "1000000000000000",
            hex(Protocol.clockReply(0x0102030405060708L, 16L)),
        )
    }

    @Test fun videoConfigVector() {
        val sps = unhex("00000001 6742c01f 00000001 68ce3c80")
        val f = Protocol.videoConfig(1280, 720, 90, mirror = true, fps = 30, spsPps = sps)
        assertEquals("1a000000" + "50" + "01" + "0005" + "d002" + "5a00" + "01" + "1e" + hex(sps), hex(f))
        val c = Protocol.parseVideoConfig(f.copyOfRange(4, f.size), f.size - 4)
        assertEquals(Protocol.VideoConfig(1, 1280, 720, 90, true, 30, sps).copy(spsPps = c.spsPps), c)
        assertArrayEquals(sps, c.spsPps)
    }

    @Test fun videoFrameVector() {
        val au = ByteBuffer.wrap(unhex("ff ff 00000001 65 aa bb"))
        au.position(2)
        val pre = unhex("00000001 67")
        val f = Protocol.videoFrame(7, 0x0A0B0C0DL, key = true, prefix = pre, au = au, auLen = 7)
        assertEquals(
            "1a000000" + "51" + "07000000" + "0d0c0b0a00000000" + "01" + "0000000167" + "0000000165aabb",
            hex(f),
        )
        val g = Protocol.videoFrame(8, 1L, key = false, prefix = null, au = ByteBuffer.wrap(unhex("00000001 41 99")), auLen = 6)
        assertEquals("14000000" + "51" + "08000000" + "0100000000000000" + "00" + "000000014199", hex(g))
    }
}
