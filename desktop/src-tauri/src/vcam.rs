//! Câmera virtual "Bezra Cam": entrega os quadros do celular a Zoom, Meet, Teams, OBS, Discord…
//!
//! * [`VirtualCam`] — o destino (um por sistema). Linux: v4l2loopback (escrita YUYV no
//!   `/dev/videoN`). Windows: esboço "em breve" até o merge do crate `bezra-mic-vcam`
//!   (DirectShow); o adaptador pronto está comentado no módulo `windows` (`LEAD: plug
//!   bezra-mic-vcam`). macOS: indisponível (use a captura de janela do OBS).
//! * [`Feeder`] — thread que pega o quadro mais novo do [`VideoHub`], aplica a sincronia com o
//!   áudio ([`FrameDelayLine`]) e o espelho, e entrega ao destino num tamanho de saída fixo
//!   (1280×720 ou 1920×1080, com tarjas quando a proporção muda). Sem vídeo, manda uma imagem
//!   "Bezra Cam — aguardando o celular" para o app do outro lado não congelar nem dar erro.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering::Relaxed};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use bezra_mic_core::avsync::FrameDelayLine;
use bezra_mic_core::clock;
use bezra_mic_core::video::VideoHub;
use bezra_mic_core::yuv::{Rotation, VideoFrame};
use parking_lot::Mutex;
use serde::Serialize;

/// Nome com que a câmera aparece nos apps.
#[cfg_attr(not(windows), allow(dead_code))]
pub const FRIENDLY_NAME: &str = "Bezra Cam";

/// Comando sugerido no Linux para criar o dispositivo.
pub const LINUX_MODPROBE: &str = "sudo modprobe v4l2loopback devices=1 video_nr=10 card_label=\"Bezra Cam\" exclusive_caps=1";

/// Um destino de câmera virtual. `send` recebe o quadro como veio do celular (qualquer tamanho,
/// já em pé); o destino ajusta ao tamanho de saída que recebeu em [`open`].
///
/// Para ligar o crate `bezra-mic-vcam` (Windows): um `struct` com o `VirtualCamera` dele, `send`
/// chamando `cam.set_mirror(mirror)` + `cam.send(&Frame::I420 { y, u, v, y_stride, u_stride:
/// uv_stride, v_stride: uv_stride, width, height, matrix: Default::default() })`, `in_use` =
/// `cam.is_connected()`; e trocar o corpo de [`open`] no Windows por `VirtualCamera::start(dll,
/// w, h, 0.0)`.
pub trait VirtualCam: Send {
    fn send(&mut self, frame: &VideoFrame, mirror: bool) -> Result<(), String>;
    /// Algum app está lendo a câmera agora?
    fn in_use(&mut self) -> bool;
    /// Nome do dispositivo (para a interface).
    fn device(&self) -> String;
    fn stop(&mut self) {}
}

/// Abre um destino com saída fixa `w × h` a `fps` ([`open`], ou um falso nos testes).
pub type Opener = fn(u32, u32, u32) -> Result<Box<dyn VirtualCam>, String>;

/// Abre a câmera virtual do sistema com saída fixa `w × h`.
pub fn open(w: u32, h: u32, fps: u32) -> Result<Box<dyn VirtualCam>, String> {
    #[cfg(target_os = "linux")]
    {
        linux::Loopback::open(w, h, fps).map(|c| Box::new(c) as Box<dyn VirtualCam>)
    }
    #[cfg(windows)]
    {
        windows::open(w, h, fps)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (w, h, fps);
        Err("A câmera virtual ainda não existe no macOS.".into())
    }
}

/// O que a interface mostra sobre a câmera virtual neste sistema (consulta barata).
#[derive(Debug, Clone, Serialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct VcamProbe {
    /// O sistema tem (ou terá) câmera virtual.
    pub supported: bool,
    /// Pronta para usar (Linux: dispositivo v4l2loopback encontrado; Windows: registrada).
    pub ready: bool,
    pub device: Option<String>,
    pub message: String,
    /// Comando para copiar (Linux: `modprobe`).
    pub command: Option<String>,
}

pub fn probe() -> VcamProbe {
    #[cfg(target_os = "linux")]
    {
        match linux::find_device() {
            Some((path, label)) => VcamProbe {
                supported: true,
                ready: true,
                device: Some(format!("{label} ({path})")),
                message: format!("Dispositivo v4l2loopback encontrado: {label}."),
                command: None,
            },
            None => VcamProbe {
                supported: true,
                ready: false,
                device: None,
                message: if linux::module_loaded() {
                    "O v4l2loopback está carregado, mas sem dispositivo livre. Recarregue o módulo com o comando abaixo.".into()
                } else {
                    "Instale o v4l2loopback (pacote v4l2loopback-dkms) e crie a câmera com o comando abaixo.".into()
                },
                command: Some(LINUX_MODPROBE.into()),
            },
        }
    }
    #[cfg(windows)]
    {
        windows::probe()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        VcamProbe {
            supported: false,
            ready: false,
            device: None,
            message: "A câmera virtual ainda não está disponível no macOS. Por enquanto, use a captura de janela do OBS na prévia do Bezra Mic.".into(),
            command: None,
        }
    }
}

// ---------------------------------------------------------------- redimensionamento

/// Retângulo útil dentro da saída (o resto é tarja preta). Tudo par (croma 4:2:0).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fit {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
}

/// Encaixa `sw × sh` em `ow × oh` mantendo a proporção.
pub fn fit(sw: usize, sh: usize, ow: usize, oh: usize) -> Fit {
    if sw == 0 || sh == 0 {
        return Fit { x: 0, y: 0, w: ow & !1, h: oh & !1 };
    }
    let (w, h) = if sw * oh >= sh * ow {
        (ow, (sh * ow + sw / 2) / sw)
    } else {
        ((sw * oh + sh / 2) / sh, oh)
    };
    let (w, h) = ((w & !1).clamp(2, ow & !1), (h & !1).clamp(2, oh & !1));
    Fit { x: ((ow - w) / 2) & !1, y: ((oh - h) / 2) & !1, w, h }
}

/// Tabela de amostragem bilinear de um eixo: índice da amostra e peso (0–255) da próxima.
fn axis_table(src: usize, dst: usize, reverse: bool) -> Vec<(u32, u32)> {
    (0..dst)
        .map(|d| {
            let d = if reverse { dst - 1 - d } else { d };
            // centro do pixel de destino no espaço da origem, em 1/256
            let pos = ((2 * d + 1) * src * 256 / (2 * dst)).saturating_sub(128);
            let i = (pos >> 8).min(src.saturating_sub(1));
            let f = if i + 1 >= src { 0 } else { pos & 255 };
            (i as u32, f as u32)
        })
        .collect()
}

/// Redimensiona I420 → I420 com tarjas pretas e espelho opcional. Guarda as tabelas enquanto os
/// tamanhos não mudam (nenhuma alocação por quadro em regime).
#[derive(Default)]
pub struct Letterbox {
    key: (usize, usize, usize, usize, bool),
    fit: Option<Fit>,
    lx: Vec<(u32, u32)>,
    ly: Vec<(u32, u32)>,
    cx: Vec<(u32, u32)>,
    cy: Vec<(u32, u32)>,
}

/// Saída I420 compacta: Y (`w × h`), U e V (`w/2 × h/2`).
pub struct I420Buf {
    pub w: usize,
    pub h: usize,
    pub data: Vec<u8>,
}

impl I420Buf {
    pub fn new(w: usize, h: usize) -> Self {
        let (w, h) = (w & !1, h & !1);
        let mut data = vec![16u8; w * h + w * h / 2];
        data[w * h..].fill(128);
        Self { w, h, data }
    }
    pub fn planes_mut(&mut self) -> (&mut [u8], &mut [u8], &mut [u8]) {
        let yl = self.w * self.h;
        let cl = yl / 4;
        let (y, rest) = self.data.split_at_mut(yl);
        let (u, v) = rest.split_at_mut(cl);
        (y, u, v)
    }
    pub fn planes(&self) -> (&[u8], &[u8], &[u8]) {
        let yl = self.w * self.h;
        let cl = yl / 4;
        (&self.data[..yl], &self.data[yl..yl + cl], &self.data[yl + cl..yl + 2 * cl])
    }
    /// Converte para YUYV (4:2:2 intercalado), o formato que todo app de webcam aceita.
    pub fn write_yuyv(&self, out: &mut [u8]) {
        let (w, h) = (self.w, self.h);
        let (y, u, v) = self.planes();
        for row in 0..h {
            let yr = &y[row * w..row * w + w];
            let c = (row / 2) * (w / 2);
            let o = &mut out[row * w * 2..row * w * 2 + w * 2];
            for (i, q) in o.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                q[0] = yr[2 * i];
                q[1] = u[c + i];
                q[2] = yr[2 * i + 1];
                q[3] = v[c + i];
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn scale_plane(src: &[u8], stride: usize, tx: &[(u32, u32)], ty: &[(u32, u32)], dst: &mut [u8], d_stride: usize, x0: usize, y0: usize) {
    let src_rows = src.len() / stride.max(1);
    for (dy, &(sy, fy)) in ty.iter().enumerate() {
        let r0 = &src[sy as usize * stride..];
        let r1 = if (sy as usize + 1) < src_rows { &src[(sy as usize + 1) * stride..] } else { r0 };
        let out = &mut dst[(y0 + dy) * d_stride + x0..(y0 + dy) * d_stride + x0 + tx.len()];
        for (o, &(sx, fx)) in out.iter_mut().zip(tx) {
            let sx = sx as usize;
            let sx1 = if fx > 0 { sx + 1 } else { sx };
            let top = r0[sx] as u32 * (256 - fx) + r0[sx1] as u32 * fx;
            let bot = r1[sx] as u32 * (256 - fx) + r1[sx1] as u32 * fx;
            *o = ((top * (256 - fy) + bot * fy + 32768) >> 16) as u8;
        }
    }
}

impl Letterbox {
    /// Desenha `f` dentro de `out` (que já deve estar no tamanho de saída). As tarjas só são
    /// repintadas quando o encaixe muda.
    pub fn render(&mut self, f: &VideoFrame, out: &mut I420Buf, mirror: bool) -> Fit {
        let (sw, sh) = (f.width as usize, f.height as usize);
        let key = (sw, sh, out.w, out.h, mirror);
        if self.key != key || self.fit.is_none() {
            let fit = fit(sw, sh, out.w, out.h);
            self.lx = axis_table(sw, fit.w, mirror);
            self.ly = axis_table(sh, fit.h, false);
            self.cx = axis_table(sw.div_ceil(2), fit.w / 2, mirror);
            self.cy = axis_table(sh.div_ceil(2), fit.h / 2, false);
            if self.fit != Some(fit) {
                // encaixe novo: limpa as tarjas
                let (y, u, v) = out.planes_mut();
                y.fill(16);
                u.fill(128);
                v.fill(128);
            }
            self.fit = Some(fit);
            self.key = key;
        }
        let fit = self.fit.expect("encaixe");
        let ow = out.w;
        let (yp, up, vp) = f.planes();
        let (y, u, v) = out.planes_mut();
        scale_plane(yp, f.y_stride, &self.lx, &self.ly, y, ow, fit.x, fit.y);
        scale_plane(up, f.uv_stride, &self.cx, &self.cy, u, ow / 2, fit.x / 2, fit.y / 2);
        scale_plane(vp, f.uv_stride, &self.cx, &self.cy, v, ow / 2, fit.x / 2, fit.y / 2);
        fit
    }
}

// ---------------------------------------------------------------- imagem de espera

const GLYPHS: &[(char, [u8; 7])] = &[
    ('A', [0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001]),
    ('B', [0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110]),
    ('C', [0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110]),
    ('D', [0b11110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11110]),
    ('E', [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111]),
    ('G', [0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01111]),
    ('L', [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111]),
    ('M', [0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001]),
    ('N', [0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001]),
    ('O', [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110]),
    ('R', [0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001]),
    ('U', [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110]),
    ('Z', [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111]),
    ('-', [0, 0, 0, 0b11111, 0, 0, 0]),
];

fn draw_text(buf: &mut I420Buf, text: &str, cy: usize, scale: usize, yuv: (u8, u8, u8)) {
    let n = text.chars().count();
    let tw = n * 6 * scale;
    let x0 = buf.w.saturating_sub(tw) / 2;
    let y0 = cy.saturating_sub(7 * scale / 2);
    let w = buf.w;
    let (y, u, v) = buf.planes_mut();
    for (i, ch) in text.chars().enumerate() {
        let Some((_, rows)) = GLYPHS.iter().find(|(c, _)| *c == ch) else { continue };
        for (r, bits) in rows.iter().enumerate() {
            for c in 0..5 {
                if bits & (1 << (4 - c)) == 0 {
                    continue;
                }
                let px = x0 + (i * 6 + c) * scale;
                let py = y0 + r * scale;
                for yy in py..py + scale {
                    for xx in px..px + scale {
                        if xx < w && yy * w + xx < y.len() {
                            y[yy * w + xx] = yuv.0;
                            let ci = (yy / 2) * (w / 2) + xx / 2;
                            if ci < u.len() {
                                u[ci] = yuv.1;
                                v[ci] = yuv.2;
                            }
                        }
                    }
                }
            }
        }
    }
}

/// "BEZRA CAM — AGUARDANDO O CELULAR" no fundo carvão da marca, já no tamanho de saída.
pub fn placeholder(w: usize, h: usize) -> VideoFrame {
    let mut b = I420Buf::new(w, h);
    {
        let (y, u, v) = b.planes_mut();
        y.fill(30);
        u.fill(127);
        v.fill(129);
    }
    let big = (h / 60).max(2);
    let small = (h / 120).max(1);
    // carvão #141413 / coral #CC785C / creme #FAF9F5 (BT.601, faixa limitada)
    draw_text(&mut b, "BEZRA CAM", h / 2 - big * 5, big, (138, 103, 167));
    draw_text(&mut b, "AGUARDANDO O CELULAR", h / 2 + big * 5, small, (230, 126, 130));
    let (bw, bh) = (b.w, b.h);
    let mut f = VideoFrame::default();
    let (yp, up, vp) = b.planes();
    f.fill_from_i420((yp, up, vp), (bw, bw / 2, bw / 2), bw, bh, Rotation::R0, false);
    f
}

// ---------------------------------------------------------------- alimentador

/// Estado público da câmera virtual (snapshot para a interface).
#[derive(Debug, Clone, Serialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FeederState {
    pub running: bool,
    pub in_use: bool,
    pub device: Option<String>,
    pub error: Option<String>,
    /// Mostrando a imagem de espera (sem vídeo do celular).
    pub placeholder: bool,
    pub width: u32,
    pub height: u32,
}

/// Ajustes que o motor muda com o alimentador rodando.
#[derive(Default)]
pub struct FeederCtl {
    /// 0 = automático (segue o celular), 1 = sempre, 2 = nunca.
    pub mirror: AtomicU8,
    /// Atraso para casar com o áudio (ms).
    pub delay_ms: AtomicU32,
    pub state: Mutex<FeederState>,
}

pub struct Feeder {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
    pub ctl: Arc<FeederCtl>,
}

/// Sem quadro novo por esse tempo: mostra a imagem de espera.
const STALE: Duration = Duration::from_millis(1500);
/// Ritmo da imagem de espera (os apps continuam recebendo quadros).
const IDLE_EVERY: Duration = Duration::from_millis(200);
const RETRY_OPEN: Duration = Duration::from_secs(3);
const IN_USE_EVERY: Duration = Duration::from_secs(2);

impl Feeder {
    /// Liga a câmera virtual: `opener` abre o destino (tentado de novo a cada 3 s se falhar, por
    /// exemplo antes do `modprobe`).
    pub fn start(hub: Arc<VideoHub>, ctl: Arc<FeederCtl>, w: u32, h: u32, fps: u32, opener: Opener) -> Feeder {
        let stop = Arc::new(AtomicBool::new(false));
        let (s2, c2) = (stop.clone(), ctl.clone());
        let handle = thread::Builder::new()
            .name("bzmic-vcam".into())
            .spawn(move || feed_loop(&hub, &c2, &s2, w, h, fps, opener))
            .map_err(|e| log::error!("câmera virtual: thread: {e}"))
            .ok();
        Feeder { stop, handle, ctl }
    }

    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        *self.ctl.state.lock() = FeederState::default();
    }
}

impl Drop for Feeder {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn sleep_unless(stop: &AtomicBool, d: Duration) {
    let end = Instant::now() + d;
    while !stop.load(Relaxed) && Instant::now() < end {
        thread::sleep(Duration::from_millis(50).min(end.saturating_duration_since(Instant::now())));
    }
}

fn feed_loop(hub: &VideoHub, ctl: &FeederCtl, stop: &AtomicBool, w: u32, h: u32, fps: u32, opener: Opener) {
    let idle = Arc::new(placeholder(w as usize, h as usize));
    while !stop.load(Relaxed) {
        let mut cam = match opener(w, h, fps) {
            Ok(c) => c,
            Err(e) => {
                {
                    let mut st = ctl.state.lock();
                    if st.error.as_deref() != Some(&e) {
                        log::warn!("câmera virtual: {e}");
                    }
                    *st = FeederState { error: Some(e), width: w, height: h, ..Default::default() };
                }
                sleep_unless(stop, RETRY_OPEN);
                continue;
            }
        };
        log::info!("câmera virtual ligada: {} {w}×{h}", cam.device());
        *ctl.state.lock() = FeederState { running: true, device: Some(cam.device()), width: w, height: h, placeholder: true, ..Default::default() };
        let res = run_cam(hub, ctl, stop, cam.as_mut(), &idle);
        cam.stop();
        match res {
            Ok(()) => break,
            Err(e) => {
                log::warn!("câmera virtual caiu: {e}");
                *ctl.state.lock() = FeederState { error: Some(e), width: w, height: h, ..Default::default() };
                sleep_unless(stop, RETRY_OPEN);
            }
        }
    }
}

fn run_cam(hub: &VideoHub, ctl: &FeederCtl, stop: &AtomicBool, cam: &mut dyn VirtualCam, idle: &Arc<VideoFrame>) -> Result<(), String> {
    let mut last_id = 0u64;
    let mut line = FrameDelayLine::new(45);
    let mut last_live = Instant::now() - STALE;
    let mut last_sent = Instant::now() - IDLE_EVERY;
    let mut last_probe = Instant::now() - IN_USE_EVERY;
    let mut showing_idle = None::<bool>;
    while !stop.load(Relaxed) {
        let delay = ctl.delay_ms.load(Relaxed) as f32;
        line.set_delay_ms(delay);
        let wait = if line.is_empty() { Duration::from_millis(100) } else { Duration::from_millis(4) };
        if let Some(f) = hub.wait_newer(&mut last_id, wait) {
            line.push(f);
        }
        let due = if delay <= 0.0 {
            // sem atraso: o mais novo, já (pop_due com "agora" devolve o último da fila)
            line.pop_due(u64::MAX)
        } else {
            line.pop_due(clock::now_us())
        };
        let mirror = match ctl.mirror.load(Relaxed) {
            1 => true,
            2 => false,
            _ => hub.stream_info().is_some_and(|i| i.mirror),
        };
        let now = Instant::now();
        let mut sent_idle = None;
        if let Some(f) = due {
            cam.send(&f, mirror)?;
            last_live = now;
            last_sent = now;
            sent_idle = Some(false);
        } else if now.duration_since(last_live) >= STALE && now.duration_since(last_sent) >= IDLE_EVERY {
            line.clear();
            cam.send(idle, false)?;
            last_sent = now;
            sent_idle = Some(true);
        }
        let probe_now = now.duration_since(last_probe) >= IN_USE_EVERY;
        if probe_now || (sent_idle.is_some() && sent_idle != showing_idle) {
            if probe_now {
                last_probe = now;
            }
            let in_use = if probe_now { Some(cam.in_use()) } else { None };
            let mut st = ctl.state.lock();
            if let Some(u) = in_use {
                st.in_use = u;
            }
            if let Some(i) = sent_idle {
                st.placeholder = i;
                showing_idle = Some(i);
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- Linux: v4l2loopback

#[cfg(target_os = "linux")]
pub mod linux {
    use super::{I420Buf, Letterbox, VideoFrame, VirtualCam};
    use std::fs;
    use std::io::Write;
    use std::os::fd::AsRawFd;
    use std::path::Path;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct V4l2PixFormat {
        pub width: u32,
        pub height: u32,
        pub pixelformat: u32,
        pub field: u32,
        pub bytesperline: u32,
        pub sizeimage: u32,
        pub colorspace: u32,
        pub priv_: u32,
        pub flags: u32,
        pub ycbcr_enc: u32,
        pub quantization: u32,
        pub xfer_func: u32,
    }

    /// `struct v4l2_format`: a união do kernel tem 200 bytes e alinhamento de ponteiro.
    #[repr(C)]
    pub union FmtUnion {
        pub pix: V4l2PixFormat,
        pub raw: [u8; 200],
        _align: [usize; 200 / std::mem::size_of::<usize>()],
    }

    #[repr(C)]
    pub struct V4l2Format {
        pub type_: u32,
        pub fmt: FmtUnion,
    }

    const fn fourcc(a: u8, b: u8, c: u8, d: u8) -> u32 {
        (a as u32) | ((b as u32) << 8) | ((c as u32) << 16) | ((d as u32) << 24)
    }
    pub const PIX_FMT_YUYV: u32 = fourcc(b'Y', b'U', b'Y', b'V');
    const BUF_TYPE_VIDEO_OUTPUT: u32 = 2;
    const FIELD_NONE: u32 = 1;
    const COLORSPACE_SMPTE170M: u32 = 1;

    /// `_IOWR('V', 5, struct v4l2_format)`
    pub fn vidioc_s_fmt() -> u64 {
        (3u64 << 30) | ((std::mem::size_of::<V4l2Format>() as u64) << 16) | ((b'V' as u64) << 8) | 5
    }

    pub fn module_loaded() -> bool {
        Path::new("/sys/module/v4l2loopback").exists()
    }

    fn is_loopback(dir: &Path, name: &str) -> bool {
        let n = name.to_lowercase();
        if n.contains("loopback") || n.contains("bezra") || n.starts_with("dummy video device") {
            return true;
        }
        // dispositivos do v4l2loopback são virtuais (sem link `device` para um barramento)
        module_loaded() && !dir.join("device").exists()
    }

    /// Primeiro dispositivo v4l2loopback (preferindo o chamado "Bezra Cam"): `(caminho, nome)`.
    pub fn find_device() -> Option<(String, String)> {
        let mut found: Vec<(String, String)> = fs::read_dir("/sys/class/video4linux")
            .ok()?
            .flatten()
            .filter_map(|e| {
                let dir = e.path();
                let name = fs::read_to_string(dir.join("name")).ok()?.trim().to_string();
                let node = e.file_name().to_string_lossy().to_string();
                (node.starts_with("video") && is_loopback(&dir, &name)).then(|| (format!("/dev/{node}"), name))
            })
            .collect();
        found.sort_by_key(|(p, n)| (!n.to_lowercase().contains("bezra"), p.len(), p.clone()));
        found.into_iter().next()
    }

    /// Outro processo com o dispositivo aberto (o próprio app não conta).
    pub fn device_in_use(dev: &str) -> bool {
        let me = std::process::id().to_string();
        let Ok(procs) = fs::read_dir("/proc") else { return false };
        for p in procs.flatten() {
            let pid = p.file_name();
            let pid = pid.to_string_lossy();
            if pid == me || !pid.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            let Ok(fds) = fs::read_dir(p.path().join("fd")) else { continue };
            for fd in fds.flatten() {
                if fs::read_link(fd.path()).is_ok_and(|l| l.as_os_str() == dev) {
                    return true;
                }
            }
        }
        false
    }

    pub struct Loopback {
        file: fs::File,
        path: String,
        label: String,
        canvas: I420Buf,
        yuyv: Vec<u8>,
        lb: Letterbox,
    }

    impl Loopback {
        pub fn open(w: u32, h: u32, _fps: u32) -> Result<Self, String> {
            let (path, label) = find_device().ok_or("Nenhum dispositivo v4l2loopback encontrado.")?;
            let file = fs::OpenOptions::new().write(true).open(&path).map_err(|e| format!("Não consegui abrir {path}: {e}"))?;
            let mut f = V4l2Format { type_: BUF_TYPE_VIDEO_OUTPUT, fmt: FmtUnion { raw: [0; 200] } };
            f.fmt.pix = V4l2PixFormat {
                width: w,
                height: h,
                pixelformat: PIX_FMT_YUYV,
                field: FIELD_NONE,
                bytesperline: w * 2,
                sizeimage: w * h * 2,
                colorspace: COLORSPACE_SMPTE170M,
                ..Default::default()
            };
            // SAFETY: `f` é um `struct v4l2_format` válido e vive durante a chamada.
            let r = unsafe { libc::ioctl(file.as_raw_fd(), vidioc_s_fmt() as _, &mut f as *mut V4l2Format) };
            if r < 0 {
                return Err(format!("{path} recusou o formato {w}×{h} YUYV: {}", std::io::Error::last_os_error()));
            }
            Ok(Self { file, path, label, canvas: I420Buf::new(w as usize, h as usize), yuyv: vec![0; (w * h * 2) as usize], lb: Letterbox::default() })
        }
    }

    impl VirtualCam for Loopback {
        fn send(&mut self, frame: &VideoFrame, mirror: bool) -> Result<(), String> {
            self.lb.render(frame, &mut self.canvas, mirror);
            self.canvas.write_yuyv(&mut self.yuyv);
            self.file.write_all(&self.yuyv).map_err(|e| format!("falha ao escrever em {}: {e}", self.path))
        }
        fn in_use(&mut self) -> bool {
            device_in_use(&self.path)
        }
        fn device(&self) -> String {
            format!("{} ({})", self.label, self.path)
        }
    }
}

// ---------------------------------------------------------------- Windows

static RESOURCE_DIR: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();

/// Pasta de recursos do app (onde o instalador põe `resources/vcam/bezra-cam-x64.dll`).
pub fn set_resource_dir(dir: Option<std::path::PathBuf>) {
    let _ = RESOURCE_DIR.set(dir);
}

#[cfg_attr(not(windows), allow(dead_code))]
fn resource_dir() -> Option<std::path::PathBuf> {
    RESOURCE_DIR.get().cloned().flatten()
}

/// Botão "Instalar/Reparar Bezra Cam".
pub fn install() -> Result<String, String> {
    #[cfg(windows)]
    {
        windows::install()
    }
    #[cfg(target_os = "linux")]
    {
        Err(format!("No Linux, a câmera é criada pelo v4l2loopback: {LINUX_MODPROBE}"))
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        Err("A câmera virtual ainda não existe no macOS.".into())
    }
}

#[cfg(windows)]
mod windows {
    use super::{VcamProbe, VirtualCam};

    // LEAD: plug bezra-mic-vcam
    // Depois do merge, adicionar `bezra-mic-vcam = { path = "../vcam" }` ao Cargo.toml, apagar os
    // três esboços abaixo e descomentar este bloco (escrito contra a API do crate):
    //
    // use bezra_mic_core::yuv::VideoFrame;
    // use bezra_mic_vcam::{registration, Frame, VirtualCamera, DLL_X64, DLL_X86};
    //
    // fn dll(name: &str) -> Option<std::path::PathBuf> {
    //     let dir = super::resource_dir()?;
    //     [dir.join("resources").join("vcam").join(name), dir.join("vcam").join(name)].into_iter().find(|p| p.exists())
    // }
    //
    // struct DirectShow(VirtualCamera);
    //
    // impl VirtualCam for DirectShow {
    //     fn send(&mut self, f: &VideoFrame, mirror: bool) -> Result<(), String> {
    //         self.0.set_mirror(mirror);
    //         let (y, u, v) = f.planes();
    //         self.0
    //             .send(&Frame::I420 { y, u, v, y_stride: f.y_stride, u_stride: f.uv_stride, v_stride: f.uv_stride, width: f.width, height: f.height, matrix: Default::default() })
    //             .map_err(|e| e.to_string())
    //     }
    //     fn in_use(&mut self) -> bool {
    //         self.0.is_connected()
    //     }
    //     fn device(&self) -> String {
    //         super::FRIENDLY_NAME.into()
    //     }
    // }
    //
    // pub fn open(w: u32, h: u32, _fps: u32) -> Result<Box<dyn VirtualCam>, String> {
    //     let path = dll(DLL_X64).ok_or("Arquivo da Bezra Cam não encontrado. Reinstale o Bezra Mic.")?;
    //     VirtualCamera::start(&path, w, h, 0.0).map(|c| Box::new(DirectShow(c)) as Box<dyn VirtualCam>).map_err(|e| e.to_string())
    // }
    //
    // pub fn probe() -> VcamProbe {
    //     match registration::registered_dll() {
    //         Some(p) => VcamProbe { supported: true, ready: true, device: Some(super::FRIENDLY_NAME.into()), message: format!("Bezra Cam registrada ({}).", p.display()), command: None },
    //         None => VcamProbe { supported: true, ready: false, device: None, message: "A Bezra Cam não está registrada no Windows. Clique em Instalar para registrar (sem pedir administrador).".into(), command: None },
    //     }
    // }
    //
    // pub fn install() -> Result<String, String> {
    //     let x64 = dll(DLL_X64).ok_or("Arquivo da Bezra Cam não encontrado. Reinstale o Bezra Mic.")?;
    //     let x86 = dll(DLL_X86);
    //     registration::register_user(&x64, x86.as_deref(), false).map_err(|e| e.to_string())?;
    //     Ok("Bezra Cam instalada! Nos seus apps, escolha “Bezra Cam” como câmera.".into())
    // }

    pub fn open(_w: u32, _h: u32, _fps: u32) -> Result<Box<dyn VirtualCam>, String> {
        Err("A câmera virtual Bezra Cam para Windows chega em breve.".into())
    }

    pub fn probe() -> VcamProbe {
        VcamProbe {
            supported: true,
            ready: false,
            device: None,
            message: "A câmera virtual Bezra Cam para Windows chega em breve. Enquanto isso, use a prévia com a captura de janela do OBS.".into(),
            command: None,
        }
    }

    pub fn install() -> Result<String, String> {
        Err("A câmera virtual Bezra Cam para Windows chega em breve.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gray(w: usize, h: usize, yv: u8) -> VideoFrame {
        let y = vec![yv; w * h];
        let c = vec![128u8; w.div_ceil(2) * h.div_ceil(2)];
        let mut f = VideoFrame::default();
        f.fill_from_i420((&y, &c, &c), (w, w.div_ceil(2), w.div_ceil(2)), w, h, Rotation::R0, false);
        f
    }

    #[test]
    fn fit_letterboxes_and_pillarboxes() {
        assert_eq!(fit(1920, 1080, 1280, 720), Fit { x: 0, y: 0, w: 1280, h: 720 });
        // em pé (9:16) numa saída 16:9 → tarjas laterais
        let f = fit(720, 1280, 1280, 720);
        assert_eq!((f.h, f.y), (720, 0));
        assert_eq!(f.w, 404);
        assert_eq!(f.x, 438);
        // 4:3 → tarjas laterais finas
        let f = fit(640, 480, 1280, 720);
        assert_eq!((f.w, f.h, f.x, f.y), (960, 720, 160, 0));
        // mais largo que 16:9 → tarjas em cima e embaixo
        let f = fit(2560, 1080, 1920, 1080);
        assert_eq!((f.w, f.x), (1920, 0));
        assert!(f.y > 0 && f.h < 1080 && f.h.is_multiple_of(2));
    }

    #[test]
    fn letterbox_draws_black_bars_and_content() {
        let src = gray(360, 640, 200);
        let mut out = I420Buf::new(1280, 720);
        let mut lb = Letterbox::default();
        let fit = lb.render(&src, &mut out, false);
        let (y, u, _) = out.planes();
        assert_eq!(y[0], 16, "tarja preta à esquerda");
        assert_eq!(y[1279], 16, "tarja preta à direita");
        assert_eq!(y[360 * 1280 + 640], 200, "conteúdo no centro");
        assert_eq!(u[0], 128);
        assert_eq!(fit.h, 720);
    }

    #[test]
    fn letterbox_mirrors_horizontally() {
        // metade esquerda escura, direita clara
        let (w, h) = (64, 36);
        let mut y = vec![20u8; w * h];
        for r in 0..h {
            y[r * w + w / 2..r * w + w].fill(220);
        }
        let c = vec![128u8; (w / 2) * (h / 2)];
        let mut f = VideoFrame::default();
        f.fill_from_i420((&y, &c, &c), (w, w / 2, w / 2), w, h, Rotation::R0, false);
        let mut out = I420Buf::new(128, 72);
        Letterbox::default().render(&f, &mut out, false);
        assert!(out.planes().0[10] < 60 && out.planes().0[120] > 180);
        Letterbox::default().render(&f, &mut out, true);
        assert!(out.planes().0[10] > 180 && out.planes().0[120] < 60);
    }

    #[test]
    fn scaler_keeps_flat_image_flat() {
        let src = gray(1920, 1080, 77);
        let mut out = I420Buf::new(640, 360);
        Letterbox::default().render(&src, &mut out, false);
        assert!(out.planes().0.iter().all(|&v| v == 77));
        let src = gray(320, 180, 99);
        let mut out = I420Buf::new(1280, 720);
        Letterbox::default().render(&src, &mut out, false);
        assert!(out.planes().0.iter().all(|&v| v == 99));
    }

    #[test]
    fn yuyv_layout() {
        let mut b = I420Buf::new(4, 2);
        {
            let (y, u, v) = b.planes_mut();
            y.copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
            u.copy_from_slice(&[10, 11]);
            v.copy_from_slice(&[20, 21]);
        }
        let mut out = vec![0; 16];
        b.write_yuyv(&mut out);
        assert_eq!(out, [1, 10, 2, 20, 3, 11, 4, 21, 5, 10, 6, 20, 7, 11, 8, 21]);
    }

    #[test]
    fn placeholder_has_text() {
        let p = placeholder(1280, 720);
        assert_eq!((p.width, p.height), (1280, 720));
        let y = p.y();
        assert!(y.iter().filter(|&&v| v == 138).count() > 1000, "título em coral");
        assert!(y.iter().filter(|&&v| v == 230).count() > 300, "subtítulo em creme");
    }

    type Sent = Arc<Mutex<Vec<(u32, u32, bool)>>>;
    struct Sink(Sent);
    impl VirtualCam for Sink {
        fn send(&mut self, f: &VideoFrame, mirror: bool) -> Result<(), String> {
            self.0.lock().push((f.width, f.height, mirror));
            Ok(())
        }
        fn in_use(&mut self) -> bool {
            true
        }
        fn device(&self) -> String {
            "teste".into()
        }
    }

    static SENT: std::sync::OnceLock<Sent> = std::sync::OnceLock::new();
    fn test_open(_: u32, _: u32, _: u32) -> Result<Box<dyn VirtualCam>, String> {
        Ok(Box::new(Sink(SENT.get_or_init(Default::default).clone())))
    }

    #[test]
    fn feeder_sends_placeholder_without_video() {
        let hub = VideoHub::new();
        let ctl = Arc::new(FeederCtl::default());
        let f = Feeder::start(hub, ctl.clone(), 640, 360, 30, test_open);
        thread::sleep(Duration::from_millis(700));
        let st = ctl.state.lock().clone();
        f.stop();
        assert!(st.running && st.placeholder && st.in_use, "{st:?}");
        let sent = SENT.get().unwrap().lock().clone();
        assert!(sent.len() >= 2, "imagem de espera repetida: {}", sent.len());
        assert!(sent.iter().all(|&(w, h, m)| (w, h, m) == (640, 360, false)));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn v4l2_format_matches_kernel_abi() {
        if cfg!(target_pointer_width = "64") {
            assert_eq!(std::mem::size_of::<linux::V4l2Format>(), 208);
            assert_eq!(linux::vidioc_s_fmt(), 0xC0D0_5605);
        } else {
            assert_eq!(std::mem::size_of::<linux::V4l2Format>(), 204);
        }
        assert_eq!(std::mem::size_of::<linux::V4l2PixFormat>(), 48);
        assert_eq!(linux::PIX_FMT_YUYV, 0x5659_5559);
        // sem o módulo aqui, a sondagem não pode quebrar
        let _ = probe();
    }
}
