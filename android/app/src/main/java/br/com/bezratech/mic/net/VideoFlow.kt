package br.com.bezratech.mic.net

/**
 * Política de envio do vídeo (lógica pura, testável na JVM): baixa latência acima de tudo.
 *
 * - Fila mínima: com [maxPending] quadros ou mais esperando a rede, o quadro novo é descartado,
 *   e daí em diante todos os não-chave até o próximo quadro-chave (que é pedido na hora:
 *   sem a referência, o PC só mostraria lixo).
 * - Um quadro-chave nunca é descartado: se a fila estiver cheia, o que estava nela é jogado
 *   fora (o quadro-chave não depende de nada anterior).
 * - Congestionamento reduz o bitrate em degraus de 25 % (no máximo um a cada [stepDownGapMs]);
 *   depois de [quietMs] com a fila sempre vazia, sobe 10 % por segundo até o alvo.
 */
class VideoFlow(
    private val maxPending: Int = 2,
    private val clock: () -> Long = System::currentTimeMillis,
    private val stepDownGapMs: Long = 500,
    private val quietMs: Long = 2_000,
    private val stepUpGapMs: Long = 1_000,
    private val keyRetryMs: Long = 1_000,
) {
    data class Decision(
        /** Enfileirar este quadro. */
        val send: Boolean,
        /** Descartar o que já está na fila antes de enfileirar (só com quadro-chave). */
        val flush: Boolean = false,
        /** Pedir um quadro-chave ao codificador. */
        val requestKey: Boolean = false,
        /** Novo bitrate para o codificador (kb/s), ou `null` se não mudou. */
        val newKbps: Int? = null,
    )

    var targetKbps = 0
        private set
    var currentKbps = 0
        private set
    var waitingKey = false
        private set
    var sent = 0L
        private set
    var dropped = 0L
        private set

    private var lastStepDown = Long.MIN_VALUE / 2
    private var lastStepUp = Long.MIN_VALUE / 2
    private var quietSince = Long.MIN_VALUE / 2
    private var lastKeyRequest = Long.MIN_VALUE / 2

    private val minKbps get() = maxOf(250, targetKbps / 4)

    /** Novo alvo (codificador reiniciado ou bitrate pedido pelo PC): volta direto ao alvo. */
    @Synchronized
    fun reset(target: Int) {
        targetKbps = target
        currentKbps = target
        quietSince = clock()
    }

    /** Canal novo ou codificador reiniciado: nada de quadros não-chave até o próximo quadro-chave. */
    @Synchronized
    fun needKey(): Boolean {
        waitingKey = true
        lastKeyRequest = clock()
        return true
    }

    /** `pending` = quadros na fila ainda não escritos no socket. */
    @Synchronized
    fun onFrame(pending: Int, key: Boolean): Decision {
        val now = clock()
        if (key) {
            val flush = pending >= maxPending
            waitingKey = false
            sent++
            if (flush) {
                dropped += pending
                return Decision(send = true, flush = true, newKbps = stepDown(now))
            }
            return Decision(send = true)
        }
        if (waitingKey) {
            dropped++
            // o pedido anterior pode ter se perdido (codificador reiniciando): insiste de vez em quando
            val again = now - lastKeyRequest >= keyRetryMs
            if (again) lastKeyRequest = now
            return Decision(send = false, requestKey = again)
        }
        if (pending >= maxPending) {
            dropped++
            waitingKey = true
            lastKeyRequest = now
            return Decision(send = false, requestKey = true, newKbps = stepDown(now))
        }
        sent++
        return Decision(send = true)
    }

    /** Chamado depois de cada quadro escrito no socket. Devolve o novo bitrate se subiu. */
    @Synchronized
    fun onSent(pendingAfter: Int): Int? {
        val now = clock()
        if (pendingAfter > 0) { quietSince = now; return null }
        if (currentKbps >= targetKbps) return null
        if (now - quietSince < quietMs || now - lastStepDown < quietMs || now - lastStepUp < stepUpGapMs) return null
        lastStepUp = now
        currentKbps = minOf(targetKbps, currentKbps + maxOf(50, currentKbps / 10))
        return currentKbps
    }

    private fun stepDown(now: Long): Int? {
        quietSince = now
        if (targetKbps <= 0 || now - lastStepDown < stepDownGapMs) return null
        val next = maxOf(minKbps, currentKbps * 3 / 4)
        lastStepDown = now
        if (next == currentKbps) return null
        currentKbps = next
        return next
    }
}
