package br.com.bezratech.mic

import android.content.pm.PackageInstaller
import br.com.bezratech.mic.update.UpdateLogic
import br.com.bezratech.mic.update.UpdateLogic.Hint
import br.com.bezratech.mic.update.UpdateLogic.Signers
import br.com.bezratech.mic.update.UpdateLogic.StatusKind
import br.com.bezratech.mic.update.UpdateLogic.Watchdog
import br.com.bezratech.mic.update.Updater
import br.com.bezratech.mic.update.Updater.Stage
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File
import java.net.URL

class UpdaterTest {
    @Test
    fun versionCompare() {
        assertTrue(Updater.isNewer("v1.0.4", "1.0.3"))
        assertTrue(Updater.isNewer("1.1.0", "1.0.9"))
        assertTrue(Updater.isNewer("v2.0", "1.9.9"))
        assertFalse(Updater.isNewer("v1.0.3", "1.0.3"))
        assertFalse(Updater.isNewer("v1.0.2", "1.0.3"))
        assertFalse(Updater.isNewer("lixo", "1.0.0"))
    }

    @Test
    fun onlyGithubOverHttps() {
        assertTrue(Updater.allowedHost(URL("https://github.com/Davibzf/BezraMic/releases/download/v1/a.apk")))
        assertTrue(Updater.allowedHost(URL("https://objects.githubusercontent.com/x")))
        assertFalse(Updater.allowedHost(URL("http://github.com/x")))
        assertFalse(Updater.allowedHost(URL("https://github.com.evil.com/x")))
        assertFalse(Updater.allowedHost(URL("https://evilgithubusercontent.com/x")))
        assertFalse(Updater.allowedHost(URL("https://user@github.com/x")))
    }

    @Test
    fun sha256OfFile() {
        val f = File.createTempFile("bzmic", ".bin").apply { writeText("abc"); deleteOnExit() }
        assertEquals("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad", Updater.sha256Hex(f))
    }

    @Test
    fun pinnedReleaseCert() {
        val official = "a".repeat(64)
        val other = "b".repeat(64)
        // sem certificado fixado: decide a comparação com o app instalado
        assertTrue(Updater.matchesPinnedCert(setOf(other), pinned = ""))
        assertTrue(Updater.matchesPinnedCert(setOf(other, official.uppercase()), pinned = official))
        assertFalse(Updater.matchesPinnedCert(setOf(other), pinned = official))
        assertFalse(Updater.matchesPinnedCert(emptySet(), pinned = official))
    }

    private val a = "a".repeat(64)
    private val b = "b".repeat(64)
    private val c = "c".repeat(64)

    @Test
    fun certNormalizationAndAsset() {
        val colon = a.chunked(2).joinToString(":").uppercase()
        assertEquals(a, UpdateLogic.normalizeCert(colon))
        assertNull(UpdateLogic.normalizeCert("abc"))
        assertNull(UpdateLogic.normalizeCert("z".repeat(64)))
        assertNull(UpdateLogic.normalizeCert(null))
        // formato publicado pelo CI: só o hex numa linha (aceita também "hex  nome", como sha256sum)
        assertEquals(b, UpdateLogic.parseCertAsset("$b\n"))
        assertEquals(b, UpdateLogic.parseCertAsset("\r\n${b.uppercase()}  BezraMic-Android.apk\r\n"))
        assertNull(UpdateLogic.parseCertAsset("<html>Not Found</html>"))
    }

    @Test
    fun downloadedApkDecides() {
        // mesma chave: atualiza por cima
        assertEquals(Signers.SAME, UpdateLogic.judgeApk(setOf(a), setOf(a.uppercase()), pinned = ""))
        // chave temporária diferente: reinstalação
        assertEquals(Signers.DIFFERENT, UpdateLogic.judgeApk(setOf(a), setOf(b), pinned = ""))
        assertEquals(Signers.DIFFERENT, UpdateLogic.judgeApk(setOf(a), emptySet(), pinned = ""))
        // com certificado oficial fixado: outra chave é adulteração, nunca "reinstale"
        assertEquals(Signers.UNOFFICIAL, UpdateLogic.judgeApk(setOf(a), setOf(b), pinned = a))
        assertEquals(Signers.UNOFFICIAL, UpdateLogic.judgeApk(setOf(a), emptySet(), pinned = a))
        assertEquals(Signers.SAME, UpdateLogic.judgeApk(setOf(a), setOf(a), pinned = a))
    }

    @Test
    fun certHintBeforeDownload() {
        assertEquals(Hint.DIFFERENT, UpdateLogic.judgeHint(setOf(a), b, pinned = ""))
        assertEquals(Hint.SAME, UpdateLogic.judgeHint(setOf(a), a.uppercase(), pinned = ""))
        // sem anúncio, anúncio inválido ou sem saber a assinatura instalada: baixa e decide pelo APK
        assertEquals(Hint.UNKNOWN, UpdateLogic.judgeHint(setOf(a), null, pinned = ""))
        assertEquals(Hint.UNKNOWN, UpdateLogic.judgeHint(setOf(a), "lixo", pinned = ""))
        assertEquals(Hint.UNKNOWN, UpdateLogic.judgeHint(emptySet(), b, pinned = ""))
        // anúncio diferente do certificado oficial: não vira "reinstale" (o download recusa)
        assertEquals(Hint.UNKNOWN, UpdateLogic.judgeHint(setOf(a), b, pinned = a))
        assertEquals(Hint.SAME, UpdateLogic.judgeHint(setOf(a), a, pinned = a))
    }

    @Test
    fun checkNeverInterruptsOrResets() {
        val v = "1.4.0"
        for (busy in listOf(Stage.DOWNLOADING, Stage.INSTALLING)) {
            val cur = Updater.State(busy, v)
            assertSame(cur, UpdateLogic.onRemoteFound(cur, v))
            assertSame(cur, UpdateLogic.onRemoteFound(cur, "1.5.0"))
        }
        for (keep in listOf(Stage.NEEDS_PERMISSION, Stage.NEEDS_REINSTALL, Stage.REINSTALL_READY, Stage.ERROR, Stage.AVAILABLE)) {
            val cur = Updater.State(keep, v, message = "x")
            assertSame(cur, UpdateLogic.onRemoteFound(cur, v))
            assertEquals(Updater.State(Stage.AVAILABLE, "1.5.0"), UpdateLogic.onRemoteFound(cur, "1.5.0"))
        }
        assertEquals(Updater.State(Stage.AVAILABLE, v), UpdateLogic.onRemoteFound(Updater.State(), v))
    }

    @Test
    fun installerStatusMapping() {
        assertEquals(StatusKind.CONFIRM, UpdateLogic.statusKind(PackageInstaller.STATUS_PENDING_USER_ACTION, null))
        assertEquals(StatusKind.SUCCESS, UpdateLogic.statusKind(PackageInstaller.STATUS_SUCCESS, null))
        assertEquals(StatusKind.CANCELLED, UpdateLogic.statusKind(PackageInstaller.STATUS_FAILURE_ABORTED, null))
        assertEquals(StatusKind.SIGNATURE_CONFLICT, UpdateLogic.statusKind(PackageInstaller.STATUS_FAILURE_CONFLICT, null))
        assertEquals(
            StatusKind.SIGNATURE_CONFLICT,
            UpdateLogic.statusKind(PackageInstaller.STATUS_FAILURE_INCOMPATIBLE, "INSTALL_FAILED_UPDATE_INCOMPATIBLE: signatures do not match"),
        )
        assertEquals(StatusKind.FAILED, UpdateLogic.statusKind(PackageInstaller.STATUS_FAILURE_INCOMPATIBLE, "INSTALL_FAILED_OLDER_SDK"))
        assertEquals(StatusKind.CORRUPT, UpdateLogic.statusKind(PackageInstaller.STATUS_FAILURE_INVALID, null))
        for (st in listOf(PackageInstaller.STATUS_FAILURE, PackageInstaller.STATUS_FAILURE_BLOCKED, PackageInstaller.STATUS_FAILURE_STORAGE, 8, 99)) {
            assertEquals(StatusKind.FAILED, UpdateLogic.statusKind(st, null))
        }
        // toda falha tem uma frase legível (nunca vazia, nunca só o código cru)
        for (st in listOf(1, 2, 3, 4, 5, 6, 7, 8, 99)) {
            val m = UpdateLogic.failureMessage(st, null)
            assertTrue(m, m.isNotBlank() && m.first().isUpperCase())
        }
        assertTrue(UpdateLogic.failureMessage(PackageInstaller.STATUS_FAILURE_STORAGE, null).contains("espaço"))
        assertTrue(UpdateLogic.failureMessage(PackageInstaller.STATUS_FAILURE, "x".repeat(500)).length < 220)
    }

    @Test
    fun installingNeverHangs() {
        val t = UpdateLogic.INSTALL_TIMEOUT_MS
        // não está instalando: nada a fazer
        assertEquals(Watchdog.NONE, UpdateLogic.watchdog(false, true, false, 0, true))
        // sessão sumiu sem resultado: falha com "Tentar de novo"
        assertEquals(Watchdog.FAIL, UpdateLogic.watchdog(true, false, false, 1_000, true))
        assertEquals(Watchdog.FAIL, UpdateLogic.watchdog(true, false, true, 1_000, false))
        // esperando o usuário confirmar: segue vigiando (o cartão tem o botão "Confirmar")
        assertEquals(Watchdog.RECHECK, UpdateLogic.watchdog(true, true, true, t * 10, true))
        // sem resposta do Android
        assertEquals(Watchdog.RECHECK, UpdateLogic.watchdog(true, true, false, t - 1, true))
        assertEquals(Watchdog.FAIL, UpdateLogic.watchdog(true, true, false, t, true))
        assertEquals(Watchdog.RECHECK, UpdateLogic.watchdog(true, true, false, t, false))
        assertEquals(Watchdog.FAIL, UpdateLogic.watchdog(true, true, false, UpdateLogic.INSTALL_HARD_TIMEOUT_MS, false))
    }

    @Test
    fun restoreOnlyAfterRealUpdate() {
        assertTrue(UpdateLogic.shouldRestoreActive(true, 10, 11))
        assertFalse(UpdateLogic.shouldRestoreActive(false, 10, 11))
        // a instalação falhou (mesma versão) ou marca inexistente: não religa
        assertFalse(UpdateLogic.shouldRestoreActive(true, 11, 11))
        assertFalse(UpdateLogic.shouldRestoreActive(true, 0, 11))
    }
}
