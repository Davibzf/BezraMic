package br.com.bezratech.mic.net

import java.util.ArrayDeque

/**
 * Proteção contra força bruta do PIN, compartilhada por todas as conexões.
 *
 * - 5 PINs errados em 60 s bloqueiam novas tentativas; o primeiro bloqueio dura 30 s e cada
 *   bloqueio seguinte dobra (até 10 min). Um PIN certo, ou 1 h sem erros, zera a escalada.
 * - A conferência do PIN acontece dentro da trava: conexões em paralelo não conseguem testar
 *   vários PINs "ao mesmo tempo" antes de o bloqueio valer.
 */
class AuthLimiter(private val clock: () -> Long = System::currentTimeMillis) {

    sealed interface Result {
        data object Ok : Result
        data object BadPin : Result
        /** `justLocked` = este erro causou o bloqueio (avisa o usuário uma vez). */
        data class Locked(val retryAfterMs: Long, val justLocked: Boolean) : Result
    }

    private val failures = ArrayDeque<Long>()
    private var lockedUntil = 0L
    private var lockouts = 0
    private var lastFailure = 0L

    @Synchronized
    fun attempt(verify: () -> Boolean): Result {
        val now = clock()
        if (now < lockedUntil) return Result.Locked(lockedUntil - now, justLocked = false)
        if (lockouts > 0 && now - lastFailure > ESCALATION_RESET_MS) lockouts = 0
        if (verify()) {
            failures.clear()
            lockouts = 0
            return Result.Ok
        }
        lastFailure = now
        failures.addLast(now)
        while (failures.isNotEmpty() && now - failures.first() > WINDOW_MS) failures.removeFirst()
        if (failures.size < MAX_FAILURES) return Result.BadPin
        failures.clear()
        val ms = (BASE_LOCK_MS shl lockouts.coerceAtMost(5)).coerceAtMost(MAX_LOCK_MS)
        lockouts++
        lockedUntil = now + ms
        return Result.Locked(ms, justLocked = true)
    }

    companion object {
        const val MAX_FAILURES = 5
        const val WINDOW_MS = 60_000L
        const val BASE_LOCK_MS = 30_000L
        const val MAX_LOCK_MS = 10 * 60_000L
        const val ESCALATION_RESET_MS = 3_600_000L
    }
}
