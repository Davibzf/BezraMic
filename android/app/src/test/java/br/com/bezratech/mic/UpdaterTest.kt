package br.com.bezratech.mic

import br.com.bezratech.mic.update.Updater
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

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
}
