package br.com.bezratech.mic.ui

import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onRoot
import br.com.bezratech.mic.state.AudioSourceKind
import br.com.bezratech.mic.state.MicSettings
import br.com.bezratech.mic.state.NetAddress
import br.com.bezratech.mic.state.Phase
import br.com.bezratech.mic.state.UiState
import br.com.bezratech.mic.ui.theme.BezraTheme
import com.github.takahirom.roborazzi.captureRoboImage
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/** Capturas da interface em estados-chave (geradas em app/build/outputs/roborazzi). */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [34], qualifiers = "w411dp-h1600dp-xxhdpi")
class ScreenshotTest {
    @get:Rule val rule = createComposeRule()

    private val settings = MicSettings(deviceName = "Galaxy S24 do Davi", source = AudioSourceKind.VOICE, gainDb = 3f)
    private val noop = Actions({}, {}, {}, {})
    private val addrs = listOf(NetAddress("Wi-Fi", "192.168.0.14"))

    private fun shot(name: String, ui: UiState, level: Float = 0f) {
        rule.setContent { BezraTheme { MainScreen(ui, level, settings, noop) } }
        rule.onRoot().captureRoboImage("build/outputs/roborazzi/$name.png")
    }

    @Test fun off() = shot("1_desligado", UiState(phase = Phase.OFF, pin = "482913"))
    @Test fun listening() = shot("2_aguardando", UiState(phase = Phase.LISTENING, pin = "482913", addresses = addrs))
    @Test fun streaming() = shot(
        "3_ao_vivo",
        UiState(phase = Phase.STREAMING, pin = "482913", addresses = addrs, clientName = "DAVI-PC", clientAddress = "192.168.0.10", transport = "Wi-Fi", streamedSeconds = 754),
        level = 0.55f,
    )
    @Test fun permission() {
        rule.setContent { BezraTheme { PermissionScreen {} } }
        rule.onRoot().captureRoboImage("build/outputs/roborazzi/0_permissao.png")
    }
}
