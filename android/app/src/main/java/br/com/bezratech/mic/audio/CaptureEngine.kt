package br.com.bezratech.mic.audio

import android.annotation.SuppressLint
import android.content.Context
import android.media.AudioFormat
import android.media.AudioManager
import android.media.AudioRecord
import android.media.MediaRecorder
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
    private val onError: (String) -> Unit,
) {
    fun interface FrameSink {
        /** `pcm == null` quando mudo (o PC recebe silêncio sem gastar banda). */
        fun onFrame(seq: Int, pcm: ByteArray?)
    }

    @Volatile var muted = false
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

    var nextSeq = 0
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

    @SuppressLint("MissingPermission")
    private fun loop(startSeq: Int) {
        Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_AUDIO)
        val n = Protocol.FRAME_SAMPLES
        val minBuf = AudioRecord.getMinBufferSize(Protocol.SAMPLE_RATE, AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT)
        // buffer interno pequeno (baixa latência), mas com folga para a thread nunca perder dados
        val bufBytes = max(minBuf, Protocol.FRAME_BYTES * 4)
        val rec = try {
            AudioRecord.Builder()
                .setAudioSource(sourceFor(settings.source))
                .setAudioFormat(
                    AudioFormat.Builder()
                        .setSampleRate(Protocol.SAMPLE_RATE)
                        .setChannelMask(AudioFormat.CHANNEL_IN_MONO)
                        .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                        .build()
                )
                .setBufferSizeInBytes(bufBytes)
                .build()
        } catch (e: Exception) {
            running = false
            onError("Não foi possível abrir o microfone: ${e.message}")
            return
        }
        if (rec.state != AudioRecord.STATE_INITIALIZED) {
            rec.release()
            running = false
            onError("O microfone está em uso por outro app.")
            return
        }
        var ns: NoiseSuppressor? = null
        var agc: AutomaticGainControl? = null
        if (settings.noiseSuppression && NoiseSuppressor.isAvailable()) {
            ns = runCatching { NoiseSuppressor.create(rec.audioSessionId)?.apply { enabled = true } }.getOrNull()
        }
        if (settings.autoGain && AutomaticGainControl.isAvailable()) {
            agc = runCatching { AutomaticGainControl.create(rec.audioSessionId)?.apply { enabled = true } }.getOrNull()
        }

        val shorts = ShortArray(n)
        val bytes = ByteArray(Protocol.FRAME_BYTES)
        val bb = ByteBuffer.wrap(bytes).order(ByteOrder.LITTLE_ENDIAN).asShortBuffer()
        var seq = startSeq
        var levelAcc = 0f
        var levelFrames = 0
        var smooth = 0f

        try {
            rec.startRecording()
            while (running) {
                var got = 0
                while (got < n && running) {
                    val r = rec.read(shorts, got, n - got, AudioRecord.READ_BLOCKING)
                    if (r < 0) throw IllegalStateException("AudioRecord.read = $r")
                    got += r
                }
                if (!running) break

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
            Log.e("BezraMic", "captura", e)
            if (running) onError("A captura do microfone parou: ${e.message}")
        } finally {
            runCatching { rec.stop() }
            ns?.release()
            agc?.release()
            rec.release()
            onLevel(0f)
            running = false
        }
    }

    companion object {
        fun dbToLinear(db: Float) = 10f.pow(db.coerceIn(-24f, 24f) / 20f)
    }
}
