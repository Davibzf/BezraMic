//! Sincronia áudio/vídeo ("sincronizar com o áudio").
//!
//! O áudio e o vídeo percorrem caminhos diferentes: o áudio passa pelo jitter buffer (dezenas de
//! ms) e pela placa de som; o vídeo, pelo codificador do celular e pelo decodificador do PC. Este
//! módulo só fornece os números e uma linha de atraso de quadros — a decisão (atrasar o vídeo
//! para casar com o áudio, ou não) é do aplicativo:
//!
//! ```text
//! atraso_do_vídeo = max(0, latência_do_áudio − latência_do_vídeo)
//! ```

use std::collections::VecDeque;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;

use crate::output::OutputInfo;
use crate::playout::Playout;
use crate::session::NetStats;
use crate::yuv::VideoFrame;

/// Latência estimada do áudio, da captura no celular até sair na placa do PC.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct AudioLatency {
    /// Quadro de 10 ms montado no celular + buffer de captura típico do Android.
    pub capture_ms: f32,
    /// Ida pela rede (RTT/2).
    pub network_ms: f32,
    /// Ocupação atual do jitter buffer.
    pub jitter_buffer_ms: f32,
    /// Atraso da redução de ruído (0 desligada; 30 ms com o DeepFilterNet3).
    pub dsp_ms: f32,
    /// Buffer da placa de som (quando conhecido).
    pub output_ms: f32,
    pub total_ms: f32,
}

/// Buffer de captura do Android além do quadro (estimativa conservadora; não é medido).
const ANDROID_CAPTURE_MS: f32 = 10.0;

/// Estima a latência atual do áudio a partir do playout, da rede e da saída de áudio.
pub fn audio_latency(playout: &Playout, net: &NetStats, output: Option<&OutputInfo>) -> AudioLatency {
    let fmt = playout.format();
    let frame_ms = if fmt.sample_rate > 0 { fmt.frame_samples as f32 * 1000.0 / fmt.sample_rate as f32 } else { 10.0 };
    let capture_ms = frame_ms + ANDROID_CAPTURE_MS;
    let network_ms = net.rtt_us.load(Relaxed) as f32 / 2000.0;
    let jitter_buffer_ms = playout.stats.buffer_us.load(Relaxed) as f32 / 1000.0;
    let output_ms = output
        .and_then(|o| o.buffer_frames.filter(|_| o.sample_rate > 0).map(|b| b as f32 * 1000.0 / o.sample_rate as f32))
        .unwrap_or(0.0);
    let dsp_ms = playout.noise_delay_ms();
    AudioLatency { capture_ms, network_ms, jitter_buffer_ms, dsp_ms, output_ms, total_ms: capture_ms + network_ms + jitter_buffer_ms + dsp_ms + output_ms }
}

/// Maior atraso que a linha de atraso aceita (acima disso algo está errado; melhor não sincronizar).
pub const MAX_SYNC_DELAY_MS: f32 = 500.0;

/// Quanto atrasar o vídeo para casar com o áudio (0 se o vídeo já está mais atrasado).
pub fn video_delay_for_sync(audio_ms: f32, video_ms: f32) -> f32 {
    if !audio_ms.is_finite() || !video_ms.is_finite() {
        return 0.0;
    }
    (audio_ms - video_ms).clamp(0.0, MAX_SYNC_DELAY_MS)
}

/// Linha de atraso de quadros: guarda `Arc`s (sem cópia) e libera cada quadro quando
/// `pronto + atraso` chega. Uso típico (na thread do consumidor):
///
/// ```ignore
/// line.set_delay_ms(video_delay_for_sync(audio.total_ms, stats.latency_ms_median.unwrap_or(0.0)));
/// line.push(frame);                       // a cada quadro novo
/// if let Some(f) = line.pop_due(clock::now_us()) { mostrar(f) }
/// ```
pub struct FrameDelayLine {
    q: VecDeque<Arc<VideoFrame>>,
    delay_us: u64,
    max_frames: usize,
}

impl FrameDelayLine {
    /// `max_frames` limita a memória (ex.: 30 quadros = 1 s a 30 fps).
    pub fn new(max_frames: usize) -> Self {
        Self { q: VecDeque::with_capacity(max_frames.max(1)), delay_us: 0, max_frames: max_frames.max(1) }
    }

    pub fn set_delay_ms(&mut self, ms: f32) {
        self.delay_us = (ms.clamp(0.0, MAX_SYNC_DELAY_MS) * 1000.0) as u64;
    }

    pub fn delay_ms(&self) -> f32 {
        self.delay_us as f32 / 1000.0
    }

    pub fn push(&mut self, f: Arc<VideoFrame>) {
        if self.q.len() == self.max_frames {
            self.q.pop_front();
        }
        self.q.push_back(f);
    }

    /// O quadro mais novo cujo prazo já passou (os mais velhos que ele são descartados).
    pub fn pop_due(&mut self, now_us: u64) -> Option<Arc<VideoFrame>> {
        let mut out = None;
        while self.q.front().is_some_and(|f| f.ready_pc_us.saturating_add(self.delay_us) <= now_us) {
            out = self.q.pop_front();
        }
        out
    }

    pub fn len(&self) -> usize {
        self.q.len()
    }

    pub fn is_empty(&self) -> bool {
        self.q.is_empty()
    }

    pub fn clear(&mut self) {
        self.q.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(ready: u64) -> Arc<VideoFrame> {
        let mut v = VideoFrame::default();
        v.ready_pc_us = ready;
        Arc::new(v)
    }

    #[test]
    fn delay_line_releases_in_time() {
        let mut d = FrameDelayLine::new(3);
        d.set_delay_ms(50.0);
        d.push(f(1_000));
        d.push(f(34_000));
        assert!(d.pop_due(50_000).is_none());
        assert_eq!(d.pop_due(51_000).unwrap().ready_pc_us, 1_000);
        d.push(f(67_000));
        // os dois venceram: entrega o mais novo e descarta o velho
        assert_eq!(d.pop_due(200_000).unwrap().ready_pc_us, 67_000);
        assert!(d.is_empty());
        for i in 0..10 {
            d.push(f(i));
        }
        assert_eq!(d.len(), 3, "limite de memória");
        d.set_delay_ms(10_000.0);
        assert_eq!(d.delay_ms(), MAX_SYNC_DELAY_MS);
    }

    #[test]
    fn sync_delay() {
        assert_eq!(video_delay_for_sync(80.0, 50.0), 30.0);
        assert_eq!(video_delay_for_sync(40.0, 90.0), 0.0);
        assert_eq!(video_delay_for_sync(f32::NAN, 1.0), 0.0);
        assert_eq!(video_delay_for_sync(5000.0, 0.0), MAX_SYNC_DELAY_MS);
    }

    #[test]
    fn audio_latency_sums() {
        use crate::playout::{LatencyProfile, StreamFormat};
        let p = Playout::new(StreamFormat { sample_rate: 48000, frame_samples: 480 }, LatencyProfile::Balanced);
        p.stats.buffer_us.store(30_000, Relaxed);
        let n = NetStats::default();
        n.rtt_us.store(8_000, Relaxed);
        let o = OutputInfo { name: "x".into(), sample_rate: 48000, channels: 2, buffer_frames: Some(240) };
        let a = audio_latency(&p, &n, Some(&o));
        assert_eq!(a.capture_ms, 20.0);
        assert_eq!(a.network_ms, 4.0);
        assert_eq!(a.jitter_buffer_ms, 30.0);
        assert_eq!(a.output_ms, 5.0);
        assert_eq!(a.dsp_ms, 0.0);
        assert_eq!(a.total_ms, 59.0);
        // com a redução de ruído ligada entra o atraso do modelo
        p.set_noise(crate::dsp::NoiseMode::Normal);
        let a = audio_latency(&p, &n, Some(&o));
        let want = crate::dsp::Engine::preferred().delay_samples() as f32 / 48.0;
        assert_eq!(a.dsp_ms, want);
        assert_eq!(a.total_ms, 59.0 + want);
    }
}
