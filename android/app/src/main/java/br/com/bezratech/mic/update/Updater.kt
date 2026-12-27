package br.com.bezratech.mic.update

import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.content.pm.PackageInfo
import android.content.pm.PackageInstaller
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.provider.MediaStore
import android.provider.Settings
import android.util.Log
import androidx.annotation.RequiresApi
import androidx.core.content.pm.PackageInfoCompat
import br.com.bezratech.mic.BuildConfig
import br.com.bezratech.mic.state.MicState
import br.com.bezratech.mic.state.Phase
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import org.json.JSONObject
import java.io.File
import java.net.HttpURLConnection
import java.net.URL
import java.security.MessageDigest
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Atualização pelo próprio app: confere a última versão publicada no GitHub, baixa o APK
 * e pede ao Android para instalar por cima (o usuário só confirma).
 *
 * Segurança: só HTTPS do GitHub (inclusive nos redirecionamentos), exige e confere tamanho e
 * SHA-256 informados pelo GitHub (de novo ao gravar na sessão do instalador, contra troca do
 * arquivo entre a conferência e a instalação), exige o mesmo pacote com versionCode maior
 * (sem downgrade) e a mesma chave de assinatura do app instalado. Com o certificado oficial
 * fixado no build ([BuildConfig.RELEASE_CERT_SHA256]), APK assinado por outra chave é recusado
 * (nunca vira "reinstale").
 *
 * Nada fica parado em "Instalando" para sempre: um vigia ([UpdateLogic.watchdog]) desiste com
 * erro e "Tentar de novo" se o Android não responder, sessões velhas são abandonadas e o pedido
 * de confirmação do Android fica num botão ("Confirmar") caso a janela não abra ou seja fechada.
 *
 * Chave diferente (versões antigas assinadas com chave temporária): o CI publica o certificado
 * do APK (BezraMic-Android.cert.txt) e o app já sabe, antes de baixar, que precisa reinstalar;
 * a reinstalação guiada salva o APK em Downloads e abre a desinstalação do Android.
 *
 * Nunca instala durante uma transmissão: a instalação fecha o app e derruba o PC.
 */
object Updater {
    private const val API = "https://api.github.com/repos/Davibzf/BezraMic/releases/latest"
    const val PAGE = "https://github.com/Davibzf/BezraMic/releases/latest"
    const val DIRECT_APK = "https://github.com/Davibzf/BezraMic/releases/latest/download/BezraMic-Android.apk"
    private const val ASSET = "BezraMic-Android.apk"
    private const val CERT_ASSET = "BezraMic-Android.cert.txt"
    /** Limite de sanidade: o APK tem poucos MB; um tamanho absurdo na API não enche o disco. */
    private const val MAX_APK_BYTES = 200L * 1024 * 1024
    internal const val UNOFFICIAL = "O arquivo baixado não tem a assinatura oficial do Bezra Mic. Não instale."
    private const val APK_MIME = "application/vnd.android.package-archive"

    enum class Stage { IDLE, AVAILABLE, DOWNLOADING, NEEDS_PERMISSION, INSTALLING, NEEDS_REINSTALL, REINSTALL_READY, ERROR }

    data class State(
        val stage: Stage = Stage.IDLE,
        val version: String = "",
        val progress: Float = 0f,
        val message: String? = null,
        /** INSTALLING: o Android pediu confirmação; o cartão mostra "Confirmar" (reabre a janela). */
        val confirmPending: Boolean = false,
        /** DOWNLOADING: baixando para a reinstalação (não instala no fim). */
        val forReinstall: Boolean = false,
        /** REINSTALL_READY: nome do arquivo salvo em Downloads (null: baixado pelo navegador). */
        val savedFile: String? = null,
    )

    private val _state = MutableStateFlow(State())
    val state: StateFlow<State> = _state.asStateFlow()

    private data class Remote(val version: String, val url: String, val size: Long, val sha256: String?, val certUrl: String?)

    @Volatile private var remote: Remote? = null
    @Volatile private var checkedAt = 0L
    private val busy = AtomicBoolean(false)

    // sessão do instalador em andamento (vigiada até ter um resultado)
    @Volatile private var sessionId = -1
    @Volatile private var committedAt = 0L
    @Volatile private var pendingConfirm: Intent? = null
    @Volatile private var foreground = false
    private val cleanedStale = AtomicBoolean(false)
    private val main by lazy { Handler(Looper.getMainLooper()) }
    private var watchdogTick: Runnable? = null

    private fun set(f: (State) -> State) = _state.update(f)

    /** Compara "1.2.3" (aceita "v" na frente). */
    fun isNewer(remote: String, current: String): Boolean {
        fun parse(v: String) = v.trim().trimStart('v', 'V').split('.', '-', '+').take(3).map { it.toIntOrNull() ?: 0 }.let { it + List(3 - it.size) { 0 } }
        val r = parse(remote)
        val c = parse(current)
        for (i in 0 until 3) if (r[i] != c[i]) return r[i] > c[i]
        return false
    }

    /** Confere em segundo plano (no máximo a cada 6 h, a não ser que `force`). */
    fun check(ctx: Context, force: Boolean = false) {
        if (!BuildConfig.SELF_UPDATE) return // versão da Play: quem atualiza é a loja
        val now = System.currentTimeMillis()
        if (busy.get() || (!force && now - checkedAt < 6 * 3600_000L)) return
        if (_state.value.stage in setOf(Stage.DOWNLOADING, Stage.INSTALLING)) return
        checkedAt = now
        val app = ctx.applicationContext
        Thread({
            try {
                val conn = (URL(API).openConnection() as HttpURLConnection).apply {
                    connectTimeout = 10_000; readTimeout = 20_000
                    setRequestProperty("Accept", "application/vnd.github+json")
                    setRequestProperty("User-Agent", "BezraMic-Android/${BuildConfig.VERSION_NAME}")
                }
                require(conn.responseCode == 200) { "HTTP ${conn.responseCode}" }
                val body = conn.inputStream.use { readLimited(it, 2 * 1024 * 1024) }.toString(Charsets.UTF_8)
                val j = JSONObject(body)
                val tag = j.optString("tag_name")
                if (j.optBoolean("draft") || j.optBoolean("prerelease") || !isNewer(tag, BuildConfig.VERSION_NAME)) {
                    // já atualizado: apaga o APK baixado da versão anterior
                    if (!busy.get()) apkFile(app).parentFile?.deleteRecursively()
                    return@Thread
                }
                val assets = j.optJSONArray("assets") ?: return@Thread
                var apk: org.json.JSONObject? = null
                var certUrl: String? = null
                for (i in 0 until assets.length()) {
                    val a = assets.getJSONObject(i)
                    when (a.optString("name")) {
                        ASSET -> apk = a
                        CERT_ASSET -> certUrl = a.optString("browser_download_url").takeIf { it.isNotEmpty() }
                    }
                }
                val a = apk ?: return@Thread
                val digest = a.optString("digest").takeIf { it.startsWith("sha256:") }?.removePrefix("sha256:")
                    ?.takeIf { d -> d.length == 64 && d.all { it in '0'..'9' || it in 'a'..'f' || it in 'A'..'F' } }
                val version = tag.trimStart('v', 'V')
                remote = Remote(version, a.getString("browser_download_url"), a.getLong("size"), digest, certUrl)
                set { UpdateLogic.onRemoteFound(it, version) }
                // o Android pode reiniciar o app quando o usuário dá a permissão de instalar:
                // se foi isso, continua a atualização sozinho (uma vez só: a marca é apagada antes)
                if (resumePending(app) && canInstall(app)) {
                    setResumePending(app, false)
                    start(app)
                }
            } catch (e: Exception) {
                Log.i("BezraMic", "atualização: ${e.message}")
            }
        }, "bzmic-update-check").apply { isDaemon = true; start() }
    }

    internal fun allowedHost(url: URL) = url.protocol == "https" && url.userInfo == null &&
        (url.host == "github.com" || url.host.endsWith(".githubusercontent.com"))

    private fun readLimited(input: java.io.InputStream, max: Int): ByteArray {
        val out = java.io.ByteArrayOutputStream()
        val buf = ByteArray(16 * 1024)
        while (true) {
            val n = input.read(buf)
            if (n < 0) break
            out.write(buf, 0, n)
            require(out.size() <= max) { "resposta grande demais" }
        }
        return out.toByteArray()
    }

    internal fun sha256Hex(f: File): String {
        val md = MessageDigest.getInstance("SHA-256")
        f.inputStream().use { input ->
            val buf = ByteArray(64 * 1024)
            while (true) { val n = input.read(buf); if (n < 0) break; md.update(buf, 0, n) }
        }
        return hex(md.digest())
    }

    private fun hex(b: ByteArray) = b.joinToString("") { "%02x".format(it) }

    private fun apkFile(ctx: Context) = File(ctx.cacheDir, "update/$ASSET")

    /** Transmitindo para o PC: a instalação mataria a transmissão. */
    private fun streaming() = MicState.ui.value.phase == Phase.STREAMING

    /** Botão "Atualizar" / "Tentar de novo": baixa (se preciso) e instala. Idempotente. */
    fun start(ctx: Context) {
        if (!BuildConfig.SELF_UPDATE) return // versão da Play: quem atualiza é a loja
        val r = remote ?: return
        if (streaming()) return // a tela mostra "Termine a transmissão para atualizar"
        if (_state.value.stage == Stage.INSTALLING && sessionAlive(ctx)) return // já instalando
        if (!busy.compareAndSet(false, true)) return
        val app = ctx.applicationContext
        endSession(app, abandon = true)
        abandonStaleSessions(app)
        set { it.copy(stage = Stage.DOWNLOADING, progress = 0f, message = null, confirmPending = false, forReinstall = false) }
        Thread({
            try {
                // chave diferente já anunciada pelo CI: nem baixa, vai direto para a reinstalação guiada
                if (UpdateLogic.judgeHint(installedSigners(app), fetchCertHint(r), BuildConfig.RELEASE_CERT_SHA256) == UpdateLogic.Hint.DIFFERENT) {
                    set { it.copy(stage = Stage.NEEDS_REINSTALL, message = null) }
                    return@Thread
                }
                val (f, sha) = ensureApk(app, r)
                proceed(app, f, sha)
            } catch (e: Exception) {
                Log.w("BezraMic", "atualização", e)
                set { it.copy(stage = Stage.ERROR, message = "Não consegui atualizar: ${e.message}") }
            } finally {
                busy.set(false)
            }
        }, "bzmic-update").apply { isDaemon = true; start() }
    }

    /** APK em cache conferido (tamanho + SHA-256 do GitHub); baixa de novo se preciso. */
    private fun ensureApk(app: Context, r: Remote): Pair<File, String> {
        val sha = requireNotNull(r.sha256) { "o GitHub não informou o SHA-256 do APK; baixe pela página de versões" }
        require(r.size in 1..MAX_APK_BYTES) { "tamanho inesperado (${r.size} bytes)" }
        val f = apkFile(app)
        // arquivo de uma tentativa anterior só vale se o SHA-256 ainda conferir
        if (!(f.exists() && f.length() == r.size && sha256Hex(f).equals(sha, ignoreCase = true))) download(r, sha, f)
        return f to sha
    }

    /** Abre a URL seguindo os redirecionamentos do GitHub e conferindo cada endereço. */
    private fun openGithub(start: URL, connectMs: Int, readMs: Int): HttpURLConnection {
        var url = start
        var hops = 0
        while (true) {
            require(allowedHost(url)) { "endereço inesperado: ${url.host}" }
            val conn = (url.openConnection() as HttpURLConnection).apply {
                instanceFollowRedirects = false
                connectTimeout = connectMs; readTimeout = readMs
                setRequestProperty("User-Agent", "BezraMic-Android/${BuildConfig.VERSION_NAME}")
            }
            val code = conn.responseCode
            if (code in 300..399 && hops++ < 5) {
                val location = conn.getHeaderField("Location")
                conn.disconnect()
                requireNotNull(location) { "redirecionamento sem destino" }
                url = URL(url, location)
                continue
            }
            if (code != 200) { conn.disconnect(); throw IllegalStateException("HTTP $code") }
            return conn
        }
    }

    /** Certificado anunciado pelo CI (só uma dica: a assinatura real do APK é que decide). */
    private fun fetchCertHint(r: Remote): String? {
        val u = r.certUrl ?: return null
        return runCatching {
            val conn = openGithub(URL(u), 10_000, 10_000)
            try { UpdateLogic.parseCertAsset(conn.inputStream.use { readLimited(it, 4096) }.toString(Charsets.US_ASCII)) }
            finally { conn.disconnect() }
        }.onFailure { Log.i("BezraMic", "atualização: certificado anunciado indisponível (${it.message})") }.getOrNull()
    }

    private fun download(r: Remote, sha: String, dest: File) {
        val conn = openGithub(URL(r.url), 15_000, 30_000)
        dest.parentFile?.mkdirs()
        val tmp = File(dest.path + ".part")
        val md = MessageDigest.getInstance("SHA-256")
        var got = 0L
        var lastPct = -1
        try {
            conn.inputStream.use { input ->
                tmp.outputStream().use { out ->
                    val buf = ByteArray(64 * 1024)
                    while (true) {
                        val n = input.read(buf)
                        if (n < 0) break
                        got += n
                        require(got <= r.size) { "o arquivo é maior que o anunciado" }
                        out.write(buf, 0, n)
                        md.update(buf, 0, n)
                        val pct = (got * 100 / r.size.coerceAtLeast(1)).toInt()
                        if (pct != lastPct) { lastPct = pct; set { it.copy(progress = pct / 100f) } }
                    }
                }
            }
            require(got == r.size) { "download incompleto" }
            require(hex(md.digest()).equals(sha, ignoreCase = true)) { "o arquivo não confere (SHA-256)" }
            dest.delete()
            require(tmp.renameTo(dest)) { "não consegui salvar o arquivo" }
        } finally {
            conn.disconnect()
            tmp.delete()
        }
    }

    @Suppress("DEPRECATION")
    private fun signatures(info: PackageInfo?): Set<String> {
        if (info == null) return emptySet()
        val sigs = if (Build.VERSION.SDK_INT >= 28) {
            val si = info.signingInfo ?: return emptySet()
            if (si.hasMultipleSigners()) si.apkContentsSigners else si.signingCertificateHistory
        } else info.signatures
        return sigs.orEmpty().map { s -> hex(MessageDigest.getInstance("SHA-256").digest(s.toByteArray())) }.toSet()
    }

    @Suppress("DEPRECATION")
    private val signFlag get() = if (Build.VERSION.SDK_INT >= 28) PackageManager.GET_SIGNING_CERTIFICATES else PackageManager.GET_SIGNATURES

    private fun installedSigners(ctx: Context): Set<String> =
        signatures(runCatching { ctx.packageManager.getPackageInfo(ctx.packageName, signFlag) }.getOrNull())

    /**
     * `false` se há certificado oficial fixado no build e o APK não foi assinado por ele.
     * Sem certificado fixado, aceita (decide a comparação com o app instalado).
     */
    internal fun matchesPinnedCert(signers: Set<String>, pinned: String = BuildConfig.RELEASE_CERT_SHA256): Boolean =
        pinned.isEmpty() || signers.any { it.equals(pinned, ignoreCase = true) }

    private fun archiveSigners(ctx: Context, apk: File): Set<String> =
        signatures(runCatching { ctx.packageManager.getPackageArchiveInfo(apk.path, signFlag) }.getOrNull())

    private fun rejectUnofficial(apk: File) {
        Log.w("BezraMic", "atualização: APK sem a assinatura oficial")
        apk.delete()
        set { it.copy(stage = Stage.ERROR, message = UNOFFICIAL, confirmPending = false) }
    }

    /** Confere pacote, versão e assinatura do APK baixado (a palavra final, sempre). */
    private fun judgeDownloaded(ctx: Context, apk: File): UpdateLogic.Signers {
        val pm = ctx.packageManager
        val installed = pm.getPackageInfo(ctx.packageName, signFlag)
        val archive = pm.getPackageArchiveInfo(apk.path, signFlag)
        // outro pacote, ou versão igual/mais antiga (downgrade para uma versão com falha conhecida): recusa
        require(archive != null && archive.packageName == ctx.packageName) { "o arquivo baixado não é o Bezra Mic" }
        require(PackageInfoCompat.getLongVersionCode(archive) > PackageInfoCompat.getLongVersionCode(installed)) {
            "o arquivo baixado não é mais novo que a versão instalada"
        }
        return UpdateLogic.judgeApk(signatures(installed), signatures(archive), BuildConfig.RELEASE_CERT_SHA256)
    }

    private fun proceed(ctx: Context, apk: File, sha: String) {
        when (judgeDownloaded(ctx, apk)) {
            // com o certificado oficial conhecido, chave diferente é arquivo adulterado: nunca sugere reinstalar
            UpdateLogic.Signers.UNOFFICIAL -> { rejectUnofficial(apk); return }
            // versões antigas foram assinadas com chaves temporárias: o Android não aceita por cima
            UpdateLogic.Signers.DIFFERENT -> { set { it.copy(stage = Stage.NEEDS_REINSTALL, message = null) }; return }
            UpdateLogic.Signers.SAME -> Unit
        }
        if (!canInstall(ctx)) {
            set { it.copy(stage = Stage.NEEDS_PERMISSION) }
            return
        }
        // a transmissão pode ter começado durante o download: o APK fica guardado para depois
        if (streaming()) {
            set { it.copy(stage = Stage.AVAILABLE) }
            return
        }
        install(ctx, apk, sha)
    }

    private fun prefs(ctx: Context) = ctx.getSharedPreferences("update", Context.MODE_PRIVATE)
    private fun resumePending(ctx: Context) = prefs(ctx).getBoolean("resume", false)
    private fun setResumePending(ctx: Context, v: Boolean) = prefs(ctx).edit().putBoolean("resume", v).apply()
    private fun canInstall(ctx: Context) = ctx.packageManager.canRequestPackageInstalls()

    /** Abre a tela do Android para permitir instalar atualizações pelo Bezra Mic. */
    fun openPermission(ctx: Context) {
        if (!BuildConfig.SELF_UPDATE) return // versão da Play: quem atualiza é a loja
        setResumePending(ctx, true)
        runCatching {
            ctx.startActivity(
                Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, Uri.parse("package:${ctx.packageName}"))
                    .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            )
        }.onFailure {
            setResumePending(ctx, false)
            set { it.copy(stage = Stage.ERROR, message = "Abra Configurações > Apps > Bezra Mic e permita instalar apps.") }
        }
    }

    /** App voltou para a tela: confere atualizações, retoma após a permissão e vigia a instalação. */
    fun onResume(ctx: Context) {
        if (!BuildConfig.SELF_UPDATE) return // versão da Play: quem atualiza é a loja
        foreground = true
        val app = ctx.applicationContext
        // na primeira abertura do processo: sessões que ficaram de uma tentativa anterior (app fechado no meio)
        if (_state.value.stage != Stage.INSTALLING && cleanedStale.compareAndSet(false, true)) abandonStaleSessions(app)
        check(app)
        val s = _state.value
        if (s.stage == Stage.NEEDS_PERMISSION && canInstall(app) && !busy.get()) {
            setResumePending(app, false)
            start(app)
        }
        // voltou da janela do Android: confere logo se a sessão ainda existe (resultado perdido?)
        if (s.stage == Stage.INSTALLING) scheduleWatchdog(app, 5_000)
    }

    fun onPause() { foreground = false }

    // ------------------------------------------------------------ sessão do instalador

    private fun sessionAlive(ctx: Context): Boolean {
        val id = sessionId
        return id >= 0 && runCatching { ctx.packageManager.packageInstaller.getSessionInfo(id) != null }.getOrDefault(false)
    }

    /** Abandona as sessões deste app que ficaram abertas (exceto a vigiada agora). */
    private fun abandonStaleSessions(ctx: Context) {
        runCatching {
            val installer = ctx.packageManager.packageInstaller
            for (info in installer.mySessions) {
                if (info.sessionId == sessionId) continue
                runCatching { installer.abandonSession(info.sessionId) }
            }
        }
    }

    private fun endSession(ctx: Context, abandon: Boolean) {
        val id = sessionId
        sessionId = -1
        pendingConfirm = null
        watchdogTick?.let { main.removeCallbacks(it) }
        watchdogTick = null
        if (abandon && id >= 0) runCatching { ctx.packageManager.packageInstaller.abandonSession(id) }
    }

    private fun scheduleWatchdog(ctx: Context, delayMs: Long) {
        val app = ctx.applicationContext
        main.post {
            watchdogTick?.let { main.removeCallbacks(it) }
            val tick = Runnable { runWatchdog(app) }
            watchdogTick = tick
            main.postDelayed(tick, delayMs)
        }
    }

    private fun runWatchdog(ctx: Context) {
        val s = _state.value
        val verdict = UpdateLogic.watchdog(
            installing = s.stage == Stage.INSTALLING && sessionId >= 0,
            sessionAlive = sessionAlive(ctx),
            confirmPending = s.confirmPending,
            elapsedMs = SystemClock.elapsedRealtime() - committedAt,
            foreground = foreground,
        )
        when (verdict) {
            UpdateLogic.Watchdog.NONE -> Unit
            UpdateLogic.Watchdog.RECHECK -> scheduleWatchdog(ctx, 20_000)
            UpdateLogic.Watchdog.FAIL -> {
                Log.w("BezraMic", "atualização: o instalador não respondeu (sessão $sessionId)")
                endSession(ctx, abandon = true)
                clearRestore(ctx)
                set { it.copy(stage = Stage.ERROR, confirmPending = false, message = "A instalação não foi concluída. Toque em Tentar de novo.") }
            }
        }
    }

    private fun install(ctx: Context, apk: File, sha: String) {
        set { it.copy(stage = Stage.INSTALLING, progress = 1f, confirmPending = false, message = null) }
        val installer = ctx.packageManager.packageInstaller
        val params = PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL).apply {
            setAppPackageName(ctx.packageName)
            // sem janela quando o Android permite (o Bezra Mic instalou a versão atual)
            if (Build.VERSION.SDK_INT >= 31) setRequireUserAction(PackageInstaller.SessionParams.USER_ACTION_NOT_REQUIRED)
        }
        val id = installer.createSession(params)
        try {
            installer.openSession(id).use { s ->
                // confere o SHA-256 dos bytes que de fato vão para o instalador (sem janela entre conferir e instalar)
                val md = MessageDigest.getInstance("SHA-256")
                s.openWrite("base.apk", 0, apk.length()).use { out ->
                    apk.inputStream().use { input ->
                        val buf = ByteArray(64 * 1024)
                        while (true) { val n = input.read(buf); if (n < 0) break; md.update(buf, 0, n); out.write(buf, 0, n) }
                    }
                    s.fsync(out)
                }
                require(hex(md.digest()).equals(sha, ignoreCase = true)) { "o arquivo mudou antes de instalar (SHA-256)" }
                // Mutável: o instalador do sistema preenche os extras do resultado (obrigatório no
                // Android 12+). A intent é explícita (componente e pacote do próprio app, receptor
                // não exportado): o Android 14+ entrega, e nenhum outro app a recebe.
                val flags = PendingIntent.FLAG_UPDATE_CURRENT or (if (Build.VERSION.SDK_INT >= 31) PendingIntent.FLAG_MUTABLE else 0)
                val pi = PendingIntent.getBroadcast(ctx, id, Intent(ctx, InstallReceiver::class.java).setPackage(ctx.packageName), flags)
                // lembra se o microfone estava ligado, para religar quando o usuário abrir a versão nova
                saveRestore(ctx)
                sessionId = id
                committedAt = SystemClock.elapsedRealtime()
                s.commit(pi.intentSender)
            }
            scheduleWatchdog(ctx, 20_000)
        } catch (e: Exception) {
            if (sessionId == id) sessionId = -1
            clearRestore(ctx)
            runCatching { installer.abandonSession(id) }
            throw e
        }
    }

    /** Botão "Confirmar": reabre a janela de confirmação do Android (bloqueada ou fechada antes). */
    fun confirmInstall(ctx: Context) {
        if (!BuildConfig.SELF_UPDATE) return // versão da Play: quem atualiza é a loja
        val confirm = pendingConfirm
        if (confirm == null || !sessionAlive(ctx)) {
            endSession(ctx, abandon = true)
            set { it.copy(stage = Stage.ERROR, confirmPending = false, message = "A instalação não foi concluída. Toque em Tentar de novo.") }
            return
        }
        val ok = runCatching { ctx.startActivity(Intent(confirm).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)) }.isSuccess
        if (!ok) {
            endSession(ctx, abandon = true)
            set { it.copy(stage = Stage.ERROR, confirmPending = false, message = "O Android não abriu a confirmação. Toque em Tentar de novo.") }
        }
    }

    internal fun onInstallStatus(ctx: Context, intent: Intent) {
        val app = ctx.applicationContext
        val id = intent.getIntExtra(PackageInstaller.EXTRA_SESSION_ID, -1)
        // resultado de uma sessão antiga (já abandonada/substituída): ignora
        if (id >= 0 && sessionId >= 0 && id != sessionId) return
        val status = intent.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE)
        val detail = intent.getStringExtra(PackageInstaller.EXTRA_STATUS_MESSAGE)
        when (UpdateLogic.statusKind(status, detail)) {
            UpdateLogic.StatusKind.CONFIRM -> {
                @Suppress("DEPRECATION")
                val confirm = if (Build.VERSION.SDK_INT >= 33) intent.getParcelableExtra(Intent.EXTRA_INTENT, Intent::class.java)
                else intent.getParcelableExtra(Intent.EXTRA_INTENT)
                if (confirm == null) {
                    endSession(app, abandon = true)
                    set { it.copy(stage = Stage.ERROR, confirmPending = false, message = UpdateLogic.failureMessage(status, detail)) }
                    return
                }
                pendingConfirm = confirm
                // o botão "Confirmar" fica no cartão: se o Android barrar a janela (app em segundo
                // plano) ou o usuário fechá-la, ele reabre; startActivity não avisa quando é barrado
                set { it.copy(stage = Stage.INSTALLING, confirmPending = true) }
                if (foreground) runCatching { app.startActivity(Intent(confirm).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)) }
            }
            UpdateLogic.StatusKind.SUCCESS -> {
                endSession(app, abandon = false)
                set { State() }
            }
            UpdateLogic.StatusKind.CANCELLED -> {
                endSession(app, abandon = false)
                clearRestore(app)
                set { it.copy(stage = Stage.AVAILABLE, confirmPending = false, message = UpdateLogic.failureMessage(status, detail)) }
            }
            UpdateLogic.StatusKind.SIGNATURE_CONFLICT -> {
                endSession(app, abandon = false)
                clearRestore(app)
                val apk = apkFile(app)
                if (!matchesPinnedCert(archiveSigners(app, apk))) rejectUnofficial(apk)
                else set { it.copy(stage = Stage.NEEDS_REINSTALL, confirmPending = false, message = null) }
            }
            UpdateLogic.StatusKind.CORRUPT -> {
                endSession(app, abandon = false)
                clearRestore(app)
                apkFile(app).delete() // baixa de novo no "Tentar de novo"
                set { it.copy(stage = Stage.ERROR, confirmPending = false, message = UpdateLogic.failureMessage(status, detail)) }
            }
            UpdateLogic.StatusKind.FAILED -> {
                endSession(app, abandon = false)
                clearRestore(app)
                set { it.copy(stage = Stage.ERROR, confirmPending = false, message = UpdateLogic.failureMessage(status, detail)) }
            }
        }
    }

    // ------------------------------------------------------------ reinstalação guiada (chave diferente)

    /**
     * Botão "Reinstalar": salva o APK conferido em Downloads (Android 10+) e passa para o passo
     * "Desinstalar". No Android 8/9 (salvar em Downloads exigiria outra permissão), baixa pelo navegador.
     */
    fun prepareReinstall(ctx: Context) {
        if (!BuildConfig.SELF_UPDATE) return // versão da Play: quem atualiza é a loja
        val r = remote
        val app = ctx.applicationContext
        if (r == null || Build.VERSION.SDK_INT < 29) {
            if (openBrowserDownload(ctx)) set { it.copy(stage = Stage.REINSTALL_READY, savedFile = null, message = null) }
            else set { it.copy(message = "Não encontrei um navegador. Baixe em github.com/Davibzf/BezraMic/releases.") }
            return
        }
        if (!busy.compareAndSet(false, true)) return
        set { it.copy(stage = Stage.DOWNLOADING, progress = 0f, message = null, forReinstall = true) }
        Thread({
            try {
                val (f, sha) = ensureApk(app, r)
                when (judgeDownloaded(app, f)) {
                    UpdateLogic.Signers.UNOFFICIAL -> rejectUnofficial(f)
                    // o anúncio estava errado e a chave é a mesma: atualiza por cima, sem desinstalar
                    UpdateLogic.Signers.SAME -> { set { it.copy(forReinstall = false) }; proceed(app, f, sha) }
                    UpdateLogic.Signers.DIFFERENT -> {
                        val name = if (Build.VERSION.SDK_INT >= 29) saveToDownloads(app, f, r.version) else return@Thread
                        set { it.copy(stage = Stage.REINSTALL_READY, savedFile = name, forReinstall = false, message = null) }
                    }
                }
            } catch (e: Exception) {
                Log.w("BezraMic", "reinstalação", e)
                // plano B: o navegador baixa para Downloads
                if (openBrowserDownload(app)) set { it.copy(stage = Stage.REINSTALL_READY, savedFile = null, forReinstall = false, message = null) }
                else set { it.copy(stage = Stage.NEEDS_REINSTALL, forReinstall = false, message = "Não consegui baixar: ${e.message}") }
            } finally {
                busy.set(false)
            }
        }, "bzmic-reinstall").apply { isDaemon = true; start() }
    }

    private fun openBrowserDownload(ctx: Context): Boolean = runCatching {
        // sem navegador instalado, startActivity lança ActivityNotFoundException
        ctx.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(DIRECT_APK)).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
    }.isSuccess

    /** Copia o APK para Downloads (MediaStore: sem permissão de armazenamento). Devolve o nome salvo. */
    @RequiresApi(29)
    private fun saveToDownloads(ctx: Context, apk: File, version: String): String {
        val cr = ctx.contentResolver
        val coll = MediaStore.Downloads.getContentUri(MediaStore.VOLUME_EXTERNAL_PRIMARY)
        val wanted = "BezraMic-Android-$version.apk"
        // cópia anterior salva por este app (só as nossas são visíveis/apagáveis sem permissão)
        runCatching { cr.delete(coll, "${MediaStore.MediaColumns.DISPLAY_NAME}=?", arrayOf(wanted)) }
        val values = ContentValues().apply {
            put(MediaStore.MediaColumns.DISPLAY_NAME, wanted)
            put(MediaStore.MediaColumns.MIME_TYPE, APK_MIME)
            put(MediaStore.MediaColumns.RELATIVE_PATH, Environment.DIRECTORY_DOWNLOADS)
            put(MediaStore.MediaColumns.IS_PENDING, 1)
        }
        val uri = requireNotNull(cr.insert(coll, values)) { "não consegui criar o arquivo em Downloads" }
        try {
            requireNotNull(cr.openOutputStream(uri)) { "não consegui gravar em Downloads" }.use { out ->
                apk.inputStream().use { it.copyTo(out, 64 * 1024) }
            }
            cr.update(uri, ContentValues().apply { put(MediaStore.MediaColumns.IS_PENDING, 0) }, null, null)
        } catch (e: Exception) {
            runCatching { cr.delete(uri, null, null) }
            throw e
        }
        // o Android pode ter renomeado ("… (1).apk") se já havia um arquivo com o mesmo nome
        return runCatching {
            cr.query(uri, arrayOf(MediaStore.MediaColumns.DISPLAY_NAME), null, null, null)?.use { c ->
                if (c.moveToFirst()) c.getString(0) else null
            }
        }.getOrNull() ?: wanted
    }

    /** Botão "Desinstalar": abre a desinstalação do Android (exige REQUEST_DELETE_PACKAGES no manifesto). */
    fun uninstallForReinstall(ctx: Context) {
        if (!BuildConfig.SELF_UPDATE) return // versão da Play: quem atualiza é a loja
        val ok = runCatching {
            ctx.startActivity(Intent(Intent.ACTION_DELETE, Uri.parse("package:${ctx.packageName}")).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
        }.isSuccess
        if (!ok) set { it.copy(message = "Desinstale em Configurações > Apps > Bezra Mic e depois abra o arquivo em Downloads.") }
    }

    // ------------------------------------------------------------ depois de atualizar

    const val EXTRA_RESTORE = "br.com.bezratech.mic.RESTORE_ACTIVE"

    private fun saveRestore(ctx: Context) {
        prefs(ctx).edit()
            .putBoolean("restore_active", MicState.ui.value.phase != Phase.OFF)
            .putLong("restore_from", BuildConfig.VERSION_CODE.toLong())
            .apply()
    }

    private fun clearRestore(ctx: Context) = prefs(ctx).edit().remove("restore_active").remove("restore_from").apply()

    /** O microfone estava ligado antes da atualização (para o texto da notificação). */
    internal fun wasActiveBeforeUpdate(ctx: Context): Boolean = UpdateLogic.shouldRestoreActive(
        prefs(ctx).getBoolean("restore_active", false), prefs(ctx).getLong("restore_from", 0), BuildConfig.VERSION_CODE.toLong(),
    )

    /**
     * Chamado com o app na tela, uma vez por processo: `true` se acabou de atualizar e o microfone
     * estava ligado antes (a tela então religa, com as permissões já dadas). Apaga a marca sempre.
     */
    fun consumeRestoreAfterUpdate(ctx: Context): Boolean {
        if (_state.value.stage == Stage.INSTALLING) return false
        val restore = wasActiveBeforeUpdate(ctx)
        if (prefs(ctx).contains("restore_from")) clearRestore(ctx)
        return restore
    }
}

/**
 * Depois de atualizar, o Android fecha o app e não deixa reabri-lo sozinho (abrir telas a partir
 * de segundo plano é bloqueado desde o Android 10): avisa com uma notificação para abrir a
 * versão nova com um toque. O microfone nunca liga sozinho aqui: só quando o usuário abre o app.
 */
class UpdatedReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        if (intent.action != Intent.ACTION_MY_PACKAGE_REPLACED) return
        val nm = context.getSystemService(android.app.NotificationManager::class.java)
        nm.createNotificationChannel(
            android.app.NotificationChannel("updates", "Atualizações", android.app.NotificationManager.IMPORTANCE_DEFAULT)
        )
        val wasActive = Updater.wasActiveBeforeUpdate(context)
        val launch = context.packageManager.getLaunchIntentForPackage(context.packageName)
            ?.putExtra(Updater.EXTRA_RESTORE, wasActive)
        val open = PendingIntent.getActivity(context, 0, launch, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
        val n = androidx.core.app.NotificationCompat.Builder(context, "updates")
            .setSmallIcon(br.com.bezratech.mic.R.drawable.ic_stat_mic)
            .setColor(androidx.core.content.ContextCompat.getColor(context, br.com.bezratech.mic.R.color.coral))
            .setContentTitle("Bezra Mic atualizado para ${BuildConfig.VERSION_NAME}")
            .setContentText(if (wasActive) "Toque para abrir: o microfone volta a ficar ligado." else "Toque para abrir a versão nova.")
            .setContentIntent(open)
            .setAutoCancel(true)
            .build()
        runCatching { nm.notify(48651, n) }
    }
}

/** Recebe o resultado da instalação (e o pedido de confirmação do usuário). */
class InstallReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) = Updater.onInstallStatus(context, intent)
}
