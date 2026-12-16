package br.com.bezratech.mic.net

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class AuthLimiterTest {
    private var now = 1_000_000L
    private val limiter = AuthLimiter { now }

    private fun fail() = limiter.attempt { false }

    @Test fun locksAfterFiveFailuresAndDoesNotVerifyWhileLocked() {
        repeat(4) { assertEquals(AuthLimiter.Result.BadPin, fail()) }
        assertEquals(AuthLimiter.Result.Locked(30_000, justLocked = true), fail())
        var verified = false
        now += 29_000
        val r = limiter.attempt { verified = true; true }
        assertTrue(r is AuthLimiter.Result.Locked && !r.justLocked && r.retryAfterMs == 1_000L)
        assertFalse("durante o bloqueio o PIN nem é conferido", verified)
        now += 1_000
        assertEquals(AuthLimiter.Result.Ok, limiter.attempt { true })
    }

    @Test fun lockEscalatesAndResetsOnSuccess() {
        repeat(5) { fail() }
        now += 30_000
        repeat(4) { fail() }
        assertEquals(AuthLimiter.Result.Locked(60_000, justLocked = true), fail())
        now += 60_000
        repeat(4) { fail() }
        assertEquals(AuthLimiter.Result.Locked(120_000, justLocked = true), fail())
        now += 120_000
        assertEquals(AuthLimiter.Result.Ok, limiter.attempt { true })
        repeat(4) { fail() }
        assertEquals(AuthLimiter.Result.Locked(30_000, justLocked = true), fail())
    }

    @Test fun escalationIsCapped() {
        repeat(20) {
            repeat(4) { fail() }
            val r = fail() as AuthLimiter.Result.Locked
            assertTrue(r.retryAfterMs <= AuthLimiter.MAX_LOCK_MS)
            now += r.retryAfterMs
        }
    }

    @Test fun oldFailuresExpire() {
        repeat(4) { fail() }
        now += 61_000
        assertEquals(AuthLimiter.Result.BadPin, fail())
    }

    // ---- AuthGuard: por IP + teto geral

    private val guard = AuthGuard { now }

    private fun failFrom(ip: String) = guard.attempt(ip) { false }

    @Test fun otherHostCannotLockOutThePc() {
        repeat(4) { assertEquals(AuthLimiter.Result.BadPin, failFrom("192.168.0.66")) }
        assertTrue(failFrom("192.168.0.66") is AuthLimiter.Result.Locked)
        assertTrue(failFrom("192.168.0.66") is AuthLimiter.Result.Locked)
        // o PC de verdade, em outro IP, segue entrando
        assertEquals(AuthLimiter.Result.Ok, guard.attempt("192.168.0.10") { true })
    }

    @Test fun globalCeilingSlowsDistributedBruteForce() {
        var r: AuthLimiter.Result = AuthLimiter.Result.BadPin
        for (i in 0 until AuthGuard.GLOBAL_MAX_FAILURES) {
            // 2 erros por IP: nenhum IP chega ao próprio bloqueio
            r = failFrom("10.0.${i / 2}.1")
        }
        assertEquals(AuthLimiter.Result.Locked(AuthGuard.GLOBAL_WINDOW_MS, justLocked = true), r)
        var verified = false
        val blocked = guard.attempt("192.168.0.10") { verified = true; true }
        assertTrue(blocked is AuthLimiter.Result.Locked && !blocked.justLocked)
        assertFalse("no teto geral o PIN nem é conferido", verified)
        now += AuthGuard.GLOBAL_WINDOW_MS + 1
        assertEquals(AuthLimiter.Result.Ok, guard.attempt("192.168.0.10") { true })
    }

    @Test fun hostTableIsBounded() {
        for (i in 0 until AuthGuard.MAX_HOSTS + 20) guard.attempt("10.1.0.$i") { true }
        assertEquals(AuthGuard.MAX_HOSTS, guard.hostCount())
    }

    @Test fun resetClearsLocks() {
        repeat(5) { failFrom("192.168.0.66") }
        assertTrue(guard.attempt("192.168.0.66") { true } is AuthLimiter.Result.Locked)
        guard.reset()
        assertEquals(AuthLimiter.Result.Ok, guard.attempt("192.168.0.66") { true })
    }
}
