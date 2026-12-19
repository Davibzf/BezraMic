package br.com.bezratech.mic.update

import android.content.pm.PackageInstaller

/**
 * Decisões da atualização em funções puras (sem Android), testadas na JVM em UpdaterTest.
 * O [Updater] só faz a parte de rede, arquivos e sistema e pergunta aqui o que fazer.
 */
internal object UpdateLogic {

    /** Sem resposta do instalador (nem pedido de confirmação) com o app na tela: desiste. */
    const val INSTALL_TIMEOUT_MS = 3 * 60_000L
    /** Limite absoluto, mesmo com o app em segundo plano. */
    const val INSTALL_HARD_TIMEOUT_MS = 10 * 60_000L

    /** "AB:CD:…" ou "abcd…" → 64 dígitos hexadecimais minúsculos; qualquer outra coisa → null. */
    fun normalizeCert(s: String?): String? {
        val h = s?.filterNot { it == ':' || it.isWhitespace() }?.lowercase() ?: return null
        return h.takeIf { it.length == 64 && it.all { c -> c in '0'..'9' || c in 'a'..'f' } }
    }

    /** Conteúdo de BezraMic-Android.cert.txt (publicado pelo CI): o primeiro SHA-256 válido. */
    fun parseCertAsset(text: String): String? =
        text.lineSequence().flatMap { it.trim().split(' ', '\t').asSequence() }.firstNotNullOfOrNull { normalizeCert(it) }

    enum class Signers {
        /** Mesma chave do app instalado: o Android aceita instalar por cima. */
        SAME,
        /** Outra chave (versões antigas com chave temporária): só reinstalando. */
        DIFFERENT,
        /** Há certificado oficial fixado no build e o APK não é dele: arquivo adulterado. */
        UNOFFICIAL,
    }

    /** Decisão final, com os assinantes reais do APK baixado (o aviso do CI é só uma dica). */
    fun judgeApk(installed: Set<String>, apk: Set<String>, pinned: String): Signers {
        val a = apk.mapNotNull { normalizeCert(it) }.toSet()
        val i = installed.mapNotNull { normalizeCert(it) }.toSet()
        val p = normalizeCert(pinned)
        if (pinned.isNotEmpty() && (p == null || p !in a)) return Signers.UNOFFICIAL
        if (a.isEmpty() || i.intersect(a).isEmpty()) return Signers.DIFFERENT
        return Signers.SAME
    }

    enum class Hint { SAME, DIFFERENT, UNKNOWN }

    /**
     * Antes de baixar: compara o certificado anunciado pelo CI com o do app instalado.
     * DIFFERENT pula direto para a reinstalação (o Android recusaria por cima). Com certificado
     * oficial fixado e um anúncio diferente dele, não conclui nada: baixa e a conferência do APK
     * real recusa (nunca vira "reinstale" por causa de um anúncio).
     */
    fun judgeHint(installed: Set<String>, hint: String?, pinned: String): Hint {
        val h = normalizeCert(hint) ?: return Hint.UNKNOWN
        val i = installed.mapNotNull { normalizeCert(it) }.toSet()
        if (i.isEmpty()) return Hint.UNKNOWN
        if (pinned.isNotEmpty() && normalizeCert(pinned) != h) return Hint.UNKNOWN
        return if (h in i) Hint.SAME else Hint.DIFFERENT
    }

    /** O que fazer com o estado atual quando a conferência no GitHub acha a versão [version]. */
    fun onRemoteFound(current: Updater.State, version: String): Updater.State {
        // nunca interrompe um download/instalação em andamento
        if (current.stage == Updater.Stage.DOWNLOADING || current.stage == Updater.Stage.INSTALLING) return current
        // mesma versão: mantém onde o usuário parou (permissão, reinstalação, erro com "Tentar de novo")
        if (current.version == version && current.stage != Updater.Stage.IDLE) return current
        return Updater.State(Updater.Stage.AVAILABLE, version)
    }

    enum class StatusKind { CONFIRM, SUCCESS, CANCELLED, SIGNATURE_CONFLICT, CORRUPT, FAILED }

    fun statusKind(status: Int, detail: String?): StatusKind = when (status) {
        PackageInstaller.STATUS_PENDING_USER_ACTION -> StatusKind.CONFIRM
        PackageInstaller.STATUS_SUCCESS -> StatusKind.SUCCESS
        PackageInstaller.STATUS_FAILURE_ABORTED -> StatusKind.CANCELLED
        PackageInstaller.STATUS_FAILURE_CONFLICT -> StatusKind.SIGNATURE_CONFLICT
        PackageInstaller.STATUS_FAILURE_INVALID -> StatusKind.CORRUPT
        PackageInstaller.STATUS_FAILURE_INCOMPATIBLE ->
            // INCOMPATIBLE também é "Android antigo demais"; só a assinatura diferente vira reinstalação
            if (detail != null && (detail.contains("UPDATE_INCOMPATIBLE") || detail.contains("signature", ignoreCase = true)))
                StatusKind.SIGNATURE_CONFLICT else StatusKind.FAILED
        else -> StatusKind.FAILED
    }

    /** Mensagem curta, em português, para cada falha do instalador. */
    fun failureMessage(status: Int, detail: String?): String = when (status) {
        PackageInstaller.STATUS_FAILURE_ABORTED -> "Instalação cancelada. Toque em Atualizar quando quiser."
        PackageInstaller.STATUS_FAILURE_BLOCKED ->
            "O Android bloqueou a instalação (proteção do aparelho ou Play Protect). Tente de novo ou baixe pela página de versões."
        PackageInstaller.STATUS_FAILURE_INVALID -> "O arquivo baixado veio com defeito. Toque em Tentar de novo para baixar outra vez."
        PackageInstaller.STATUS_FAILURE_STORAGE -> "Falta espaço no celular para instalar. Libere espaço e tente de novo."
        PackageInstaller.STATUS_FAILURE_INCOMPATIBLE -> "Esta versão não é compatível com este celular."
        PackageInstaller.STATUS_FAILURE_CONFLICT -> "Esta versão não pode ser instalada por cima da atual."
        STATUS_FAILURE_TIMEOUT -> "O Android demorou demais para instalar. Tente de novo."
        else -> "O Android não instalou" + (detail?.takeIf { it.isNotBlank() }?.let { ": ${it.take(160)}" } ?: " (código $status).")
    }

    /** PackageInstaller.STATUS_FAILURE_TIMEOUT (API 34); o valor é fixo, a constante não existe antes. */
    const val STATUS_FAILURE_TIMEOUT = 8

    enum class Watchdog { NONE, RECHECK, FAIL }

    /**
     * Vigia da etapa "Instalando": nunca fica parada para sempre.
     * - sessão sumiu sem resultado → falha (o resultado se perdeu);
     * - esperando a confirmação do usuário → só continua vigiando (o cartão tem o botão "Confirmar");
     * - sem resposta nenhuma por [INSTALL_TIMEOUT_MS] com o app na tela (ou [INSTALL_HARD_TIMEOUT_MS]) → falha.
     */
    fun watchdog(
        installing: Boolean,
        sessionAlive: Boolean,
        confirmPending: Boolean,
        elapsedMs: Long,
        foreground: Boolean,
    ): Watchdog = when {
        !installing -> Watchdog.NONE
        !sessionAlive -> Watchdog.FAIL
        confirmPending -> Watchdog.RECHECK
        elapsedMs >= INSTALL_HARD_TIMEOUT_MS -> Watchdog.FAIL
        elapsedMs >= INSTALL_TIMEOUT_MS && foreground -> Watchdog.FAIL
        else -> Watchdog.RECHECK
    }

    /**
     * Depois de atualizar: religa o microfone só se ele estava ligado antes, a versão realmente
     * mudou e o usuário abriu o app (nunca liga sozinho em segundo plano).
     */
    fun shouldRestoreActive(wasActive: Boolean, savedFromVersionCode: Long, currentVersionCode: Long): Boolean =
        wasActive && savedFromVersionCode in 1 until currentVersionCode
}
