//! Tratamento de voz no PC: filtro de graves + redução de ruído por rede neural (RNNoise,
//! via `nnnoiseless`) + portão de ruído guiado pela detecção de voz.
//!
//! Roda quadro a quadro (480 amostras a 48 kHz, o mesmo tamanho de quadro do protocolo),
//! dentro do motor de reprodução, depois do jitter buffer: o celular continua mandando o
//! áudio original e todo o processamento pesado fica no PC.
//!
//! O RNNoise só existe a 48 kHz: com outra taxa (ou quadro que não seja múltiplo de 480)
//! fica só o filtro de graves, na taxa real, e [`Voice::active`] informa `false`.

use nnnoiseless::DenoiseState;

/// Quadro do RNNoise: 10 ms a 48 kHz, igual ao quadro do protocolo.
pub const FRAME: usize = DenoiseState::FRAME_SIZE;

/// Nível de redução de ruído escolhido pelo usuário.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoiseMode {
    /// Áudio original do celular.
    Off,
    /// Tira o ruído de fundo mas preserva um pouco do ambiente (mais natural).
    Soft,
    /// Redução por IA completa (padrão).
    Normal,
    /// Redução completa + silencia entre as falas (teclado, ventilador, rua).
    Strong,
}

impl NoiseMode {
    pub fn from_name(s: &str) -> Self {
        match s {
            "off" => Self::Off,
            "soft" => Self::Soft,
            "strong" => Self::Strong,
            _ => Self::Normal,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Soft => "soft",
            Self::Normal => "normal",
            Self::Strong => "strong",
        }
    }
}

/// Filtro passa-altas biquad (Butterworth, 2ª ordem): tira ronco, vento e batidas na mesa.
#[derive(Clone, Copy)]
struct HighPass {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    x1: f32,
    x2: f32,
    y1: f32,
    y2: f32,
}

impl HighPass {
    fn new(fc: f32, rate: f32) -> Self {
        let w = 2.0 * std::f32::consts::PI * fc / rate;
        let (s, c) = w.sin_cos();
        // Q = 1/√2 (Butterworth): alpha = sen(w) / (2Q)
        let alpha = s * std::f32::consts::FRAC_1_SQRT_2;
        let a0 = 1.0 + alpha;
        Self {
            b0: (1.0 + c) / 2.0 / a0,
            b1: -(1.0 + c) / a0,
            b2: (1.0 + c) / 2.0 / a0,
            a1: -2.0 * c / a0,
            a2: (1.0 - alpha) / a0,
            x1: 0.0,
            x2: 0.0,
            y1: 0.0,
            y2: 0.0,
        }
    }

    #[inline]
    fn run(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.b1 * self.x1 + self.b2 * self.x2 - self.a1 * self.y1 - self.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        // evita números subnormais (CPU lenta com silêncio absoluto)
        self.y1 = if y.abs() < 1e-20 { 0.0 } else { y };
        y
    }
}

/// Processador de voz. Cria uma vez por conexão; `process` não aloca.
pub struct Voice {
    mode: NoiseMode,
    sample_rate: u32,
    frame_samples: usize,
    hp: HighPass,
    rnn: Box<DenoiseState<'static>>,
    inp: Vec<f32>,
    out: Vec<f32>,
    /// Cópia do sinal sem tratamento, atrasada para alinhar com a saída do RNNoise (modo suave).
    dry: Vec<f32>,
    /// Portão: ganho atual, probabilidade de voz suavizada e tempo de espera.
    gate: f32,
    vad: f32,
    hold: u32,
}

/// Parte do sinal original mantida no modo suave (≈ −12 dB de ruído em vez de −30 dB ou mais).
const SOFT_DRY: f32 = 0.25;
/// Ganho mínimo do portão no modo forte (−40 dB).
const GATE_FLOOR: f32 = 0.01;

/// Taxa em que o RNNoise funciona.
const RNN_RATE: u32 = 48_000;

impl Voice {
    /// Processador para o formato padrão (48 kHz, quadros de [`FRAME`]).
    pub fn new(mode: NoiseMode) -> Self {
        Self::with_format(mode, RNN_RATE, FRAME)
    }

    /// Processador para o formato real do fluxo. Fora de 48 kHz / múltiplos de [`FRAME`] o
    /// RNNoise não roda (só o filtro de graves, na taxa certa).
    pub fn with_format(mode: NoiseMode, sample_rate: u32, frame_samples: usize) -> Self {
        // filtro de 80 Hz só faz sentido abaixo de Nyquist
        let fc = 80f32.min(sample_rate.max(1) as f32 * 0.25);
        Self {
            mode,
            sample_rate,
            frame_samples,
            hp: HighPass::new(fc, sample_rate.max(1) as f32),
            rnn: DenoiseState::new(),
            inp: vec![0.0; FRAME],
            out: vec![0.0; FRAME],
            dry: vec![0.0; FRAME],
            gate: 1.0,
            vad: 1.0,
            hold: 0,
        }
    }

    pub fn mode(&self) -> NoiseMode {
        self.mode
    }

    pub fn set_mode(&mut self, mode: NoiseMode) {
        if mode != self.mode {
            *self = Voice::with_format(mode, self.sample_rate, self.frame_samples);
        }
    }

    /// Taxa e tamanho de quadro para os quais foi criado.
    pub fn format(&self) -> (u32, usize) {
        (self.sample_rate, self.frame_samples)
    }

    /// A redução de ruído (RNNoise) está realmente atuando neste formato? `false` com o modo
    /// desligado ou com taxa/quadro que o RNNoise não aceita.
    pub fn active(&self) -> bool {
        self.mode != NoiseMode::Off && rnn_fits(self.sample_rate, self.frame_samples)
    }

    /// Probabilidade de voz do último quadro (0 a 1), para a interface.
    pub fn voice_probability(&self) -> f32 {
        self.vad
    }

    /// Trata um quadro (escala ±1) no lugar. A 48 kHz, quadros múltiplos de [`FRAME`] passam
    /// pelo RNNoise em pedaços de [`FRAME`]; nos outros formatos, só o filtro de graves.
    pub fn process(&mut self, frame: &mut [f32]) {
        if self.mode == NoiseMode::Off || frame.is_empty() {
            return;
        }
        if !rnn_fits(self.sample_rate, frame.len()) {
            for s in frame.iter_mut() {
                *s = self.hp.run(*s);
            }
            return;
        }
        for chunk in frame.as_chunks_mut::<FRAME>().0 {
            self.process_chunk(chunk);
        }
    }

    fn process_chunk(&mut self, frame: &mut [f32]) {
        for (d, s) in self.inp.iter_mut().zip(frame.iter()) {
            // o RNNoise trabalha na escala de 16 bits
            *d = self.hp.run(*s) * 32768.0;
        }
        let vad = self.rnn.process_frame(&mut self.out, &self.inp);
        // a saída do RNNoise sai com um quadro de atraso: o sinal original guardado agora
        // é misturado no próximo quadro, alinhado
        match self.mode {
            NoiseMode::Soft => {
                for i in 0..FRAME {
                    let wet = self.out[i] * (1.0 / 32768.0);
                    frame[i] = wet * (1.0 - SOFT_DRY) + self.dry[i] * SOFT_DRY;
                }
                for (d, s) in self.dry.iter_mut().zip(self.inp.iter()) {
                    *d = *s * (1.0 / 32768.0);
                }
            }
            NoiseMode::Normal => {
                for i in 0..FRAME {
                    frame[i] = self.out[i] * (1.0 / 32768.0);
                }
            }
            NoiseMode::Strong => {
                // abre rápido quando há voz, segura 300 ms e fecha devagar (sem cortar finais de palavra)
                self.vad = if vad > self.vad { vad } else { self.vad * 0.7 + vad * 0.3 };
                let target = if self.vad > 0.5 {
                    self.hold = 30;
                    1.0
                } else if self.hold > 0 {
                    self.hold -= 1;
                    1.0
                } else {
                    GATE_FLOOR
                };
                // ataque ≈ 2 ms, liberação ≈ 120 ms
                let k = if target > self.gate { 0.01 } else { 0.0004 };
                for i in 0..FRAME {
                    self.gate += (target - self.gate) * k;
                    frame[i] = self.out[i] * (1.0 / 32768.0) * self.gate;
                }
                return;
            }
            NoiseMode::Off => {}
        }
        self.vad = vad;
    }
}

fn rnn_fits(sample_rate: u32, frame_samples: usize) -> bool {
    sample_rate == RNN_RATE && frame_samples > 0 && frame_samples.is_multiple_of(FRAME)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(f: f32, amp: f32, n: usize, start: usize) -> Vec<f32> {
        (0..n).map(|i| amp * (2.0 * std::f32::consts::PI * f * (start + i) as f32 / 48_000.0).sin()).collect()
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
    }

    /// Ruído branco determinístico.
    fn noise(n: usize, amp: f32, seed: &mut u32) -> Vec<f32> {
        (0..n)
            .map(|_| {
                *seed ^= *seed << 13;
                *seed ^= *seed >> 17;
                *seed ^= *seed << 5;
                (*seed as f32 / u32::MAX as f32 * 2.0 - 1.0) * amp
            })
            .collect()
    }

    #[test]
    fn highpass_cuts_rumble_keeps_voice() {
        let mut hp = HighPass::new(80.0, 48_000.0);
        let low: Vec<f32> = tone(30.0, 0.5, 48_000, 0).into_iter().map(|x| hp.run(x)).collect();
        let mut hp = HighPass::new(80.0, 48_000.0);
        let mid: Vec<f32> = tone(1000.0, 0.5, 48_000, 0).into_iter().map(|x| hp.run(x)).collect();
        assert!(rms(&low[24_000..]) < 0.5 * 0.707 * 0.2, "30 Hz deveria cair mais de 14 dB");
        assert!((rms(&mid[24_000..]) / (0.5 * 0.707) - 1.0).abs() < 0.05, "1 kHz deveria passar intacto");
    }

    #[test]
    fn removes_steady_noise() {
        for mode in [NoiseMode::Soft, NoiseMode::Normal, NoiseMode::Strong] {
            let mut v = Voice::new(mode);
            let mut seed = 7;
            let mut tail = Vec::new();
            for k in 0..300 {
                let mut f = noise(FRAME, 0.05, &mut seed);
                v.process(&mut f);
                if k >= 200 {
                    tail.extend_from_slice(&f);
                }
            }
            let att = 20.0 * (rms(&tail) / (0.05 / 3f32.sqrt())).log10();
            let want = match mode {
                NoiseMode::Soft => -9.0,
                _ => -15.0,
            };
            assert!(att < want, "{mode:?}: ruído só caiu {att:.1} dB");
        }
    }

    #[test]
    fn soft_mix_is_aligned() {
        // com o original alinhado, um tom limpo passa sem cancelamento (sem efeito "pente")
        let mut v = Voice::new(NoiseMode::Soft);
        let mut out = Vec::new();
        for k in 0..200 {
            let mut f = tone(440.0, 0.3, FRAME, k * FRAME);
            v.process(&mut f);
            if k >= 100 {
                out.extend_from_slice(&f);
            }
        }
        // o tom não é voz, então o RNNoise atenua; o que sobra deve ser ao menos a parte original
        assert!(rms(&out) > 0.3 * 0.707 * SOFT_DRY * 0.8, "rms {}", rms(&out));
    }

    #[test]
    fn measure_delay() {
        // mede o atraso do RNNoise por correlação cruzada com um sinal rico (ruído forte)
        let mut st = DenoiseState::new();
        let mut seed = 99;
        let mut xin = Vec::new();
        let mut xout = Vec::new();
        let mut o = vec![0.0; FRAME];
        for _ in 0..100 {
            let f: Vec<f32> = noise(FRAME, 0.5, &mut seed).iter().map(|v| v * 32768.0).collect();
            st.process_frame(&mut o, &f);
            xin.extend_from_slice(&f);
            xout.extend_from_slice(&o);
        }
        let mut best = (0, 0f64);
        for lag in 0..1200 {
            let c: f64 = (20_000..40_000).map(|i| xin[i] as f64 * xout[i + lag] as f64).sum();
            if c.abs() > best.1.abs() {
                best = (lag, c);
            }
        }
        println!("atraso do RNNoise: {} amostras", best.0);
        assert_eq!(best.0, FRAME, "o modo suave assume atraso de 1 quadro");
    }

    #[test]
    fn active_only_where_rnnoise_runs() {
        assert!(Voice::new(NoiseMode::Normal).active());
        assert!(!Voice::new(NoiseMode::Off).active());
        assert!(Voice::with_format(NoiseMode::Normal, 48_000, 960).active());
        assert!(!Voice::with_format(NoiseMode::Normal, 16_000, 160).active());
        assert!(!Voice::with_format(NoiseMode::Normal, 48_000, 240).active());
        // 16 kHz: o filtro de graves roda na taxa real (1 kHz passa, 30 Hz cai)
        let mut v = Voice::with_format(NoiseMode::Normal, 16_000, 160);
        let tone16 = |f: f32, k: usize| -> Vec<f32> { (0..160).map(|i| 0.5 * (2.0 * std::f32::consts::PI * f * (k * 160 + i) as f32 / 16_000.0).sin()).collect() };
        let (mut hi, mut lo) = (Vec::new(), Vec::new());
        for k in 0..200 {
            let mut a = tone16(1000.0, k);
            v.process(&mut a);
            if k >= 100 {
                hi.extend_from_slice(&a);
            }
        }
        let mut v = Voice::with_format(NoiseMode::Normal, 16_000, 160);
        for k in 0..200 {
            let mut a = tone16(30.0, k);
            v.process(&mut a);
            if k >= 100 {
                lo.extend_from_slice(&a);
            }
        }
        assert!((rms(&hi) / (0.5 * 0.707) - 1.0).abs() < 0.05);
        assert!(rms(&lo) < 0.5 * 0.707 * 0.2);
        // 48 kHz com quadros de 960: o RNNoise roda nos dois pedaços
        let mut v = Voice::with_format(NoiseMode::Normal, 48_000, 960);
        let mut seed = 3;
        let mut tail = Vec::new();
        for k in 0..150 {
            let mut f = noise(960, 0.05, &mut seed);
            v.process(&mut f);
            if k >= 100 {
                tail.extend_from_slice(&f);
            }
        }
        assert!(20.0 * (rms(&tail) / (0.05 / 3f32.sqrt())).log10() < -15.0);
    }

    #[test]
    fn off_is_bit_exact() {
        let mut v = Voice::new(NoiseMode::Off);
        let orig = tone(300.0, 0.4, FRAME, 0);
        let mut f = orig.clone();
        v.process(&mut f);
        assert_eq!(f, orig);
    }
}
