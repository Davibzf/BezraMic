package br.com.bezratech.mic.video

import br.com.bezratech.mic.net.Protocol.SizeCap
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.nio.ByteBuffer

class VideoMathTest {
    private val sizes = listOf(SizeCap(640, 360, 30), SizeCap(640, 480, 30), SizeCap(1280, 720, 60), SizeCap(1920, 1080, 30))

    @Test fun autoBitrate() {
        assertEquals(2000, VideoMath.autoKbps(640, 480, 30))
        assertEquals(2000, VideoMath.autoKbps(640, 360, 30))
        assertEquals(4000, VideoMath.autoKbps(1280, 720, 30))
        assertEquals(6000, VideoMath.autoKbps(1280, 720, 60))
        assertEquals(8000, VideoMath.autoKbps(1920, 1080, 30))
        assertEquals(12000, VideoMath.autoKbps(1920, 1080, 60))
    }

    @Test fun sizeChoice() {
        assertEquals(SizeCap(1280, 720, 60), VideoMath.chooseSize(sizes, 1280, 720))
        // inexistente: o mais próximo com o mesmo formato
        assertEquals(SizeCap(1280, 720, 60), VideoMath.chooseSize(sizes, 1600, 900))
        assertEquals(SizeCap(640, 480, 30), VideoMath.chooseSize(sizes, 800, 600))
        assertEquals(SizeCap(1920, 1080, 30), VideoMath.chooseSize(sizes, 3840, 2160))
        // 0×0 = padrão 720p
        assertEquals(SizeCap(1280, 720, 60), VideoMath.chooseSize(sizes, 0, 0))
        assertNull(VideoMath.chooseSize(emptyList(), 1280, 720))
    }

    @Test fun fpsChoice() {
        assertEquals(30, VideoMath.chooseFps(0, 60))
        assertEquals(60, VideoMath.chooseFps(60, 60))
        assertEquals(30, VideoMath.chooseFps(60, 30))
        assertEquals(15, VideoMath.chooseFps(15, 30))
    }

    @Test fun aeRangePrefersFixed() {
        val r = listOf(15 to 15, 7 to 30, 30 to 30, 15 to 60, 60 to 60)
        assertEquals(30 to 30, VideoMath.chooseAeRange(r, 30))
        assertEquals(60 to 60, VideoMath.chooseAeRange(r, 60))
        assertEquals(15 to 30, VideoMath.chooseAeRange(listOf(7 to 30, 15 to 30), 30))
        assertEquals(15 to 30, VideoMath.chooseAeRange(listOf(7 to 24, 15 to 30), 25))
        assertNull(VideoMath.chooseAeRange(emptyList(), 30))
        assertEquals(60, VideoMath.maxFpsFor(120, listOf(15 to 30, 60 to 60)))
        assertEquals(30, VideoMath.maxFpsFor(30, listOf(15 to 30, 60 to 60)))
        assertEquals(30, VideoMath.maxFpsFor(45, listOf(15 to 30, 60 to 60)))
    }

    @Test fun rotation() {
        // retrato natural: traseira 90°, frontal 270°
        assertEquals(90, VideoMath.displayRotation(90, front = false, deviceDeg = 0))
        assertEquals(270, VideoMath.displayRotation(270, front = true, deviceDeg = 0))
        // aparelho deitado
        assertEquals(180, VideoMath.displayRotation(90, front = false, deviceDeg = 90))
        assertEquals(0, VideoMath.displayRotation(90, front = false, deviceDeg = 270))
        assertEquals(180, VideoMath.displayRotation(270, front = true, deviceDeg = 90))
        assertEquals(0, VideoMath.displayRotation(270, front = true, deviceDeg = 270))
    }

    @Test fun orientationHysteresis() {
        assertEquals(0, VideoMath.snapOrientation(40, 0))
        assertEquals(0, VideoMath.snapOrientation(55, 0)) // na zona morta
        assertEquals(90, VideoMath.snapOrientation(70, 0))
        assertEquals(90, VideoMath.snapOrientation(35, 90)) // ainda perto de 90
        assertEquals(0, VideoMath.snapOrientation(20, 90))
        assertEquals(0, VideoMath.snapOrientation(350, 0))
        assertEquals(270, VideoMath.snapOrientation(275, 0))
        assertEquals(180, VideoMath.snapOrientation(-1, 180)) // deitado: mantém
    }

    private fun bb(vararg b: Int) = ByteBuffer.wrap(ByteArray(b.size) { b[it].toByte() })

    @Test fun spsDetection() {
        // AUD + SPS + PPS + IDR
        val withSps = bb(0, 0, 0, 1, 9, 0xF0, 0, 0, 0, 1, 0x67, 0x42, 0, 0, 1, 0x68, 0xCE, 0, 0, 0, 1, 0x65, 0x88)
        assertTrue(VideoMath.hasSpsBeforeSlice(withSps, 0, withSps.capacity()))
        assertArrayEquals(
            byteArrayOf(0, 0, 0, 1, 9, 0xF0.toByte(), 0, 0, 0, 1, 0x67, 0x42, 0, 0, 1, 0x68, 0xCE.toByte()),
            VideoMath.paramSets(withSps, 0, withSps.capacity()),
        )
        val idrOnly = bb(0, 0, 0, 1, 0x65, 0x88, 0, 0, 0, 1, 0x67)
        assertFalse(VideoMath.hasSpsBeforeSlice(idrOnly, 0, idrOnly.capacity()))
        assertNull(VideoMath.paramSets(idrOnly, 0, idrOnly.capacity()))
        // deslocamento dentro do buffer
        val off = bb(0xAA, 0xAA, 0, 0, 1, 0x67, 1, 0, 0, 1, 0x41)
        assertTrue(VideoMath.hasSpsBeforeSlice(off, 2, 9))
        assertEquals(0, off.position())
    }
}
