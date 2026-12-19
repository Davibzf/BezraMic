package br.com.bezratech.mic.audio

import android.Manifest
import android.annotation.SuppressLint
import android.content.pm.PackageManager
import androidx.core.content.ContextCompat
import android.content.Context
import android.media.AudioFormat
import android.media.AudioManager
import android.media.AudioRecord
import android.media.MediaRecorder
import android.media.audiofx.AcousticEchoCanceler
import android.media.audiofx.AudioEffect
import android.media.audiofx.AutomaticGainControl
import android.media.audiofx.NoiseSuppressor
import android.os.Process
import android.util.Log
import br.com.bezratech.mic.net.Protocol
import br.com.bezratech.mic.state.AudioSourceKind
import br.com.bezratech.mic.state.MicSettings
import java.nio.ByteBuffer
import java.nio.ByteOrder
import kotlin.math.abs
import kotlin.math.max
import kotlin.math.pow

/**
 * Captura do microfone em quadros de 10 ms (480 amostras, 48 kHz, mono, PCM 16 bits).
 *
 * Thread dedicada com prioridade de áudio, buffers pré-alocados e nenhuma alocação no laço
 * — o mesmo quadro de bytes é entregue ao [FrameSink], que precisa consumi-lo (ou copiá-lo)
 * antes de retornar.
 */
class CaptureEngine(
    private val ctx: Context,
    private val settings: MicSettings,
    private val sink: FrameSink,
    private val onLevel: (Float) -> Unit,
    /** Problema no microfone (`null` = voltou a funcionar). A captura nunca desiste sozinha. */
    private val onProblem: (String?) -> Unit,
) {
    fun interface FrameSink {
        /** `pcm == null` quando mudo (o PC recebe silêncio sem gastar banda). */
        fun onFrame(seq: Int, pcm: ByteArray?)
    }

    @Volatile var muted = false
    /**
     * `false` = o PC pediu só câmera: o microfone é liberado (some o indicador do Android), mas
     * quadros de silêncio continuam saindo a cada 10 ms para manter a sessão e o relógio do PC.
     */
    @Volatile var micEnabled = true
    @Volatile private var gain = dbToLinear(settings.gainDb)
    @Volatile private var running = false
    private var thread: Thread? = null

    fun setGainDb(db: Float) { gain = dbToLinear(db) }

    fun start(startSeq: Int = 0) {
        if (running) return
        running = true
        thread = Thread({ loop(startSeq) }, "bzmic-capture").apply { start() }
    }

    fun stop() {
        running = false
        thread?.join(500)
        thread = null
    }

    @Volatile var nextSeq = 0
        private set

    private fun sourceFor(kind: AudioSourceKind): Int {
        val am = ctx.getSystemService(Context.AUDIO_SERVICE) as AudioManager
        return when (kind) {
            AudioSourceKind.VOICE -> MediaRecorder.AudioSource.VOICE_RECOGNITION
            AudioSourceKind.RAW ->
                if (am.getProperty(AudioManager.PROPERTY_SUPPORT_AUDIO_SOURCE_UNPROCESSED) == "true")
                    MediaRecorder.AudioSource.UNPROCESSED
                else MediaRecorder.AudioSource.VOICE_RECOGNITION
            AudioSourceKind.CALL -> MediaRecorder.AudioSource.VOICE_COMMUNICATION
            AudioSourceKind.CAMCORDER -> MediaRecorder.AudioSource.CAMCORDER
        }
    }

    /**
     * Abre e inicia o microfone. Tenta a fonte escolhida e, se o aparelho recusar (alguns Samsung,
     * Xiaomi etc. não aceitam certas fontes a 48 kHz), cai para as outras fontes comuns.
     */
    @SuppressLint("MissingPermission")
    private fun openRecorder(): AudioRecord? {
        if (ContextCompat.checkSelfPermission(ctx, Manifest.permission.RECORD_AUDIO) != PackageManager.PERMISSION_GRANTED) {
            lastError = "o Android não deu permissão de microfone ao Bezra Mic (abra o app no celular e permita)"
            return null
        }
        val minBuf = AudioRecord.getMinBufferSize(Protocol.SAMPLE_RATE, AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT)
        // buffer interno pequeno (baixa latência), mas com folga para a thread nunca perder dados
        val bufBytes = max(minBuf, Protocol.FRAME_BYTES * 4)
        val candidates = linkedSetOf(
            sourceFor(settings.source),
            MediaRecorder.AudioSource.VOICE_RECOGNITION,
            MediaRecorder.AudioSource.MIC,
            MediaRecorder.AudioSource.DEFAULT,
            MediaRecorder.AudioSource.CAMCORDER,
            MediaRecorder.AudioSource.VOICE_COMMUNICATION,
        )
        for (src in candidates) {
            val rec = try {
                AudioRecord.Builder()
                    .setAudioSource(src)
                    .setAudioFormat(
                        AudioFormat.Builder()
                            .setSampleRate(Protocol.SAMPLE_RATE)
                            .setChannelMask(AudioFormat.CHANNEL_IN_MONO)
                            .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                            .build()
                    )
                    .setBufferSizeInBytes(bufBytes)
                    .build()
            } catch (e: Throwable) {
                lastError = "${e.javaClass.simpleName}: ${e.message}"
                Log.w("BezraMic", "fonte $src recusada: $lastError")
                continue
            }
            if (rec.state != AudioRecord.STATE_INITIALIZED) {
                lastError = "o aparelho recusou a fonte $src"
                rec.release()
                continue
            }
            try {
                rec.startRecording()
            } catch (e: Throwable) {
                lastError = "${e.javaClass.simpleName}: ${e.message}"
                rec.release()
                continue
            }
            if (rec.recordingState != AudioRecord.RECORDSTATE_RECORDING) {
                lastError = "o microfone está em uso por outro app"
                runCatching { rec.stop() }
                rec.release()
                continue
            }
            if (src != candidates.first()) Log.i("BezraMic", "usando a fonte $src no lugar de ${candidates.first()}")
            return rec
        }
        return null
    }

    /**
     * Liga o efeito do Android se o usuário pediu; senão, desliga um efeito que o aparelho tenha
     * ligado sozinho. Na fonte "Chamada" só liga (não mexe nos filtros de ligação do aparelho).
     */
    private fun <T : AudioEffect> platformEffect(available: Boolean, wanted: Boolean, callSource: Boolean, create: () -> T?): T? {
        if (!available || (!wanted && callSource)) return null
        return runCatching { create()?.apply { enabled = wanted } }.getOrNull()
    }

    private var lastError = ""
    private var reported: String? = null

    private fun loop(startSeq: Int) {
        Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_AUDIO)
        val n = Protocol.FRAME_SAMPLES
        val shorts = ShortArray(n)
        val bytes = ByteArray(Protocol.FRAME_BYTES)
        val bb = ByteBuffer.wrap(bytes).order(ByteOrder.LITTLE_ENDIAN).asShortBuffer()
        var seq = startSeq
        var levelAcc = 0f
        var levelFrames = 0
        var smooth = 0f
        var failures = 0

        try {
            // Laço externo: se o microfone cair no meio (ligação, outro app, servidor de áudio
            // reiniciado), reabre sozinho em vez de derrubar a conexão com o PC.
            while (running) {
                if (!micEnabled) {
                    // ritmo pelo relógio (não acumula atraso): um quadro SILENT a cada 10 ms
                    onLevel(0f)
                    val t0 = System.nanoTime()
                    var sent = 0L
                    while (running && !micEnabled) {
                        val due = (System.nanoTime() - t0) / 10_000_000L
                        while (sent <= due) { sink.onFrame(seq++, null); nextSeq = seq; sent++ }
                        Thread.sleep(5)
                    }
                    continue
                }
                val rec = openRecorder()
                if (rec == null) {
                    // Nunca derruba a conexão: avisa (uma vez por erro diferente), manda silêncio
                    // para o PC e tenta de novo — rápido no começo, depois a cada 2 s.
                    failures++
                    seq = waitBeforeRetry(failures, "Não consegui abrir o microfone: $lastError", seq)
                    continue
                }
                var readFailed = false
                // Filtros do Android: o PC já tira o ruído com IA, e o tratamento duplo (filtro do
                // celular + IA do PC) corta o começo/fim das palavras e deixa a voz robótica. Fora da
                // fonte "Chamada" (onde os filtros de ligação são o objetivo), vários aparelhos ligam
                // supressão/ganho/eco sozinhos na sessão: aqui eles ficam exatamente como o usuário
                // escolheu (desligados por padrão).
                val callSource = rec.audioSource == MediaRecorder.AudioSource.VOICE_COMMUNICATION
                val ns = platformEffect(NoiseSuppressor.isAvailable(), settings.noiseSuppression, callSource) { NoiseSuppressor.create(rec.audioSessionId) }
                val agc = platformEffect(AutomaticGainControl.isAvailable(), settings.autoGain, callSource) { AutomaticGainControl.create(rec.audioSessionId) }
                val aec = platformEffect(AcousticEchoCanceler.isAvailable(), false, callSource) { AcousticEchoCanceler.create(rec.audioSessionId) }
                try {
                    while (running && micEnabled) {
                        var got = 0
                        while (got < n && running) {
                            val r = rec.read(shorts, got, n - got, AudioRecord.READ_BLOCKING)
                            if (r < 0) throw IllegalStateException("AudioRecord.read = $r")
                            got += r
                        }
                        if (!running) break
                        failures = 0
                        if (reported != null) { reported = null; onProblem(null) }

                        // ganho em ponto fixo (Q12) com saturação + pico do quadro
                        val g = gain
                        var peak = 0
                        if (g == 1f) {
                            for (i in 0 until n) {
                                val a = abs(shorts[i].toInt())
                                if (a > peak) peak = a
                            }
                        } else {
                            val q = (g * 4096f).toInt()
                            for (i in 0 until n) {
                                var v = (shorts[i] * q) shr 12
                                if (v > 32767) v = 32767 else if (v < -32768) v = -32768
                                shorts[i] = v.toShort()
                                val a = abs(v)
                                if (a > peak) peak = a
                            }
                        }

                        if (muted) {
                            sink.onFrame(seq, null)
                        } else {
                            bb.clear()
                            bb.put(shorts)
                            sink.onFrame(seq, bytes)
                        }
                        seq++
                        nextSeq = seq

                        levelAcc = max(levelAcc, if (muted) 0f else peak / 32768f)
                        if (++levelFrames >= 3) {
                            smooth = if (levelAcc > smooth) levelAcc else smooth * 0.82f + levelAcc * 0.18f
                            onLevel(smooth)
                            levelAcc = 0f
                            levelFrames = 0
                        }
                    }
                } catch (e: Exception) {
                    Log.w("BezraMic", "captura caiu, reabrindo", e)
                    lastError = "${e.javaClass.simpleName}: ${e.message}"
                    failures++
                    readFailed = true
                } finally {
                    runCatching { rec.stop() }
                    runCatching { ns?.release() }
                    runCatching { agc?.release() }
                    runCatching { aec?.release() }
                    runCatching { rec.release() }
                }
                // read() falhando logo depois de abrir (microfone tomado por outro app, servidor de
                // áudio caído): mesma espera com silêncio e aviso, sem reabrir em laço apertado
                if (readFailed) seq = waitBeforeRetry(failures, "O microfone parou de responder: $lastError", seq)
            }
        } catch (e: InterruptedException) {
            // parada normal
        } catch (e: Throwable) {
            Log.e("BezraMic", "captura", e)
            if (running) runCatching { onProblem("A captura do microfone parou: ${e.javaClass.simpleName}: ${e.message}") }
        } finally {
            onLevel(0f)
            running = false
        }
    }

    /**
     * Espera antes de reabrir o microfone mandando quadros de silêncio ao PC (a sessão segue viva):
     * 300 ms nas primeiras falhas, depois 2 s, avisando o problema (uma vez por mensagem diferente)
     * a partir da 3ª falha seguida. Devolve a próxima sequência.
     */
    private fun waitBeforeRetry(failures: Int, msg: String, startSeq: Int): Int {
        var seq = startSeq
        if (failures >= 3 && msg != reported) { reported = msg; onProblem(msg) }
        val until = System.currentTimeMillis() + (if (failures < 3) 300 else 2000)
        while (running && micEnabled && System.currentTimeMillis() < until) {
            sink.onFrame(seq++, null); nextSeq = seq
            Thread.sleep(10)
        }
        return seq
    }

    companion object {
        fun dbToLinear(db: Float) = 10f.pow(db.coerceIn(-24f, 24f) / 20f)
    }
}
