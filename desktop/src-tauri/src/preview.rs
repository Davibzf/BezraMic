//! Prévia da câmera na janela, com o mínimo de latência e de CPU.
//!
//! * **H.264** (preferido): as unidades de acesso que chegam do celular vão direto para a
//!   interface (um `ipc::Channel` binário) e o WebCodecs (`VideoDecoder`, por hardware) decodifica
//!   lá. Aqui só se troca o Annex B por AVCC (prefixos de tamanho) e se monta o `avcC` do
//!   SPS/PPS — nenhuma decodificação nem conversão de cor extra.
//! * **JPEG** (reserva, para webviews sem H.264 no WebCodecs, como o WebKitGTK sem os plugins do
//!   GStreamer): o último quadro decodificado é reduzido para ≤ 640 px, comprimido e enviado a
//!   no máximo `max_fps`.
//!
//! Mensagens (little-endian), sempre com cabeçalho de 12 bytes:
//!
//! ```text
//! 1 config  [1][espelho do celular][rotação u16][largura u16][altura u16][fps][0 0 0] + avcC
//! 2 quadro  [2][bit0 = chave][0 0][seq u32][0 0 0 0]                              + AVCC
//! 3 jpeg    [3][bit0 = espelho do celular][0 0][largura u16][altura u16][id u32]   + JPEG
//! ```

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{self, RecvTimeoutError, TrySendError};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use bezra_mic_core::protocol::VideoConfig;
use bezra_mic_core::video::{EncodedFrame, SubscriptionId, VideoHub};
use bezra_mic_core::yuv::VideoFrame;
use parking_lot::Mutex;

use crate::vcam::{I420Buf, Letterbox};

pub const MSG_CONFIG: u8 = 1;
pub const MSG_H264: u8 = 2;
pub const MSG_JPEG: u8 = 3;
pub const HEADER: usize = 12;

/// Entrega uma mensagem à interface; `false` = o canal morreu (janela recarregada).
pub type Sink = Arc<dyn Fn(Vec<u8>) -> bool + Send + Sync>;
/// Pede um quadro-chave ao celular.
pub type KeyframeFn = Arc<dyn Fn() + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    H264,
    Jpeg,
}

impl Codec {
    pub fn parse(s: &str) -> Option<Codec> {
        match s {
            "h264" => Some(Codec::H264),
            "jpeg" => Some(Codec::Jpeg),
            _ => None,
        }
    }
}

pub struct Preview {
    stop: Arc<AtomicBool>,
    hub: Arc<VideoHub>,
    sub: Option<SubscriptionId>,
    handle: Option<JoinHandle<()>>,
}

impl Preview {
    pub fn start(codec: Codec, hub: Arc<VideoHub>, sink: Sink, keyframe: KeyframeFn, max_width: u32, max_fps: u32) -> Preview {
        match codec {
            Codec::H264 => Self::start_h264(hub, sink, keyframe),
            Codec::Jpeg => Self::start_jpeg(hub, sink, max_width.clamp(160, 1280), max_fps.clamp(1, 30)),
        }
    }

    fn start_h264(hub: Arc<VideoHub>, sink: Sink, keyframe: KeyframeFn) -> Preview {
        enum Msg {
            Config(VideoConfig),
            Frame { seq: u32, key: bool, au: Vec<u8> },
        }
        let stop = Arc::new(AtomicBool::new(false));
        // fila curta: se a interface não acompanha, descarta e recomeça num quadro-chave
        let (tx, rx) = mpsc::sync_channel::<Msg>(6);
        let want_key = Arc::new(AtomicBool::new(true));
        // (último config enviado, esperando quadro-chave)
        let st: Mutex<(Option<VideoConfig>, bool)> = Mutex::new((None, true));
        let wk = want_key.clone();
        let sub = hub.subscribe_encoded(move |f: &EncodedFrame<'_>| {
            let mut g = st.lock();
            if let Some(c) = f.config {
                if g.0.as_ref() != Some(c) {
                    if tx.try_send(Msg::Config(c.clone())).is_err() {
                        return; // tenta de novo no próximo quadro
                    }
                    g.0 = Some(c.clone());
                    g.1 = true;
                }
            }
            if g.1 && !f.keyframe {
                wk.store(true, Relaxed);
                return;
            }
            match tx.try_send(Msg::Frame { seq: f.seq, key: f.keyframe, au: f.au.to_vec() }) {
                Ok(()) => g.1 = false,
                Err(TrySendError::Full(_)) => {
                    g.1 = true;
                    wk.store(true, Relaxed);
                }
                Err(TrySendError::Disconnected(_)) => {}
            }
        });
        let s2 = stop.clone();
        let handle = thread::Builder::new()
            .name("bzmic-preview".into())
            .spawn(move || {
                let mut last_req = Instant::now() - Duration::from_secs(1);
                let mut sps_pps: Vec<u8> = Vec::new();
                while !s2.load(Relaxed) {
                    if want_key.swap(false, Relaxed) && last_req.elapsed() >= Duration::from_millis(450) {
                        keyframe();
                        last_req = Instant::now();
                    }
                    let msg = match rx.recv_timeout(Duration::from_millis(100)) {
                        Ok(m) => m,
                        Err(RecvTimeoutError::Timeout) => continue,
                        Err(RecvTimeoutError::Disconnected) => break,
                    };
                    let bytes = match msg {
                        Msg::Config(c) => {
                            sps_pps = c.sps_pps.clone();
                            match config_message(&c, &c.sps_pps) {
                                Some(b) => b,
                                None => continue, // SPS/PPS virão dentro do quadro-chave
                            }
                        }
                        Msg::Frame { seq, key, au } => {
                            if key && avcc_description(&sps_pps).is_none() {
                                // celular que manda SPS/PPS só dentro do quadro-chave
                                let inline = extract_parameter_sets(&au);
                                if avcc_description(&inline).is_some() {
                                    sps_pps = inline;
                                    if let Some(c) = inline_config_message(&sps_pps) {
                                        if !sink(c) {
                                            break;
                                        }
                                    }
                                }
                            }
                            frame_message(seq, key, &au)
                        }
                    };
                    if !sink(bytes) {
                        break;
                    }
                }
            })
            .map_err(|e| log::error!("prévia: thread: {e}"))
            .ok();
        Preview { stop, hub, sub: Some(sub), handle }
    }

    fn start_jpeg(hub: Arc<VideoHub>, sink: Sink, max_width: u32, max_fps: u32) -> Preview {
        let stop = Arc::new(AtomicBool::new(false));
        let s2 = stop.clone();
        let h2 = hub.clone();
        let handle = thread::Builder::new()
            .name("bzmic-preview".into())
            .spawn(move || {
                let every = Duration::from_micros(1_000_000 / max_fps as u64);
                let mut enc = JpegPreview::new(max_width as usize);
                let mut last_id = 0u64;
                let mut next = Instant::now();
                while !s2.load(Relaxed) {
                    let Some(f) = h2.wait_newer(&mut last_id, Duration::from_millis(100)) else { continue };
                    let mirror = h2.stream_info().is_some_and(|i| i.mirror);
                    let Some(bytes) = enc.encode(&f, mirror) else { continue };
                    if !sink(bytes) {
                        break;
                    }
                    next += every;
                    let now = Instant::now();
                    if next > now {
                        thread::sleep(next - now);
                    } else {
                        next = now;
                    }
                }
            })
            .map_err(|e| log::error!("prévia: thread: {e}"))
            .ok();
        Preview { stop, hub, sub: None, handle }
    }

    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some(id) = self.sub.take() {
            self.hub.unsubscribe(id);
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for Preview {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Config sintetizado de um SPS/PPS achado dentro do quadro-chave (sem `VIDEO_CONFIG` útil):
/// sem rotação nem espelho, dimensões ficam por conta do decodificador.
fn inline_config_message(sps_pps: &[u8]) -> Option<Vec<u8>> {
    let c = VideoConfig { codec: 1, width: 0, height: 0, rotation: 0, mirror: false, fps: 0, sps_pps: sps_pps.to_vec() };
    config_message(&c, sps_pps)
}

// ---------------------------------------------------------------- H.264

/// Unidades NAL de um fluxo Annex B (sem os códigos de início).
pub fn nal_units(b: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= b.len() {
        if b[i] == 0 && b[i + 1] == 0 && b[i + 2] == 1 {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    let n = starts.len();
    (0..n).map(move |k| {
        let s = starts[k];
        let mut e = if k + 1 < n { starts[k + 1] - 3 } else { b.len() };
        // zeros finais pertencem ao próximo código de início de 4 bytes
        while e > s && b[e - 1] == 0 {
            e -= 1;
        }
        &b[s..e]
    })
    .filter(|n| !n.is_empty())
}

/// SPS (7) e PPS (8) de uma unidade de acesso, em Annex B.
pub fn extract_parameter_sets(au: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for n in nal_units(au).filter(|n| matches!(n[0] & 0x1F, 7 | 8)) {
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(n);
    }
    out
}

/// `AVCDecoderConfigurationRecord` (o `description` do WebCodecs) a partir do SPS/PPS em Annex B.
pub fn avcc_description(sps_pps: &[u8]) -> Option<Vec<u8>> {
    let sps: Vec<&[u8]> = nal_units(sps_pps).filter(|n| n[0] & 0x1F == 7 && n.len() >= 4).collect();
    let pps: Vec<&[u8]> = nal_units(sps_pps).filter(|n| n[0] & 0x1F == 8).collect();
    if sps.is_empty() || pps.is_empty() || sps.len() > 31 || pps.len() > 255 {
        return None;
    }
    let s0 = sps[0];
    let mut v = vec![1, s0[1], s0[2], s0[3], 0xFF, 0xE0 | sps.len() as u8];
    for s in &sps {
        v.extend_from_slice(&(s.len() as u16).to_be_bytes());
        v.extend_from_slice(s);
    }
    v.push(pps.len() as u8);
    for p in &pps {
        v.extend_from_slice(&(p.len() as u16).to_be_bytes());
        v.extend_from_slice(p);
    }
    Some(v)
}

/// Annex B → AVCC (tamanho de 4 bytes antes de cada NAL), sem os delimitadores (AUD).
pub fn annexb_to_avcc(au: &[u8], out: &mut Vec<u8>) {
    for n in nal_units(au).filter(|n| n[0] & 0x1F != 9) {
        out.extend_from_slice(&(n.len() as u32).to_be_bytes());
        out.extend_from_slice(n);
    }
}

pub fn config_message(c: &VideoConfig, sps_pps: &[u8]) -> Option<Vec<u8>> {
    let desc = avcc_description(sps_pps)?;
    let mut v = Vec::with_capacity(HEADER + desc.len());
    v.push(MSG_CONFIG);
    v.push(c.mirror as u8);
    v.extend_from_slice(&c.rotation.to_le_bytes());
    v.extend_from_slice(&c.width.to_le_bytes());
    v.extend_from_slice(&c.height.to_le_bytes());
    v.push(c.fps);
    v.extend_from_slice(&[0, 0, 0]);
    v.extend_from_slice(&desc);
    Some(v)
}

pub fn frame_message(seq: u32, key: bool, au: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(HEADER + au.len() + 16);
    v.push(MSG_H264);
    v.push(key as u8);
    v.extend_from_slice(&[0, 0]);
    v.extend_from_slice(&seq.to_le_bytes());
    v.extend_from_slice(&[0, 0, 0, 0]);
    annexb_to_avcc(au, &mut v);
    v
}

// ---------------------------------------------------------------- JPEG

/// Reduz, converte para YCbCr de faixa completa e comprime (buffers reaproveitados).
pub struct JpegPreview {
    max_width: usize,
    lb: Letterbox,
    small: Option<I420Buf>,
    ycc: Vec<u8>,
}

/// Faixa limitada (16–235 / 16–240) → completa (0–255), como o JPEG espera.
fn full_range_luts() -> &'static ([u8; 256], [u8; 256]) {
    static L: std::sync::OnceLock<([u8; 256], [u8; 256])> = std::sync::OnceLock::new();
    L.get_or_init(|| {
        let mut y = [0u8; 256];
        let mut c = [0u8; 256];
        for i in 0..256 {
            y[i] = (((i as f32 - 16.0) * 255.0 / 219.0).round()).clamp(0.0, 255.0) as u8;
            c[i] = (((i as f32 - 128.0) * 255.0 / 224.0 + 128.0).round()).clamp(0.0, 255.0) as u8;
        }
        (y, c)
    })
}

impl JpegPreview {
    pub fn new(max_width: usize) -> Self {
        Self { max_width, lb: Letterbox::default(), small: None, ycc: Vec::new() }
    }

    /// Tamanho reduzido: no máximo `max_width` no lado maior, par, mantendo a proporção.
    pub fn target(&self, w: usize, h: usize) -> (usize, usize) {
        let m = self.max_width.max(16);
        let big = w.max(h).max(1);
        let s = if big > m { m as f32 / big as f32 } else { 1.0 };
        ((((w as f32 * s).round() as usize) & !1).max(2), (((h as f32 * s).round() as usize) & !1).max(2))
    }

    pub fn encode(&mut self, f: &VideoFrame, phone_mirror: bool) -> Option<Vec<u8>> {
        let (tw, th) = self.target(f.width as usize, f.height as usize);
        if self.small.as_ref().is_none_or(|b| (b.w, b.h) != (tw, th)) {
            self.small = Some(I420Buf::new(tw, th));
        }
        let small = self.small.as_mut()?;
        self.lb.render(f, small, false);
        let (ly, lc) = full_range_luts();
        self.ycc.resize(tw * th * 3, 0);
        let (y, u, v) = small.planes();
        for row in 0..th {
            let c = (row / 2) * (tw / 2);
            let o = &mut self.ycc[row * tw * 3..(row + 1) * tw * 3];
            for (x, px) in o.as_chunks_mut::<3>().0.iter_mut().enumerate() {
                px[0] = ly[y[row * tw + x] as usize];
                px[1] = lc[u[c + x / 2] as usize];
                px[2] = lc[v[c + x / 2] as usize];
            }
        }
        let mut out = Vec::with_capacity(HEADER + tw * th / 6);
        out.push(MSG_JPEG);
        out.push(phone_mirror as u8);
        out.extend_from_slice(&[0, 0]);
        out.extend_from_slice(&(tw as u16).to_le_bytes());
        out.extend_from_slice(&(th as u16).to_le_bytes());
        out.extend_from_slice(&(f.id as u32).to_le_bytes());
        let enc = jpeg_encoder::Encoder::new(&mut out, 72);
        enc.encode(&self.ycc, tw as u16, th as u16, jpeg_encoder::ColorType::Ycbcr).ok()?;
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bezra_mic_core::yuv::Rotation;

    const SPS: &[u8] = &[0x67, 0x42, 0xC0, 0x1F, 0xDA, 0x01, 0x40];
    const PPS: &[u8] = &[0x68, 0xCE, 0x3C, 0x80];

    fn annexb(nals: &[&[u8]]) -> Vec<u8> {
        let mut v = Vec::new();
        for (i, n) in nals.iter().enumerate() {
            v.extend_from_slice(if i % 2 == 0 { &[0, 0, 0, 1] } else { &[0, 0, 1] });
            v.extend_from_slice(n);
        }
        v
    }

    #[test]
    fn splits_nal_units() {
        let b = annexb(&[SPS, PPS, &[0x65, 1, 2, 0, 3]]);
        let n: Vec<&[u8]> = nal_units(&b).collect();
        assert_eq!(n, vec![SPS, PPS, &[0x65, 1, 2, 0, 3][..]]);
    }

    #[test]
    fn builds_avcc_description() {
        let d = avcc_description(&annexb(&[SPS, PPS])).unwrap();
        assert_eq!(&d[..6], &[1, 0x42, 0xC0, 0x1F, 0xFF, 0xE1]);
        assert_eq!(u16::from_be_bytes([d[6], d[7]]) as usize, SPS.len());
        assert_eq!(&d[8..8 + SPS.len()], SPS);
        let p = 8 + SPS.len();
        assert_eq!(d[p], 1);
        assert_eq!(&d[p + 3..], PPS);
        assert!(avcc_description(&annexb(&[PPS])).is_none());
    }

    #[test]
    fn converts_to_avcc_without_aud() {
        let au = annexb(&[&[0x09, 0xF0], SPS, &[0x65, 9, 9]]);
        let mut out = Vec::new();
        annexb_to_avcc(&au, &mut out);
        let mut want = Vec::new();
        want.extend_from_slice(&(SPS.len() as u32).to_be_bytes());
        want.extend_from_slice(SPS);
        want.extend_from_slice(&3u32.to_be_bytes());
        want.extend_from_slice(&[0x65, 9, 9]);
        assert_eq!(out, want);
        let mut sets = vec![0, 0, 0, 1];
        sets.extend_from_slice(SPS);
        assert_eq!(extract_parameter_sets(&au), sets);
    }

    #[test]
    fn message_headers() {
        let c = VideoConfig { codec: 1, width: 1280, height: 720, rotation: 90, mirror: true, fps: 30, sps_pps: annexb(&[SPS, PPS]) };
        let m = config_message(&c, &c.sps_pps).unwrap();
        assert_eq!(m[0], MSG_CONFIG);
        assert_eq!(m[1], 1);
        assert_eq!(u16::from_le_bytes([m[2], m[3]]), 90);
        assert_eq!(u16::from_le_bytes([m[4], m[5]]), 1280);
        assert_eq!(u16::from_le_bytes([m[6], m[7]]), 720);
        assert_eq!(m[8], 30);
        assert_eq!(m[HEADER], 1);
        let f = frame_message(77, true, &annexb(&[&[0x65, 1]]));
        assert_eq!(&f[..8], &[MSG_H264, 1, 0, 0, 77, 0, 0, 0]);
        assert_eq!(&f[HEADER..], &[0, 0, 0, 2, 0x65, 1]);
    }

    #[test]
    fn jpeg_fallback_downsizes() {
        let (w, h) = (1280usize, 720usize);
        let y = vec![120u8; w * h];
        let c = vec![128u8; w * h / 4];
        let mut f = VideoFrame::default();
        f.fill_from_i420((&y, &c, &c), (w, w / 2, w / 2), w, h, Rotation::R0, false);
        let mut j = JpegPreview::new(640);
        assert_eq!(j.target(1280, 720), (640, 360));
        assert_eq!(j.target(720, 1280), (360, 640));
        assert_eq!(j.target(320, 240), (320, 240));
        let m = j.encode(&f, true).unwrap();
        assert_eq!(m[0], MSG_JPEG);
        assert_eq!(m[1], 1);
        assert_eq!(u16::from_le_bytes([m[4], m[5]]), 640);
        assert_eq!(u16::from_le_bytes([m[6], m[7]]), 360);
        assert_eq!(&m[HEADER..HEADER + 2], &[0xFF, 0xD8], "JPEG SOI");
        assert!(m.len() < 40_000, "quadro liso comprime bem: {}", m.len());
    }
}
