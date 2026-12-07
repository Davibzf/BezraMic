package br.com.bezratech.mic.ui

import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.graphics.vector.addPathNodes
import androidx.compose.ui.unit.dp

/** Ícones de traço 1,5 px (mesmo desenho do app desktop). */
object BzIcons {
    private fun icon(name: String, vararg paths: String) = ImageVector.Builder(name, 24.dp, 24.dp, 24f, 24f).apply {
        for (p in paths) {
            addPath(
                pathData = addPathNodes(p),
                stroke = SolidColor(Color.White),
                strokeLineWidth = 1.6f,
                strokeLineCap = StrokeCap.Round,
                strokeLineJoin = StrokeJoin.Round,
            )
        }
    }.build()

    val Mic = icon("mic", "M9 5.5a3 3 0 0 1 6 0v6a3 3 0 0 1 -6 0z", "M5 11a7 7 0 0 0 14 0M12 18v3.5M8.5 21.5h7")
    val MicOff = icon("micoff", "M15 9.3V5.5a3 3 0 0 0-5.7-1.3M9 9v2.5a3 3 0 0 0 5 2.2M5 11a7 7 0 0 0 11.7 5.2M19 11a7 7 0 0 1-.6 2.8M12 18v3.5M8.5 21.5h7M3 3l18 18")
    val Power = icon("power", "M12 3v8", "M6.3 6.8a8 8 0 1 0 11.4 0")
    val Wifi = icon("wifi", "M5 12.55a11 11 0 0 1 14 0M8.5 16.1a6 6 0 0 1 7 0M2 8.8a16 16 0 0 1 20 0M12 19.5h.01")
    val Usb = icon("usb", "M12 2v15M12 2l-2.5 3M12 2l2.5 3M7 9v3l5 3M17 7v4l-5 3", "M9.5 19.5a2.5 2.5 0 1 0 5 0a2.5 2.5 0 1 0 -5 0")
    val Refresh = icon("refresh", "M20 11a8 8 0 0 0-14.6-4.5L4 8M4 4v4h4M4 13a8 8 0 0 0 14.6 4.5L20 16M20 20v-4h-4")
    val Monitor = icon("monitor", "M3 5.5a1.5 1.5 0 0 1 1.5-1.5h15a1.5 1.5 0 0 1 1.5 1.5v9a1.5 1.5 0 0 1-1.5 1.5h-15a1.5 1.5 0 0 1-1.5-1.5z", "M9 20h6M12 16v4")
    val Check = icon("check", "M5 12.5l4.5 4.5L19 7.5")
    val Camera = icon("camera", "M3 8.5a2 2 0 0 1 2-2h1.6l1.4-2h8l1.4 2H19a2 2 0 0 1 2 2V17a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z", "M9 12.5a3 3 0 1 0 6 0a3 3 0 1 0 -6 0")
    val SwitchCamera = icon("switchcamera", "M3 8.5a2 2 0 0 1 2-2h1.6l1.4-2h8l1.4 2H19a2 2 0 0 1 2 2V17a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z", "M9 11.5a3 3 0 0 1 5.2-1.6M15 13.5a3 3 0 0 1-5.2 1.6M14.5 8.5v1.6h-1.6M9.5 16.5v-1.6h1.6")
}
