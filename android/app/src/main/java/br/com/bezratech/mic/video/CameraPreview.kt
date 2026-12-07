package br.com.bezratech.mic.video

import android.graphics.SurfaceTexture

/**
 * Ponte entre a prévia na tela (TextureView da interface) e o [VideoEngine] do serviço, no
 * mesmo processo. A prévia só existe com o app visível: com a tela apagada ou o app em segundo
 * plano, a câmera alimenta apenas o codificador.
 *
 * A interface nunca libera a SurfaceTexture sozinha: se a câmera ainda estiver desenhando nela,
 * a liberação espera a sessão da câmera ser refeita sem ela ([engineUses]).
 */
object CameraPreview {
    private val lock = Any()
    private var texture: SurfaceTexture? = null
    private var visible = false
    private var inUse: SurfaceTexture? = null
    private val orphans = mutableListOf<SurfaceTexture>()
    @Volatile private var onChange: ((SurfaceTexture?) -> Unit)? = null

    /** O que o motor deve usar agora (`null` = sem prévia). */
    fun current(): SurfaceTexture? = synchronized(lock) { if (visible) texture else null }

    fun observe(cb: ((SurfaceTexture?) -> Unit)?) {
        onChange = cb
        cb?.invoke(current())
    }

    fun attach(st: SurfaceTexture) {
        synchronized(lock) { texture = st }
        notifyChange()
    }

    fun detach(st: SurfaceTexture) {
        synchronized(lock) {
            if (texture === st) texture = null
            if (inUse === st) orphans += st else runCatching { st.release() }
        }
        notifyChange()
    }

    fun setVisible(v: Boolean) {
        synchronized(lock) { if (visible == v) return; visible = v }
        notifyChange()
    }

    /** Chamado pelo motor quando a sessão da câmera passa a usar `st` (ou nenhuma). */
    fun engineUses(st: SurfaceTexture?) {
        val free: List<SurfaceTexture>
        synchronized(lock) {
            inUse = st
            free = orphans.filter { it !== st }
            orphans.removeAll(free)
        }
        free.forEach { runCatching { it.release() } }
    }

    private fun notifyChange() { onChange?.invoke(current()) }
}
