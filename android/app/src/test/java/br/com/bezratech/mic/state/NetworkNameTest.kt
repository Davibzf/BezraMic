package br.com.bezratech.mic.state

import org.junit.Assert.assertEquals
import org.junit.Test

/** Nome divulgado na rede local antes do PIN (descoberta e HELLO). */
class NetworkNameTest {
    private val id = byteArrayOf(0xA1.toByte(), 0x0B, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88.toByte())

    @Test
    fun genericByDefault() {
        val s = MicSettings(deviceName = "Galaxy do Fulano")
        assertEquals("Bezra Mic · a10b", networkName(s, id))
        assertEquals("Bezra Mic · a10b", networkName(null, id))
    }

    @Test
    fun realNameOnlyWhenEnabled() {
        val s = MicSettings(deviceName = "Galaxy do Fulano", showNameOnNetwork = true)
        assertEquals("Galaxy do Fulano", networkName(s, id))
    }
}
