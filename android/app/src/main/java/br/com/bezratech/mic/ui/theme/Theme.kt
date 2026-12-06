package br.com.bezratech.mic.ui.theme

import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.Font
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontVariation
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.em
import androidx.compose.ui.unit.sp
import br.com.bezratech.mic.R

/** Paleta Bezratech: coral, creme e carvão. */
object Bz {
    val Coral300 = Color(0xFFE3A58F)
    val Coral400 = Color(0xFFD98A6F)
    val Coral500 = Color(0xFFCC785C)
    val Coral600 = Color(0xFF9C5038)
    val Coral700 = Color(0xFF8E4630)
    val Cream50 = Color(0xFFFAF9F5)
    val Cream200 = Color(0xFFEFE9DE)
    val Charcoal900 = Color(0xFF141413)
    val Charcoal850 = Color(0xFF181715)
    val Charcoal800 = Color(0xFF1F1E1B)
    val Charcoal750 = Color(0xFF252320)
    val Charcoal700 = Color(0xFF2E2C28)
    val Border = Color(0xFF34312C)
    val Stone300 = Color(0xFFA09D96)
    val Stone400 = Color(0xFF8E8B82)
    val Success = Color(0xFF5DB872)
    val Warning = Color(0xFFD4A017)
    val Error = Color(0xFFD86A6A)
}

@OptIn(androidx.compose.ui.text.ExperimentalTextApi::class)
private fun variable(res: Int, w: Int) =
    Font(res, FontWeight(w), variationSettings = FontVariation.Settings(FontVariation.weight(w)))

val Sora = FontFamily(variable(R.font.sora, 400), variable(R.font.sora, 500), variable(R.font.sora, 600), variable(R.font.sora, 700))
val Onest = FontFamily(variable(R.font.onest, 400), variable(R.font.onest, 500), variable(R.font.onest, 600))
val Mono = FontFamily(variable(R.font.jetbrains_mono, 400), variable(R.font.jetbrains_mono, 500))

object BzType {
    val display = TextStyle(fontFamily = Sora, fontWeight = FontWeight.SemiBold, fontSize = 30.sp, letterSpacing = (-0.035).em, lineHeight = 34.sp)
    val title = TextStyle(fontFamily = Sora, fontWeight = FontWeight.SemiBold, fontSize = 18.sp, letterSpacing = (-0.02).em)
    val body = TextStyle(fontFamily = Onest, fontWeight = FontWeight.Normal, fontSize = 15.sp, lineHeight = 22.sp)
    val bodySm = TextStyle(fontFamily = Onest, fontWeight = FontWeight.Normal, fontSize = 13.sp, lineHeight = 19.sp)
    val label = TextStyle(fontFamily = Onest, fontWeight = FontWeight.Medium, fontSize = 14.sp)
    val eyebrow = TextStyle(fontFamily = Sora, fontWeight = FontWeight.Medium, fontSize = 11.sp, letterSpacing = 0.18.em)
    val mono = TextStyle(fontFamily = Mono, fontWeight = FontWeight.Medium, fontSize = 15.sp)
}

@Composable
fun BezraTheme(content: @Composable () -> Unit) {
    MaterialTheme(
        colorScheme = darkColorScheme(
            primary = Bz.Coral600,
            onPrimary = Color.White,
            secondary = Bz.Coral500,
            background = Bz.Charcoal900,
            onBackground = Bz.Cream50,
            surface = Bz.Charcoal800,
            onSurface = Bz.Cream50,
            surfaceVariant = Bz.Charcoal750,
            onSurfaceVariant = Bz.Stone300,
            outline = Bz.Border,
            error = Bz.Error,
        ),
        content = content,
    )
}
