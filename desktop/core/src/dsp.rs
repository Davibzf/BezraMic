//! Tratamento de voz no PC: redução de ruído por rede neural com limite de atenuação.
//!
//! Motor principal: **DeepFilterNet3** (via `dfn3_rs`, modelo embutido, MIT/Apache-2.0), que
//! remove ventilador, ar-condicionado, rua, teclado e chiado com a voz bem mais natural que o
//! RNNoise. Em CPUs sem AVX2/FMA/F16C (ARM, x86 antigos) o DeepFilterNet3 cai num caminho
//! escalar lento demais para tempo real, então o motor reserva é o RNNoise (`nnnoiseless`).
//!
//! Princípios (medidos no banco de testes `examples/noise_bench.rs`):
//! - **nunca corta a voz**: não há portão de ruído; cada modo só define o quanto o ruído pode
//!   cair (limite de atenuação), e a voz passa inteira, com começo e fim das palavras;
//! - o DeepFilterNet3 sempre aplica o filtro profundo: o padrão do DeepFilterNet pula essa etapa
//!   quando o SNR local passa de 20 dB, e essa troca de etapa estraga a voz alta (no banco de
//!   testes o STOI da fala forte caía de 0,99 para 0,79 com ruído a 20 dB);
//! - nenhum quadro é zerado por "parecer só ruído" (o limite garante o piso).
//!
//! Roda quadro a quadro (480 amostras a 48 kHz, o mesmo quadro do protocolo), dentro do motor
//! de reprodução, depois do jitter buffer: o celular manda o áudio original e todo o
//! processamento pesado fica no PC. Atraso: 30 ms (DeepFilterNet3) ou 10 ms (RNNoise); o modo
//! desligado é cópia exata, sem atraso.
//!
//! Os modelos só existem a 48 kHz: com outra taxa (ou quadro que não seja múltiplo de 480) fica
//! só o filtro de graves, na taxa real, e [`Voice::active`] informa `false`.

use std::time::Duration;

use dfn3_rs::Denoiser;
use nnnoiseless::DenoiseState;

/// Quadro dos modelos: 10 ms a 48 kHz, igual ao quadro do protocolo.
pub const FRAME: usize = DenoiseState::FRAME_SIZE;
const _: () = assert!(dfn3_rs::FRAME_SIZE == FRAME);

/// Nível de redução de ruído escolhido pelo usuário.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoiseMode {
    /// Áudio original do celular.
    Off,
    /// Leve: o ruído cai ~12 dB e o ambiente continua presente (mais natural).
    Soft,
    /// Normal (padrão): o ruído cai ~24 dB, a voz fica intacta.
    Normal,
    /// Forte: o ruído cai ~40 dB (quase silêncio entre as falas), sem portão.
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

    /// Quanto o ruído pode cair, em dB, em cada motor.
    fn limit_db(self, engine: Engine) -> f32 {
        match (engine, self) {
            (_, Self::Off) => 0.0,
            (Engine::DeepFilter, Self::Soft) => 12.0,
            (Engine::DeepFilter, Self::Normal) => 24.0,
            (Engine::DeepFilter, Self::Strong) => 40.0,
            (Engine::RNNoise, Self::Soft) => 12.0,
            (Engine::RNNoise, Self::Normal) => 20.0,
            (Engine::RNNoise, Self::Strong) => 30.0,
        }
    }
}

/// Rede neural que faz a redução de ruído.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Engine {
    /// DeepFilterNet3 (padrão em CPUs com AVX2).
    DeepFilter,
    /// RNNoise (reserva leve para CPUs sem AVX2).
    RNNoise,
}

impl Engine {
    /// O melhor motor que roda em tempo real nesta CPU.
    pub fn preferred() -> Self {
        if deep_filter_fast() {
            Self::DeepFilter
        } else {
            Self::RNNoise
        }
    }

    /// Nome para a interface.
    pub fn label(self) -> &'static str {
        match self {
            Self::DeepFilter => "DeepFilterNet",
            Self::RNNoise => "RNNoise",
        }
    }

    /// Atraso que o motor acrescenta, em amostras a 48 kHz.
    pub fn delay_samples(self) -> usize {
        match self {
            Self::DeepFilter => dfn3_rs::ALGORITHM_DELAY,
            Self::RNNoise => FRAME,
        }
    }
}

/// O DeepFilterNet3 só tem núcleos rápidos para x86-64 com AVX2+FMA+F16C (~0,3 ms por quadro
/// de 10 ms); no caminho escalar leva ~5 ms por quadro (picos acima de 10 ms), arriscado demais
/// para tempo real.
fn deep_filter_fast() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma") && is_x86_feature_detected!("f16c")
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        false
    }
}

/// Filtro passa-altas biquad (Butterworth, 2ª ordem): tira ronco, vento e batidas na mesa.
/// Usado com o RNNoise e nos formatos sem modelo (o DeepFilterNet3 já trata os graves sozinho,
/// e o filtro na frente dele só piorava as medidas).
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

    fn reset(&mut self) {
        self.x1 = 0.0;
        self.x2 = 0.0;
        self.y1 = 0.0;
        self.y2 = 0.0;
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

/// Estado do motor (alocado uma vez; trocar de modo não aloca).
enum Model {
    DeepFilter(Box<Denoiser>),
    RNNoise {
        rnn: Box<DenoiseState<'static>>,
        inp: Box<[f32; FRAME]>,
        out: Box<[f32; FRAME]>,
        /// Sinal sem tratamento atrasado 1 quadro (o atraso do RNNoise), para o limite.
        dry: Box<[f32; FRAME]>,
        /// Parte do original misturada de volta: 10^(−limite/20).
        dry_mix: f32,
    },
}

/// Transição suave ao trocar a força com o processamento ligado.
const MODE_FADE: Duration = Duration::from_millis(150);

/// Processador de voz. Cria uma vez por conexão; `process` e `set_mode` não alocam.
pub struct Voice {
    mode: NoiseMode,
    sample_rate: u32,
    frame_samples: usize,
    hp: HighPass,
    engine: Engine,
    /// `None` quando o formato não serve para os modelos (só o filtro de graves).
    model: Option<Model>,
}

/// Taxa em que os modelos funcionam.
const MODEL_RATE: u32 = 48_000;

impl Voice {
    /// Processador para o formato padrão (48 kHz, quadros de [`FRAME`]).
    pub fn new(mode: NoiseMode) -> Self {
        Self::with_format(mode, MODEL_RATE, FRAME)
    }

    /// Processador para o formato real do fluxo, com o melhor motor desta CPU. Fora de 48 kHz /
    /// múltiplos de [`FRAME`] os modelos não rodam (só o filtro de graves, na taxa certa).
    pub fn with_format(mode: NoiseMode, sample_rate: u32, frame_samples: usize) -> Self {
        Self::with_engine(mode, sample_rate, frame_samples, Engine::preferred())
    }

    /// Como [`Voice::with_format`], escolhendo o motor (testes e banco de medidas).
    pub fn with_engine(mode: NoiseMode, sample_rate: u32, frame_samples: usize, engine: Engine) -> Self {
        // filtro de 80 Hz só faz sentido abaixo de Nyquist
        let fc = 80f32.min(sample_rate.max(1) as f32 * 0.25);
        let model = model_fits(sample_rate, frame_samples).then(|| match engine {
            Engine::DeepFilter => {
                let mut d = Box::new(Denoiser::new());
                // nunca zera quadros (mín. abaixo do piso do SNR local, −15 dB), nunca passa direto
                // em SNR alto e sempre aplica o filtro profundo (ver a documentação do módulo)
                d.set_thresholds(-20.0, 30.0, 100.0);
                d.set_attenuation_limit(mode.limit_db(engine));
                Model::DeepFilter(d)
            }
            Engine::RNNoise => Model::RNNoise {
                rnn: DenoiseState::new(),
                inp: Box::new([0.0; FRAME]),
                out: Box::new([0.0; FRAME]),
                dry: Box::new([0.0; FRAME]),
                dry_mix: db_to_mix(mode.limit_db(engine)),
            },
        });
        Self { mode, sample_rate, frame_samples, hp: HighPass::new(fc, sample_rate.max(1) as f32), engine, model }
    }

    pub fn mode(&self) -> NoiseMode {
        self.mode
    }

    /// Troca a força na hora, sem alocar (pode ser chamado com a trava do áudio). Entre modos
    /// ligados a mudança é gradual (150 ms); ao religar, o motor recomeça do zero.
    pub fn set_mode(&mut self, mode: NoiseMode) {
        if mode == self.mode {
            return;
        }
        let was_off = self.mode == NoiseMode::Off;
        self.mode = mode;
        if mode == NoiseMode::Off {
            return;
        }
        if was_off {
            self.hp.reset();
        }
        let lim = mode.limit_db(self.engine);
        match &mut self.model {
            Some(Model::DeepFilter(d)) => {
                if was_off {
                    d.set_attenuation_limit(lim);
                    d.reset();
                } else {
                    d.set_attenuation_limit_smooth(lim, MODE_FADE);
                }
            }
            Some(Model::RNNoise { dry, dry_mix, .. }) => {
                if was_off {
                    dry.fill(0.0);
                }
                *dry_mix = db_to_mix(lim);
            }
            None => {}
        }
    }

    /// Taxa e tamanho de quadro para os quais foi criado.
    pub fn format(&self) -> (u32, usize) {
        (self.sample_rate, self.frame_samples)
    }

    /// Motor usado quando o modelo roda.
    pub fn engine(&self) -> Engine {
        self.engine
    }

    /// A redução de ruído está realmente atuando neste formato? `false` com o modo
    /// desligado ou com taxa/quadro que os modelos não aceitam.
    pub fn active(&self) -> bool {
        self.mode != NoiseMode::Off && self.model.is_some()
    }

    /// Atraso que o tratamento acrescenta agora, em amostras da taxa do fluxo.
    pub fn delay_samples(&self) -> usize {
        if self.active() {
            self.engine.delay_samples()
        } else {
            0
        }
    }

    /// Trata um quadro (escala ±1) no lugar. A 48 kHz, quadros múltiplos de [`FRAME`] passam
    /// pelo modelo em pedaços de [`FRAME`]; nos outros formatos, só o filtro de graves.
    pub fn process(&mut self, frame: &mut [f32]) {
        if self.mode == NoiseMode::Off || frame.is_empty() {
            return;
        }
        let Some(model) = self.model.as_mut() else {
            for s in frame.iter_mut() {
                *s = self.hp.run(*s);
            }
            return;
        };
        if !frame.len().is_multiple_of(FRAME) {
            // quadro fora do formato combinado (não deve acontecer): só o filtro de graves
            for s in frame.iter_mut() {
                *s = self.hp.run(*s);
            }
            return;
        }
        for chunk in frame.as_chunks_mut::<FRAME>().0 {
            match model {
                Model::DeepFilter(d) => {
                    d.process_frame(chunk);
                }
                Model::RNNoise { rnn, inp, out, dry, dry_mix } => {
                    for (d, s) in inp.iter_mut().zip(chunk.iter()) {
                        // o RNNoise trabalha na escala de 16 bits
                        *d = self.hp.run(*s) * 32768.0;
                    }
                    rnn.process_frame(&mut out[..], &inp[..]);
                    // a saída sai com um quadro de atraso: o original guardado no quadro anterior
                    // está alinhado com ela
                    let m = *dry_mix;
                    for i in 0..FRAME {
                        chunk[i] = out[i] * (1.0 / 32768.0) * (1.0 - m) + dry[i] * m;
                        dry[i] = inp[i] * (1.0 / 32768.0);
                    }
                }
            }
        }
    }
}

/// Limite de atenuação → fração do original misturada de volta.
fn db_to_mix(db: f32) -> f32 {
    10f32.powf(-db / 20.0)
}

fn model_fits(sample_rate: u32, frame_samples: usize) -> bool {
    sample_rate == MODEL_RATE && frame_samples > 0 && frame_samples.is_multiple_of(FRAME)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENGINES: [Engine; 2] = [Engine::DeepFilter, Engine::RNNoise];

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

    /// Atenuação do ruído branco estável (dB) depois de 2 s de adaptação.
    fn steady_noise_attenuation(engine: Engine, mode: NoiseMode) -> f32 {
        let mut v = Voice::with_engine(mode, 48_000, FRAME, engine);
        let mut seed = 7;
        let mut tail = Vec::new();
        for k in 0..300 {
            let mut f = noise(FRAME, 0.05, &mut seed);
            v.process(&mut f);
            if k >= 200 {
                tail.extend_from_slice(&f);
            }
        }
        20.0 * (rms(&tail) / (0.05 / 3f32.sqrt())).log10()
    }

    #[test]
    fn removes_steady_noise_within_limit() {
        for engine in ENGINES {
            for mode in [NoiseMode::Soft, NoiseMode::Normal, NoiseMode::Strong] {
                let att = steady_noise_attenuation(engine, mode);
                let lim = mode.limit_db(engine);
                // cai bastante, mas nunca além do limite (sem silêncio "de portão")
                assert!(att < -0.6 * lim, "{engine:?} {mode:?}: ruído só caiu {att:.1} dB");
                assert!(att > -lim - 1.5, "{engine:?} {mode:?}: caiu {att:.1} dB, além do limite de {lim} dB");
            }
        }
    }

    #[test]
    fn stronger_modes_remove_more() {
        for engine in ENGINES {
            let a = [NoiseMode::Soft, NoiseMode::Normal, NoiseMode::Strong].map(|m| steady_noise_attenuation(engine, m));
            assert!(a[0] > a[1] + 3.0 && a[1] > a[2] + 3.0, "{engine:?}: {a:?}");
        }
    }

    /// Mede o atraso por correlação cruzada com ruído forte (os dois modelos com limite 0 dB
    /// ou quase devolvem o original atrasado).
    fn measured_delay(v: &mut Voice) -> usize {
        let mut seed = 99;
        let mut xin = Vec::new();
        let mut xout = Vec::new();
        for _ in 0..100 {
            let f = noise(FRAME, 0.5, &mut seed);
            let mut o = f.clone();
            v.process(&mut o);
            xin.extend_from_slice(&f);
            xout.extend_from_slice(&o);
        }
        let mut best = (0, 0f64);
        for lag in 0..2400 {
            let c: f64 = (10_000..30_000).map(|i| xin[i] as f64 * xout[i + lag] as f64).sum();
            if c.abs() > best.1.abs() {
                best = (lag, c);
            }
        }
        best.0
    }

    #[test]
    fn reported_delay_matches_measured() {
        for engine in ENGINES {
            let mut v = Voice::with_engine(NoiseMode::Soft, 48_000, FRAME, engine);
            assert_eq!(measured_delay(&mut v), v.delay_samples(), "{engine:?}");
        }
        assert_eq!(Engine::DeepFilter.delay_samples(), 1440);
        assert_eq!(Voice::new(NoiseMode::Off).delay_samples(), 0);
        assert_eq!(Voice::with_format(NoiseMode::Normal, 16_000, 160).delay_samples(), 0);
    }

    #[test]
    fn mode_switch_is_in_place() {
        for engine in ENGINES {
            let mut v = Voice::with_engine(NoiseMode::Off, 48_000, FRAME, engine);
            let mut seed = 5;
            for m in [NoiseMode::Normal, NoiseMode::Soft, NoiseMode::Strong, NoiseMode::Off, NoiseMode::Normal] {
                v.set_mode(m);
                assert_eq!(v.mode(), m);
                assert_eq!(v.active(), m != NoiseMode::Off);
                for _ in 0..20 {
                    let mut f = noise(FRAME, 0.05, &mut seed);
                    v.process(&mut f);
                    assert!(f.iter().all(|x| x.is_finite()));
                }
            }
        }
    }

    #[test]
    fn active_only_where_model_runs() {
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
        // 48 kHz com quadros de 960: o modelo roda nos dois pedaços
        for engine in ENGINES {
            let mut v = Voice::with_engine(NoiseMode::Normal, 48_000, 960, engine);
            let mut seed = 3;
            let mut tail = Vec::new();
            for k in 0..150 {
                let mut f = noise(960, 0.05, &mut seed);
                v.process(&mut f);
                if k >= 100 {
                    tail.extend_from_slice(&f);
                }
            }
            assert!(20.0 * (rms(&tail) / (0.05 / 3f32.sqrt())).log10() < -10.0, "{engine:?}");
        }
    }

    #[test]
    fn off_is_bit_exact() {
        for engine in ENGINES {
            let mut v = Voice::with_engine(NoiseMode::Off, 48_000, FRAME, engine);
            let orig = tone(300.0, 0.4, FRAME, 0);
            let mut f = orig.clone();
            v.process(&mut f);
            assert_eq!(f, orig);
        }
    }
}
