//! Quadro de vídeo decodificado (I420) e conversões rápidas para o que cada consumidor pede.
//!
//! O decodificador entrega I420 — o formato mais barato de produzir (é o que o H.264 já tem) e
//! de transportar (12 bits por pixel). A rotação e o espelhamento pedidos pelo celular são
//! aplicados na mesma cópia que tira a imagem do buffer interno do decodificador, então custam
//! praticamente nada a mais. Cada consumidor converte só se precisar:
//!
//! * prévia na interface → [`VideoFrame::write_rgba`] (ou RGB24/BGRA);
//! * câmera virtual (Media Foundation / DirectShow) → [`VideoFrame::write_nv12`],
//!   [`VideoFrame::write_yuy2`] ou o I420 direto.
//!
//! Conversões em ponto fixo (8 bits de fração), sem alocação: o destino é do chamador e pode
//! ter `stride` próprio.

/// Matriz de cor YUV → RGB.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ColorMatrix {
    /// BT.601 — o padrão do H.264 sem VUI e o que os codificadores do Android costumam usar.
    #[default]
    Bt601,
    /// BT.709 (HD).
    Bt709,
}

/// Espaço de cor para conversão: matriz + faixa (limitada 16–235 ou completa 0–255).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ColorSpace {
    pub matrix: ColorMatrix,
    pub full_range: bool,
}

/// Coeficientes em ponto fixo (×256).
#[derive(Clone, Copy)]
struct Coef {
    y_off: i32,
    y_mul: i32,
    rv: i32,
    gu: i32,
    gv: i32,
    bu: i32,
}

impl ColorSpace {
    fn coef(self) -> Coef {
        // valores clássicos (ITU-R BT.601/709) escalados por 256
        match (self.matrix, self.full_range) {
            (ColorMatrix::Bt601, false) => Coef { y_off: 16, y_mul: 298, rv: 409, gu: 100, gv: 208, bu: 516 },
            (ColorMatrix::Bt601, true) => Coef { y_off: 0, y_mul: 256, rv: 359, gu: 88, gv: 183, bu: 454 },
            (ColorMatrix::Bt709, false) => Coef { y_off: 16, y_mul: 298, rv: 459, gu: 55, gv: 136, bu: 541 },
            (ColorMatrix::Bt709, true) => Coef { y_off: 0, y_mul: 256, rv: 403, gu: 48, gv: 120, bu: 475 },
        }
    }
}

/// Rotação no sentido horário para exibir em pé (de `VIDEO_CONFIG`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Rotation {
    #[default]
    R0,
    R90,
    R180,
    R270,
}

impl Rotation {
    pub fn from_degrees(d: u16) -> Self {
        match d {
            90 => Self::R90,
            180 => Self::R180,
            270 => Self::R270,
            _ => Self::R0,
        }
    }
    pub fn degrees(self) -> u16 {
        match self {
            Self::R0 => 0,
            Self::R90 => 90,
            Self::R180 => 180,
            Self::R270 => 270,
        }
    }
    /// Troca largura e altura?
    pub fn swaps(self) -> bool {
        matches!(self, Self::R90 | Self::R270)
    }
}

/// Quadro decodificado em I420 compacto, já rotacionado/espelhado para exibição.
///
/// Planos: Y (`y_stride × height`), U e V (`uv_stride × chroma_height()`), contíguos em `data`.
/// Entregue como `Arc<VideoFrame>`: vários consumidores leem o mesmo buffer sem cópia, e o
/// decodificador reaproveita o buffer quando todos soltam a referência.
#[derive(Debug, Clone, Default)]
pub struct VideoFrame {
    /// Dimensões de exibição (depois da rotação).
    pub width: u32,
    pub height: u32,
    pub y_stride: usize,
    pub uv_stride: usize,
    data: Vec<u8>,
    /// Número de sequência do `VIDEO_FRAME`.
    pub seq: u32,
    pub keyframe: bool,
    /// Instante de captura no relógio do celular (µs).
    pub capture_ts_us: u64,
    /// Instante de captura convertido para o relógio do PC ([`crate::clock::now_us`]), se o
    /// relógio já foi sincronizado.
    pub capture_pc_us: Option<u64>,
    /// Quando o quadro ficou pronto no PC ([`crate::clock::now_us`]).
    pub ready_pc_us: u64,
    /// Latência captura → pronto, se o relógio já foi sincronizado.
    pub latency_ms: Option<f32>,
    /// Contador crescente atribuído pelo [`crate::video::VideoHub`] (detectar quadro novo).
    pub id: u64,
}

impl VideoFrame {
    pub fn chroma_width(&self) -> usize {
        (self.width as usize).div_ceil(2)
    }
    pub fn chroma_height(&self) -> usize {
        (self.height as usize).div_ceil(2)
    }
    fn y_len(&self) -> usize {
        self.y_stride * self.height as usize
    }
    fn uv_len(&self) -> usize {
        self.uv_stride * self.chroma_height()
    }
    pub fn y(&self) -> &[u8] {
        &self.data[..self.y_len()]
    }
    pub fn u(&self) -> &[u8] {
        let a = self.y_len();
        &self.data[a..a + self.uv_len()]
    }
    pub fn v(&self) -> &[u8] {
        let a = self.y_len() + self.uv_len();
        &self.data[a..a + self.uv_len()]
    }
    /// Os três planos de uma vez (Y, U, V).
    pub fn planes(&self) -> (&[u8], &[u8], &[u8]) {
        (self.y(), self.u(), self.v())
    }
    /// Buffer I420 inteiro (Y, U, V contíguos; com `y_stride == width` é o I420 "compacto"
    /// que câmeras virtuais aceitam direto).
    pub fn i420(&self) -> &[u8] {
        &self.data[..self.y_len() + 2 * self.uv_len()]
    }

    /// Bytes necessários para RGBA/BGRA compacto.
    pub fn rgba_len(&self) -> usize {
        self.width as usize * self.height as usize * 4
    }

    /// Prepara o buffer para `w × h` (I420 compacto), reaproveitando a alocação.
    pub(crate) fn reshape(&mut self, w: u32, h: u32) {
        self.width = w;
        self.height = h;
        self.y_stride = w as usize;
        self.uv_stride = (w as usize).div_ceil(2);
        let need = self.y_len() + 2 * self.uv_len();
        if self.data.len() != need {
            self.data.resize(need, 0);
        }
    }

    pub(crate) fn planes_mut(&mut self) -> (&mut [u8], &mut [u8], &mut [u8]) {
        let (yl, ul) = (self.y_len(), self.uv_len());
        let (y, rest) = self.data.split_at_mut(yl);
        let (u, rest) = rest.split_at_mut(ul);
        (y, u, &mut rest[..ul])
    }

    /// Monta um quadro a partir de planos I420 com rotação/espelho (usado pelo decodificador e
    /// por testes).
    #[allow(clippy::too_many_arguments)]
    pub fn fill_from_i420(&mut self, src: (&[u8], &[u8], &[u8]), strides: (usize, usize, usize), w: usize, h: usize, rot: Rotation, mirror: bool) {
        let (dw, dh) = if rot.swaps() { (h, w) } else { (w, h) };
        self.reshape(dw as u32, dh as u32);
        let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
        let (ys, us) = (self.y_stride, self.uv_stride);
        let (y, u, v) = self.planes_mut();
        copy_plane(src.0, strides.0, w, h, y, ys, rot, mirror);
        copy_plane(src.1, strides.1, cw, ch, u, us, rot, mirror);
        copy_plane(src.2, strides.2, cw, ch, v, us, rot, mirror);
    }

    /// RGBA 8 bits (alfa 255). `stride` em bytes (`0` = compacto, `width × 4`).
    pub fn write_rgba(&self, out: &mut [u8], stride: usize, cs: ColorSpace) {
        self.write_packed::<0, 2, 4>(out, stride, cs)
    }
    /// BGRA 8 bits (alfa 255) — o formato nativo de bitmaps no Windows.
    pub fn write_bgra(&self, out: &mut [u8], stride: usize, cs: ColorSpace) {
        self.write_packed::<2, 0, 4>(out, stride, cs)
    }
    /// RGB24 (R, G, B).
    pub fn write_rgb24(&self, out: &mut [u8], stride: usize, cs: ColorSpace) {
        self.write_packed::<0, 2, 3>(out, stride, cs)
    }
    /// BGR24 (B, G, R) — o "RGB24" do DirectShow/Media Foundation.
    pub fn write_bgr24(&self, out: &mut [u8], stride: usize, cs: ColorSpace) {
        self.write_packed::<2, 0, 3>(out, stride, cs)
    }

    fn write_packed<const RI: usize, const BI: usize, const BPP: usize>(&self, out: &mut [u8], stride: usize, cs: ColorSpace) {
        let (w, h) = (self.width as usize, self.height as usize);
        let stride = if stride == 0 { w * BPP } else { stride };
        assert!(stride >= w * BPP && out.len() >= stride * h.saturating_sub(1) + w * BPP, "destino pequeno demais");
        let c = cs.coef();
        let (yp, up, vp) = self.planes();
        for row in 0..h {
            let yr = &yp[row * self.y_stride..row * self.y_stride + w];
            let cr = (row / 2) * self.uv_stride;
            let ur = &up[cr..cr + w.div_ceil(2)];
            let vr = &vp[cr..cr + w.div_ceil(2)];
            let o = &mut out[row * stride..row * stride + w * BPP];
            if BPP == 4 {
                yuv_row4::<RI, BI>(yr, ur, vr, o, c);
            } else {
                yuv_row::<RI, BI, BPP>(yr, ur, vr, o, c);
            }
        }
    }

    /// NV12 (Y + UV intercalado) — formato preferido por Media Foundation e GPUs.
    /// `y_stride`/`uv_stride` do destino em bytes (`0` = compacto).
    pub fn write_nv12(&self, y_out: &mut [u8], y_stride: usize, uv_out: &mut [u8], uv_stride: usize) {
        let (w, h) = (self.width as usize, self.height as usize);
        let (cw, ch) = (self.chroma_width(), self.chroma_height());
        let ys = if y_stride == 0 { w } else { y_stride };
        let uvs = if uv_stride == 0 { cw * 2 } else { uv_stride };
        assert!(ys >= w && uvs >= cw * 2, "stride pequeno demais");
        let (yp, up, vp) = self.planes();
        for row in 0..h {
            y_out[row * ys..row * ys + w].copy_from_slice(&yp[row * self.y_stride..row * self.y_stride + w]);
        }
        for row in 0..ch {
            let u = &up[row * self.uv_stride..row * self.uv_stride + cw];
            let v = &vp[row * self.uv_stride..row * self.uv_stride + cw];
            let o = &mut uv_out[row * uvs..row * uvs + cw * 2];
            for ((pair, &a), &b) in o.as_chunks_mut::<2>().0.iter_mut().zip(u).zip(v) {
                pair[0] = a;
                pair[1] = b;
            }
        }
    }

    /// NV12 num buffer contíguo compacto (Y seguido de UV).
    pub fn write_nv12_packed(&self, out: &mut [u8]) {
        let yl = self.width as usize * self.height as usize;
        let (y, uv) = out.split_at_mut(yl);
        self.write_nv12(y, 0, uv, 0);
    }

    /// Bytes do NV12/I420 compacto.
    pub fn yuv420_len(&self) -> usize {
        self.width as usize * self.height as usize + 2 * self.chroma_width() * self.chroma_height()
    }

    /// YUY2 (Y0 U Y1 V, 4:2:2) — aceito por praticamente todo aplicativo de webcam.
    /// `stride` em bytes (`0` = `width × 2`). A croma de cada linha par é repetida na ímpar.
    pub fn write_yuy2(&self, out: &mut [u8], stride: usize) {
        let (w, h) = (self.width as usize, self.height as usize);
        let stride = if stride == 0 { w.div_ceil(2) * 4 } else { stride };
        assert!(stride >= w.div_ceil(2) * 4, "stride pequeno demais");
        let (yp, up, vp) = self.planes();
        for row in 0..h {
            let yr = &yp[row * self.y_stride..row * self.y_stride + w];
            let cr = (row / 2) * self.uv_stride;
            let o = &mut out[row * stride..row * stride + w.div_ceil(2) * 4];
            for (i, q) in o.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let y0 = yr[2 * i];
                let y1 = *yr.get(2 * i + 1).unwrap_or(&y0);
                q[0] = y0;
                q[1] = up[cr + i];
                q[2] = y1;
                q[3] = vp[cr + i];
            }
        }
    }
}

/// Uma linha YUV → RGB(A). Processa pares de pixels que dividem a mesma croma.
#[inline]
fn yuv_row<const RI: usize, const BI: usize, const BPP: usize>(y: &[u8], u: &[u8], v: &[u8], out: &mut [u8], c: Coef) {
    let w = y.len();
    #[inline(always)]
    fn px<const RI: usize, const BI: usize, const BPP: usize>(o: &mut [u8; BPP], l: i32, ruv: i32, guv: i32, buv: i32) {
        o[RI] = ((l + ruv) >> 8).clamp(0, 255) as u8;
        o[1] = ((l - guv) >> 8).clamp(0, 255) as u8;
        o[BI] = ((l + buv) >> 8).clamp(0, 255) as u8;
        if BPP == 4 {
            o[3] = 255;
        }
    }
    // pixels como arrays de tamanho fixo: sem verificação de limites no laço
    let pixels = out[..w * BPP].as_chunks_mut::<BPP>().0;
    let (pairs, tail) = pixels.as_chunks_mut::<2>();
    let (ys, _) = y.as_chunks::<2>();
    for (((p2, y2), &uu), &vv) in pairs.iter_mut().zip(ys).zip(u).zip(v) {
        let d = uu as i32 - 128;
        let e = vv as i32 - 128;
        let (ruv, guv, buv) = (c.rv * e, c.gu * d + c.gv * e, c.bu * d);
        let l0 = (y2[0] as i32 - c.y_off) * c.y_mul + 128;
        let l1 = (y2[1] as i32 - c.y_off) * c.y_mul + 128;
        let [a, b] = p2;
        px::<RI, BI, BPP>(a, l0, ruv, guv, buv);
        px::<RI, BI, BPP>(b, l1, ruv, guv, buv);
    }
    if let Some(last) = tail.first_mut() {
        let k = w / 2;
        let d = u[k] as i32 - 128;
        let e = v[k] as i32 - 128;
        let l = (y[w - 1] as i32 - c.y_off) * c.y_mul + 128;
        px::<RI, BI, BPP>(last, l, c.rv * e, c.gu * d + c.gv * e, c.bu * d);
    }
}

/// Como [`yuv_row`] para RGBA/BGRA (4 bytes por pixel). Em x86-64 usa SSE2 (presente em todo
/// x86-64, sem checagem em tempo de execução), 8 pixels por vez: as mesmas contas inteiras, com
/// resultado idêntico ao byte — `pmaddwd` faz os produtos 16×16→32 exatos, o deslocamento é
/// aritmético como o `>>` do Rust e `packs`/`packus` fazem o mesmo `clamp(0, 255)`. As sobras do
/// fim da linha (e as outras arquiteturas) passam pelo caminho genérico.
#[inline]
fn yuv_row4<const RI: usize, const BI: usize>(y: &[u8], u: &[u8], v: &[u8], out: &mut [u8], c: Coef) {
    let w = y.len();
    #[cfg(target_arch = "x86_64")]
    let done = {
        let full = w / 8 * 8;
        // SAFETY: SSE2 faz parte da base do x86-64; os índices ficam dentro de `y[..full]`,
        // `u/v[..full / 2]` e `out[..full * 4]`, checados abaixo.
        assert!(u.len() >= full / 2 && v.len() >= full / 2 && out.len() >= full * 4);
        unsafe { sse2::yuv_row4::<RI, BI>(&y[..full], u, v, out, c) };
        full
    };
    #[cfg(not(target_arch = "x86_64"))]
    let done = 0;
    if done < w {
        yuv_row::<RI, BI, 4>(&y[done..], &u[done / 2..], &v[done / 2..], &mut out[done * 4..w * 4], c);
    }
}

#[cfg(target_arch = "x86_64")]
mod sse2 {
    use super::Coef;
    use core::arch::x86_64::*;

    /// `y.len()` múltiplo de 8; `u`, `v` com ao menos `y.len() / 2` e `out` com `4 × y.len()`.
    #[target_feature(enable = "sse2")]
    pub(super) unsafe fn yuv_row4<const RI: usize, const BI: usize>(y: &[u8], u: &[u8], v: &[u8], out: &mut [u8], c: Coef) {
        // pares (a, b) para o pmaddwd: lane i32 = x0·a + x1·b
        let pair = |a: i32, b: i32| _mm_set1_epi32((b << 16) | (a & 0xFFFF));
        let (k_lum, k_r, k_g, k_b) = (pair(c.y_mul, 128), pair(c.rv, 0), pair(c.gu, c.gv), pair(c.bu, 0));
        let (zero, one) = (_mm_setzero_si128(), _mm_set1_epi16(1));
        let (y_off, c128) = (_mm_set1_epi16(c.y_off as i16), _mm_set1_epi16(128));
        let alpha = _mm_set1_epi8(-1);
        for k in 0..y.len() / 8 {
            unsafe {
                let yp = y.as_ptr().add(k * 8);
                let y16 = _mm_sub_epi16(_mm_unpacklo_epi8(_mm_loadl_epi64(yp.cast()), zero), y_off);
                // 4 amostras de croma, cada uma repetida para os 2 pixels que a dividem
                let cu = u.as_ptr().add(k * 4).cast::<i32>().read_unaligned();
                let cv = v.as_ptr().add(k * 4).cast::<i32>().read_unaligned();
                let d = _mm_sub_epi16(_mm_unpacklo_epi8(_mm_cvtsi32_si128(cu), zero), c128);
                let e = _mm_sub_epi16(_mm_unpacklo_epi8(_mm_cvtsi32_si128(cv), zero), c128);
                let (d, e) = (_mm_unpacklo_epi16(d, d), _mm_unpacklo_epi16(e, e));
                // (l + ruv) >> 8 etc. para os pixels 0..4 (lo) e 4..8 (hi)
                let half = |lo: bool| {
                    let un = |a, b| if lo { _mm_unpacklo_epi16(a, b) } else { _mm_unpackhi_epi16(a, b) };
                    let l = _mm_madd_epi16(un(y16, one), k_lum);
                    let r = _mm_srai_epi32::<8>(_mm_add_epi32(l, _mm_madd_epi16(un(e, zero), k_r)));
                    let g = _mm_srai_epi32::<8>(_mm_sub_epi32(l, _mm_madd_epi16(un(d, e), k_g)));
                    let b = _mm_srai_epi32::<8>(_mm_add_epi32(l, _mm_madd_epi16(un(d, zero), k_b)));
                    (r, g, b)
                };
                let (r0, g0, b0) = half(true);
                let (r1, g1, b1) = half(false);
                let sat = |a, b| {
                    let p = _mm_packs_epi32(a, b);
                    _mm_packus_epi16(p, p)
                };
                let (r, g, b) = (sat(r0, r1), sat(g0, g1), sat(b0, b1));
                let (c0, c2) = if RI == 0 { (r, b) } else { (b, r) };
                let _ = BI;
                let xg = _mm_unpacklo_epi8(c0, g);
                let xa = _mm_unpacklo_epi8(c2, alpha);
                let op = out.as_mut_ptr().add(k * 32);
                _mm_storeu_si128(op.cast(), _mm_unpacklo_epi16(xg, xa));
                _mm_storeu_si128(op.add(16).cast(), _mm_unpackhi_epi16(xg, xa));
            }
        }
    }
}

/// Copia um plano aplicando rotação (sentido horário) e espelho horizontal (depois da rotação).
///
/// O índice de origem é afim em (dx, dy): `src = a + dx·sdx + dy·sdy`. Sem rotação é uma cópia
/// de linha (memcpy); com 90°/270° transpõe em blocos de 8×8.
#[allow(clippy::too_many_arguments)]
pub fn copy_plane(src: &[u8], s_stride: usize, w: usize, h: usize, dst: &mut [u8], d_stride: usize, rot: Rotation, mirror: bool) {
    if w == 0 || h == 0 {
        return;
    }
    let (dw, dh) = if rot.swaps() { (h, w) } else { (w, h) };
    let s = s_stride as isize;
    let (wi, hi) = (w as isize, h as isize);
    let (mut a, mut sdx, sdy): (isize, isize, isize) = match rot {
        Rotation::R0 => (0, 1, s),
        Rotation::R90 => ((hi - 1) * s, -s, 1),
        Rotation::R180 => ((hi - 1) * s + wi - 1, -1, -s),
        Rotation::R270 => (wi - 1, s, -1),
    };
    if mirror {
        a += (dw as isize - 1) * sdx;
        sdx = -sdx;
    }
    if sdx == 1 {
        for dy in 0..dh {
            let o = (a + dy as isize * sdy) as usize;
            dst[dy * d_stride..dy * d_stride + dw].copy_from_slice(&src[o..o + dw]);
        }
        return;
    }
    if sdx == -1 {
        for dy in 0..dh {
            let end = (a + dy as isize * sdy) as usize; // índice do primeiro pixel de destino
            let row = &src[end + 1 - dw..=end];
            for (d, s) in dst[dy * d_stride..dy * d_stride + dw].iter_mut().zip(row.iter().rev()) {
                *d = *s;
            }
        }
        return;
    }
    // 90°/270°: o passo em dx é ±stride e o passo em dy é ±1 — cada coluna de 8 pixels do
    // destino é um pedaço contíguo de uma linha da origem. Blocos 8×8: 8 leituras e 8 escritas
    // contíguas de 8 bytes, transposição em registradores.
    debug_assert!(sdy == 1 || sdy == -1);
    const B: usize = 8;
    let (bw, bh) = (dw / B * B, dh / B * B);
    let mut col = [[0u8; B]; B];
    for by in (0..bh).step_by(B) {
        for bx in (0..bw).step_by(B) {
            for (j, c) in col.iter_mut().enumerate() {
                // origem de (dx = bx + j, dy = by .. by + 8)
                let first = a + (bx + j) as isize * sdx + by as isize * sdy;
                if sdy == 1 {
                    let st = first as usize;
                    c.copy_from_slice(&src[st..st + B]);
                } else {
                    let st = first as usize + 1 - B;
                    c.copy_from_slice(&src[st..st + B]);
                    c.reverse();
                }
            }
            #[allow(clippy::needless_range_loop)] // transposição: `i` indexa a coluna
            for i in 0..B {
                let o = (by + i) * d_stride + bx;
                let row: &mut [u8; B] = (&mut dst[o..o + B]).try_into().expect("8 bytes");
                for (j, d) in row.iter_mut().enumerate() {
                    *d = col[j][i];
                }
            }
        }
    }
    // bordas que não fecham um bloco
    let mut px = |dx: usize, dy: usize| dst[dy * d_stride + dx] = src[(a + dx as isize * sdx + dy as isize * sdy) as usize];
    for dy in 0..dh {
        for dx in bw..dw {
            px(dx, dy);
        }
    }
    for dy in bh..dh {
        for dx in 0..bw {
            px(dx, dy);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Referência ingênua da rotação: dst(dx,dy) a partir das fórmulas da documentação.
    fn naive(src: &[u8], w: usize, h: usize, rot: Rotation, mirror: bool) -> Vec<u8> {
        let (dw, dh) = if rot.swaps() { (h, w) } else { (w, h) };
        let mut out = vec![0; dw * dh];
        for dy in 0..dh {
            for dx0 in 0..dw {
                let dx = if mirror { dw - 1 - dx0 } else { dx0 };
                let (sx, sy) = match rot {
                    Rotation::R0 => (dx, dy),
                    Rotation::R90 => (dy, h - 1 - dx),
                    Rotation::R180 => (w - 1 - dx, h - 1 - dy),
                    Rotation::R270 => (w - 1 - dy, dx),
                };
                out[dy * dw + dx0] = src[sy * w + sx];
            }
        }
        out
    }

    #[test]
    fn rotations_match_reference() {
        for (w, h) in [(1, 1), (2, 3), (37, 70), (64, 33)] {
            let src: Vec<u8> = (0..w * h).map(|i| (i * 7 + i / w) as u8).collect();
            for rot in [Rotation::R0, Rotation::R90, Rotation::R180, Rotation::R270] {
                for mirror in [false, true] {
                    let (dw, dh) = if rot.swaps() { (h, w) } else { (w, h) };
                    let mut dst = vec![0; dw * dh];
                    copy_plane(&src, w, w, h, &mut dst, dw, rot, mirror);
                    assert_eq!(dst, naive(&src, w, h, rot, mirror), "{w}x{h} {rot:?} espelho={mirror}");
                }
            }
        }
        // 90° no sentido horário: o canto inferior esquerdo vai para o superior esquerdo
        let src = [1, 2, 3, 4, 5, 6]; // 3×2
        let mut dst = [0; 6];
        copy_plane(&src, 3, 3, 2, &mut dst, 2, Rotation::R90, false);
        assert_eq!(dst, [4, 1, 5, 2, 6, 3]);
    }

    fn frame(w: usize, h: usize, yv: u8, uv: u8, vv: u8) -> VideoFrame {
        let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
        let y = vec![yv; w * h];
        let u = vec![uv; cw * ch];
        let v = vec![vv; cw * ch];
        let mut f = VideoFrame::default();
        f.fill_from_i420((&y, &u, &v), (w, cw, cw), w, h, Rotation::R0, false);
        f
    }

    #[test]
    fn colors_convert() {
        let cs = ColorSpace::default();
        // branco, preto e vermelho puro (BT.601 limitado)
        for (y, u, v, rgb) in [(235, 128, 128, [255, 255, 255]), (16, 128, 128, [0, 0, 0]), (81, 90, 240, [255, 0, 0])] {
            let f = frame(5, 3, y, u, v);
            let mut out = vec![0; f.rgba_len()];
            f.write_rgba(&mut out, 0, cs);
            for p in out.as_chunks::<4>().0 {
                for k in 0..3 {
                    assert!((p[k] as i32 - rgb[k]).abs() <= 2, "{p:?} vs {rgb:?}");
                }
                assert_eq!(p[3], 255);
            }
            let mut bgr = vec![0; 5 * 3 * 3];
            f.write_bgr24(&mut bgr, 0, cs);
            assert!((bgr[2] as i32 - rgb[0]).abs() <= 2);
        }
    }

    /// O caminho rápido de RGBA/BGRA dá exatamente o mesmo que o genérico (todas as larguras,
    /// matrizes e faixas, com sobras no fim da linha).
    #[test]
    fn fast_rgba_matches_generic() {
        let mut seed = 0x2545_F491u32;
        let mut rnd = move || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as u8
        };
        for w in 1usize..70 {
            let y: Vec<u8> = (0..w).map(|_| rnd()).collect();
            let u: Vec<u8> = (0..w.div_ceil(2)).map(|_| rnd()).collect();
            let v: Vec<u8> = (0..w.div_ceil(2)).map(|_| rnd()).collect();
            for matrix in [ColorMatrix::Bt601, ColorMatrix::Bt709] {
                for full_range in [false, true] {
                    let c = ColorSpace { matrix, full_range }.coef();
                    let (mut a, mut b) = (vec![0u8; w * 4], vec![0u8; w * 4]);
                    yuv_row4::<0, 2>(&y, &u, &v, &mut a, c);
                    yuv_row::<0, 2, 4>(&y, &u, &v, &mut b, c);
                    assert_eq!(a, b, "RGBA largura {w}");
                    yuv_row4::<2, 0>(&y, &u, &v, &mut a, c);
                    yuv_row::<2, 0, 4>(&y, &u, &v, &mut b, c);
                    assert_eq!(a, b, "BGRA largura {w}");
                }
            }
        }
    }

    #[test]
    fn packed_formats_layout() {
        let mut f = frame(4, 2, 0, 0, 0);
        {
            let (y, u, v) = f.planes_mut();
            y.copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
            u.copy_from_slice(&[10, 11]);
            v.copy_from_slice(&[20, 21]);
        }
        let mut nv = vec![0; f.yuv420_len()];
        f.write_nv12_packed(&mut nv);
        assert_eq!(nv, [1, 2, 3, 4, 5, 6, 7, 8, 10, 20, 11, 21]);
        let mut yuy2 = vec![0; 4 * 2 * 2];
        f.write_yuy2(&mut yuy2, 0);
        assert_eq!(yuy2, [1, 10, 2, 20, 3, 11, 4, 21, 5, 10, 6, 20, 7, 11, 8, 21]);
        assert_eq!(f.i420(), &[1, 2, 3, 4, 5, 6, 7, 8, 10, 11, 20, 21]);
        // stride de destino maior que a linha
        let mut rgba = vec![0u8; 20 * 2];
        f.write_rgba(&mut rgba, 20, ColorSpace::default());
        assert_eq!(&rgba[16..20], &[0, 0, 0, 0], "preenchimento do stride intocado");
    }
}
