package br.com.bezratech.mic.service

import android.annotation.SuppressLint
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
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
import java.net.Inet4Address
import java.net.NetworkInterface

/**
 * Serviço em primeiro plano (tipo microfone): mantém o servidor ativo com a tela apagada,
 * segura Wi-Fi em modo de baixa latência e só liga o microfone enquanto um PC estiver
 * conectado — o indicador de microfone do Android aparece apenas durante a transmissão.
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
        }
        if (server != null) return START_NOT_STICKY
        MicState.init(this)
        createChannel()
        try {
            ServiceCompat.startForeground(
                this, NOTIF_ID, buildNotification(),
                if (Build.VERSION.SDK_INT >= 30) ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE else 0,
            )
        } catch (e: Exception) {
            // Android 14+: sem a permissão de microfone, ou iniciado com o app em segundo plano,
            // o sistema recusa o serviço de microfone (SecurityException). Mostra o motivo em vez de fechar.
            Log.w("BezraMic", "startForeground recusado", e)
            MicState.update { it.copy(phase = Phase.OFF, error = "O Android não deixou ligar o microfone agora. Abra o app e tente de novo.") }
            stopSelf()
            return START_NOT_STICKY
        }
        acquireLocks()
        lastSettings = MicState.settings.value
        val s = MicServer(
            deviceId = MicState.deviceId(this),
            name = { MicState.settings.value?.deviceName ?: "Android" },
            pin = { MicState.ui.value.pin },
            redundancy = { MicState.settings.value?.redundancy ?: true },
            listener = this,
        )
        server = s
        // antes de start(): se a porta estiver ocupada, onServerError grava o erro por cima
        MicState.update { it.copy(phase = Phase.LISTENING, error = null) }
        s.start()
        refreshAddresses()
        watchNetwork()
        main.post(ticker)
        return START_NOT_STICKY
    }

    // ------------------------------------------------------------- servidor

    // Os avisos do servidor chegam nas threads de rede: tudo que mexe no estado do serviço
    // (captura, sessão, notificação) roda na thread principal, na ordem em que chegou.
    override fun onClientConnected(session: ClientSession) { main.post { clientConnected(session) } }

    override fun onClientDisconnected(reason: String) { main.post { clientDisconnected(reason) } }

    private fun clientConnected(session: ClientSession) {
        // o serviço parou (ou a sessão já caiu) enquanto o aviso estava na fila
        if (server == null || session.closed) return
        this.session = session
        streamStart = System.currentTimeMillis()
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
        capture?.stop()
        capture = null
        session = null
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
    }

    override fun onServerError(message: String) {
        MicState.update { it.copy(error = message) }
        main.post { shutdown() }
    }

    // ------------------------------------------------------------- ações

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
    private val ticker = object : Runnable {
        override fun run() {
            if (server == null) return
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
    }

    private fun watchNetwork() {
        val cm = getSystemService(Context.CONNECTIVITY_SERVICE) as ConnectivityManager
        val cb = object : ConnectivityManager.NetworkCallback() {
            override fun onAvailable(network: Network) { main.postDelayed({ refreshAddresses() }, 500) }
            override fun onLost(network: Network) { main.postDelayed({ refreshAddresses() }, 500) }
        }
        runCatching { cm.registerDefaultNetworkCallback(cb); netCallback = cb }
    }

    // Sem timeout de propósito: o servidor precisa responder com a tela apagada enquanto o serviço
    // estiver ligado; os travamentos são soltos em shutdown() (Parar, erro ou onDestroy).
    @SuppressLint("WakelockTimeout")
    private fun acquireLocks() {
        val wm = applicationContext.getSystemService(Context.WIFI_SERVICE) as WifiManager
        @Suppress("DEPRECATION")
        val mode = if (Build.VERSION.SDK_INT >= 29) WifiManager.WIFI_MODE_FULL_LOW_LATENCY else WifiManager.WIFI_MODE_FULL_HIGH_PERF
        wifiLock = wm.createWifiLock(mode, "BezraMic:wifi").apply { setReferenceCounted(false); acquire() }
        multicastLock = wm.createMulticastLock("BezraMic:discovery").apply { setReferenceCounted(false); acquire() }
        val pm = getSystemService(Context.POWER_SERVICE) as PowerManager
        wakeLock = pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "BezraMic:stream").apply { setReferenceCounted(false); acquire() }
    }

    private fun shutdown() {
        main.removeCallbacks(ticker)
        capture?.stop()
        capture = null
        server?.stop()
        server = null
        session = null
        netCallback?.let { cb -> runCatching { (getSystemService(Context.CONNECTIVITY_SERVICE) as ConnectivityManager).unregisterNetworkCallback(cb) } }
        netCallback = null
        runCatching { wifiLock?.release() }
        runCatching { multicastLock?.release() }
        runCatching { wakeLock?.release() }
        MicState.setLevel(0f)
        MicState.update { it.copy(phase = Phase.OFF, clientName = null, clientAddress = null, transport = null, streamedSeconds = 0) }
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
        val (title, text) = when {
            ui.phase == Phase.STREAMING && ui.muted -> "Microfone silenciado" to "Conectado a ${ui.clientName} · ${ui.transport}"
            ui.phase == Phase.STREAMING -> "Transmitindo para ${ui.clientName}" to "${ui.transport} · 48 kHz"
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
                if (ui.phase == Phase.STREAMING) addAction(0, if (ui.muted) "Ativar" else "Silenciar", action(ACTION_MUTE, 1))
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

        fun start(ctx: Context) = ContextCompat.startForegroundService(ctx, Intent(ctx, MicService::class.java).setAction(ACTION_START))
        fun send(ctx: Context, action: String) {
            if (MicState.ui.value.phase != Phase.OFF) ctx.startService(Intent(ctx, MicService::class.java).setAction(action))
        }
    }
}
