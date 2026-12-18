package br.com.bezratech.mic.update

import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.PackageInfo
import android.content.pm.PackageInstaller
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.provider.Settings
import android.util.Log
import androidx.core.content.pm.PackageInfoCompat
import br.com.bezratech.mic.BuildConfig
import br.com.bezratech.mic.state.MicState
import br.com.bezratech.mic.state.Phase
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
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
 * Nunca instala durante uma transmissão: a instalação fecha o app e derruba o PC.
 */
object Updater {
    private const val API = "https://api.github.com/repos/Davibzf/BezraMic/releases/latest"
    const val PAGE = "https://github.com/Davibzf/BezraMic/releases/latest"
    private const val ASSET = "BezraMic-Android.apk"
    /** Limite de sanidade: o APK tem poucos MB; um tamanho absurdo na API não enche o disco. */
    private const val MAX_APK_BYTES = 200L * 1024 * 1024
    internal const val UNOFFICIAL = "O arquivo baixado não tem a assinatura oficial do Bezra Mic. Não instale."

    enum class Stage { IDLE, AVAILABLE, DOWNLOADING, NEEDS_PERMISSION, INSTALLING, NEEDS_REINSTALL, ERROR }

    data class State(
        val stage: Stage = Stage.IDLE,
        val version: String = "",
        val progress: Float = 0f,
        val message: String? = null,
    )

    private val _state = MutableStateFlow(State())
    val state: StateFlow<State> = _state.asStateFlow()

    private data class Remote(val version: String, val url: String, val size: Long, val sha256: String?)

    @Volatile private var remote: Remote? = null
    @Volatile private var checkedAt = 0L
    private val busy = AtomicBoolean(false)

    private fun set(f: (State) -> State) { _state.value = f(_state.value) }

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
                for (i in 0 until assets.length()) {
                    val a = assets.getJSONObject(i)
                    if (a.optString("name") != ASSET) continue
                    val digest = a.optString("digest").takeIf { it.startsWith("sha256:") }?.removePrefix("sha256:")
                        ?.takeIf { d -> d.length == 64 && d.all { it in '0'..'9' || it in 'a'..'f' || it in 'A'..'F' } }
                    remote = Remote(tag.trimStart('v'), a.getString("browser_download_url"), a.getLong("size"), digest)
                    set { State(Stage.AVAILABLE, tag.trimStart('v')) }
                    // o Android reinicia o app quando o usuário dá a permissão de instalar:
                    // se foi isso, continua a atualização sozinho
                    if (resumePending(app) && canInstall(app)) {
                        setResumePending(app, false)
                        start(app)
                    }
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

    /** Botão "Atualizar": baixa (se preciso) e instala. */
    fun start(ctx: Context) {
        val r = remote ?: return
        if (streaming()) return // a tela mostra "Termine a transmissão para atualizar"
        if (!busy.compareAndSet(false, true)) return
        val app = ctx.applicationContext
        set { it.copy(stage = Stage.DOWNLOADING, progress = 0f, message = null) }
        Thread({
            try {
                val sha = requireNotNull(r.sha256) { "o GitHub não informou o SHA-256 do APK; baixe pela página de versões" }
                require(r.size in 1..MAX_APK_BYTES) { "tamanho inesperado (${r.size} bytes)" }
                val f = apkFile(app)
                // arquivo de uma tentativa anterior só vale se o SHA-256 ainda conferir
                if (!(f.exists() && f.length() == r.size && sha256Hex(f).equals(sha, ignoreCase = true))) download(r, sha, f)
                proceed(app, f, sha)
            } catch (e: Exception) {
                Log.w("BezraMic", "atualização", e)
                set { it.copy(stage = Stage.ERROR, message = "Não consegui atualizar: ${e.message}") }
            } finally {
                busy.set(false)
            }
        }, "bzmic-update").apply { isDaemon = true; start() }
    }

    private fun download(r: Remote, sha: String, dest: File) {
        var url = URL(r.url)
        var conn: HttpURLConnection
        var hops = 0
        // segue os redirecionamentos do GitHub conferindo cada endereço
        while (true) {
            require(allowedHost(url)) { "endereço inesperado: ${url.host}" }
            conn = (url.openConnection() as HttpURLConnection).apply {
                instanceFollowRedirects = false
                connectTimeout = 15_000; readTimeout = 30_000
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
            require(code == 200) { "HTTP $code" }
            break
        }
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

    /**
     * `false` se há certificado oficial fixado no build e o APK não foi assinado por ele.
     * Sem certificado fixado, aceita (decide a comparação com o app instalado).
     */
    internal fun matchesPinnedCert(signers: Set<String>, pinned: String = BuildConfig.RELEASE_CERT_SHA256): Boolean =
        pinned.isEmpty() || signers.any { it.equals(pinned, ignoreCase = true) }

    @Suppress("DEPRECATION")
    private fun archiveSigners(ctx: Context, apk: File): Set<String> {
        val flag = if (Build.VERSION.SDK_INT >= 28) PackageManager.GET_SIGNING_CERTIFICATES else PackageManager.GET_SIGNATURES
        return signatures(runCatching { ctx.packageManager.getPackageArchiveInfo(apk.path, flag) }.getOrNull())
    }

    private fun rejectUnofficial(apk: File) {
        Log.w("BezraMic", "atualização: APK sem a assinatura oficial")
        apk.delete()
        set { it.copy(stage = Stage.ERROR, message = UNOFFICIAL) }
    }

    @Suppress("DEPRECATION")
    private fun proceed(ctx: Context, apk: File, sha: String) {
        val pm = ctx.packageManager
        val flag = if (Build.VERSION.SDK_INT >= 28) PackageManager.GET_SIGNING_CERTIFICATES else PackageManager.GET_SIGNATURES
        val installed = pm.getPackageInfo(ctx.packageName, flag)
        val archive = pm.getPackageArchiveInfo(apk.path, flag)
        // outro pacote, ou versão igual/mais antiga (downgrade para uma versão com falha conhecida): recusa
        require(archive != null && archive.packageName == ctx.packageName) { "o arquivo baixado não é o Bezra Mic" }
        require(PackageInfoCompat.getLongVersionCode(archive) > PackageInfoCompat.getLongVersionCode(installed)) {
            "o arquivo baixado não é mais novo que a versão instalada"
        }
        val mine = signatures(installed)
        val theirs = signatures(archive)
        if (!matchesPinnedCert(theirs)) {
            // com o certificado oficial conhecido, chave diferente é arquivo adulterado: nunca sugere reinstalar
            rejectUnofficial(apk)
            return
        }
        if (theirs.isEmpty() || mine.intersect(theirs).isEmpty()) {
            // versões antigas foram assinadas com chaves temporárias: o Android não aceita por cima
            set { it.copy(stage = Stage.NEEDS_REINSTALL, message = null) }
            return
        }
        if (!pm.canRequestPackageInstalls()) {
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
        setResumePending(ctx, true)
        runCatching {
            ctx.startActivity(
                Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, Uri.parse("package:${ctx.packageName}"))
                    .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            )
        }.onFailure { set { it.copy(stage = Stage.ERROR, message = "Abra Configurações > Apps > Bezra Mic e permita instalar apps.") } }
    }

    /** Volta das configurações: se a permissão foi dada, continua sozinho. */
    fun onResume(ctx: Context) {
        check(ctx)
        if (_state.value.stage == Stage.NEEDS_PERMISSION && canInstall(ctx)) {
            setResumePending(ctx, false)
            start(ctx)
        }
    }

    private fun install(ctx: Context, apk: File, sha: String) {
        set { it.copy(stage = Stage.INSTALLING, progress = 1f) }
        val installer = ctx.packageManager.packageInstaller
        val params = PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL).apply {
            setAppPackageName(ctx.packageName)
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
                // Mutável: o instalador do sistema preenche os extras do resultado. A intent é
                // explícita (componente do próprio app, receptor não exportado): outro app não a usa.
                val flags = PendingIntent.FLAG_UPDATE_CURRENT or (if (Build.VERSION.SDK_INT >= 31) PendingIntent.FLAG_MUTABLE else 0)
                val pi = PendingIntent.getBroadcast(ctx, id, Intent(ctx, InstallReceiver::class.java).setPackage(ctx.packageName), flags)
                s.commit(pi.intentSender)
            }
        } catch (e: Exception) {
            runCatching { installer.abandonSession(id) }
            throw e
        }
    }

    internal fun onInstallStatus(ctx: Context, intent: Intent) {
        when (val status = intent.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE)) {
            PackageInstaller.STATUS_PENDING_USER_ACTION -> {
                @Suppress("DEPRECATION")
                val confirm = if (Build.VERSION.SDK_INT >= 33) intent.getParcelableExtra(Intent.EXTRA_INTENT, Intent::class.java)
                else intent.getParcelableExtra(Intent.EXTRA_INTENT)
                // pode ser recusado com o app em segundo plano: não derruba o app, volta para "Atualizar"
                val opened = confirm != null && runCatching { ctx.startActivity(confirm.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)) }.isSuccess
                if (!opened) set { it.copy(stage = Stage.AVAILABLE) }
            }
            PackageInstaller.STATUS_SUCCESS -> set { State() }
            PackageInstaller.STATUS_FAILURE_ABORTED -> set { it.copy(stage = Stage.AVAILABLE) }
            else -> {
                val msg = intent.getStringExtra(PackageInstaller.EXTRA_STATUS_MESSAGE) ?: "código $status"
                if (status == PackageInstaller.STATUS_FAILURE_CONFLICT || status == PackageInstaller.STATUS_FAILURE_INCOMPATIBLE) {
                    val apk = apkFile(ctx)
                    if (!matchesPinnedCert(archiveSigners(ctx, apk))) rejectUnofficial(apk)
                    else set { it.copy(stage = Stage.NEEDS_REINSTALL) }
                } else {
                    set { it.copy(stage = Stage.ERROR, message = "O Android não instalou: $msg") }
                }
            }
        }
    }
}

/**
 * Depois de atualizar, o Android fecha o app e não o reabre: avisa com uma notificação
 * para abrir a versão nova com um toque.
 */
class UpdatedReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        if (intent.action != Intent.ACTION_MY_PACKAGE_REPLACED) return
        val nm = context.getSystemService(android.app.NotificationManager::class.java)
        nm.createNotificationChannel(
            android.app.NotificationChannel("updates", "Atualizações", android.app.NotificationManager.IMPORTANCE_DEFAULT)
        )
        val open = PendingIntent.getActivity(
            context, 0,
            context.packageManager.getLaunchIntentForPackage(context.packageName),
            PendingIntent.FLAG_IMMUTABLE,
        )
        val n = androidx.core.app.NotificationCompat.Builder(context, "updates")
            .setSmallIcon(br.com.bezratech.mic.R.drawable.ic_stat_mic)
            .setColor(androidx.core.content.ContextCompat.getColor(context, br.com.bezratech.mic.R.color.coral))
            .setContentTitle("Bezra Mic atualizado para ${BuildConfig.VERSION_NAME}")
            .setContentText("Toque para abrir e voltar a transmitir.")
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
