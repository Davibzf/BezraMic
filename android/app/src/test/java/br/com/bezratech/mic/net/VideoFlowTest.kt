package br.com.bezratech.mic.net

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** Política de descarte/bitrate do vídeo, com relógio falso. */
class VideoFlowTest {
    private var now = 0L
    private val flow = VideoFlow(maxPending = 2, clock = { now }).apply { reset(4000) }

    @Test fun sendsWhileQueueIsShort() {
        val d0 = flow.onFrame(0, key = true)
        assertTrue(d0.send); assertFalse(d0.flush)
        assertTrue(flow.onFrame(1, key = false).send)
        assertEquals(2, flow.sent)
        assertEquals(0, flow.dropped)
    }

    @Test fun congestionDropsUntilKeyframeAndStepsDown() {
        val d = flow.onFrame(2, key = false)
        assertFalse(d.send)
        assertTrue(d.requestKey)
        assertEquals(3000, d.newKbps)
        assertTrue(flow.waitingKey)
        // fila já vazia, mas sem referência: continua descartando até o quadro-chave
        now += 100
        val d2 = flow.onFrame(0, key = false)
        assertFalse(d2.send)
        assertFalse(d2.requestKey) // pedido recente: não insiste ainda
        now += 1000
        assertTrue(flow.onFrame(0, key = false).requestKey) // insiste depois de 1 s
        val k = flow.onFrame(0, key = true)
        assertTrue(k.send)
        assertFalse(flow.waitingKey)
        assertTrue(flow.onFrame(0, key = false).send)
        assertEquals(3, flow.dropped)
    }

    @Test fun keyframeFlushesStaleQueue() {
        val d = flow.onFrame(5, key = true)
        assertTrue(d.send)
        assertTrue(d.flush)
        assertEquals(5, flow.dropped)
        assertEquals(3000, flow.currentKbps)
    }

    @Test fun stepDownIsRateLimitedAndFloored() {
        flow.onFrame(3, false)
        assertEquals(3000, flow.currentKbps)
        now += 100
        flow.onFrame(3, true) // flush, mas ainda dentro dos 500 ms
        assertEquals(3000, flow.currentKbps)
        repeat(20) { now += 600; flow.onFrame(3, true) }
        assertEquals(1000, flow.currentKbps) // piso: 25 % do alvo
    }

    @Test fun stepsBackUpWhenQueueStaysEmpty() {
        flow.onFrame(3, false)
        assertEquals(3000, flow.currentKbps)
        now += 500
        assertNull(flow.onSent(0)) // ainda perto do congestionamento
        now += 2000
        assertEquals(3300, flow.onSent(0))
        now += 200
        assertNull(flow.onSent(0)) // no máximo um degrau por segundo
        now += 1000
        assertNull(flow.onSent(1)) // fila voltou a encher: zera o tempo de folga
        now += 1000
        assertNull(flow.onSent(0))
        now += 2000
        assertEquals(3630, flow.onSent(0))
        repeat(20) { now += 1100; flow.onSent(0) }
        assertEquals(4000, flow.currentKbps) // nunca passa do alvo
    }

    @Test fun resetGoesBackToTarget() {
        flow.onFrame(3, false)
        flow.reset(6000)
        assertEquals(6000, flow.currentKbps)
        assertEquals(6000, flow.targetKbps)
    }
}
