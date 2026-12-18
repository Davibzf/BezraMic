//! Conversão de cor e redimensionamento (bilinear, com tarjas pretas) para o tamanho fixo da câmera.
//!
//! Tudo em Rust puro e sem alocação por quadro depois do primeiro: as tabelas de amostragem ficam
//! em cache enquanto o tamanho de entrada não muda.

use crate::{Error, Result};

/// Matriz de cor de quadros YUV.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum YuvMatrix {
    /// BT.601, faixa limitada (16–235): o padrão de vídeo SD e de muitos celulares.
    #[default]
    Bt601,
    /// BT.709, faixa limitada: vídeo HD.
    Bt709,
}

/// Um quadro de vídeo de entrada, em qualquer tamanho. `stride` é o número de bytes por linha.
#[derive(Debug, Clone, Copy)]
pub enum Frame<'a> {
    Bgr24 { data: &'a [u8], width: u32, height: u32, stride: usize },
    Rgb24 { data: &'a [u8], width: u32, height: u32, stride: usize },
    Bgra { data: &'a [u8], width: u32, height: u32, stride: usize },
    Rgba { data: &'a [u8], width: u32, height: u32, stride: usize },
    /// YUV 4:2:0 planar (o que decodificadores de H.264 como o OpenH264 entregam).
    I420 {
        y: &'a [u8],
        u: &'a [u8],
        v: &'a [u8],
        y_stride: usize,
        u_stride: usize,
        v_stride: usize,
        width: u32,
        height: u32,
        matrix: YuvMatrix,
    },
    /// YUV 4:2:0 semi-planar (saída típica de decodificadores por hardware).
    Nv12 { y: &'a [u8], uv: &'a [u8], y_stride: usize, uv_stride: usize, width: u32, height: u32, matrix: YuvMatrix },
}

impl Frame<'_> {
    pub fn width(&self) -> u32 {
        match *self {
            Frame::Bgr24 { width, .. }
            | Frame::Rgb24 { width, .. }
            | Frame::Bgra { width, .. }
            | Frame::Rgba { width, .. }
            | Frame::I420 { width, .. }
            | Frame::Nv12 { width, .. } => width,
        }
    }

    pub fn height(&self) -> u32 {
        match *self {
            Frame::Bgr24 { height, .. }
            | Frame::Rgb24 { height, .. }
            | Frame::Bgra { height, .. }
            | Frame::Rgba { height, .. }
            | Frame::I420 { height, .. }
            | Frame::Nv12 { height, .. } => height,
        }
    }

    /// Confere se os buffers têm o tamanho que as dimensões e os strides prometem.
    pub fn validate(&self) -> Result<()> {
        let (w, h) = (self.width() as usize, self.height() as usize);
        if w == 0 || h == 0 || w > 16384 || h > 16384 {
            return Err(Error::InvalidFrame(format!("dimensões inválidas: {w}×{h}")));
        }
        let need = |len: usize, stride: usize, row: usize, rows: usize, what: &str| -> Result<()> {
            if stride < row {
                return Err(Error::InvalidFrame(format!("{what}: stride {stride} menor que a linha ({row})")));
            }
            let min = stride * (rows - 1) + row;
            if len < min {
                return Err(Error::InvalidFrame(format!("{what}: {len} bytes, precisa de {min}")));
            }
            Ok(())
        };
        let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
        match *self {
            Frame::Bgr24 { data, stride, .. } | Frame::Rgb24 { data, stride, .. } => need(data.len(), stride, w * 3, h, "imagem"),
            Frame::Bgra { data, stride, .. } | Frame::Rgba { data, stride, .. } => need(data.len(), stride, w * 4, h, "imagem"),
            Frame::I420 { y, u, v, y_stride, u_stride, v_stride, .. } => {
                need(y.len(), y_stride, w, h, "plano Y")?;
                need(u.len(), u_stride, cw, ch, "plano U")?;
                need(v.len(), v_stride, cw, ch, "plano V")
            }
            Frame::Nv12 { y, uv, y_stride, uv_stride, .. } => {
                need(y.len(), y_stride, w, h, "plano Y")?;
                need(uv.len(), uv_stride, cw * 2, ch, "plano UV")
            }
        }
    }
}

#[inline]
fn clamp_u8(v: i32) -> u8 {
    v.clamp(0, 255) as u8
}

/// Coeficientes inteiros (×256) de YUV (faixa limitada) para RGB.
fn yuv_coeffs(m: YuvMatrix) -> (i32, i32, i32, i32, i32) {
    // (y, r_v, g_u, g_v, b_u)
    match m {
        YuvMatrix::Bt601 => (298, 409, -100, -208, 516),
        YuvMatrix::Bt709 => (298, 459, -55, -136, 541),
    }
}

/// Converte o quadro para BGR24 compacto (`width * 3` bytes por linha) em `out`.
pub fn to_bgr24(frame: &Frame<'_>, out: &mut Vec<u8>) -> Result<()> {
    frame.validate()?;
    let (w, h) = (frame.width() as usize, frame.height() as usize);
    out.resize(w * h * 3, 0);
    bgr24_into(frame, out);
    Ok(())
}

/// Como [`to_bgr24`], num buffer já do tamanho certo (`width * height * 3`, quadro validado).
fn bgr24_into(frame: &Frame<'_>, out: &mut [u8]) {
    let w = frame.width() as usize;
    match *frame {
        Frame::Bgr24 { data, stride, .. } => {
            for (y, dst) in out.chunks_exact_mut(w * 3).enumerate() {
                dst.copy_from_slice(&data[y * stride..y * stride + w * 3]);
            }
        }
        Frame::Rgb24 { data, stride, .. } => {
            for (y, dst) in out.chunks_exact_mut(w * 3).enumerate() {
                let src = &data[y * stride..y * stride + w * 3];
                for (d, s) in dst.as_chunks_mut::<3>().0.iter_mut().zip(src.as_chunks::<3>().0.iter()) {
                    d[0] = s[2];
                    d[1] = s[1];
                    d[2] = s[0];
                }
            }
        }
        Frame::Bgra { data, stride, .. } | Frame::Rgba { data, stride, .. } => {
            let rgba = matches!(frame, Frame::Rgba { .. });
            for (y, dst) in out.chunks_exact_mut(w * 3).enumerate() {
                let src = &data[y * stride..y * stride + w * 4];
                for (d, s) in dst.as_chunks_mut::<3>().0.iter_mut().zip(src.as_chunks::<4>().0.iter()) {
                    if rgba {
                        d[0] = s[2];
                        d[1] = s[1];
                        d[2] = s[0];
                    } else {
                        d.copy_from_slice(&s[..3]);
                    }
                }
            }
        }
        Frame::I420 { y: yp, u, v, y_stride, u_stride, v_stride, matrix, .. } => {
            let (cy, rv, gu, gv, bu) = yuv_coeffs(matrix);
            for (row, dst) in out.chunks_exact_mut(w * 3).enumerate() {
                let yr = &yp[row * y_stride..];
                let ur = &u[(row / 2) * u_stride..];
                let vr = &v[(row / 2) * v_stride..];
                for (x, d) in dst.as_chunks_mut::<3>().0.iter_mut().enumerate() {
                    let c = cy * (yr[x] as i32 - 16);
                    let du = ur[x / 2] as i32 - 128;
                    let dv = vr[x / 2] as i32 - 128;
                    d[0] = clamp_u8((c + bu * du + 128) >> 8);
                    d[1] = clamp_u8((c + gu * du + gv * dv + 128) >> 8);
                    d[2] = clamp_u8((c + rv * dv + 128) >> 8);
                }
            }
        }
        Frame::Nv12 { y: yp, uv, y_stride, uv_stride, matrix, .. } => {
            let (cy, rv, gu, gv, bu) = yuv_coeffs(matrix);
            for (row, dst) in out.chunks_exact_mut(w * 3).enumerate() {
                let yr = &yp[row * y_stride..];
                let cr = &uv[(row / 2) * uv_stride..];
                for (x, d) in dst.as_chunks_mut::<3>().0.iter_mut().enumerate() {
                    let c = cy * (yr[x] as i32 - 16);
                    let du = cr[(x / 2) * 2] as i32 - 128;
                    let dv = cr[(x / 2) * 2 + 1] as i32 - 128;
                    d[0] = clamp_u8((c + bu * du + 128) >> 8);
                    d[1] = clamp_u8((c + gu * du + gv * dv + 128) >> 8);
                    d[2] = clamp_u8((c + rv * dv + 128) >> 8);
                }
            }
        }
    }
}

/// Caminho rápido para o v4l2loopback: I420 BT.601 (faixa limitada) direto para YUYV do
/// mesmo tamanho, sem passar por RGB (uma passada, sem arredondamento duplo). Devolve
/// `Ok(false)` se não se aplica (outro formato, BT.709, largura ímpar, `out` pequeno) — aí
/// use o caminho geral ([`Compositor`] + [`bgr24_to_yuyv`]).
pub fn i420_to_yuyv(frame: &Frame<'_>, out: &mut [u8]) -> Result<bool> {
    let Frame::I420 { y: yp, u, v, y_stride, u_stride, v_stride, width, height, matrix: YuvMatrix::Bt601 } = *frame else {
        return Ok(false);
    };
    frame.validate()?;
    let (w, h) = (width as usize, height as usize);
    if !w.is_multiple_of(2) || out.len() < w * h * 2 {
        return Ok(false);
    }
    for (row, dst) in out[..w * h * 2].chunks_exact_mut(w * 2).enumerate() {
        let yr = &yp[row * y_stride..row * y_stride + w];
        // croma 4:2:0 → 4:2:2: a mesma linha de croma vale para as duas linhas de luma
        // (igual ao caminho via RGB)
        let ur = &u[(row / 2) * u_stride..];
        let vr = &v[(row / 2) * v_stride..];
        for (i, (d, ys)) in dst.as_chunks_mut::<4>().0.iter_mut().zip(yr.as_chunks::<2>().0).enumerate() {
            *d = [ys[0], ur[i], ys[1], vr[i]];
        }
    }
    Ok(true)
}

/// Área onde a imagem entra na saída, mantendo a proporção (o resto fica preto).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fit {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
}

/// Calcula o encaixe com tarjas (letterbox/pillarbox) de `sw×sh` dentro de `ow×oh`.
pub fn fit(sw: usize, sh: usize, ow: usize, oh: usize) -> Fit {
    // compara sw/sh com ow/oh sem ponto flutuante
    let (w, h) = if sw * oh >= ow * sh {
        (ow, ((sh * ow + sw / 2) / sw).clamp(1, oh))
    } else {
        (((sw * oh + sh / 2) / sh).clamp(1, ow), oh)
    };
    // largura e altura pares: centraliza sem meio pixel e mantém o croma do YUYV alinhado
    let w = if w > 1 && w % 2 == 1 { w - 1 } else { w };
    let h = if h > 1 && h % 2 == 1 { h - 1 } else { h };
    Fit { x: ((ow - w) / 2) & !1, y: (oh - h) / 2, w, h }
}

#[derive(Default)]
struct Taps {
    /// (índice do byte do pixel da esquerda/cima, índice do vizinho, peso do vizinho 0..=256)
    idx: Vec<(u32, u32, u16)>,
}

fn taps(src: usize, dst: usize, mul: usize, mirror: bool) -> Taps {
    let mut idx = Vec::with_capacity(dst);
    for i in 0..dst {
        let i = if mirror { dst - 1 - i } else { i };
        // centro do pixel de destino na coordenada de origem, em 1/256
        let pos = (((2 * i + 1) * src * 256) / (2 * dst)) as i64 - 128;
        let pos = pos.max(0) as usize;
        let i0 = (pos >> 8).min(src - 1);
        let i1 = (i0 + 1).min(src - 1);
        let f = if i0 == src - 1 { 0 } else { (pos & 255) as u16 };
        idx.push(((i0 * mul) as u32, (i1 * mul) as u32, f));
    }
    Taps { idx }
}

/// Redimensiona BGR24 para um tamanho fixo de saída, com tarjas pretas e espelhamento opcional.
#[derive(Default)]
pub struct Scaler {
    key: (usize, usize, usize, usize, bool),
    fit: Option<Fit>,
    xt: Taps,
    yt: Taps,
}

impl Scaler {
    pub fn new() -> Self {
        Self::default()
    }

    /// `src` é BGR24 `sw×sh` com `stride` bytes por linha; `out` é BGR24 compacto `ow×oh`.
    #[allow(clippy::too_many_arguments)]
    pub fn scale_bgr24(
        &mut self,
        src: &[u8],
        sw: usize,
        sh: usize,
        stride: usize,
        out: &mut [u8],
        ow: usize,
        oh: usize,
        mirror: bool,
    ) -> Fit {
        assert!(out.len() >= ow * oh * 3, "buffer de saída pequeno");
        assert!(sw > 0 && sh > 0 && stride >= sw * 3 && src.len() >= stride * (sh - 1) + sw * 3);
        let key = (sw, sh, ow, oh, mirror);
        if self.fit.is_none() || self.key != key {
            let f = fit(sw, sh, ow, oh);
            self.xt = taps(sw, f.w, 3, mirror);
            self.yt = taps(sh, f.h, 1, false);
            self.fit = Some(f);
            self.key = key;
        }
        let f = self.fit.unwrap_or(Fit { x: 0, y: 0, w: ow, h: oh });
        let row_bytes = ow * 3;

        // tarjas pretas (só as faixas fora da imagem)
        out[..f.y * row_bytes].fill(0);
        out[(f.y + f.h) * row_bytes..oh * row_bytes].fill(0);

        let same = sw == f.w && sh == f.h && !mirror;
        for (oy, &(y0, y1, fy)) in self.yt.idx.iter().enumerate() {
            let line = &mut out[(f.y + oy) * row_bytes..(f.y + oy + 1) * row_bytes];
            line[..f.x * 3].fill(0);
            line[(f.x + f.w) * 3..].fill(0);
            let dst = &mut line[f.x * 3..(f.x + f.w) * 3];
            let r0 = &src[y0 as usize * stride..];
            if same {
                dst.copy_from_slice(&r0[..sw * 3]);
                continue;
            }
            let r1 = &src[y1 as usize * stride..];
            let fy = fy as u32;
            let gy = 256 - fy;
            for (d, &(x0, x1, fx)) in dst.as_chunks_mut::<3>().0.iter_mut().zip(self.xt.idx.iter()) {
                let (x0, x1, fx) = (x0 as usize, x1 as usize, fx as u32);
                let gx = 256 - fx;
                for c in 0..3 {
                    let top = r0[x0 + c] as u32 * gx + r0[x1 + c] as u32 * fx;
                    let bot = r1[x0 + c] as u32 * gx + r1[x1 + c] as u32 * fx;
                    d[c] = ((top * gy + bot * fy + 32768) >> 16) as u8;
                }
            }
        }
        f
    }
}

/// Converte BGR24 compacto em YUYV (4:2:2, BT.601 faixa limitada). `w` precisa ser par.
pub fn bgr24_to_yuyv(src: &[u8], w: usize, h: usize, out: &mut [u8]) {
    assert!(w.is_multiple_of(2) && src.len() >= w * h * 3 && out.len() >= w * h * 2);
    for (s, d) in src[..w * h * 3].as_chunks::<6>().0.iter().zip(out.as_chunks_mut::<4>().0.iter_mut()) {
        let (b0, g0, r0) = (s[0] as i32, s[1] as i32, s[2] as i32);
        let (b1, g1, r1) = (s[3] as i32, s[4] as i32, s[5] as i32);
        let y0 = ((66 * r0 + 129 * g0 + 25 * b0 + 128) >> 8) + 16;
        let y1 = ((66 * r1 + 129 * g1 + 25 * b1 + 128) >> 8) + 16;
        let (r, g, b) = ((r0 + r1) / 2, (g0 + g1) / 2, (b0 + b1) / 2);
        let u = ((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128;
        let v = ((112 * r - 94 * g - 18 * b + 128) >> 8) + 128;
        d[0] = clamp_u8(y0);
        d[1] = clamp_u8(u);
        d[2] = clamp_u8(y1);
        d[3] = clamp_u8(v);
    }
}

/// Monta o quadro de saída: converte para BGR24 (se preciso) e encaixa em `ow×oh`.
#[derive(Default)]
pub struct Compositor {
    tmp: Vec<u8>,
    scaler: Scaler,
}

impl Compositor {
    pub fn new() -> Self {
        Self::default()
    }

    /// Escreve em `out` (BGR24 compacto `ow×oh`) o quadro redimensionado.
    pub fn render(&mut self, frame: &Frame<'_>, out: &mut [u8], ow: usize, oh: usize, mirror: bool) -> Result<Fit> {
        frame.validate()?;
        let (sw, sh) = (frame.width() as usize, frame.height() as usize);
        if sw == ow && sh == oh && !mirror && !matches!(frame, Frame::Bgr24 { .. }) && out.len() >= ow * oh * 3 {
            // mesmo tamanho, sem espelho: converte direto na saída (sem o buffer intermediário
            // nem a cópia linha a linha do redimensionador)
            bgr24_into(frame, &mut out[..ow * oh * 3]);
            return Ok(Fit { x: 0, y: 0, w: ow, h: oh });
        }
        let f = match *frame {
            // BGR24 já está no formato certo: redimensiona direto da origem
            Frame::Bgr24 { data, stride, .. } => self.scaler.scale_bgr24(data, sw, sh, stride, out, ow, oh, mirror),
            _ => {
                to_bgr24(frame, &mut self.tmp)?;
                self.scaler.scale_bgr24(&self.tmp, sw, sh, sw * 3, out, ow, oh, mirror)
            }
        };
        Ok(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid_bgr(w: usize, h: usize, px: [u8; 3]) -> Vec<u8> {
        px.iter().copied().cycle().take(w * h * 3).collect()
    }

    #[test]
    fn fit_letterbox_and_pillarbox() {
        assert_eq!(fit(1280, 720, 1280, 720), Fit { x: 0, y: 0, w: 1280, h: 720 });
        assert_eq!(fit(1920, 1080, 1280, 720), Fit { x: 0, y: 0, w: 1280, h: 720 });
        // retrato (celular em pé): tarjas laterais
        let f = fit(720, 1280, 1280, 720);
        assert_eq!((f.h, f.y), (720, 0));
        assert_eq!(f.w, 404);
        assert_eq!(f.x, (1280 - 404) / 2);
        // 4:3: tarjas laterais
        let f = fit(640, 480, 1280, 720);
        assert_eq!((f.w, f.h), (960, 720));
        assert_eq!(f.x, 160);
        // panorâmica: tarjas em cima e embaixo
        let f = fit(2000, 500, 1280, 720);
        assert_eq!((f.w, f.h, f.x, f.y), (1280, 320, 0, 200));
    }

    #[test]
    fn scale_identity_is_exact() {
        let (w, h) = (8, 4);
        let src: Vec<u8> = (0..w * h * 3).map(|i| (i * 7 % 251) as u8).collect();
        let mut out = vec![0; w * h * 3];
        Scaler::new().scale_bgr24(&src, w, h, w * 3, &mut out, w, h, false);
        assert_eq!(src, out);
    }

    #[test]
    fn scale_solid_color_stays_solid_with_black_bars() {
        let src = solid_bgr(720, 1280, [10, 200, 90]);
        let (ow, oh) = (1280, 720);
        let mut out = vec![255; ow * oh * 3];
        let f = Scaler::new().scale_bgr24(&src, 720, 1280, 720 * 3, &mut out, ow, oh, false);
        for y in 0..oh {
            for x in 0..ow {
                let p = &out[(y * ow + x) * 3..(y * ow + x) * 3 + 3];
                if x >= f.x && x < f.x + f.w {
                    assert_eq!(p, [10, 200, 90], "({x},{y})");
                } else {
                    assert_eq!(p, [0, 0, 0], "({x},{y})");
                }
            }
        }
    }

    #[test]
    fn scale_with_stride_and_mirror() {
        // 2×1 com padding no fim da linha: [azul, vermelho] → espelhado [vermelho, azul]
        let src = [255, 0, 0, 0, 0, 255, 9, 9];
        let mut out = vec![0; 2 * 3];
        Scaler::new().scale_bgr24(&src, 2, 1, 8, &mut out, 2, 1, true);
        assert_eq!(out, [0, 0, 255, 255, 0, 0]);
    }

    #[test]
    fn downscale_averages() {
        // 4×2 metade preta, metade branca → 2×1: um pixel preto, um branco
        let mut src = vec![0u8; 4 * 2 * 3];
        for y in 0..2 {
            for x in 2..4 {
                src[(y * 4 + x) * 3..(y * 4 + x) * 3 + 3].fill(255);
            }
        }
        let mut out = vec![0; 2 * 3];
        Scaler::new().scale_bgr24(&src, 4, 2, 12, &mut out, 2, 1, false);
        assert!(out[0] < 40 && out[3] > 215, "{out:?}");
    }

    #[test]
    fn i420_and_nv12_colors() {
        // Y=81,U=90,V=240 ≈ vermelho puro em BT.601
        let (w, h) = (4, 2);
        let y = vec![81u8; w * h];
        let u = vec![90u8; 2];
        let v = vec![240u8; 2];
        let mut out = Vec::new();
        let f = Frame::I420 { y: &y, u: &u, v: &v, y_stride: w, u_stride: 2, v_stride: 2, width: 4, height: 2, matrix: YuvMatrix::Bt601 };
        to_bgr24(&f, &mut out).unwrap();
        assert!(out[2] > 245 && out[1] < 10 && out[0] < 10, "{:?}", &out[..3]);

        let uv = [90u8, 240, 90, 240];
        let f = Frame::Nv12 { y: &y, uv: &uv, y_stride: w, uv_stride: 4, width: 4, height: 2, matrix: YuvMatrix::Bt601 };
        let mut out2 = Vec::new();
        to_bgr24(&f, &mut out2).unwrap();
        assert_eq!(out, out2);
    }

    #[test]
    fn rgba_and_rgb_swap_channels() {
        let rgba = [1u8, 2, 3, 255, 4, 5, 6, 255];
        let mut out = Vec::new();
        to_bgr24(&Frame::Rgba { data: &rgba, width: 2, height: 1, stride: 8 }, &mut out).unwrap();
        assert_eq!(out, [3, 2, 1, 6, 5, 4]);
        to_bgr24(&Frame::Bgra { data: &rgba, width: 2, height: 1, stride: 8 }, &mut out).unwrap();
        assert_eq!(out, [1, 2, 3, 4, 5, 6]);
        to_bgr24(&Frame::Rgb24 { data: &rgba[..6], width: 2, height: 1, stride: 6 }, &mut out).unwrap();
        assert_eq!(out, [3, 2, 1, 5, 4, 255]);
    }

    #[test]
    fn validate_rejects_short_buffers() {
        let d = [0u8; 10];
        assert!(Frame::Bgr24 { data: &d, width: 2, height: 2, stride: 6 }.validate().is_err());
        assert!(Frame::Bgr24 { data: &d, width: 2, height: 2, stride: 4 }.validate().is_err());
        assert!(Frame::Bgr24 { data: &d, width: 0, height: 2, stride: 6 }.validate().is_err());
        // a última linha não precisa do padding
        assert!(Frame::Bgr24 { data: &d, width: 1, height: 2, stride: 7 }.validate().is_ok());
    }

    #[test]
    fn yuyv_white_black() {
        let src = [255u8, 255, 255, 0, 0, 0];
        let mut out = [0u8; 4];
        bgr24_to_yuyv(&src, 2, 1, &mut out);
        assert_eq!(out[0], 235);
        assert_eq!(out[2], 16);
        assert!((out[1] as i32 - 128).abs() <= 1 && (out[3] as i32 - 128).abs() <= 1);
    }

    #[test]
    fn compositor_accepts_any_size() {
        let mut c = Compositor::new();
        let mut out = vec![0; 1280 * 720 * 3];
        for (w, h) in [(1920, 1080), (720, 1280), (640, 480), (1280, 720), (3, 3)] {
            let src = solid_bgr(w, h, [50, 60, 70]);
            let f = c.render(&Frame::Bgr24 { data: &src, width: w as u32, height: h as u32, stride: w * 3 }, &mut out, 1280, 720, false).unwrap();
            let mid = ((f.y + f.h / 2) * 1280 + f.x + f.w / 2) * 3;
            assert_eq!(&out[mid..mid + 3], [50, 60, 70], "{w}×{h}");
        }
    }

    /// Imagem suave (dentro da gama RGB) em I420 BT.601, gerada a partir de BGR.
    fn smooth_i420(w: usize, h: usize) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
        let px = |x: usize, y: usize| -> (i32, i32, i32) {
            let r = 40 + (x * 170 / w) as i32;
            let g = 60 + (y * 150 / h) as i32;
            let b = 200 - ((x + y) * 140 / (w + h)) as i32;
            (r, g, b)
        };
        let mut yp = vec![0u8; w * h];
        let (cw, ch) = (w / 2, h / 2);
        let mut u = vec![0u8; cw * ch];
        let mut v = vec![0u8; cw * ch];
        for y in 0..h {
            for x in 0..w {
                let (r, g, b) = px(x, y);
                yp[y * w + x] = clamp_u8(((66 * r + 129 * g + 25 * b + 128) >> 8) + 16);
            }
        }
        for y in 0..ch {
            for x in 0..cw {
                let (r, g, b) = px(2 * x, 2 * y);
                u[y * cw + x] = clamp_u8(((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128);
                v[y * cw + x] = clamp_u8(((112 * r - 94 * g - 18 * b + 128) >> 8) + 128);
            }
        }
        (yp, u, v)
    }

    #[test]
    fn i420_fast_paths_match_general_path() {
        let (w, h) = (64, 48);
        let (yp, u, v) = smooth_i420(w, h);
        let frame = Frame::I420 { y: &yp, u: &u, v: &v, y_stride: w, u_stride: w / 2, v_stride: w / 2, width: w as u32, height: h as u32, matrix: YuvMatrix::Bt601 };

        // caminho geral antigo: I420 → BGR24 → (escala identidade) → YUYV
        let mut tmp = Vec::new();
        to_bgr24(&frame, &mut tmp).unwrap();
        let mut old_bgr = vec![0u8; w * h * 3];
        Scaler::new().scale_bgr24(&tmp, w, h, w * 3, &mut old_bgr, w, h, false);
        let mut old_yuyv = vec![0u8; w * h * 2];
        bgr24_to_yuyv(&old_bgr, w, h, &mut old_yuyv);

        // compositor com o atalho de mesmo tamanho: BGR idêntico ao caminho geral
        let mut fast_bgr = vec![0u8; w * h * 3];
        let f = Compositor::new().render(&frame, &mut fast_bgr, w, h, false).unwrap();
        assert_eq!(f, Fit { x: 0, y: 0, w, h });
        assert_eq!(fast_bgr, old_bgr);

        // I420 → YUYV direto: dentro da tolerância do arredondamento duplo do caminho antigo
        let mut fast_yuyv = vec![0u8; w * h * 2];
        assert!(i420_to_yuyv(&frame, &mut fast_yuyv).unwrap());
        let max = old_yuyv.iter().zip(&fast_yuyv).map(|(a, b)| (*a as i32 - *b as i32).abs()).max().unwrap();
        assert!(max <= 3, "diferença máxima {max}");
        // luma exata (sem ida e volta por RGB)
        assert_eq!(fast_yuyv[0], yp[0]);
        assert_eq!(fast_yuyv[2], yp[1]);

        // fora do caminho rápido: BT.709 e largura ímpar
        let bt709 = Frame::I420 { y: &yp, u: &u, v: &v, y_stride: w, u_stride: w / 2, v_stride: w / 2, width: w as u32, height: h as u32, matrix: YuvMatrix::Bt709 };
        assert!(!i420_to_yuyv(&bt709, &mut fast_yuyv).unwrap());
        let odd = Frame::I420 { y: &yp, u: &u, v: &v, y_stride: w, u_stride: w / 2, v_stride: w / 2, width: 63, height: h as u32, matrix: YuvMatrix::Bt601 };
        assert!(!i420_to_yuyv(&odd, &mut fast_yuyv).unwrap());
    }
}
