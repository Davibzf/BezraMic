//! Prévia da câmera na janela, com o mínimo de CPU e de memória.
//!
//! O motor já decodifica o H.264 do celular (openh264, só enquanto alguém vê). Aqui o último
//! quadro é reduzido direto para o tamanho em que a interface mostra a prévia (não 1080p
//! cheio), com o espelho já aplicado, convertido para RGBA e entregue à interface. Sem
//! WebCodecs, sem JPEG e sem cópias extras: uma redução bilinear e uma conversão de cor por
//! quadro, a no máximo `max_fps`.
//!
//! Só roda enquanto a prévia está visível e a janela não está oculta nem minimizada (a
//! interface liga e desliga; a janela na bandeja desliga pelo motor).

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use bezra_mic_core::video::VideoHub;
use bezra_mic_core::yuv::{ColorSpace, Rotation, VideoFrame};

use crate::vcam::{fit, FeederCtl, I420Buf, Letterbox};

/// Um quadro pronto para a tela (tamanho e espelho conferidos nos testes).
#[cfg_attr(not(test), allow(dead_code))]
pub struct PreviewFrame {
    pub width: u32,
    pub height: u32,
    /// RGBA 8 bits compacto (`width × height × 4`).
    pub rgba: slint::SharedPixelBuffer<slint::Rgba8Pixel>,
    /// A imagem saiu espelhada (preferência do usuário ou câmera frontal no automático).
    pub mirrored: bool,
}

/// Entrega um quadro à interface; `false` = ninguém mais quer (para a prévia).
pub type FrameSink = Arc<dyn Fn(PreviewFrame) -> bool + Send + Sync>;

/// Tamanho máximo (pixels físicos) da área da prévia na janela; a interface atualiza quando a
/// janela muda de tamanho ou de escala.
#[derive(Debug)]
pub struct PreviewSize {
    w: AtomicU32,
    h: AtomicU32,
}

impl PreviewSize {
    pub fn new(w: u32, h: u32) -> Arc<Self> {
        Arc::new(Self { w: AtomicU32::new(w), h: AtomicU32::new(h) })
    }
    pub fn set(&self, w: u32, h: u32) {
        self.w.store(w, Relaxed);
        self.h.store(h, Relaxed);
    }
    /// Limitado a 1280 × 720: mais que isso não cabe na janela e só gastaria CPU.
    pub fn get(&self) -> (usize, usize) {
        (self.w.load(Relaxed).clamp(32, 1280) as usize, self.h.load(Relaxed).clamp(18, 720) as usize)
    }
}

pub struct Preview {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

/// Espelho efetivo: `FeederCtl::mirror` 1 = sempre, 2 = nunca, outro = o que o celular disser
/// (câmera frontal), igual à câmera virtual.
fn mirrored(ctl: &FeederCtl, hub: &VideoHub) -> bool {
    match ctl.mirror.load(Relaxed) {
        1 => true,
        2 => false,
        _ => hub.stream_info().is_some_and(|i| i.mirror),
    }
}

/// Tamanho de saída: o quadro encaixado em `max` mantendo a proporção, par, sem aumentar.
pub fn target_size(src: (usize, usize), max: (usize, usize)) -> (usize, usize) {
    let (mw, mh) = (max.0.min(src.0).max(2), max.1.min(src.1).max(2));
    let f = fit(src.0, src.1, mw, mh);
    (f.w, f.h)
}

/// Reduz e converte quadros (buffers intermediários reaproveitados).
#[derive(Default)]
pub struct Scaler {
    lb: Letterbox,
    small: Option<I420Buf>,
    frame: VideoFrame,
}

impl Scaler {
    pub fn render(&mut self, f: &VideoFrame, max: (usize, usize), mirror: bool) -> Option<PreviewFrame> {
        if f.width < 2 || f.height < 2 {
            return None;
        }
        let (tw, th) = target_size((f.width as usize, f.height as usize), max);
        if self.small.as_ref().is_none_or(|b| (b.w, b.h) != (tw, th)) {
            self.small = Some(I420Buf::new(tw, th));
        }
        let small = self.small.as_mut()?;
        self.lb.render(f, small, mirror);
        let (y, u, v) = small.planes();
        self.frame.fill_from_i420((y, u, v), (tw, tw / 2, tw / 2), tw, th, Rotation::R0, false);
        let mut buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(tw as u32, th as u32);
        self.frame.write_rgba(buf.make_mut_bytes(), 0, ColorSpace::default());
        Some(PreviewFrame { width: tw as u32, height: th as u32, rgba: buf, mirrored: mirror })
    }
}

impl Preview {
    pub fn start(hub: Arc<VideoHub>, ctl: Arc<FeederCtl>, sink: FrameSink, size: Arc<PreviewSize>, max_fps: u32) -> Preview {
        let stop = Arc::new(AtomicBool::new(false));
        let s2 = stop.clone();
        let every = Duration::from_micros(1_000_000 / max_fps.clamp(1, 30) as u64);
        let handle = thread::Builder::new()
            .name("bzmic-preview".into())
            .spawn(move || {
                let mut sc = Scaler::default();
                let mut last_id = 0u64;
                let mut next = Instant::now();
                while !s2.load(Relaxed) {
                    let Some(f) = hub.wait_newer(&mut last_id, Duration::from_millis(100)) else { continue };
                    let Some(out) = sc.render(&f, size.get(), mirrored(&ctl, &hub)) else { continue };
                    drop(f); // devolve o buffer ao decodificador antes de esperar
                    if !sink(out) {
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
        Preview { stop, handle }
    }

    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.stop.store(true, Relaxed);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(w: usize, h: usize, luma: u8) -> VideoFrame {
        let y = vec![luma; w * h];
        let c = vec![128u8; w * h / 4];
        let mut f = VideoFrame::default();
        f.fill_from_i420((&y, &c, &c), (w, w / 2, w / 2), w, h, Rotation::R0, false);
        f
    }

    #[test]
    fn fits_the_preview_box_without_upscaling() {
        assert_eq!(target_size((1920, 1080), (640, 360)), (640, 360));
        assert_eq!(target_size((640, 480), (640, 360)), (480, 360));
        assert_eq!(target_size((720, 1280), (640, 360)), (202, 360));
        assert_eq!(target_size((320, 240), (1280, 720)), (320, 240));
    }

    #[test]
    fn scales_and_converts_to_rgba() {
        let mut sc = Scaler::default();
        let f = frame(1280, 720, 235);
        let out = sc.render(&f, (640, 360), true).unwrap();
        assert_eq!((out.width, out.height), (640, 360));
        assert!(out.mirrored);
        let px = out.rgba.as_slice()[out.rgba.as_slice().len() / 2];
        assert!(px.r > 240 && px.g > 240 && px.b > 240 && px.a == 255, "branco: {px:?}");
        // mesmo tamanho: buffers reaproveitados, tamanho novo: recalcula
        assert_eq!(sc.render(&f, (320, 180), false).map(|o| (o.width, o.height)), Some((320, 180)));
    }

    #[test]
    fn size_is_clamped() {
        let s = PreviewSize::new(4000, 3000);
        assert_eq!(s.get(), (1280, 720));
        s.set(0, 0);
        assert_eq!(s.get(), (32, 18));
    }
}
