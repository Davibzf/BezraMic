package br.com.bezratech.mic

import br.com.bezratech.mic.update.Updater
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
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
}
