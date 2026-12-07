package br.com.bezratech.mic.net

import java.io.DataInputStream
import java.io.EOFException
import java.io.IOException
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.security.MessageDigest
import javax.crypto.Mac
import javax.crypto.spec.SecretKeySpec

/**
 * Protocolo Bezra Mic v1 — espelho byte a byte de `desktop/core/src/protocol.rs`.
 * Inteiros little-endian. Especificação: docs/PROTOCOL.md.
 */
object Protocol {
    const val VERSION = 1
    const val TCP_PORT = 48650
    const val DISCOVERY_PORT = 48651
    const val MAX_FRAME = 64 * 1024
    /** Maior AUTH válido: tipo + versão + nonce + mac + transporte + str8 (até 255 bytes). */
    const val MAX_AUTH_FRAME = 1 + 2 + 16 + 32 + 1 + 1 + 255
    const val NONCE_LEN = 16
    const val MAC_LEN = 32
    const val DEVICE_ID_LEN = 8

    const val SAMPLE_RATE = 48_000
    const val FRAME_SAMPLES = 480 // 10 ms
    const val FRAME_BYTES = FRAME_SAMPLES * 2

    val DISCOVER_QUERY = "BZD?".toByteArray(Charsets.US_ASCII)
    val DISCOVER_REPLY = "BZD!".toByteArray(Charsets.US_ASCII)
    val PUNCH_MAGIC = "BZP1".toByteArray(Charsets.US_ASCII)

    const val HELLO = 0x01
    const val AUTH = 0x02
    const val AUTH_OK = 0x03
    const val AUTH_FAIL = 0x04
    const val AUDIO = 0x10
    const val PING = 0x20
    const val PONG = 0x21
    const val STATE = 0x30
    const val SET_MUTE = 0x31
    const val NOTICE = 0x32
    const val NOTICE_OK = 0
    const val NOTICE_WARN = 1
    const val NOTICE_ERROR = 2
    const val BYE = 0x3F

    const val FLAG_SILENT = 1
    const val FLAG_HAS_PREV = 2
    const val FLAG_PREV_SILENT = 4

    // motivo no BYE (celular → PC)
    const val BYE_NORMAL = 0
    const val BYE_STOPPED = 1
    const val BYE_MIC_ERROR = 2

    const val FAIL_BAD_PIN = 1
    const val FAIL_LOCKED = 2
    const val FAIL_BUSY = 3
    const val FAIL_VERSION = 4

    const val TRANSPORT_UDP = 0
    const val TRANSPORT_TCP = 1

    private val LABEL_CLIENT = "BZMC-C".toByteArray(Charsets.US_ASCII)
    private val LABEL_SERVER = "BZMC-S".toByteArray(Charsets.US_ASCII)

    private fun hmac(pin: String, label: ByteArray, a: ByteArray, b: ByteArray): ByteArray {
        val mac = Mac.getInstance("HmacSHA256")
        mac.init(SecretKeySpec(pin.trim().toByteArray(Charsets.UTF_8).let { if (it.isEmpty()) ByteArray(1) else it }, "HmacSHA256"))
        mac.update(label)
        mac.update(a)
        mac.update(b)
        return mac.doFinal()
    }

    fun clientMac(pin: String, nonceServer: ByteArray, nonceClient: ByteArray) = hmac(pin, LABEL_CLIENT, nonceServer, nonceClient)
    fun serverMac(pin: String, nonceClient: ByteArray, nonceServer: ByteArray) = hmac(pin, LABEL_SERVER, nonceClient, nonceServer)

    /** Comparação em tempo constante. */
    fun verifyClient(pin: String, nonceServer: ByteArray, nonceClient: ByteArray, got: ByteArray) =
        MessageDigest.isEqual(clientMac(pin, nonceServer, nonceClient), got)

    // ------------------------------------------------------------- quadros TCP

    class Writer(type: Int, capacity: Int = 64) {
        private val buf = ByteBuffer.allocate(capacity + 5).order(ByteOrder.LITTLE_ENDIAN)
        init {
            buf.putInt(0)
            buf.put(type.toByte())
        }
        fun u8(v: Int) = apply { buf.put(v.toByte()) }
        fun u16(v: Int) = apply { buf.putShort(v.toShort()) }
        fun u32(v: Int) = apply { buf.putInt(v) }
        fun u64(v: Long) = apply { buf.putLong(v) }
        fun bytes(b: ByteArray) = apply { buf.put(b) }
        fun str8(s: String) = apply {
            var b = s.toByteArray(Charsets.UTF_8)
            if (b.size > 255) b = truncateUtf8(s, 255)
            buf.put(b.size.toByte())
            buf.put(b)
        }
        fun finish(): ByteArray {
            val len = buf.position() - 4
            buf.putInt(0, len)
            return buf.array().copyOf(buf.position())
        }
    }

    fun truncateUtf8(s: String, max: Int): ByteArray {
        val out = java.io.ByteArrayOutputStream()
        for (ch in s.codePoints().toArray()) {
            val b = String(Character.toChars(ch)).toByteArray(Charsets.UTF_8)
            if (out.size() + b.size > max) break
            out.write(b)
        }
        return out.toByteArray()
    }

    fun hello(deviceId: ByteArray, nonce: ByteArray, name: String) =
        Writer(HELLO, 300).u16(VERSION).u16(0).bytes(deviceId).bytes(nonce).str8(name).finish()

    fun authOk(mac: ByteArray, sessionId: Int, redundancy: Boolean) =
        Writer(AUTH_OK).bytes(mac).u32(sessionId).u32(SAMPLE_RATE).u8(1).u16(FRAME_SAMPLES).u8(0).u8(if (redundancy) 1 else 0).finish()

    fun authFail(reason: Int, retryAfterMs: Int) = Writer(AUTH_FAIL).u8(reason).u32(retryAfterMs).finish()
    fun pong(t: Long) = Writer(PONG).u64(t).finish()
    fun state(muted: Boolean, battery: Int, source: Int) =
        Writer(STATE).u8(if (muted) 1 else 0).u8(battery.coerceIn(0, 255)).u8(source).finish()
    fun bye(reason: Int) = Writer(BYE).u8(reason).finish()
    /** Aviso para o PC (o PC mostra na tela e grava no log). */
    fun notice(level: Int, text: String) = Writer(NOTICE, 260).u8(level).str8(text).finish()

    /**
     * Lê `[u32 len][tipo][payload]` e devolve `[tipo][payload]` (reaproveita `buf` se couber).
     * `maxLen` limita o tamanho aceito (antes da autenticação, só o necessário para o AUTH:
     * um estranho na rede não consegue fazer o celular alocar 64 KiB por conexão).
     */
    fun readFrame(input: DataInputStream, header: ByteArray, buf: ByteArray, maxLen: Int = MAX_FRAME): Pair<ByteArray, Int> {
        input.readFully(header, 0, 4)
        val len = (header[0].toInt() and 0xFF) or ((header[1].toInt() and 0xFF) shl 8) or
            ((header[2].toInt() and 0xFF) shl 16) or ((header[3].toInt() and 0xFF) shl 24)
        if (len <= 0 || len > maxLen) throw IOException("quadro inválido ($len)")
        val target = if (len <= buf.size) buf else ByteArray(len)
        input.readFully(target, 0, len)
        return target to len
    }

    class Reader(private val b: ByteArray, private var pos: Int, private val end: Int) {
        private fun need(n: Int) { if (pos + n > end) throw EOFException("quadro curto") }
        fun u8(): Int { need(1); return b[pos++].toInt() and 0xFF }
        fun u16(): Int { need(2); val v = (b[pos].toInt() and 0xFF) or ((b[pos + 1].toInt() and 0xFF) shl 8); pos += 2; return v }
        fun u32(): Int { need(4); val v = ByteBuffer.wrap(b, pos, 4).order(ByteOrder.LITTLE_ENDIAN).int; pos += 4; return v }
        fun u64(): Long { need(8); val v = ByteBuffer.wrap(b, pos, 8).order(ByteOrder.LITTLE_ENDIAN).long; pos += 8; return v }
        fun bytes(n: Int): ByteArray { need(n); val v = b.copyOfRange(pos, pos + n); pos += n; return v }
        fun str8(): String { val n = u8(); need(n); val s = String(b, pos, n, Charsets.UTF_8); pos += n; return s }
    }

    data class Auth(val version: Int, val nonce: ByteArray, val mac: ByteArray, val transport: Int, val name: String)

    fun parseAuth(frame: ByteArray, len: Int): Auth {
        val r = Reader(frame, 1, len)
        return Auth(r.u16(), r.bytes(NONCE_LEN), r.bytes(MAC_LEN), r.u8(), r.str8())
    }

    fun discoveryReply(deviceId: ByteArray, name: String, busy: Boolean): ByteArray {
        val n = truncateUtf8(name, 255)
        val bb = ByteBuffer.allocate(4 + 2 + 2 + 1 + DEVICE_ID_LEN + 1 + n.size).order(ByteOrder.LITTLE_ENDIAN)
        bb.put(DISCOVER_REPLY).putShort(VERSION.toShort()).putShort(TCP_PORT.toShort())
            .put((if (busy) 1 else 0).toByte()).put(deviceId).put(n.size.toByte()).put(n)
        return bb.array()
    }

    /**
     * Endereço de quem pode falar com o celular: rede local (privada, link-local, ULA IPv6),
     * loopback (USB via `adb forward`) e CGNAT/VPNs de malha (100.64/10, ex.: Tailscale).
     * Endereços públicos são recusados: se a operadora entregar um IP público (comum em IPv6
     * nos dados móveis), o servidor de PIN não fica exposto à internet nem vira refletor de UDP.
     */
    fun isLocalPeer(addr: java.net.InetAddress): Boolean {
        if (addr.isLoopbackAddress || addr.isSiteLocalAddress || addr.isLinkLocalAddress) return true
        val b = addr.address
        return when (addr) {
            is java.net.Inet4Address -> (b[0].toInt() and 0xFF) == 100 && (b[1].toInt() and 0xC0) == 64
            is java.net.Inet6Address -> (b[0].toInt() and 0xFE) == 0xFC // fc00::/7 (ULA)
            else -> false
        }
    }

    /**
     * Endereço aceito pelo servidor: faixa privada/local ([isLocalPeer]) ou na mesma sub-rede de uma
     * interface do próprio celular que não seja de dados móveis (redes locais com IP público).
     */
    fun isAllowedPeer(addr: java.net.InetAddress): Boolean = isLocalPeer(addr) || onLocalSubnet(addr)

    private val CELLULAR = Regex("^(rmnet|ccmni|pdp|wwan|v4-rmnet|clat|seth|ppp).*")

    private fun onLocalSubnet(addr: java.net.InetAddress): Boolean = runCatching {
        val target = addr.address
        java.net.NetworkInterface.getNetworkInterfaces()?.asSequence().orEmpty()
            .filter { it.isUp && !CELLULAR.matches(it.name.lowercase()) }
            .flatMap { it.interfaceAddresses.asSequence() }
            .any { ia ->
                val mine = ia.address?.address ?: return@any false
                val prefix = ia.networkPrefixLength.toInt()
                mine.size == target.size && prefix in 8..(mine.size * 8) && samePrefix(mine, target, prefix)
            }
    }.getOrDefault(false)

    internal fun samePrefix(a: ByteArray, b: ByteArray, bits: Int): Boolean {
        var left = bits
        var i = 0
        while (left > 0) {
            val mask = if (left >= 8) 0xFF else (0xFF shl (8 - left)) and 0xFF
            if ((a[i].toInt() and mask) != (b[i].toInt() and mask)) return false
            left -= 8
            i++
        }
        return true
    }

    fun startsWith(b: ByteArray, len: Int, magic: ByteArray): Boolean {
        if (len < magic.size) return false
        for (i in magic.indices) if (b[i] != magic[i]) return false
        return true
    }

    fun readU32(b: ByteArray, off: Int): Int =
        (b[off].toInt() and 0xFF) or ((b[off + 1].toInt() and 0xFF) shl 8) or
            ((b[off + 2].toInt() and 0xFF) shl 16) or ((b[off + 3].toInt() and 0xFF) shl 24)

    fun writeU32(b: ByteArray, off: Int, v: Int) {
        b[off] = v.toByte(); b[off + 1] = (v ushr 8).toByte(); b[off + 2] = (v ushr 16).toByte(); b[off + 3] = (v ushr 24).toByte()
    }
}
