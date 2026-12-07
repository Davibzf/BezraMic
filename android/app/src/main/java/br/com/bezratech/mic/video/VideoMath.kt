package br.com.bezratech.mic.video

import br.com.bezratech.mic.net.Protocol
import kotlin.math.abs

/** Contas do vídeo sem dependência do Android (testadas na JVM). */
object VideoMath {

    /** Tamanhos oferecidos ao PC, na ordem de preferência (todos amigáveis ao codificador). */
    val PREFERRED_SIZES = listOf(640 to 360, 640 to 480, 960 to 540, 1280 to 720, 1920 to 1080)

    const val DEFAULT_FPS = 30
    const val MAX_FPS = 60

    /**
     * Bitrate automático (kb/s): 480p 2 Mb/s, 540p 3, 720p30 4, 720p60 6, 1080p30 8, 1080p60 12.
     * Acima de 30 fps, 1,5×; abaixo de 20 fps, 0,7×.
     */
    fun autoKbps(width: Int, height: Int, fps: Int): Int {
        val px = width.toLong() * height
        val base = when {
            px <= 640L * 480 -> 2_000
            px <= 960L * 540 -> 3_000
            px <= 1280L * 720 -> 4_000
            px <= 1920L * 1080 -> 8_000
            else -> 14_000
        }
        return when {
            fps > 30 -> base * 3 / 2
            fps < 20 -> base * 7 / 10
            else -> base
        }
    }

    /** Tamanho pedido se existir; senão o mais próximo (mesmo formato de tela primeiro, depois área). */
    fun chooseSize(sizes: List<Protocol.SizeCap>, width: Int, height: Int): Protocol.SizeCap? {
        if (sizes.isEmpty()) return null
        if (width <= 0 || height <= 0) {
            return sizes.firstOrNull { it.width == 1280 && it.height == 720 }
                ?: sizes.minBy { abs(it.width.toLong() * it.height - 1280L * 720) }
        }
        sizes.firstOrNull { it.width == width && it.height == height }?.let { return it }
        val aspect = width.toDouble() / height
        val area = width.toLong() * height
        return sizes.minWith(
            compareBy<Protocol.SizeCap> { abs(it.width.toDouble() / it.height - aspect) > 0.01 }
                .thenBy { abs(it.width.toLong() * it.height - area) }
        )
    }

    /** fps pedido limitado ao que o tamanho aguenta (0 = padrão de 30). */
    fun chooseFps(requested: Int, maxFps: Int): Int {
        val want = if (requested <= 0) DEFAULT_FPS else requested
        return want.coerceIn(1, maxOf(1, maxFps))
    }

    /**
     * Faixa de exposição automática para o fps: fixa (`[fps, fps]`) se existir — quadros em
     * intervalo constante; senão a de teto igual com o maior piso; senão a de menor teto acima do fps.
     */
    fun chooseAeRange(ranges: List<Pair<Int, Int>>, fps: Int): Pair<Int, Int>? {
        if (ranges.isEmpty()) return null
        ranges.firstOrNull { it.first == fps && it.second == fps }?.let { return it }
        ranges.filter { it.second == fps }.maxByOrNull { it.first }?.let { return it }
        // nenhuma com teto exato: a de menor teto que ainda alcança o fps; senão a de maior teto
        ranges.filter { it.second > fps }.minWithOrNull(compareBy<Pair<Int, Int>> { it.second }.thenByDescending { it.first })?.let { return it }
        return ranges.maxWith(compareBy<Pair<Int, Int>> { it.second }.thenBy { it.first })
    }

    /**
     * Maior fps oferecido para um tamanho: o teto das faixas de exposição que cabem no limite do
     * sensor para o tamanho (`streamMaxFps`), até 60.
     */
    fun maxFpsFor(streamMaxFps: Int, aeRanges: List<Pair<Int, Int>>): Int {
        val cap = minOf(streamMaxFps, MAX_FPS)
        val best = aeRanges.map { it.second }.filter { it <= cap }.maxOrNull()
        return best ?: cap.coerceAtLeast(1)
    }

    /**
     * Rotação (graus no sentido horário) para exibir em pé, como `JPEG_ORIENTATION` do Camera2:
     * frontal usa a orientação do aparelho invertida. `deviceDeg` = giro do aparelho (0/90/180/270)
     * a partir da posição natural (retrato nos celulares).
     */
    fun displayRotation(sensorOrientation: Int, front: Boolean, deviceDeg: Int): Int {
        val d = if (front) -deviceDeg else deviceDeg
        return ((sensorOrientation + d) % 360 + 360) % 360
    }

    /**
     * Orientação do aparelho em degraus de 90° com histerese: só troca quando o ângulo bruto
     * (0..359, ou negativo = deitado/desconhecido) chega a 30° do novo eixo.
     */
    fun snapOrientation(rawDeg: Int, current: Int): Int {
        if (rawDeg < 0) return current
        if (angDist(rawDeg, current) <= 60) return current
        val snapped = ((rawDeg + 45) / 90 * 90) % 360
        return if (angDist(rawDeg, snapped) <= 30) snapped else current
    }

    private fun angDist(a: Int, b: Int): Int {
        val d = ((a - b) % 360 + 360) % 360
        return minOf(d, 360 - d)
    }

    /**
     * A unidade de acesso já traz SPS (NAL tipo 7) antes da primeira fatia? Olha só o começo
     * (AUD/SEI/SPS/PPS vêm antes das fatias). Leitura absoluta: não mexe na posição do buffer.
     */
    fun hasSpsBeforeSlice(b: java.nio.ByteBuffer, off: Int, len: Int): Boolean {
        val end = off + minOf(len, 256)
        var i = off
        while (i + 3 < end) {
            if (b.get(i).toInt() == 0 && b.get(i + 1).toInt() == 0) {
                val sc = when {
                    b.get(i + 2).toInt() == 1 -> 3
                    b.get(i + 2).toInt() == 0 && b.get(i + 3).toInt() == 1 -> 4
                    else -> 0
                }
                if (sc > 0 && i + sc < end) {
                    when (b.get(i + sc).toInt() and 0x1F) {
                        7 -> return true
                        1, 5 -> return false
                    }
                    i += sc
                    continue
                }
            }
            i++
        }
        return false
    }

    /**
     * SPS/PPS de um quadro-chave que já os traz na frente: os bytes até a primeira fatia (NAL 1/5).
     * `null` se não houver SPS antes da fatia.
     */
    fun paramSets(b: java.nio.ByteBuffer, off: Int, len: Int): ByteArray? {
        if (!hasSpsBeforeSlice(b, off, len)) return null
        val end = off + len
        var i = off
        while (i + 3 < end) {
            if (b.get(i).toInt() == 0 && b.get(i + 1).toInt() == 0) {
                val sc = when {
                    b.get(i + 2).toInt() == 1 -> 3
                    b.get(i + 2).toInt() == 0 && b.get(i + 3).toInt() == 1 -> 4
                    else -> 0
                }
                if (sc > 0 && i + sc < end) {
                    val t = b.get(i + sc).toInt() and 0x1F
                    if (t == 1 || t == 5) {
                        val out = ByteArray(i - off)
                        for (k in out.indices) out[k] = b.get(off + k)
                        return out
                    }
                    i += sc
                    continue
                }
            }
            i++
        }
        return null
    }
}
