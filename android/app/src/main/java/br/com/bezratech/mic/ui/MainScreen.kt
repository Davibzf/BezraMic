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
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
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
import androidx.compose.material3.Icon
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.Slider
import androidx.compose.material3.SliderDefaults
import androidx.compose.material3.Switch
import androidx.compose.material3.SwitchDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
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
    val openDownloadPage: () -> Unit = {},
)

@Composable
fun MainScreen(ui: UiState, level: Float, settings: MicSettings, actions: Actions, update: Updater.State = Updater.State()) {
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
            UpdateCard(update, actions)
        }
        Hero(ui, level, actions)
        AnimatedVisibility(ui.error != null, enter = fadeIn() + expandVertically(), exit = fadeOut() + shrinkVertically()) {
            ErrorBanner(ui.error ?: "", ui.lockedSeconds)
        }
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
private fun Hero(ui: UiState, level: Float, actions: Actions) {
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
        MicButton(ui, level, onClick = if (streaming) actions.toggleMute else actions.toggleActive)
        Spacer(Modifier.height(18.dp))
        val (title, sub) = when (ui.phase) {
            Phase.OFF -> "Toque para ativar" to "O celular vira o microfone do seu computador."
            Phase.LISTENING -> "Aguardando o computador" to "Abra o Bezra Mic no PC e clique em Conectar."
            Phase.STREAMING -> (ui.clientName ?: "Computador") to listOfNotNull(ui.transport, ui.clientAddress, "48 kHz").joinToString("  •  ")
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
                if (streaming) {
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
        ui.phase == Phase.STREAMING && ui.muted -> Triple("Silenciado", Bz.Warning, Bz.Warning.copy(alpha = .12f))
        ui.phase == Phase.STREAMING -> Triple("Ao vivo", Color(0xFF9BDDAA), Bz.Success.copy(alpha = .12f))
        ui.phase == Phase.LISTENING -> Triple("Pronto para conectar", Bz.Coral300, Bz.Coral500.copy(alpha = .14f))
        else -> Triple("Desligado", Bz.Stone300, Bz.Charcoal750)
    }
    val pulse = rememberInfiniteTransition(label = "pill")
    val a by pulse.animateFloat(1f, if (ui.phase == Phase.OFF || ui.muted) 1f else .35f, infiniteRepeatable(tween(900), RepeatMode.Reverse), label = "dot")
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
private fun MicButton(ui: UiState, level: Float, onClick: () -> Unit) {
    val streaming = ui.phase == Phase.STREAMING
    val lvl by animateFloatAsState(if (streaming && !ui.muted) level.coerceIn(0f, 1f) else 0f, tween(90), label = "lvl")
    val breathe = rememberInfiniteTransition(label = "breathe")
    val b by breathe.animateFloat(0f, 1f, infiniteRepeatable(tween(2400, easing = LinearEasing)), label = "b")
    val fill by animateColorAsState(
        when {
            streaming && ui.muted -> Bz.Charcoal700
            streaming -> Bz.Coral600
            else -> Bz.Charcoal750
        }, tween(300), label = "fill"
    )
    val press = remember { MutableInteractionSource() }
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
                        val p = (b + i * 0.5f) % 1f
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
                .clickable(press, indication = null, role = Role.Button, onClick = onClick),
            contentAlignment = Alignment.Center,
        ) {
            val icon = when {
                ui.phase == Phase.OFF -> BzIcons.Power
                streaming && ui.muted -> BzIcons.MicOff
                else -> BzIcons.Mic
            }
            val tint = when {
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
private fun UpdateCard(u: Updater.State, actions: Actions) {
    val (title, text, button) = when (u.stage) {
        Updater.Stage.AVAILABLE -> Triple("Nova versão ${u.version}", "Atualize em um toque, sem sair do app.", "Atualizar")
        Updater.Stage.DOWNLOADING -> Triple("Baixando ${u.version}…", "${(u.progress * 100).roundToInt()}%", null)
        Updater.Stage.NEEDS_PERMISSION -> Triple(
            "Falta uma permissão",
            "Na próxima tela, ative \"Permitir desta fonte\" e volte. Só é pedido uma vez.",
            "Permitir",
        )
        Updater.Stage.INSTALLING -> Triple("Instalando ${u.version}…", "Confirme na janela do Android. Depois, toque na notificação para abrir a versão nova.", null)
        Updater.Stage.NEEDS_REINSTALL -> Triple(
            "Atualização ${u.version}: reinstalação única",
            "Esta versão do app foi assinada com uma chave antiga. Desinstale o Bezra Mic e instale o arquivo baixado. Depois disso, as próximas atualizações serão por aqui.",
            "Baixar",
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
            if (button != null) {
                Spacer(Modifier.width(12.dp))
                PillButton(button, primary = true, onClick = when (u.stage) {
                    Updater.Stage.NEEDS_PERMISSION -> actions.allowUpdates
                    Updater.Stage.NEEDS_REINSTALL -> actions.openDownloadPage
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
            Row(
                Modifier.clip(CircleShape).clickable(press, androidx.compose.material3.ripple(), onClick = actions.newPin).padding(horizontal = 12.dp, vertical = 8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Icon(BzIcons.Refresh, null, tint = Bz.Coral400, modifier = Modifier.size(16.dp))
                Spacer(Modifier.width(6.dp))
                Text("Novo PIN", style = BzType.label.copy(fontSize = 13.sp), color = Bz.Coral400)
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
        Slider(
            value = s.gainDb, onValueChange = { actions.updateSettings(s.copy(gainDb = (it * 2).roundToInt() / 2f)) },
            valueRange = -12f..24f,
            colors = SliderDefaults.colors(thumbColor = Color.White, activeTrackColor = Bz.Coral500, inactiveTrackColor = Bz.Border),
        )
        Toggle("Supressão de ruído", "Filtro do próprio celular para ventilador, ar-condicionado e rua.", s.noiseSuppression) { actions.updateSettings(s.copy(noiseSuppression = it)) }
        Toggle("Ganho automático", "Nivela voz baixa e alta automaticamente.", s.autoGain) { actions.updateSettings(s.copy(autoGain = it)) }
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
    Row(Modifier.fillMaxWidth().clickable { onChange(!value) }.padding(vertical = 4.dp), verticalAlignment = Alignment.CenterVertically) {
        Column(Modifier.weight(1f)) {
            Text(title, style = BzType.label, color = Bz.Cream50)
            Text(desc, style = BzType.bodySm.copy(fontSize = 12.sp, lineHeight = 17.sp), color = Bz.Stone300)
        }
        Spacer(Modifier.width(12.dp))
        Switch(
            checked = value, onCheckedChange = onChange,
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
        Text("Seu celular,\nmicrofone do PC.", style = BzType.display.copy(fontSize = 34.sp, lineHeight = 38.sp), color = Bz.Cream50)
        Spacer(Modifier.height(14.dp))
        Text(
            "Para transmitir sua voz, o app precisa acessar o microfone. O áudio vai direto para o seu computador pela sua rede ou cabo — nada passa pela internet.",
            style = BzType.body, color = Bz.Stone300,
        )
        Spacer(Modifier.height(28.dp))
        PillButton("Permitir microfone", primary = true, icon = BzIcons.Mic, onClick = onGrant)
    }
}
