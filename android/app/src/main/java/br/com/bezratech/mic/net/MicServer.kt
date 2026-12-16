package br.com.bezratech.mic.net

import android.os.Process
import android.os.SystemClock
import android.util.Log
import java.io.BufferedInputStream
import java.io.DataInputStream
import java.io.OutputStream
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.InetSocketAddress
import java.net.ServerSocket
import java.net.Socket
import java.net.SocketException
import java.net.SocketTimeoutException
import java.security.MessageDigest
import java.security.SecureRandom
import java.util.concurrent.ArrayBlockingQueue
import java.util.concurrent.Executors
import java.util.concurrent.ScheduledExecutorService
import java.util.concurrent.ScheduledThreadPoolExecutor
import java.util.concurrent.Semaphore
import java.util.concurrent.TimeUnit

/**
 * Servidor do celular: aceita UM computador por vez, autentica por PIN (desafio-resposta,
 * o PIN nunca trafega), responde à descoberta na rede e envia o áudio por UDP (Wi-Fi) ou
 * pelo próprio TCP (USB via `adb forward`).
 */
class MicServer(
    private val deviceId: ByteArray,
    private val name: () -> String,
    private val pin: () -> String,
    private val redundancy: () -> Boolean,
    private val listener: Listener,
    /** Bits de `HELLO.flags` (ex.: [Protocol.CAP_VIDEO]). Lido a cada conexão. */
    private val capabilities: () -> Int = { 0 },
    /** Relógio dos `ts_captura` do vídeo e do `CLOCK_REPLY` (µs). */
    private val clockUs: () -> Long = { SystemClock.elapsedRealtimeNanos() / 1000 },
) {
    interface Listener {
        fun onClientConnected(session: ClientSession)
        fun onClientDisconnected(reason: String)
        fun onMuteRequested(muted: Boolean)
        fun onAuthFailed(lockedSeconds: Int)
        fun onServerError(message: String)
        /** O PC pediu as capacidades de mídia (MEDIA_QUERY): responder com MEDIA_CAPS. */
        fun onMediaQuery(session: ClientSession) {}
        /** O PC escolheu o que transmitir (MEDIA_SET): responder com VIDEO_STATUS. */
        fun onMediaSet(session: ClientSession, set: Protocol.MediaSet) {}
    }

    @Volatile private var running = false
    @Volatile var active: ClientSession? = null
        private set
    private var server: ServerSocket? = null
    private var udp: DatagramSocket? = null
    private var discovery: DatagramSocket? = null
    private var videoServer: ServerSocket? = null
    private val threads = mutableListOf<Thread>()
    private val rnd = SecureRandom()

    // proteção contra força bruta do PIN: limite por IP de origem e um teto geral
    private val limiter = AuthGuard()

    // Antes do PIN, ninguém é confiável: poucas conexões pendentes ao mesmo tempo e prazo
    // total para concluir o AUTH (o soTimeout vale por leitura: sem isso, quem manda um byte
    // a cada 4 s seguraria uma thread para sempre).
    private val handshakes = Semaphore(MAX_PENDING_HANDSHAKES)
    // vagas próprias para o canal de vídeo: tentativas nele não tiram a vez de quem conecta o controle
    private val videoHandshakes = Semaphore(MAX_PENDING_HANDSHAKES)
    private var watchdog: ScheduledExecutorService? = null

    fun start() {
        if (running) return
        running = true
        watchdog = ScheduledThreadPoolExecutor(1) { r -> Thread(r, "bzmic-watchdog").apply { isDaemon = true } }
            .apply { removeOnCancelPolicy = true }
        try {
            server = ServerSocket().apply {
                reuseAddress = true
                bind(InetSocketAddress(Protocol.TCP_PORT))
            }
            udp = DatagramSocket(null).apply {
                reuseAddress = true
                bind(InetSocketAddress(Protocol.TCP_PORT))
                trafficClass = 0xB8 // DSCP EF (voz): roteadores com WMM priorizam
                sendBufferSize = 64 * 1024
            }
            discovery = DatagramSocket(null).apply {
                reuseAddress = true
                broadcast = true
                bind(InetSocketAddress(Protocol.DISCOVERY_PORT))
            }
        } catch (e: Exception) {
            stop()
            listener.onServerError("Porta ${Protocol.TCP_PORT} ocupada: feche outros apps de microfone. (${e.message})")
            return
        }
        // Canal de vídeo: sem ele o app continua funcionando só com áudio (porta ocupada não é fatal).
        videoServer = runCatching {
            ServerSocket().apply {
                reuseAddress = true
                bind(InetSocketAddress(Protocol.VIDEO_PORT))
            }
        }.onFailure { Log.w("BezraMic", "porta de vídeo ${Protocol.VIDEO_PORT} indisponível: ${it.message}") }.getOrNull()
        spawn("bzmic-accept") { acceptLoop() }
        if (videoServer != null) spawn("bzmic-video-accept") { videoAcceptLoop() }
        spawn("bzmic-udp") { udpLoop() }
        spawn("bzmic-discovery") { discoveryLoop() }
    }

    fun stop() {
        running = false
        synchronized(this) { active }?.close("O celular parou a transmissão", Protocol.BYE_STOPPED)
        runCatching { server?.close() }
        runCatching { udp?.close() }
        runCatching { discovery?.close() }
        runCatching { videoServer?.close() }
        watchdog?.shutdownNow()
        val ts = synchronized(threads) { threads.toList().also { threads.clear() } }
        ts.forEach { runCatching { it.join(300) } }
    }

    /**
     * PIN trocado no celular: derruba o PC conectado (ele autenticou com o PIN antigo) e zera os
     * bloqueios por PIN errado (as tentativas contra o PIN antigo não valem mais).
     */
    fun pinChanged() {
        limiter.reset()
        synchronized(this) { active }?.close("O PIN foi trocado no celular", Protocol.BYE_STOPPED)
    }

    private fun spawn(name: String, keep: Boolean = true, body: () -> Unit) {
        val t = Thread({
            // Throwable: um erro inesperado numa thread de rede não pode derrubar o app inteiro
            try { body() } catch (e: Throwable) { if (running) Log.w("BezraMic", "$name: ${e.message}") }
        }, name).apply { isDaemon = true }
        if (keep) synchronized(threads) { threads += t }
        t.start()
    }

    // ------------------------------------------------------------- descoberta

    private fun discoveryLoop() {
        val sock = discovery ?: return
        val buf = ByteArray(64)
        val pkt = DatagramPacket(buf, buf.size)
        while (running) {
            pkt.length = buf.size
            try { sock.receive(pkt) } catch (e: SocketException) { break }
            // só responde à rede local: a resposta é maior que a pergunta (evita virar refletor)
            if (Protocol.startsWith(buf, pkt.length, Protocol.DISCOVER_QUERY) && Protocol.isAllowedPeer(pkt.address)) {
                val video = capabilities() and Protocol.CAP_VIDEO != 0
                val reply = Protocol.discoveryReply(deviceId, name(), active != null, video)
                runCatching { sock.send(DatagramPacket(reply, reply.size, pkt.socketAddress)) }
            }
        }
    }

    // ------------------------------------------------------------- UDP (punch)

    private fun udpLoop() {
        val sock = udp ?: return
        val buf = ByteArray(64)
        val pkt = DatagramPacket(buf, buf.size)
        while (running) {
            pkt.length = buf.size
            try { sock.receive(pkt) } catch (e: SocketException) { break }
            if (pkt.length == 8 && Protocol.startsWith(buf, 8, Protocol.PUNCH_MAGIC)) {
                val s = active ?: continue
                if (Protocol.readU32(buf, 4) == s.sessionId && s.remoteIp == pkt.address) {
                    s.udpPeer = pkt.socketAddress as InetSocketAddress
                }
            }
        }
    }

    // ------------------------------------------------------------- TCP

    private fun acceptLoop() {
        val ss = server ?: return
        while (running) {
            val sock = try { ss.accept() } catch (e: SocketException) { break }
            if (!Protocol.isAllowedPeer(sock.inetAddress) || !handshakes.tryAcquire()) {
                runCatching { sock.close() }
                continue
            }
            spawn("bzmic-client", keep = false) { handle(sock) }
        }
    }

    private fun handle(sock: Socket) {
        var permit = true
        fun releasePermit() { if (permit) { permit = false; handshakes.release() } }
        val deadline = runCatching {
            watchdog?.schedule({ runCatching { sock.close() } }, HANDSHAKE_TIMEOUT_MS, TimeUnit.MILLISECONDS)
        }.getOrNull()
        if (deadline == null) { runCatching { sock.close() }; releasePermit(); return }
        try {
            sock.tcpNoDelay = true
            sock.soTimeout = 5000
            sock.trafficClass = 0xB8
            val input = DataInputStream(BufferedInputStream(sock.getInputStream(), 4096))
            val out = sock.getOutputStream()
            val header = ByteArray(4)
            val buf = ByteArray(1024)
            val nonceS = ByteArray(Protocol.NONCE_LEN).also { rnd.nextBytes(it) }
            out.write(Protocol.hello(deviceId, nonceS, name(), capabilities()))
            out.flush()
            val (frame, len) = Protocol.readFrame(input, header, buf, Protocol.MAX_AUTH_FRAME)
            if ((frame[0].toInt() and 0xFF) != Protocol.AUTH) { sock.close(); return }
            val auth = Protocol.parseAuth(frame, len)

            if (auth.version != Protocol.VERSION) {
                out.write(Protocol.authFail(Protocol.FAIL_VERSION, 0)); sock.close(); return
            }
            val currentPin = pin()
            val host = sock.inetAddress.hostAddress ?: "?"
            when (val r = limiter.attempt(host) { Protocol.verifyClient(currentPin, nonceS, auth.nonce, auth.mac) }) {
                is AuthLimiter.Result.Locked -> {
                    out.write(Protocol.authFail(Protocol.FAIL_LOCKED, r.retryAfterMs.toInt()))
                    if (r.justLocked) listener.onAuthFailed(((r.retryAfterMs + 999) / 1000).toInt())
                    sock.close(); return
                }
                AuthLimiter.Result.BadPin -> {
                    out.write(Protocol.authFail(Protocol.FAIL_BAD_PIN, 0))
                    listener.onAuthFailed(0)
                    sock.close(); return
                }
                AuthLimiter.Result.Ok -> Unit
            }
            // autenticado: sai do prazo do handshake (se o prazo já disparou, o socket fechou)
            if (!deadline.cancel(false)) { sock.close(); return }
            val sess = synchronized(this) {
                if (!running || active != null) {
                    out.write(Protocol.authFail(Protocol.FAIL_BUSY, 0)); sock.close(); return
                }
                val transport = if (sock.inetAddress.isLoopbackAddress) Protocol.TRANSPORT_TCP else auth.transport
                val red = redundancy() && transport == Protocol.TRANSPORT_UDP
                val sid = rnd.nextInt()
                val session = ClientSession(
                    sock, out, udp!!, sid, transport, red, auth.name.ifBlank { "Computador" },
                    videoMac = Protocol.videoMac(currentPin, nonceS, auth.nonce, sid),
                )
                // registra a sessão ANTES do AUTH_OK: o PC abre o canal de vídeo logo em seguida
                active = session
                try {
                    out.write(Protocol.authOk(Protocol.serverMac(currentPin, auth.nonce, nonceS), session.sessionId, red))
                    out.flush()
                } catch (e: Throwable) {
                    active = null
                    throw e
                }
                session
            }
            releasePermit()
            try {
                listener.onClientConnected(sess)
            } catch (e: Throwable) {
                Log.e("BezraMic", "onClientConnected", e)
                sess.sendControl(Protocol.notice(Protocol.NOTICE_ERROR, "Erro no celular: ${e.javaClass.simpleName}: ${e.message}"))
            }
            controlLoop(sess, input, header, buf)
        } catch (e: Throwable) {
            if (active?.socket !== sock) runCatching { sock.close() }
        } finally {
            deadline.cancel(false)
            releasePermit()
        }
    }

    private fun controlLoop(s: ClientSession, input: DataInputStream, header: ByteArray, buf: ByteArray) {
        s.socket.soTimeout = 6000 // o PC manda PING a cada 1 s
        var reason = "O computador desconectou"
        try {
            while (running && !s.closed) {
                val (frame, len) = Protocol.readFrame(input, header, buf)
                when (frame[0].toInt() and 0xFF) {
                    Protocol.PING -> s.sendControl(Protocol.pong(Protocol.Reader(frame, 1, len).u64()))
                    Protocol.SET_MUTE -> listener.onMuteRequested(Protocol.Reader(frame, 1, len).u8() != 0)
                    Protocol.BYE -> { reason = "O computador encerrou a conexão"; break }
                    Protocol.CLOCK -> s.sendControl(Protocol.clockReply(Protocol.Reader(frame, 1, len).u64(), clockUs()))
                    Protocol.KEYFRAME -> s.video.requestKeyframe()
                    Protocol.MEDIA_QUERY -> safely("MEDIA_QUERY") { listener.onMediaQuery(s) }
                    Protocol.MEDIA_SET -> {
                        // pedido malformado é ignorado (não derruba a sessão de áudio)
                        val set = runCatching { Protocol.parseMediaSet(frame, len) }.getOrNull()
                        if (set != null) safely("MEDIA_SET") { listener.onMediaSet(s, set) }
                    }
                }
            }
        } catch (e: SocketTimeoutException) {
            reason = "Conexão perdida (o computador parou de responder)"
        } catch (e: java.io.EOFException) {
            if (!s.closed) reason = "O computador fechou a conexão"
        } catch (e: Throwable) {
            if (!s.closed) reason = "Conexão perdida (${e.javaClass.simpleName}: ${e.message})"
        }
        val closedByUs = s.closed
        Log.i("BezraMic", "sessão encerrada: ${if (closedByUs) "pelo celular (${s.closeReason})" else reason}")
        s.close(null)
        // Avisa ANTES de liberar a vaga: assim a queda desta sessão chega ao ouvinte antes da
        // conexão da próxima (senão o serviço poderia parar a captura da sessão nova).
        try {
            listener.onClientDisconnected(if (closedByUs) s.closeReason ?: reason else reason)
        } finally {
            synchronized(this) { if (active === s) active = null }
        }
    }

    private inline fun safely(what: String, body: () -> Unit) {
        try { body() } catch (e: Throwable) { Log.e("BezraMic", what, e) }
    }

    // ------------------------------------------------------------- canal de vídeo (TCP 48652)

    private fun videoAcceptLoop() {
        val ss = videoServer ?: return
        while (running) {
            val sock = try { ss.accept() } catch (e: SocketException) { break }
            if (!Protocol.isAllowedPeer(sock.inetAddress) || !videoHandshakes.tryAcquire()) {
                runCatching { sock.close() }
                continue
            }
            spawn("bzmic-video-auth", keep = false) {
                try { handleVideo(sock) } finally { videoHandshakes.release() }
            }
        }
    }

    /**
     * `"BZV1" ‖ u32 sessão ‖ mac_v` em até 5 s. Confere em tempo constante contra a sessão ativa;
     * se não confere, fecha sem responder. Um mac errado para a sessão certa conta como tentativa
     * de PIN no [AuthGuard] (sem isso, o canal de vídeo viraria um oráculo para adivinhar o PIN).
     */
    private fun handleVideo(sock: Socket) {
        val deadline = runCatching {
            watchdog?.schedule({ runCatching { sock.close() } }, VIDEO_HANDSHAKE_TIMEOUT_MS, TimeUnit.MILLISECONDS)
        }.getOrNull()
        if (deadline == null) { runCatching { sock.close() }; return }
        var accepted = false
        try {
            sock.soTimeout = VIDEO_HANDSHAKE_TIMEOUT_MS.toInt()
            val b = ByteArray(Protocol.VIDEO_HELLO_LEN)
            DataInputStream(sock.getInputStream()).readFully(b)
            if (!Protocol.startsWith(b, b.size, Protocol.VIDEO_MAGIC)) return
            val sid = Protocol.readU32(b, 4)
            val sess = active ?: return
            if (sess.closed || sess.sessionId != sid) return
            val expected = sess.videoMac ?: return
            val got = b.copyOfRange(8, 8 + Protocol.MAC_LEN)
            when (val r = limiter.attempt(sock.inetAddress.hostAddress ?: "?") { MessageDigest.isEqual(expected, got) }) {
                AuthLimiter.Result.Ok -> Unit
                is AuthLimiter.Result.Locked -> {
                    if (r.justLocked) listener.onAuthFailed(((r.retryAfterMs + 999) / 1000).toInt())
                    return
                }
                AuthLimiter.Result.BadPin -> return
            }
            if (!deadline.cancel(false)) return
            sock.soTimeout = 0
            sock.tcpNoDelay = true
            runCatching { sock.trafficClass = 0x88 } // DSCP AF41 (vídeo interativo)
            // Buffer de envio pequeno: o congestionamento aparece na nossa fila (que descarta
            // quadros) em vez de acumular segundos de vídeo atrasado dentro do kernel.
            runCatching { sock.sendBufferSize = VIDEO_SEND_BUFFER }
            if (active !== sess || sess.closed) return
            sess.video.attach(sock)
            accepted = true
        } catch (e: Throwable) {
            // prazo estourado, conexão fechada ou lixo: só fecha
        } finally {
            deadline.cancel(false)
            if (!accepted) runCatching { sock.close() }
        }
    }

    companion object {
        const val MAX_PENDING_HANDSHAKES = 4
        const val HANDSHAKE_TIMEOUT_MS = 10_000L
        const val VIDEO_HANDSHAKE_TIMEOUT_MS = 5_000L
        const val VIDEO_SEND_BUFFER = 128 * 1024
    }
}

/** Uma conexão autenticada. `sendAudio` é chamado pela thread de captura. */
class ClientSession(
    val socket: Socket,
    private val out: OutputStream,
    private val udp: DatagramSocket,
    val sessionId: Int,
    val transport: Int,
    val redundancy: Boolean,
    val clientName: String,
    /** `mac_v` esperado no canal de vídeo desta sessão (calculado no handshake). */
    val videoMac: ByteArray? = null,
) {
    /** Saída de vídeo (canal TCP 48652); ociosa até o PC pedir câmera. */
    val video = VideoSender()

    val remoteIp = socket.inetAddress!!
    @Volatile var udpPeer: InetSocketAddress? = null
    @Volatile var closed = false
        private set
    @Volatile var closeReason: String? = null
        private set
    private val writeLock = Any()

    // UDP: pacote pré-alocado [sessão][seq][flags][quadro][quadro anterior]
    private val pkt = ByteArray(4 + 4 + 1 + Protocol.FRAME_BYTES * 2)
    private val prev = ByteArray(Protocol.FRAME_BYTES)
    private var prevState = 0 // 0 = nenhum, 1 = áudio, 2 = silêncio
    private val dgram = DatagramPacket(pkt, pkt.size)

    // TCP: fila com buffers reciclados — a captura nunca bloqueia esperando a rede
    private val pool = ArrayBlockingQueue<ByteArray>(32)
    private val ready = ArrayBlockingQueue<ByteArray>(32)
    private var sender: Thread? = null

    init {
        Protocol.writeU32(pkt, 0, sessionId)
        if (transport == Protocol.TRANSPORT_TCP) {
            repeat(32) { pool.offer(ByteArray(4 + 1 + 4 + 1 + Protocol.FRAME_BYTES)) }
            sender = Thread({ senderLoop() }, "bzmic-tcp-send").apply {
                isDaemon = true
                start()
            }
        }
    }

    fun sendAudio(seq: Int, pcm: ByteArray?) {
        if (closed) return
        if (transport == Protocol.TRANSPORT_UDP) {
            val peer = udpPeer ?: return
            Protocol.writeU32(pkt, 4, seq)
            var flags = if (pcm == null) Protocol.FLAG_SILENT else 0
            var len = 9
            if (pcm != null) { System.arraycopy(pcm, 0, pkt, len, Protocol.FRAME_BYTES); len += Protocol.FRAME_BYTES }
            if (redundancy && prevState != 0) {
                flags = flags or Protocol.FLAG_HAS_PREV
                if (prevState == 2) flags = flags or Protocol.FLAG_PREV_SILENT
                else { System.arraycopy(prev, 0, pkt, len, Protocol.FRAME_BYTES); len += Protocol.FRAME_BYTES }
            }
            pkt[8] = flags.toByte()
            if (redundancy) {
                if (pcm != null) { System.arraycopy(pcm, 0, prev, 0, Protocol.FRAME_BYTES); prevState = 1 } else prevState = 2
            }
            dgram.setData(pkt, 0, len)
            dgram.socketAddress = peer
            try { udp.send(dgram) } catch (_: Exception) { }
        } else {
            val b = pool.poll() ?: ready.poll() ?: return // rede travada: descarta o mais antigo
            val payload = 1 + 4 + 1 + (if (pcm != null) Protocol.FRAME_BYTES else 0)
            Protocol.writeU32(b, 0, payload)
            b[4] = Protocol.AUDIO.toByte()
            Protocol.writeU32(b, 5, seq)
            b[9] = (if (pcm == null) Protocol.FLAG_SILENT else 0).toByte()
            if (pcm != null) System.arraycopy(pcm, 0, b, 10, Protocol.FRAME_BYTES)
            if (!ready.offer(b)) pool.offer(b)
        }
    }

    private fun senderLoop() {
        Process.setThreadPriority(Process.THREAD_PRIORITY_AUDIO)
        try {
            while (!closed) {
                val b = ready.poll(200, TimeUnit.MILLISECONDS) ?: continue
                val len = 4 + Protocol.readU32(b, 0)
                synchronized(writeLock) { out.write(b, 0, len) }
                pool.offer(b)
            }
        } catch (e: Exception) {
            Log.w("BezraMic", "envio TCP falhou: ${e.javaClass.simpleName}: ${e.message}")
            close(null)
        }
    }

    /**
     * Mensagens de controle saem sempre por uma thread própria, em ordem. Quem chama pode estar
     * na thread principal (mudo, ajustes, estado periódico), e o Android proíbe rede nela
     * (NetworkOnMainThreadException), o que derrubava a conexão logo depois de conectar.
     */
    private val control = Executors.newSingleThreadExecutor { r -> Thread(r, "bzmic-control").apply { isDaemon = true } }

    fun sendControl(bytes: ByteArray) {
        if (closed) return
        runCatching { control.execute { writeControl(bytes) } }
    }

    private fun writeControl(bytes: ByteArray) {
        if (closed) return
        try { synchronized(writeLock) { out.write(bytes); out.flush() } } catch (e: Exception) {
            Log.w("BezraMic", "envio de controle falhou: ${e.javaClass.simpleName}: ${e.message}")
            close(null)
        }
    }

    fun close(reason: String?, code: Int = Protocol.BYE_NORMAL) {
        if (closed) return
        closeReason = reason
        closed = true
        video.close()
        // Encerramento ordenado: BYE, depois FIN (shutdownOutput), e só então fecha. Fechar direto
        // com dados não lidos faz o Android mandar RST, e o Windows descarta o BYE: o PC só via
        // "o celular encerrou a conexão", sem o motivo.
        // Também fora da thread de quem chamou (pode ser a principal), depois das mensagens na fila.
        val finish = Runnable {
            runCatching { synchronized(writeLock) { out.write(Protocol.bye(code)); out.flush() } }
            runCatching { socket.shutdownOutput() }
            runCatching { Thread.sleep(400) }
            runCatching { socket.close() }
        }
        val queued = runCatching { control.execute(finish) }.isSuccess
        control.shutdown()
        if (!queued) Thread(finish, "bzmic-close").apply { isDaemon = true; start() }
    }
}
