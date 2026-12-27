package br.com.bezratech.mic.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.interaction.MutableInteractionSource
import android.graphics.Matrix
import android.graphics.RectF
import android.graphics.SurfaceTexture
import android.view.Surface
import android.view.TextureView
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.runtime.DisposableEffect
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.viewinterop.AndroidView
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import br.com.bezratech.mic.state.VideoUi
import br.com.bezratech.mic.video.CameraPreview
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Icon
import androidx.compose.material3.TextButton
import androidx.compose.material3.minimumInteractiveComponentSize
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.Slider
import androidx.compose.material3.SliderDefaults
import androidx.compose.material3.Switch
import androidx.compose.material3.SwitchDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.State
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.em
import androidx.compose.ui.unit.sp
import br.com.bezratech.mic.BuildConfig
import br.com.bezratech.mic.R
import br.com.bezratech.mic.state.AudioSourceKind
import br.com.bezratech.mic.state.MicSettings
import br.com.bezratech.mic.state.Phase
import br.com.bezratech.mic.state.UiState
import br.com.bezratech.mic.ui.theme.Bz
import br.com.bezratech.mic.ui.theme.BzType
import br.com.bezratech.mic.ui.theme.Mono
import br.com.bezratech.mic.update.Updater
import kotlin.math.roundToInt

data class Actions(
    val toggleActive: () -> Unit,
    val toggleMute: () -> Unit,
    val newPin: () -> Unit,
    val updateSettings: (MicSettings) -> Unit,
    val startUpdate: () -> Unit = {},
    val allowUpdates: () -> Unit = {},
    /** Reinstalação única (chave antiga): salva o APK em Downloads. */
    val openDownloadPage: () -> Unit = {},
    /** Reinstalação única, passo 2: abre a desinstalação do Android. */
    val uninstallForUpdate: () -> Unit = {},
    /** Reabre a janela de confirmação da instalação (barrada ou fechada antes). */
    val confirmUpdate: () -> Unit = {},
    /** Pede a permissão de câmera (ou abre os ajustes do app, se o Android não perguntar mais). */
    val allowCamera: () -> Unit = {},
    /** Atalho "trocar câmera": o celular troca e avisa o PC. */
    val switchCamera: () -> Unit = {},
    /** Ganho enquanto o controle é arrastado (só em memória); ao soltar, vai por [updateSettings]. */
    val previewGain: (Float) -> Unit = {},
)

@Composable
fun MainScreen(
    ui: UiState,
    /** Nível do microfone 0..1, lido só no botão (muda ~33×/s). */
    level: () -> Float,
    settings: MicSettings,
    actions: Actions,
    update: Updater.State = Updater.State(),
    /** Prévia ao vivo da câmera (desligada nas capturas de tela da JVM). */
    livePreview: Boolean = true,
) {
    Column(
        Modifier
            .fillMaxSize()
            .background(Bz.Charcoal900)
            .verticalScroll(rememberScrollState())
            .statusBarsPadding()
            .navigationBarsPadding()
            .padding(horizontal = 18.dp),
        verticalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        Header()
        AnimatedVisibility(update.stage != Updater.Stage.IDLE, enter = fadeIn() + expandVertically(), exit = fadeOut() + shrinkVertically()) {
            UpdateCard(update, actions, streaming = ui.phase == Phase.STREAMING)
        }
        Hero(ui, level, actions)
        AnimatedVisibility(ui.error != null, enter = fadeIn() + expandVertically(), exit = fadeOut() + shrinkVertically()) {
            ErrorBanner(ui.error ?: "", ui.lockedSeconds)
        }
        if (ui.hasCamera || ui.video.state != 0) MediaCard(ui, actions, livePreview)
        ConnectCard(ui, actions)
        UsbCard()
        AudioCard(settings, actions)
        Footer()
        Spacer(Modifier.height(12.dp))
    }
}

@Composable
private fun Header() {
    Row(Modifier.fillMaxWidth().padding(top = 14.dp), verticalAlignment = Alignment.CenterVertically) {
        Image(painterResource(R.drawable.bezratech_symbol), null, Modifier.size(20.dp))
        Spacer(Modifier.width(10.dp))
        Text("Bezra Mic", style = BzType.title.copy(fontSize = 17.sp), color = Bz.Cream50)
        Spacer(Modifier.weight(1f))
        Eyebrow("Celular → PC", Bz.Stone400)
    }
}

@Composable
private fun Eyebrow(text: String, color: Color = Bz.Coral400) {
    Text(text.uppercase(), style = BzType.eyebrow, color = color)
}

@Composable
private fun BzCard(modifier: Modifier = Modifier, content: @Composable () -> Unit) {
    Column(
        modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(18.dp))
            .background(Bz.Charcoal800)
            .border(1.dp, Color(0xFF2F2D29), RoundedCornerShape(18.dp))
            .padding(18.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) { content() }
}

// ----------------------------------------------------------------- hero

@Composable
private fun Hero(ui: UiState, level: () -> Float, actions: Actions) {
    val streaming = ui.phase == Phase.STREAMING
    Column(
        Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(28.dp))
            .background(Bz.Charcoal850)
            .border(1.dp, Bz.Border, RoundedCornerShape(28.dp))
            .padding(horizontal = 20.dp, vertical = 22.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        StatusPill(ui)
        Spacer(Modifier.height(18.dp))
        MicButton(ui, level, onClick = if (streaming) { if (ui.audioOn) actions.toggleMute else ({}) } else actions.toggleActive)
        Spacer(Modifier.height(18.dp))
        val (title, sub) = when (ui.phase) {
            Phase.OFF -> "Toque para ativar" to "O celular vira o microfone e a webcam do seu computador."
            Phase.LISTENING -> "Aguardando o computador" to "Abra o Bezra Mic no PC e clique em Conectar."
            Phase.STREAMING -> (ui.clientName ?: "Computador") to listOfNotNull(
                ui.transport, ui.clientAddress,
                if (ui.audioOn) "48 kHz" else null,
                if (ui.video.on && ui.video.height > 0) "${ui.video.height}p" else null,
            ).joinToString("  •  ")
        }
        Text(title, style = BzType.display.copy(fontSize = 24.sp, lineHeight = 29.sp), color = Bz.Cream50, textAlign = TextAlign.Center, maxLines = 2, overflow = TextOverflow.Ellipsis)
        Spacer(Modifier.height(4.dp))
        Text(sub, style = BzType.bodySm, color = Bz.Stone300, textAlign = TextAlign.Center)
        if (streaming) {
            Spacer(Modifier.height(10.dp))
            val t = ui.streamedSeconds
            Text("%02d:%02d".format(t / 60, t % 60) + if (t >= 3600) "  (${t / 3600} h)" else "", style = BzType.mono.copy(fontSize = 13.sp), color = Bz.Stone400)
        }
        if (ui.phase != Phase.OFF) {
            Spacer(Modifier.height(18.dp))
            Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                if (streaming && ui.audioOn) {
                    PillButton(if (ui.muted) "Ativar microfone" else "Silenciar", primary = !ui.muted, icon = if (ui.muted) BzIcons.Mic else BzIcons.MicOff, onClick = actions.toggleMute)
                }
                PillButton(if (streaming) "Parar" else "Desligar", primary = false, icon = BzIcons.Power, onClick = actions.toggleActive)
            }
        }
    }
}

@Composable
private fun StatusPill(ui: UiState) {
    val (label, fg, bg) = when {
        ui.phase == Phase.STREAMING && !ui.audioOn && ui.video.live -> Triple("Câmera ao vivo", Color(0xFF9BDDAA), Bz.Success.copy(alpha = .12f))
        ui.phase == Phase.STREAMING && ui.muted && ui.audioOn -> Triple("Silenciado", Bz.Warning, Bz.Warning.copy(alpha = .12f))
        ui.phase == Phase.STREAMING -> Triple("Ao vivo", Color(0xFF9BDDAA), Bz.Success.copy(alpha = .12f))
        ui.phase == Phase.LISTENING -> Triple("Pronto para conectar", Bz.Coral300, Bz.Coral500.copy(alpha = .14f))
        else -> Triple("Desligado", Bz.Stone300, Bz.Charcoal750)
    }
    // animação infinita só quando o ponto pisca de verdade (desligado ou silenciado: parado)
    val a = if (ui.phase == Phase.OFF || ui.muted) 1f else pulseAlpha()
    Row(
        Modifier.clip(CircleShape).background(bg).padding(horizontal = 12.dp, vertical = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(Modifier.size(7.dp).clip(CircleShape).background(fg.copy(alpha = a)))
        Spacer(Modifier.width(8.dp))
        Text(label, style = BzType.label.copy(fontSize = 12.sp), color = fg)
    }
}

@Composable
private fun pulseAlpha(): Float {
    val pulse = rememberInfiniteTransition(label = "pill")
    val a by pulse.animateFloat(1f, .35f, infiniteRepeatable(tween(900), RepeatMode.Reverse), label = "dot")
    return a
}

/** Ondas de "procurando": só existem (e só animam) enquanto aguarda o computador. */
@Composable
private fun breathePhase(): State<Float> =
    rememberInfiniteTransition(label = "breathe").animateFloat(0f, 1f, infiniteRepeatable(tween(2400, easing = LinearEasing)), label = "b")

@Composable
private fun MicButton(ui: UiState, level: () -> Float, onClick: () -> Unit) {
    val streaming = ui.phase == Phase.STREAMING
    val cameraOnly = streaming && !ui.audioOn
    val voice = streaming && !ui.muted && ui.audioOn
    // o nível só é lido aqui (e só transmitindo): o resto da tela não recompõe a cada quadro
    val lvl by animateFloatAsState(if (voice) level().coerceIn(0f, 1f) else 0f, tween(90), label = "lvl")
    val breathe = if (ui.phase == Phase.LISTENING) breathePhase() else null
    val fill by animateColorAsState(
        when {
            cameraOnly -> Bz.Coral600
            streaming && ui.muted -> Bz.Charcoal700
            streaming -> Bz.Coral600
            else -> Bz.Charcoal750
        }, tween(300), label = "fill"
    )
    val press = remember { MutableInteractionSource() }
    val description = when {
        ui.phase == Phase.OFF -> "Ativar microfone"
        ui.phase == Phase.LISTENING -> "Desligar microfone"
        cameraOnly -> "Só câmera: o microfone não está em uso"
        ui.muted -> "Ativar som"
        else -> "Silenciar"
    }
    Box(Modifier.size(232.dp), contentAlignment = Alignment.Center) {
        Canvas(Modifier.fillMaxSize()) {
            val c = Offset(size.width / 2, size.height / 2)
            val base = 76.dp.toPx()
            when {
                streaming && !ui.muted -> {
                    // anéis que respiram com a voz
                    val v = (lvl * 1.6f).coerceAtMost(1f)
                    for (i in 0 until 3) {
                        val r = base + (12 + i * 14).dp.toPx() * (0.25f + v)
                        drawCircle(Bz.Coral500.copy(alpha = (0.22f - i * 0.06f) * (0.35f + v)), r, c)
                    }
                }
                ui.phase == Phase.LISTENING -> {
                    // ondas suaves de "procurando"
                    for (i in 0 until 2) {
                        val p = ((breathe?.value ?: 0f) + i * 0.5f) % 1f
                        drawCircle(Bz.Coral500.copy(alpha = (1f - p) * 0.35f), base + p * 36.dp.toPx(), c, style = Stroke(1.5.dp.toPx()))
                    }
                }
                else -> {}
            }
            if (ui.phase == Phase.LISTENING) drawCircle(Bz.Coral500, base + 1.dp.toPx(), c, style = Stroke(2.dp.toPx()))
        }
        Box(
            Modifier
                .size(152.dp)
                .clip(CircleShape)
                .background(fill)
                .then(if (ui.phase == Phase.OFF) Modifier.border(1.dp, Bz.Border, CircleShape) else Modifier)
                .semantics { contentDescription = description }
                // só câmera: não há o que silenciar, o botão fica desativado
                .clickable(press, indication = null, enabled = !cameraOnly, role = Role.Button, onClick = onClick),
            contentAlignment = Alignment.Center,
        ) {
            val icon = when {
                ui.phase == Phase.OFF -> BzIcons.Power
                cameraOnly -> BzIcons.Camera
                streaming && ui.muted -> BzIcons.MicOff
                else -> BzIcons.Mic
            }
            val tint = when {
                cameraOnly -> Color.White
                streaming && ui.muted -> Bz.Warning
                streaming -> Color.White
                ui.phase == Phase.LISTENING -> Bz.Coral400
                else -> Bz.Stone300
            }
            Icon(icon, contentDescription = null, tint = tint, modifier = Modifier.size(54.dp))
        }
    }
}

@Composable
private fun PillButton(text: String, primary: Boolean, icon: ImageVector? = null, onClick: () -> Unit) {
    val press = remember { MutableInteractionSource() }
    Row(
        Modifier
            .clip(CircleShape)
            .background(if (primary) Bz.Coral600 else Color.Transparent)
            .then(if (primary) Modifier else Modifier.border(1.dp, Bz.Border, CircleShape))
            .clickable(press, indication = androidx.compose.material3.ripple(), role = Role.Button, onClick = onClick)
            .padding(horizontal = 18.dp, vertical = 11.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (icon != null) {
            Icon(icon, null, tint = if (primary) Color.White else Bz.Cream50, modifier = Modifier.size(17.dp))
            Spacer(Modifier.width(8.dp))
        }
        Text(text, style = BzType.label, color = if (primary) Color.White else Bz.Cream50)
    }
}

// ----------------------------------------------------------------- atualização

@Composable
private fun UpdateCard(u: Updater.State, actions: Actions, streaming: Boolean = false) {
    val (title, text, button) = when (u.stage) {
        Updater.Stage.AVAILABLE -> Triple("Nova versão ${u.version}", u.message ?: "Atualize em um toque, sem sair do app.", "Atualizar")
        Updater.Stage.DOWNLOADING -> Triple(
            if (u.forReinstall) "Salvando ${u.version} em Downloads…" else "Baixando ${u.version}…",
            "${(u.progress * 100).roundToInt()}%",
            null,
        )
        Updater.Stage.NEEDS_PERMISSION -> Triple(
            "Falta uma permissão",
            "Na próxima tela, ative \"Permitir desta fonte\" e volte. Só é pedido uma vez.",
            "Permitir",
        )
        Updater.Stage.INSTALLING -> if (u.confirmPending) Triple(
            "Instalando ${u.version}…",
            "Toque em Instalar/Atualizar na janela do Android. Se ela não apareceu ou foi fechada, toque em Confirmar.",
            "Confirmar",
        ) else Triple("Instalando ${u.version}…", "Aguarde alguns segundos; o app reabre pela notificação.", null)
        Updater.Stage.NEEDS_REINSTALL -> Triple(
            "Versão ${u.version}: reinstale só desta vez",
            u.message ?: ("As versões antigas foram assinadas com uma chave provisória, então o Android pede para reinstalar uma única vez; " +
                "depois, as atualizações voltam a ser automáticas."),
            "Reinstalar",
        )
        Updater.Stage.REINSTALL_READY -> Triple(
            "Pronto para reinstalar ${u.version}",
            u.message ?: ((if (u.savedFile != null) "Salvei ${u.savedFile} em Downloads. " else "Espere o download terminar. ") +
                "1) Toque em Desinstalar. 2) Abra Arquivos > Downloads e toque no arquivo para instalar. " +
                "O PIN de pareamento muda; o PC pede o novo PIN sozinho."),
            "Desinstalar",
        )
        Updater.Stage.ERROR -> Triple("Falha na atualização", u.message ?: "", "Tentar de novo")
        Updater.Stage.IDLE -> Triple("", "", null)
    }
    Column(
        Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(14.dp))
            .background(Bz.Coral600.copy(alpha = .1f))
            .border(1.dp, Bz.Coral600.copy(alpha = .35f), RoundedCornerShape(14.dp))
            .padding(14.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                Text(title, style = BzType.label, color = Bz.Cream50)
                Text(text, style = BzType.bodySm, color = Bz.Stone300)
            }
            if (button != null && streaming) {
                // instalar fecha o app e derruba a transmissão
                Spacer(Modifier.width(12.dp))
                Text("Termine a transmissão para atualizar", style = BzType.bodySm.copy(fontSize = 12.sp), color = Bz.Stone400, textAlign = TextAlign.End, modifier = Modifier.width(130.dp))
            } else if (button != null) {
                Spacer(Modifier.width(12.dp))
                PillButton(button, primary = true, onClick = when (u.stage) {
                    Updater.Stage.NEEDS_PERMISSION -> actions.allowUpdates
                    Updater.Stage.NEEDS_REINSTALL -> actions.openDownloadPage
                    Updater.Stage.REINSTALL_READY -> actions.uninstallForUpdate
                    Updater.Stage.INSTALLING -> actions.confirmUpdate
                    else -> actions.startUpdate
                })
            }
        }
        if (u.stage == Updater.Stage.DOWNLOADING) {
            Box(Modifier.fillMaxWidth().height(5.dp).clip(CircleShape).background(Bz.Border)) {
                Box(Modifier.fillMaxWidth(u.progress.coerceIn(0f, 1f)).fillMaxHeight().background(Bz.Coral600))
            }
        }
    }
}

@Composable
private fun ErrorBanner(msg: String, locked: Int) {
    Row(
        Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(14.dp))
            .background(Bz.Error.copy(alpha = .1f))
            .border(1.dp, Bz.Error.copy(alpha = .3f), RoundedCornerShape(14.dp))
            .padding(14.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(Modifier.size(8.dp).clip(CircleShape).background(Bz.Error))
        Spacer(Modifier.width(12.dp))
        Text(if (locked > 0) "$msg (${locked}s)" else msg, style = BzType.bodySm, color = Bz.Cream50)
    }
}

// ----------------------------------------------------------------- transmissão (microfone / câmera)

@Composable
private fun MediaCard(ui: UiState, actions: Actions, livePreview: Boolean) {
    val streaming = ui.phase == Phase.STREAMING
    val v = ui.video
    BzCard {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Eyebrow("Transmissão")
            Spacer(Modifier.weight(1f))
            Icon(BzIcons.Camera, null, tint = Bz.Stone400, modifier = Modifier.size(18.dp))
        }
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            MediaChip("Microfone", BzIcons.Mic, on = streaming && ui.audioOn, warn = ui.muted)
            MediaChip("Câmera", BzIcons.Camera, on = streaming && v.on, warn = v.error)
        }
        val mode = when {
            !streaming -> "O computador escolhe o que usar: microfone, câmera ou os dois."
            ui.audioOn && v.on -> "Enviando microfone e câmera."
            v.on -> "Enviando só a câmera (microfone liberado)."
            ui.audioOn -> "Enviando só o microfone."
            else -> "Conectado, sem enviar áudio nem vídeo."
        }
        Text(mode, style = BzType.bodySm, color = Bz.Stone300)

        if (v.on) {
            Row(
                Modifier.fillMaxWidth().clip(RoundedCornerShape(11.dp)).background(Bz.Charcoal900).padding(horizontal = 14.dp, vertical = 12.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Box(Modifier.size(7.dp).clip(CircleShape).background(if (v.live) Color(0xFF9BDDAA) else Bz.Coral300))
                Spacer(Modifier.width(10.dp))
                Column(Modifier.weight(1f)) {
                    Text(v.label.ifEmpty { "Câmera" }, style = BzType.label, color = Bz.Cream50, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    Text(if (v.live) "Ao vivo" else "Iniciando…", style = BzType.bodySm.copy(fontSize = 12.sp), color = Bz.Stone400)
                }
                if (v.width > 0) Text("${v.width}×${v.height} · ${v.fps} fps", style = BzType.mono.copy(fontSize = 13.sp), color = Bz.Cream50)
            }
            if (livePreview && v.width > 0) CameraPreviewBox(v)
            if (v.canSwitch) PillButton("Trocar câmera", primary = false, icon = BzIcons.SwitchCamera, onClick = actions.switchCamera)
        }
        if (v.error && v.message.isNotEmpty()) {
            Text(v.message, style = BzType.bodySm, color = Bz.Warning)
        }
        if (ui.hasCamera && !ui.cameraGranted) {
            Text(
                "Para usar o celular como webcam, permita o acesso à câmera. Sem isso, o app continua funcionando só como microfone.",
                style = BzType.bodySm.copy(fontSize = 12.sp, lineHeight = 17.sp), color = Bz.Stone400,
            )
            PillButton("Permitir câmera", primary = true, icon = BzIcons.Camera, onClick = actions.allowCamera)
        }
    }
}

@Composable
private fun MediaChip(text: String, icon: ImageVector, on: Boolean, warn: Boolean) {
    val fg = when {
        on && warn -> Bz.Warning
        on -> Color(0xFF9BDDAA)
        else -> Bz.Stone400
    }
    Row(
        Modifier
            .clip(CircleShape)
            .background(if (on) fg.copy(alpha = .12f) else Color.Transparent)
            .border(1.dp, if (on) fg.copy(alpha = .35f) else Bz.Border, CircleShape)
            .padding(horizontal = 12.dp, vertical = 7.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(icon, null, tint = fg, modifier = Modifier.size(15.dp))
        Spacer(Modifier.width(7.dp))
        Text(text, style = BzType.label.copy(fontSize = 12.sp), color = fg)
    }
}

/**
 * Prévia ao vivo: uma segunda saída da mesma sessão da câmera (não passa pelo codificador nem
 * atrasa o PC). Só existe enquanto o app está visível.
 */
@Composable
private fun CameraPreviewBox(v: VideoUi) {
    val view = LocalView.current
    LocalConfiguration.current // recompõe ao girar a tela
    val displayDeg = (view.display?.rotation ?: Surface.ROTATION_0) * 90
    val swap = ((v.sensorOrientation + displayDeg) / 90) % 2 == 1
    val aspect = if (swap) v.height.toFloat() / v.width else v.width.toFloat() / v.height
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    DisposableEffect(lifecycle) {
        val obs = LifecycleEventObserver { _, e ->
            when (e) {
                Lifecycle.Event.ON_START -> CameraPreview.setVisible(true)
                Lifecycle.Event.ON_STOP -> CameraPreview.setVisible(false)
                else -> {}
            }
        }
        lifecycle.addObserver(obs)
        onDispose {
            lifecycle.removeObserver(obs)
            CameraPreview.setVisible(false)
        }
    }
    Box(Modifier.fillMaxWidth(), contentAlignment = Alignment.Center) { Box(
        Modifier
            .fillMaxWidth(if (aspect < 1f) 0.62f else 1f)
            .aspectRatio(aspect.coerceIn(0.3f, 3f))
            .clip(RoundedCornerShape(14.dp))
            .background(Color.Black),
    ) {
        AndroidView(
            factory = { ctx ->
                TextureView(ctx).apply {
                    surfaceTextureListener = object : TextureView.SurfaceTextureListener {
                        override fun onSurfaceTextureAvailable(st: SurfaceTexture, w: Int, h: Int) {
                            applyPreviewTransform(this@apply, v.width, v.height, displayDeg)
                            CameraPreview.attach(st)
                        }
                        override fun onSurfaceTextureSizeChanged(st: SurfaceTexture, w: Int, h: Int) =
                            applyPreviewTransform(this@apply, v.width, v.height, displayDeg)
                        // false: quem libera é a ponte, depois que a câmera parar de desenhar nela
                        override fun onSurfaceTextureDestroyed(st: SurfaceTexture): Boolean { CameraPreview.detach(st); return false }
                        override fun onSurfaceTextureUpdated(st: SurfaceTexture) = Unit
                    }
                }
            },
            update = { tv -> applyPreviewTransform(tv, v.width, v.height, displayDeg) },
            modifier = Modifier.fillMaxSize(),
        )
    } }
}

/** A câmera já gira a prévia para a tela em pé; com a tela deitada, compensa o giro (como no Camera2Basic). */
private fun applyPreviewTransform(view: TextureView, bufW: Int, bufH: Int, displayDeg: Int) {
    val vw = view.width.toFloat()
    val vh = view.height.toFloat()
    if (vw <= 0f || vh <= 0f || bufW <= 0 || bufH <= 0) return
    val m = Matrix()
    val cx = vw / 2
    val cy = vh / 2
    if (displayDeg == 90 || displayDeg == 270) {
        val viewRect = RectF(0f, 0f, vw, vh)
        val bufRect = RectF(0f, 0f, bufH.toFloat(), bufW.toFloat())
        bufRect.offset(cx - bufRect.centerX(), cy - bufRect.centerY())
        m.setRectToRect(viewRect, bufRect, Matrix.ScaleToFit.FILL)
        val scale = maxOf(vh / bufH, vw / bufW)
        m.postScale(scale, scale, cx, cy)
        m.postRotate((displayDeg - 180).toFloat(), cx, cy)
    } else if (displayDeg == 180) {
        m.postRotate(180f, cx, cy)
    }
    view.setTransform(m)
}

// ----------------------------------------------------------------- conexão

@Composable
private fun ConnectCard(ui: UiState, actions: Actions) {
    BzCard {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Eyebrow("01 · No computador")
            Spacer(Modifier.weight(1f))
            Icon(BzIcons.Monitor, null, tint = Bz.Stone400, modifier = Modifier.size(18.dp))
        }
        if (ui.phase == Phase.OFF) {
            Steps(
                "Instale o Bezra Mic no computador.",
                "Toque no botão acima para ativar o microfone.",
                "No PC, o celular aparece sozinho: clique em Conectar e digite o PIN.",
            )
            return@BzCard
        }
        Text(
            "Este celular aparece sozinho na lista do PC. Se preferir, digite o IP:",
            style = BzType.bodySm, color = Bz.Stone300,
        )
        if (ui.addresses.isEmpty()) {
            Text("Sem rede: conecte ao Wi-Fi ou use o cabo USB.", style = BzType.bodySm, color = Bz.Warning)
        }
        ui.addresses.forEach { a ->
            Row(
                Modifier.fillMaxWidth().clip(RoundedCornerShape(11.dp)).background(Bz.Charcoal900).padding(horizontal = 14.dp, vertical = 12.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Icon(if (a.label.contains("USB")) BzIcons.Usb else BzIcons.Wifi, null, tint = Bz.Coral400, modifier = Modifier.size(18.dp))
                Spacer(Modifier.width(10.dp))
                Text(a.label, style = BzType.bodySm, color = Bz.Stone300, modifier = Modifier.weight(1f))
                Text(a.address, style = BzType.mono.copy(fontSize = 17.sp), color = Bz.Cream50)
            }
        }
        Spacer(Modifier.height(2.dp))
        Row(verticalAlignment = Alignment.Bottom) {
            Column(Modifier.weight(1f)) {
                Text("PIN de pareamento", style = BzType.bodySm, color = Bz.Stone300)
                Spacer(Modifier.height(2.dp))
                Text(
                    ui.pin.chunked(3).joinToString(" "),
                    style = BzType.mono.copy(fontSize = 38.sp, letterSpacing = 0.06.em, fontWeight = FontWeight.Medium),
                    color = Bz.Cream50,
                )
            }
            val press = remember { MutableInteractionSource() }
            var confirm by remember { mutableStateOf(false) }
            Row(
                Modifier
                    .minimumInteractiveComponentSize()
                    .clip(CircleShape)
                    .clickable(press, androidx.compose.material3.ripple(), role = Role.Button) { confirm = true }
                    .padding(horizontal = 12.dp, vertical = 8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Icon(BzIcons.Refresh, null, tint = Bz.Coral400, modifier = Modifier.size(16.dp))
                Spacer(Modifier.width(6.dp))
                Text("Novo PIN", style = BzType.label.copy(fontSize = 13.sp), color = Bz.Coral400)
            }
            if (confirm) {
                AlertDialog(
                    onDismissRequest = { confirm = false },
                    title = { Text("Gerar um novo PIN?") },
                    text = {
                        Text(
                            if (ui.phase == Phase.STREAMING) "O computador conectado será desconectado agora e precisará do PIN novo para conectar de novo."
                            else "Os computadores pareados vão precisar do PIN novo para conectar de novo."
                        )
                    },
                    confirmButton = {
                        TextButton(onClick = { confirm = false; actions.newPin() }) { Text("Gerar novo PIN", color = Bz.Coral400) }
                    },
                    dismissButton = {
                        TextButton(onClick = { confirm = false }) { Text("Cancelar", color = Bz.Stone300) }
                    },
                    containerColor = Bz.Charcoal800,
                    titleContentColor = Bz.Cream50,
                    textContentColor = Bz.Stone300,
                )
            }
        }
        Text("O PIN só é pedido na primeira vez. Gerar um novo desconecta os PCs pareados.", style = BzType.bodySm.copy(fontSize = 12.sp), color = Bz.Stone400)
    }
}

@Composable
private fun Steps(vararg steps: String) {
    Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
        steps.forEachIndexed { i, s ->
            Row {
                Box(Modifier.size(22.dp).clip(CircleShape).border(1.dp, Bz.Coral500.copy(alpha = .45f), CircleShape), contentAlignment = Alignment.Center) {
                    Text("${i + 1}", style = BzType.mono.copy(fontSize = 11.sp), color = Bz.Coral400)
                }
                Spacer(Modifier.width(12.dp))
                Text(s, style = BzType.bodySm, color = Bz.Cream50.copy(alpha = .86f), modifier = Modifier.padding(top = 2.dp))
            }
        }
    }
}

@Composable
private fun UsbCard() {
    var open by remember { mutableStateOf(false) }
    BzCard(Modifier.clickable { open = !open }) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Eyebrow("02 · Por cabo USB")
            Spacer(Modifier.weight(1f))
            Text(if (open) "−" else "+", style = BzType.title, color = Bz.Stone400)
        }
        Text(
            buildAnnotatedString {
                append("Latência mínima e imune a Wi-Fi ruim. ")
                withStyle(SpanStyle(color = Bz.Stone400)) { append(if (open) "" else "Toque para ver como.") }
            },
            style = BzType.bodySm, color = Bz.Stone300,
        )
        AnimatedVisibility(open) {
            Steps(
                "Em Configurações → Sobre o telefone, toque 7× em “Número da versão”.",
                "Em Opções do desenvolvedor, ative “Depuração USB”.",
                "Conecte o cabo, toque em “Permitir” e ative o microfone aqui.",
                "No PC, abra a aba “Cabo USB” e clique em Conectar.",
            )
        }
    }
}

// ----------------------------------------------------------------- áudio

@Composable
private fun AudioCard(s: MicSettings, actions: Actions) {
    BzCard {
        Eyebrow("03 · Áudio")
        Text("Captura", style = BzType.label, color = Bz.Cream50)
        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            AudioSourceKind.entries.forEach { k ->
                val sel = s.source == k
                Row(
                    Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(12.dp))
                        .background(if (sel) Bz.Coral500.copy(alpha = .1f) else Bz.Charcoal900)
                        .border(1.dp, if (sel) Bz.Coral500.copy(alpha = .55f) else Color(0xFF2F2D29), RoundedCornerShape(12.dp))
                        .clickable { actions.updateSettings(s.copy(source = k)) }
                        .padding(horizontal = 14.dp, vertical = 12.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Column(Modifier.weight(1f)) {
                        Text(k.label, style = BzType.label, color = Bz.Cream50)
                        Text(k.description, style = BzType.bodySm.copy(fontSize = 12.sp, lineHeight = 17.sp), color = Bz.Stone300)
                    }
                    Spacer(Modifier.width(10.dp))
                    Box(
                        Modifier.size(20.dp).clip(CircleShape)
                            .background(if (sel) Bz.Coral600 else Color.Transparent)
                            .border(1.5.dp, if (sel) Bz.Coral600 else Bz.Border, CircleShape),
                        contentAlignment = Alignment.Center,
                    ) { if (sel) Icon(BzIcons.Check, null, tint = Color.White, modifier = Modifier.size(13.dp)) }
                }
            }
        }

        Spacer(Modifier.height(2.dp))
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text("Ganho", style = BzType.label, color = Bz.Cream50, modifier = Modifier.weight(1f))
            Text("${if (s.gainDb > 0) "+" else ""}${s.gainDb.roundToInt()} dB", style = BzType.mono.copy(fontSize = 13.sp), color = Bz.Cream50)
        }
        // arrastando: só em memória (e direto na captura); ao soltar, grava e avisa o serviço
        val latest by rememberUpdatedState(s)
        Slider(
            value = s.gainDb, onValueChange = { actions.previewGain((it * 2).roundToInt() / 2f) },
            onValueChangeFinished = { actions.updateSettings(latest) },
            valueRange = -12f..24f,
            colors = SliderDefaults.colors(thumbColor = Color.White, activeTrackColor = Bz.Coral500, inactiveTrackColor = Bz.Border),
        )
        Toggle("Supressão de ruído do celular", "Deixe desligada: o PC já tira o ruído com IA. As duas juntas cortam a voz e deixam o som robótico.", s.noiseSuppression) { actions.updateSettings(s.copy(noiseSuppression = it)) }
        Toggle("Ganho automático do celular", "Nivela voz baixa e alta, mas faz o ruído subir e descer nas pausas. Prefira o ganho manual.", s.autoGain) { actions.updateSettings(s.copy(autoGain = it)) }
        Toggle("Anti-perda no Wi-Fi", "Envia cada trecho duas vezes: zero cortes em redes instáveis (usa ~1,5 Mb/s).", s.redundancy) { actions.updateSettings(s.copy(redundancy = it)) }
        Toggle("Manter tela ligada", "Útil em lives longas com o celular no suporte.", s.keepScreenOn) { actions.updateSettings(s.copy(keepScreenOn = it)) }

        var name by remember(s.deviceName) { mutableStateOf(s.deviceName) }
        OutlinedTextField(
            value = name,
            onValueChange = { name = it.take(40) },
            label = { Text("Nome deste celular no PC") },
            singleLine = true,
            textStyle = BzType.body.copy(color = Bz.Cream50),
            keyboardOptions = KeyboardOptions.Default,
            modifier = Modifier.fillMaxWidth(),
            colors = OutlinedTextFieldDefaults.colors(
                focusedBorderColor = Bz.Coral500, unfocusedBorderColor = Bz.Border,
                focusedLabelColor = Bz.Coral400, unfocusedLabelColor = Bz.Stone400, cursorColor = Bz.Coral500,
            ),
            trailingIcon = if (name.trim() != s.deviceName && name.isNotBlank()) {
                { Text("Salvar", style = BzType.label.copy(fontSize = 13.sp), color = Bz.Coral400, modifier = Modifier.clickable { actions.updateSettings(s.copy(deviceName = name.trim())) }.padding(12.dp)) }
            } else null,
        )
    }
}

@Composable
private fun Toggle(title: String, desc: String, value: Boolean, onChange: (Boolean) -> Unit) {
    // a linha inteira é o interruptor (leitor de tela anuncia título + estado de uma vez)
    Row(
        Modifier.fillMaxWidth().toggleable(value = value, role = Role.Switch, onValueChange = onChange).padding(vertical = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f)) {
            Text(title, style = BzType.label, color = Bz.Cream50)
            Text(desc, style = BzType.bodySm.copy(fontSize = 12.sp, lineHeight = 17.sp), color = Bz.Stone300)
        }
        Spacer(Modifier.width(12.dp))
        Switch(
            checked = value, onCheckedChange = null,
            colors = SwitchDefaults.colors(
                checkedThumbColor = Color.White, checkedTrackColor = Bz.Coral600, checkedBorderColor = Bz.Coral600,
                uncheckedThumbColor = Bz.Stone300, uncheckedTrackColor = Bz.Charcoal900, uncheckedBorderColor = Bz.Border,
            ),
        )
    }
}

@Composable
private fun Footer() {
    Column(Modifier.fillMaxWidth().padding(top = 6.dp), horizontalAlignment = Alignment.CenterHorizontally) {
        Image(painterResource(R.drawable.bezratech_logo), "Bezratech", Modifier.height(22.dp))
        Spacer(Modifier.height(6.dp))
        Text("Bezra Mic ${BuildConfig.VERSION_NAME} · Software · IA · Cibersegurança", style = BzType.bodySm.copy(fontSize = 11.sp, fontFamily = Mono), color = Bz.Stone400)
    }
}

// ----------------------------------------------------------------- permissão

@Composable
fun PermissionScreen(onGrant: () -> Unit) {
    Column(
        Modifier.fillMaxSize().background(Bz.Charcoal900).statusBarsPadding().navigationBarsPadding().padding(28.dp),
        verticalArrangement = Arrangement.Center,
    ) {
        Image(painterResource(R.drawable.bezratech_symbol), null, Modifier.size(40.dp))
        Spacer(Modifier.height(28.dp))
        Eyebrow("Bezra Mic")
        Spacer(Modifier.height(10.dp))
        Text("Seu celular,\nmicrofone e webcam\ndo PC.", style = BzType.display.copy(fontSize = 34.sp, lineHeight = 38.sp), color = Bz.Cream50)
        Spacer(Modifier.height(14.dp))
        Text(
            "Para transmitir sua voz, o app precisa acessar o microfone. O áudio vai direto para o seu computador pela sua rede ou cabo — nada passa pela internet.",
            style = BzType.body, color = Bz.Stone300,
        )
        Spacer(Modifier.height(28.dp))
        PillButton("Permitir microfone", primary = true, icon = BzIcons.Mic, onClick = onGrant)
    }
}
