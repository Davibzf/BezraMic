package br.com.bezratech.mic.net

import java.util.ArrayDeque

/**
 * Proteção contra força bruta do PIN para um endereço (ver [AuthGuard], que guarda um por IP).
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

/**
 * Limites de PIN por endereço de origem, mais um teto geral:
 *
 * - Cada IP tem o seu [AuthLimiter]: um aparelho qualquer da rede errando o PIN não bloqueia o PC
 *   de verdade. Guarda no máximo [MAX_HOSTS] endereços (sai o usado há mais tempo).
 * - Teto geral: [GLOBAL_MAX_FAILURES] PINs errados em [GLOBAL_WINDOW_MS], somando todos os IPs,
 *   bloqueia todo mundo até a janela andar (freia força bruta distribuída por vários aparelhos).
 * - Tudo, inclusive a conferência do PIN, acontece dentro da mesma trava.
 */
class AuthGuard(private val clock: () -> Long = System::currentTimeMillis) {

    private val hosts = object : LinkedHashMap<String, AuthLimiter>(16, 0.75f, true) {
        override fun removeEldestEntry(eldest: MutableMap.MutableEntry<String, AuthLimiter>?) = size > MAX_HOSTS
    }
    private val failures = ArrayDeque<Long>()

    @Synchronized
    fun attempt(host: String, verify: () -> Boolean): AuthLimiter.Result {
        val now = clock()
        while (failures.isNotEmpty() && now - failures.first() > GLOBAL_WINDOW_MS) failures.removeFirst()
        if (failures.size >= GLOBAL_MAX_FAILURES) {
            return AuthLimiter.Result.Locked(failures.first() + GLOBAL_WINDOW_MS - now + 1, justLocked = false)
        }
        val limiter = hosts.getOrPut(host) { AuthLimiter(clock) }
        var failed = false
        val r = limiter.attempt { verify().also { failed = !it } }
        if (!failed) return r
        failures.addLast(now)
        if (failures.size >= GLOBAL_MAX_FAILURES && r !is AuthLimiter.Result.Locked) {
            return AuthLimiter.Result.Locked(GLOBAL_WINDOW_MS, justLocked = true)
        }
        return r
    }

    /** Esquece todos os erros e bloqueios (PIN novo: as tentativas antigas não valem mais). */
    @Synchronized
    fun reset() {
        hosts.clear()
        failures.clear()
    }

    /** Endereços acompanhados agora (para testes). */
    @Synchronized
    internal fun hostCount() = hosts.size

    companion object {
        const val MAX_HOSTS = 64
        const val GLOBAL_MAX_FAILURES = 50
        const val GLOBAL_WINDOW_MS = 10 * 60_000L
    }
}
