package br.com.bezratech.mic.service

import android.Manifest
import android.annotation.SuppressLint
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.content.pm.ServiceInfo
import android.net.ConnectivityManager
import android.net.Network
import android.net.wifi.WifiManager
import android.os.BatteryManager
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.PowerManager
import android.util.Log
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat
import androidx.core.content.ContextCompat
import br.com.bezratech.mic.MainActivity
import br.com.bezratech.mic.R
import br.com.bezratech.mic.audio.CaptureEngine
import br.com.bezratech.mic.net.ClientSession
import br.com.bezratech.mic.net.MicServer
import br.com.bezratech.mic.net.Protocol
import br.com.bezratech.mic.state.MicSettings
import br.com.bezratech.mic.state.MicState
import br.com.bezratech.mic.state.NetAddress
import br.com.bezratech.mic.state.Phase
import br.com.bezratech.mic.state.VideoUi
import br.com.bezratech.mic.video.CameraCatalog
import br.com.bezratech.mic.video.VideoController
import java.net.Inet4Address
import java.net.NetworkInterface

/**
 * Serviço em primeiro plano (tipo microfone, e câmera quando permitida): mantém o servidor ativo
 * com a tela apagada e só liga o microfone e a câmera enquanto um PC estiver conectado e pedir —
 * os indicadores do Android aparecem só durante a transmissão.
 *
 * Bateria: aguardando conexão, segura só o MulticastLock (descoberta na rede). O Wi-Fi em modo de
 * baixa latência e o WakeLock entram só com um PC conectado; o relógio de 1 s também para quando
 * não há nada para acompanhar (sem sessão e sem bloqueio por PIN contando).
 *
 * Android 14+: a câmera só pode ser aberta em segundo plano se o serviço foi iniciado (com o app
 * na tela) já com o tipo câmera. Por isso o tipo entra no startForeground sempre que a permissão
 * existe, e é acrescentado na hora em que o usuário concede a permissão com o serviço ligado.
 */
class MicService : Service(), MicServer.Listener {

    private var server: MicServer? = null
    private var capture: CaptureEngine? = null
    private var session: ClientSession? = null
    private var wifiLock: WifiManager.WifiLock? = null
    private var multicastLock: WifiManager.MulticastLock? = null
    private var wakeLock: PowerManager.WakeLock? = null
    private val main = Handler(Looper.getMainLooper())
    private var netCallback: ConnectivityManager.NetworkCallback? = null
    private var streamStart = 0L
    private var lastSettings: MicSettings? = null
    @Volatile private var video: VideoController? = null
    private var capabilities = 0

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (server == null && intent?.action != ACTION_START) {
            stopSelf()
            return START_NOT_STICKY
        }
        when (intent?.action) {
            ACTION_STOP -> { shutdown(); return START_NOT_STICKY }
            ACTION_MUTE -> { setMuted(!MicState.ui.value.muted); return START_NOT_STICKY }
            ACTION_SETTINGS -> { applySettings(); return START_NOT_STICKY }
            ACTION_CAMERA_GRANTED -> { cameraGranted(); return START_NOT_STICKY }
            ACTION_SWITCH_CAMERA -> { video?.switchCamera(); return START_NOT_STICKY }
            ACTION_PIN_CHANGED -> { pinChanged(); return START_NOT_STICKY }
            ACTION_REFRESH -> { refreshAddresses(); return START_NOT_STICKY }
        }
        if (server != null) return START_NOT_STICKY
        MicState.init(this)
        createChannel()
        val hasCamera = CameraCatalog.hasAnyCamera(this)
        capabilities = if (hasCamera) Protocol.CAP_VIDEO else 0
        MicState.update { it.copy(hasCamera = hasCamera, cameraGranted = cameraPermission(), audioOn = true, video = VideoUi()) }
        try {
            ServiceCompat.startForeground(this, NOTIF_ID, buildNotification(), foregroundTypes())
        } catch (e: Exception) {
            // Android 14+: sem a permissão de microfone, ou iniciado com o app em segundo plano,
            // o sistema recusa o serviço de microfone (SecurityException). Mostra o motivo em vez de fechar.
            Log.w("BezraMic", "startForeground recusado", e)
            MicState.update { it.copy(phase = Phase.OFF, error = "O Android não deixou ligar o microfone agora. Abra o app e tente de novo.") }
            stopSelf()
            return START_NOT_STICKY
        }
        acquireDiscoveryLock()
        // ganho ao vivo enquanto o usuário arrasta o controle (sem gravar nem reiniciar nada)
        MicState.gainPreview = { db -> capture?.setGainDb(db) }
        lastSettings = MicState.settings.value
        if (hasCamera) {
            video = runCatching { VideoController(this) { v -> videoChanged(v) } }
                .onFailure { Log.e("BezraMic", "câmera indisponível", it) }.getOrNull()
        }
        val s = MicServer(
            deviceId = MicState.deviceId(this),
            name = { MicState.settings.value?.deviceName ?: "Android" },
            pin = { MicState.ui.value.pin },
            redundancy = { MicState.settings.value?.redundancy ?: true },
            listener = this,
            capabilities = { if (video != null) capabilities else 0 },
        )
        server = s
        // antes de start(): se a porta estiver ocupada, onServerError grava o erro por cima
        MicState.update { it.copy(phase = Phase.LISTENING, error = null) }
        s.start()
        refreshAddresses()
        watchNetwork()
        return START_NOT_STICKY
    }

    // ------------------------------------------------------------- servidor

    // Os avisos do servidor chegam nas threads de rede: tudo que mexe no estado do serviço
    // (captura, sessão, notificação) roda na thread principal, na ordem em que chegou.
    override fun onClientConnected(session: ClientSession) { main.post { clientConnected(session) } }

    override fun onClientDisconnected(reason: String) { main.post { clientDisconnected(reason) } }

    override fun onMediaQuery(session: ClientSession) {
        main.post {
            val v = video
            if (v == null) session.sendControl(Protocol.mediaCaps(Protocol.MediaCaps(cameraPermission(), false, emptyList())))
            else v.sendCaps(session)
        }
    }

    override fun onMediaSet(session: ClientSession, set: Protocol.MediaSet) { main.post { mediaSet(session, set) } }

    /** O PC escolheu: só áudio, só câmera ou os dois. Um problema na câmera nunca derruba o áudio. */
    private fun mediaSet(session: ClientSession, set: Protocol.MediaSet) {
        if (session !== this.session || session.closed) return
        capture?.micEnabled = set.audio
        if (!set.audio) MicState.setLevel(0f)
        MicState.update { it.copy(audioOn = set.audio) }
        val v = video
        if (v == null) {
            val st = if (set.video) Protocol.VIDEO_ERROR else Protocol.VIDEO_OFF
            session.sendControl(Protocol.videoStatus(Protocol.VideoStatus(st, "", 0, 0, 0, if (set.video) "Este celular não tem câmera disponível." else "")))
        } else {
            v.onMediaSet(set)
        }
        updateNotification()
    }

    private fun videoChanged(v: VideoUi) {
        val old = MicState.ui.value.video
        MicState.update { it.copy(video = v) }
        if (old.state != v.state || old.cameraId != v.cameraId || old.width != v.width) updateNotification()
    }

    private fun cameraPermission() =
        ContextCompat.checkSelfPermission(this, Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED

    /** Tipos do serviço em primeiro plano: microfone sempre; câmera só com a permissão concedida. */
    private fun foregroundTypes(): Int {
        if (Build.VERSION.SDK_INT < 30) return 0
        var t = ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE
        if (cameraPermission() && CameraCatalog.hasAnyCamera(this)) t = t or ServiceInfo.FOREGROUND_SERVICE_TYPE_CAMERA
        return t
    }

    /** Permissão de câmera concedida com o serviço ligado (o app está na tela): acrescenta o tipo câmera. */
    private fun cameraGranted() {
        MicState.update { it.copy(cameraGranted = cameraPermission()) }
        try {
            ServiceCompat.startForeground(this, NOTIF_ID, buildNotification(), foregroundTypes())
        } catch (e: Exception) {
            Log.w("BezraMic", "não consegui acrescentar o tipo câmera ao serviço", e)
        }
    }

    private fun clientConnected(session: ClientSession) {
        // o serviço parou (ou a sessão já caiu) enquanto o aviso estava na fila
        if (server == null || session.closed) return
        this.session = session
        streamStart = System.currentTimeMillis()
        acquireStreamLocks()
        ensureTicker()
        // sessão nova começa só com áudio, como nas versões anteriores
        video?.bind(session)
        MicState.update { it.copy(audioOn = true) }
        // Nada aqui pode derrubar a conexão: qualquer erro vira um aviso na tela do PC.
        try {
            session.sendControl(Protocol.notice(Protocol.NOTICE_OK, "Bezra Mic Android ${appVersion()}"))
            val settings = MicState.settings.value ?: MicSettings(Build.MODEL ?: "Android")
            val eng = newCapture(settings, session)
            eng.muted = MicState.ui.value.muted
            capture = eng
            eng.start()
        } catch (e: Throwable) {
            Log.e("BezraMic", "onClientConnected", e)
            report(session, "Erro no celular ao iniciar o microfone: ${e.javaClass.simpleName}: ${e.message}")
        }
        val usb = session.transport == Protocol.TRANSPORT_TCP
        MicState.update {
            it.copy(
                phase = Phase.STREAMING,
                clientName = session.clientName,
                clientAddress = if (usb) null else session.remoteIp.hostAddress,
                transport = if (usb) "Cabo USB" else "Wi-Fi",
                error = null,
            )
        }
        runCatching { sendState() }
        updateNotification()
    }

    private fun newCapture(settings: MicSettings, sess: ClientSession) = CaptureEngine(
        this, settings,
        sink = { seq, pcm -> sess.sendAudio(seq, pcm) },
        onLevel = { MicState.setLevel(it) },
        onProblem = { msg -> if (msg == null) recovered(sess) else report(sess, msg) },
    )

    /** Mostra o erro no celular e manda para o PC, sem encerrar a conexão. */
    private fun report(sess: ClientSession, msg: String) {
        Log.w("BezraMic", msg)
        MicState.update { it.copy(error = msg) }
        sess.sendControl(Protocol.notice(Protocol.NOTICE_ERROR, msg))
    }

    private fun recovered(sess: ClientSession) {
        MicState.update { it.copy(error = null) }
        sess.sendControl(Protocol.notice(Protocol.NOTICE_OK, ""))
    }

    private fun appVersion(): String = runCatching {
        @Suppress("DEPRECATION")
        packageManager.getPackageInfo(packageName, 0).versionName
    }.getOrNull() ?: "?"

    private fun clientDisconnected(reason: String) {
        video?.unbind()
        capture?.stop()
        capture = null
        session = null
        releaseStreamLocks()
        MicState.setLevel(0f)
        val lasted = System.currentTimeMillis() - streamStart
        if (server != null) {
            MicState.update {
                it.copy(
                    phase = Phase.LISTENING, clientName = null, clientAddress = null, transport = null, streamedSeconds = 0,
                    // queda rápida não é normal: mostra o motivo para o usuário (e para o suporte)
                    error = if (lasted < 10_000 && it.error == null) "Conexão caiu: $reason" else it.error,
                )
            }
            updateNotification()
        }
    }

    override fun onMuteRequested(muted: Boolean) = main.post { setMuted(muted) }.let { }

    override fun onAuthFailed(lockedSeconds: Int) {
        Log.w("BezraMic", if (lockedSeconds > 0) "PIN errado: bloqueado por $lockedSeconds s" else "PIN errado")
        MicState.update {
            it.copy(
                lockedSeconds = lockedSeconds,
                error = if (lockedSeconds > 0) "Muitas tentativas com PIN errado. Bloqueado por $lockedSeconds s."
                else "Um computador tentou conectar com o PIN errado.",
            )
        }
        // a contagem do bloqueio na tela precisa do relógio de 1 s
        if (lockedSeconds > 0) main.post { ensureTicker() }
    }

    override fun onServerError(message: String) {
        MicState.update { it.copy(error = message) }
        main.post { shutdown() }
    }

    // ------------------------------------------------------------- ações

    /** "Novo PIN": derruba o PC conectado com o PIN antigo e zera os bloqueios por PIN errado. */
    private fun pinChanged() {
        server?.pinChanged()
        MicState.update { it.copy(lockedSeconds = 0, error = null) }
        updateNotification()
    }

    private fun setMuted(muted: Boolean) {
        MicState.update { it.copy(muted = muted) }
        capture?.muted = muted
        sendState()
        updateNotification()
    }

    /** Mudanças de ajuste em tempo real: ganho é instantâneo; fonte/efeitos reiniciam a captura. */
    private fun applySettings() {
        val s = MicState.settings.value ?: return
        val old = lastSettings
        lastSettings = s
        val eng = capture ?: return
        eng.setGainDb(s.gainDb)
        if (old != null && (old.source != s.source || old.noiseSuppression != s.noiseSuppression || old.autoGain != s.autoGain)) {
            val sess = session ?: return
            val seq = eng.nextSeq
            eng.stop()
            val n = newCapture(s, sess)
            n.muted = MicState.ui.value.muted
            n.micEnabled = eng.micEnabled
            capture = n
            n.start(seq) // sequência contínua: o PC trata a troca como uma breve lacuna
            sendState()
        }
    }

    private fun sendState() {
        val s = session ?: return
        val bm = getSystemService(Context.BATTERY_SERVICE) as BatteryManager
        val battery = bm.getIntProperty(BatteryManager.BATTERY_PROPERTY_CAPACITY).let { if (it in 0..100) it else 255 }
        s.sendControl(Protocol.state(MicState.ui.value.muted, battery, MicState.settings.value?.source?.id ?: 0))
    }

    private var tick = 0
    private var tickerOn = false

    /** Liga o relógio de 1 s (se já não estiver rodando). Só na thread principal. */
    private fun ensureTicker() {
        if (tickerOn || server == null) return
        tickerOn = true
        main.postDelayed(ticker, 1000)
    }

    private val ticker = object : Runnable {
        override fun run() {
            if (server == null) { tickerOn = false; return }
            tick++
            if (session != null) {
                MicState.update { it.copy(streamedSeconds = (System.currentTimeMillis() - streamStart) / 1000) }
                if (tick % 30 == 0) sendState()
            }
            if (MicState.ui.value.lockedSeconds > 0) {
                MicState.update { it.copy(lockedSeconds = it.lockedSeconds - 1) }
            }
            if (tick % 5 == 0) refreshAddresses()
            // PIN novo ou IP mudou: a notificação acompanha
            if (notificationKey() != shownKey) updateNotification()
            // ocioso (sem PC e sem bloqueio contando): para; conexão, PIN errado ou PIN novo religam.
            // Mudanças de rede seguem chegando por watchNetwork().
            if (session == null && MicState.ui.value.lockedSeconds <= 0) { tickerOn = false; return }
            main.postDelayed(this, 1000)
        }
    }

    private fun refreshAddresses() {
        val list = mutableListOf<NetAddress>()
        runCatching {
            for (ni in NetworkInterface.getNetworkInterfaces()) {
                if (!ni.isUp || ni.isLoopback) continue
                val label = when {
                    ni.name.startsWith("wlan") -> "Wi-Fi"
                    ni.name.startsWith("swlan") || ni.name.startsWith("ap") -> "Roteador do celular"
                    ni.name.startsWith("rndis") || ni.name.startsWith("usb") || ni.name.startsWith("ncm") -> "Ancoragem USB"
                    ni.name.startsWith("eth") -> "Cabo de rede"
                    ni.name.startsWith("rmnet") || ni.name.startsWith("ccmni") || ni.name.startsWith("tun") -> continue
                    else -> ni.name
                }
                for (a in ni.inetAddresses) if (a is Inet4Address && !a.isLoopbackAddress) list += NetAddress(label, a.hostAddress ?: continue)
            }
        }
        list.sortBy { if (it.label == "Wi-Fi") 0 else 1 }
        if (list != MicState.ui.value.addresses) MicState.update { it.copy(addresses = list) }
        // sem o relógio de 1 s (ocioso), a notificação acompanha o IP por aqui
        if (server != null && notificationKey() != shownKey) updateNotification()
    }

    private fun watchNetwork() {
        val cm = getSystemService(Context.CONNECTIVITY_SERVICE) as ConnectivityManager
        val cb = object : ConnectivityManager.NetworkCallback() {
            override fun onAvailable(network: Network) { main.postDelayed({ refreshAddresses() }, 500) }
            override fun onLost(network: Network) { main.postDelayed({ refreshAddresses() }, 500) }
        }
        runCatching { cm.registerDefaultNetworkCallback(cb); netCallback = cb }
    }

    /** Aguardando conexão: só a descoberta na rede (o PC acha o celular sozinho). */
    private fun acquireDiscoveryLock() {
        val wm = applicationContext.getSystemService(Context.WIFI_SERVICE) as WifiManager
        if (multicastLock == null) multicastLock = wm.createMulticastLock("BezraMic:discovery").apply { setReferenceCounted(false) }
        runCatching { multicastLock?.acquire() }
    }

    // Sem timeout de propósito: a transmissão precisa seguir com a tela apagada enquanto o PC
    // estiver conectado; os travamentos são soltos quando ele desconecta e em shutdown().
    @SuppressLint("WakelockTimeout")
    private fun acquireStreamLocks() {
        val wm = applicationContext.getSystemService(Context.WIFI_SERVICE) as WifiManager
        @Suppress("DEPRECATION")
        val mode = if (Build.VERSION.SDK_INT >= 29) WifiManager.WIFI_MODE_FULL_LOW_LATENCY else WifiManager.WIFI_MODE_FULL_HIGH_PERF
        if (wifiLock == null) wifiLock = wm.createWifiLock(mode, "BezraMic:wifi").apply { setReferenceCounted(false) }
        runCatching { wifiLock?.acquire() }
        if (wakeLock == null) {
            val pm = getSystemService(Context.POWER_SERVICE) as PowerManager
            wakeLock = pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "BezraMic:stream").apply { setReferenceCounted(false) }
        }
        runCatching { wakeLock?.acquire() }
    }

    private fun releaseStreamLocks() {
        runCatching { if (wifiLock?.isHeld == true) wifiLock?.release() }
        runCatching { if (wakeLock?.isHeld == true) wakeLock?.release() }
    }

    private fun shutdown() {
        main.removeCallbacks(ticker)
        tickerOn = false
        MicState.gainPreview = null
        capture?.stop()
        capture = null
        video?.release()
        video = null
        server?.stop()
        server = null
        session = null
        netCallback?.let { cb -> runCatching { (getSystemService(Context.CONNECTIVITY_SERVICE) as ConnectivityManager).unregisterNetworkCallback(cb) } }
        netCallback = null
        releaseStreamLocks()
        runCatching { if (multicastLock?.isHeld == true) multicastLock?.release() }
        MicState.setLevel(0f)
        MicState.update { it.copy(phase = Phase.OFF, clientName = null, clientAddress = null, transport = null, streamedSeconds = 0, video = VideoUi(), audioOn = true) }
        ServiceCompat.stopForeground(this, ServiceCompat.STOP_FOREGROUND_REMOVE)
        stopSelf()
    }

    override fun onDestroy() {
        if (server != null) shutdown()
        super.onDestroy()
    }

    // ------------------------------------------------------------- notificação

    private fun createChannel() {
        val nm = getSystemService(NotificationManager::class.java)
        nm.createNotificationChannel(
            NotificationChannel(CHANNEL, getString(R.string.channel_name), NotificationManager.IMPORTANCE_LOW).apply {
                description = getString(R.string.channel_desc)
                setShowBadge(false)
            }
        )
    }

    private var shownKey: Any? = null
    private fun notificationKey(): Any = MicState.ui.value.let { listOf(it.pin, it.addresses.firstOrNull()) }

    private fun buildNotification(): Notification {
        val ui = MicState.ui.value
        shownKey = notificationKey()
        val open = PendingIntent.getActivity(this, 0, Intent(this, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE)
        fun action(a: String, code: Int) = PendingIntent.getService(this, code, Intent(this, MicService::class.java).setAction(a), PendingIntent.FLAG_IMMUTABLE)
        val v = ui.video
        val cam = if (v.on) "Câmera ${v.label} ${v.width}×${v.height}" + if (v.live) " ao vivo" else "" else null
        val mic = when {
            !ui.audioOn -> null
            ui.muted -> "microfone silenciado"
            else -> "microfone 48 kHz"
        }
        val (title, text) = when {
            ui.phase == Phase.STREAMING && v.live && !ui.audioOn -> "Câmera ao vivo para ${ui.clientName}" to listOfNotNull(ui.transport, cam).joinToString(" · ")
            ui.phase == Phase.STREAMING && ui.muted -> "Microfone silenciado" to listOfNotNull("Conectado a ${ui.clientName} · ${ui.transport}", cam).joinToString(" · ")
            ui.phase == Phase.STREAMING -> "Transmitindo para ${ui.clientName}" to listOfNotNull(ui.transport, cam, mic).joinToString(" · ")
            else -> "Pronto para conectar" to (ui.addresses.firstOrNull()?.let { "IP ${it.address} · PIN ${ui.pin}" } ?: "PIN ${ui.pin}")
        }
        // Na tela de bloqueio aparece só a versão pública, sem PIN nem IP: quem pega o celular
        // bloqueado não descobre o PIN pela notificação.
        val public = NotificationCompat.Builder(this, CHANNEL)
            .setSmallIcon(R.drawable.ic_stat_mic)
            .setColor(ContextCompat.getColor(this, R.color.coral))
            .setContentTitle(if (ui.phase == Phase.STREAMING) title else "Bezra Mic ativo")
            .setSilent(true)
            .build()
        return NotificationCompat.Builder(this, CHANNEL)
            .setSmallIcon(R.drawable.ic_stat_mic)
            .setVisibility(NotificationCompat.VISIBILITY_PRIVATE)
            .setPublicVersion(public)
            .setColor(ContextCompat.getColor(this, R.color.coral))
            .setContentTitle(title)
            .setContentText(text)
            .setContentIntent(open)
            .setOngoing(true)
            .setSilent(true)
            .setCategory(NotificationCompat.CATEGORY_SERVICE)
            .setForegroundServiceBehavior(NotificationCompat.FOREGROUND_SERVICE_IMMEDIATE)
            .apply {
                if (ui.phase == Phase.STREAMING && ui.audioOn) addAction(0, if (ui.muted) "Ativar" else "Silenciar", action(ACTION_MUTE, 1))
            }
            .addAction(0, "Parar", action(ACTION_STOP, 2))
            .build()
    }

    private fun updateNotification() {
        main.post {
            if (server != null) getSystemService(NotificationManager::class.java).notify(NOTIF_ID, buildNotification())
        }
    }

    companion object {
        private const val CHANNEL = "bezra_mic"
        private const val NOTIF_ID = 48650
        const val ACTION_START = "br.com.bezratech.mic.START"
        const val ACTION_STOP = "br.com.bezratech.mic.STOP"
        const val ACTION_MUTE = "br.com.bezratech.mic.MUTE"
        const val ACTION_SETTINGS = "br.com.bezratech.mic.SETTINGS"
        const val ACTION_CAMERA_GRANTED = "br.com.bezratech.mic.CAMERA_GRANTED"
        const val ACTION_SWITCH_CAMERA = "br.com.bezratech.mic.SWITCH_CAMERA"
        const val ACTION_PIN_CHANGED = "br.com.bezratech.mic.PIN_CHANGED"
        const val ACTION_REFRESH = "br.com.bezratech.mic.REFRESH"

        fun start(ctx: Context) = ContextCompat.startForegroundService(ctx, Intent(ctx, MicService::class.java).setAction(ACTION_START))
        fun send(ctx: Context, action: String) {
            if (MicState.ui.value.phase != Phase.OFF) ctx.startService(Intent(ctx, MicService::class.java).setAction(action))
        }
    }
}
