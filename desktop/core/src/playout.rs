//! Motor de reprodução: jitter buffer adaptativo + ocultação de perdas (PLC) +
//! reamostragem com compensação de deriva de clock.
//!
//! Fluxo: a thread de rede chama [`Playout::push`] com cada quadro recebido; o callback
//! da placa de som chama [`Playout::render`], que puxa quadros na ordem certa, esconde
//! perdas e converte da taxa do celular (48 kHz) para a taxa da saída, ajustando a
//! velocidade em frações de por cento para manter o buffer no alvo — assim a latência
//! fica baixa e estável por horas, mesmo com os dois relógios (celular e PC) derivando.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use crate::dsp::{NoiseMode, Voice};

/// Capacidade do jitter buffer em quadros (64 × 10 ms = 640 ms).
const CAP: usize = 64;
/// Ajuste máximo de velocidade para compensar deriva (±0,5 % ≈ ±9 cents, inaudível em voz).
const MAX_ADJ: f64 = 0.005;
/// Perdas consecutivas ocultadas antes de cair para silêncio.
const PLC_MAX_RUN: u32 = 5;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StreamFormat {
    pub sample_rate: u32,
    pub frame_samples: usize,
}

/// Perfil de latência escolhido pelo usuário (atraso-base do buffer).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LatencyProfile {
    /// Mínima possível — redes cabeadas/USB e Wi-Fi 5 GHz limpo.
    Ultra,
    /// Padrão: baixa latência com folga para Wi-Fi doméstico.
    Balanced,
    /// Prioriza zero cortes em redes congestionadas.
    Stable,
}

impl LatencyProfile {
    fn base_ms(self) -> f64 {
        match self {
            Self::Ultra => 15.0,
            Self::Balanced => 30.0,
            Self::Stable => 70.0,
        }
    }
    pub fn from_name(s: &str) -> Self {
        match s {
            "ultra" => Self::Ultra,
            "stable" => Self::Stable,
            _ => Self::Balanced,
        }
    }
}

/// Contadores lidos pela interface sem travar o caminho de áudio.
#[derive(Default)]
pub struct PlayoutStats {
    pub received: AtomicU64,
    pub concealed: AtomicU64,
    pub late: AtomicU64,
    pub duplicates: AtomicU64,
    pub underruns: AtomicU64,
    pub dropped: AtomicU64,
    pub jitter_us: AtomicU32,
    pub buffer_us: AtomicU32,
    pub target_us: AtomicU32,
    /// Ajuste de deriva atual em ppm (com sinal, armazenado como bits de i32).
    pub drift_ppm: AtomicU32,
    /// Pico de nível de saída (bits de f32), zerado pela leitura.
    pub peak: AtomicU32,
    pub rms_acc: AtomicU64,
    pub rms_n: AtomicU64,
    pub active: AtomicBool,
}

impl PlayoutStats {
    /// Lê e zera o medidor (pico linear, RMS linear).
    pub fn take_levels(&self) -> (f32, f32) {
        let peak = f32::from_bits(self.peak.swap(0, Relaxed));
        let acc = self.rms_acc.swap(0, Relaxed);
        let n = self.rms_n.swap(0, Relaxed);
        let rms = if n > 0 { ((acc as f64 / 1e9) / n as f64).sqrt() as f32 } else { 0.0 };
        (peak, rms)
    }
}

struct Slot {
    seq: u32,
    valid: bool,
    silent: bool,
    data: Box<[f32]>,
}

/// Interpolador cúbico de Hermite (Catmull-Rom) de 4 pontos com passo variável.
#[derive(Clone)]
pub struct Hermite {
    hist: [f32; 4],
    frac: f64,
}

impl Default for Hermite {
    fn default() -> Self {
        Self { hist: [0.0; 4], frac: 1.0 }
    }
}

impl Hermite {
    #[inline]
    pub fn next(&mut self, step: f64, mut input: impl FnMut() -> f32) -> f32 {
        while self.frac >= 1.0 {
            self.hist = [self.hist[1], self.hist[2], self.hist[3], input()];
            self.frac -= 1.0;
        }
        let t = self.frac as f32;
        let [y0, y1, y2, y3] = self.hist;
        let c1 = 0.5 * (y2 - y0);
        let c2 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
        let c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);
        self.frac += step;
        ((c3 * t + c2) * t + c1) * t + y1
    }
}

struct State {
    fmt: StreamFormat,
    frame_dur: f64,
    slots: Vec<Slot>,
    started: bool,
    buffering: bool,
    next_seq: u32,
    max_seq: u32,
    cur: Box<[f32]>,
    cur_pos: usize,
    last_good: Box<[f32]>,
    loss_run: u32,
    // jitter
    last_arrival: Option<(Instant, u32)>,
    jitter: f64,
    peak_jitter: f64,
    underrun_bonus: f64,
    /// Maior bloco pedido pela placa recentemente (em amostras de entrada).
    block_peak: f64,
    profile: LatencyProfile,
    target_samples: f64,
    // deriva / reamostragem
    resampler: Hermite,
    fill_lp: f64,
    adj: f64,
    integ: f64,
    out_rate: u32,
    last_tick: Instant,
    // saída
    gain: f32,
    muted: bool,
    monitor: Option<rtrb::Producer<f32>>,
    /// Redução de ruído / tratamento de voz, aplicado a cada quadro tirado do buffer.
    voice: Voice,
}

impl State {
    fn new(fmt: StreamFormat, profile: LatencyProfile) -> Self {
        let n = fmt.frame_samples;
        let mut s = State {
            fmt,
            frame_dur: n as f64 / fmt.sample_rate as f64,
            slots: (0..CAP).map(|_| Slot { seq: 0, valid: false, silent: false, data: vec![0.0; n].into() }).collect(),
            started: false,
            buffering: true,
            next_seq: 0,
            max_seq: 0,
            cur: vec![0.0; n].into(),
            cur_pos: n,
            last_good: vec![0.0; n].into(),
            loss_run: PLC_MAX_RUN,
            last_arrival: None,
            jitter: 0.0,
            peak_jitter: 0.0,
            underrun_bonus: 0.0,
            block_peak: 0.0,
            profile,
            target_samples: 0.0,
            resampler: Hermite::default(),
            fill_lp: 0.0,
            adj: 0.0,
            integ: 0.0,
            out_rate: fmt.sample_rate,
            last_tick: Instant::now(),
            gain: 1.0,
            muted: false,
            monitor: None,
            voice: Voice::with_format(NoiseMode::Off, fmt.sample_rate, n),
        };
        s.recompute_target();
        s
    }

    fn clear(&mut self) {
        for sl in &mut self.slots {
            sl.valid = false;
        }
        self.started = false;
        self.buffering = true;
        self.cur_pos = self.fmt.frame_samples;
        self.loss_run = PLC_MAX_RUN;
        self.last_arrival = None;
        self.fill_lp = 0.0;
        self.adj = 0.0;
        self.integ = 0.0;
    }

    fn recompute_target(&mut self) {
        let jit = (3.0 * self.jitter).max(1.2 * self.peak_jitter);
        let mut ms = self.profile.base_ms() + jit * 1000.0 + self.underrun_bonus;
        // drivers que pedem blocos grandes (Bluetooth, alguns USB): o buffer precisa cobrir o bloco
        let block_ms = self.block_peak / self.fmt.sample_rate as f64 * 1000.0;
        ms = ms.max(block_ms * 1.5 + 5.0);
        let ms = ms.clamp(10.0, 400.0);
        // o alvo nunca pode passar de ~75 % da capacidade: acima disso o descarte rápido
        // (limitado a CAP-4 quadros) e o salto de janela brigariam com o próprio alvo
        let cap_samples = (CAP * self.fmt.frame_samples) as f64;
        self.target_samples = (ms / 1000.0 * self.fmt.sample_rate as f64).min(cap_samples * 0.75);
    }

    /// Depois de um descarte (salto na fila), força o próximo quadro real a entrar com o
    /// crossfade da PLC a partir de `last_good`, em vez de uma emenda seca (estalo).
    fn mark_splice(&mut self) {
        if self.loss_run == 0 {
            self.loss_run = 1;
        }
    }

    /// Amostras disponíveis à frente do cursor de reprodução (inclui lacunas).
    fn fill_samples(&self) -> f64 {
        if !self.started {
            return 0.0;
        }
        let ahead = self.max_seq.wrapping_sub(self.next_seq).wrapping_add(1) as i32;
        let ahead = ahead.max(0) as usize;
        (ahead * self.fmt.frame_samples + (self.fmt.frame_samples - self.cur_pos)) as f64
    }

    fn push(&mut self, seq: u32, pcm: Option<&[u8]>, primary: bool, now: Instant, st: &PlayoutStats) {
        let n = self.fmt.frame_samples;
        if !self.started {
            self.started = true;
            self.buffering = true;
            self.next_seq = seq;
            self.max_seq = seq;
        }
        let d = seq.wrapping_sub(self.next_seq) as i32;
        if d < 0 {
            if primary {
                st.late.fetch_add(1, Relaxed);
            }
            return;
        }
        if d as usize >= 4 * CAP {
            // salto enorme (celular reiniciou captura): ressincroniza do zero. Mantém
            // ganho/mudo e o estado da PLC, para que a ocultação faça fade-out do que
            // estava tocando em vez de cortar seco
            log::debug!("jitter: ressincronizando (salto de {d} quadros)");
            let keep = (self.gain, self.muted, self.loss_run);
            self.clear();
            (self.gain, self.muted, self.loss_run) = keep;
            self.started = true;
            self.next_seq = seq;
            self.max_seq = seq;
        } else if d as usize >= CAP {
            // salto moderado (rajada depois de uma travada do Wi-Fi): desliza a janela só
            // o necessário para caber `seq`, preservando o que já chegou dentro dela e o
            // integrador de deriva; o controle depois apara a fila até o alvo
            let new_next = seq.wrapping_sub(CAP as u32 - 1);
            let skipped = new_next.wrapping_sub(self.next_seq);
            log::debug!("jitter: deslizando janela ({skipped} quadros descartados)");
            for sl in &mut self.slots {
                if sl.valid && (sl.seq.wrapping_sub(new_next) as i32) < 0 {
                    sl.valid = false;
                }
            }
            self.next_seq = new_next;
            st.dropped.fetch_add(skipped as u64, Relaxed);
            self.mark_splice();
        }
        let slot = &mut self.slots[seq as usize % CAP];
        if slot.valid && slot.seq == seq {
            st.duplicates.fetch_add(1, Relaxed);
            return;
        }
        slot.seq = seq;
        slot.valid = true;
        match pcm {
            Some(b) if b.len() >= n * 2 => {
                slot.silent = false;
                for (o, c) in slot.data.iter_mut().zip(b.as_chunks::<2>().0) {
                    *o = i16::from_le_bytes(*c) as f32 * (1.0 / 32768.0);
                }
            }
            _ => slot.silent = true,
        }
        if seq.wrapping_sub(self.max_seq) as i32 > 0 {
            self.max_seq = seq;
        }
        if primary {
            st.received.fetch_add(1, Relaxed);
            // estimativa de jitter de chegada (RFC 3550, §A.8) + pico com decaimento
            if let Some((t0, s0)) = self.last_arrival {
                let ds = seq.wrapping_sub(s0) as i32;
                if ds > 0 {
                    let dt = now.duration_since(t0).as_secs_f64();
                    let dev = (dt - ds as f64 * self.frame_dur).abs();
                    self.jitter += (dev - self.jitter) / 16.0;
                    self.peak_jitter = (self.peak_jitter * 0.995).max(dev.min(0.25));
                    self.last_arrival = Some((now, seq));
                }
            } else {
                self.last_arrival = Some((now, seq));
            }
        }
    }

    /// Prepara o próximo quadro em `cur`.
    fn pop_frame(&mut self, st: &PlayoutStats) {
        let n = self.fmt.frame_samples;
        self.cur_pos = 0;
        if !self.started {
            self.cur.fill(0.0);
            return;
        }
        if self.buffering {
            if self.fill_samples() >= self.target_samples {
                self.buffering = false;
                self.fill_lp = self.fill_samples();
            } else {
                self.conceal();
                return;
            }
        }
        let idx = self.next_seq as usize % CAP;
        let slot = &mut self.slots[idx];
        if slot.valid && slot.seq == self.next_seq {
            slot.valid = false;
            if slot.silent {
                self.cur.fill(0.0);
                self.last_good.fill(0.0);
            } else {
                self.cur.copy_from_slice(&slot.data);
                if self.loss_run > 0 && self.loss_run < PLC_MAX_RUN {
                    // volta da ocultação: crossfade curto da continuação espelhada para o real
                    let g = 0.85 * (1.0 - self.loss_run as f32 / PLC_MAX_RUN as f32);
                    let x = n.min(96);
                    for i in 0..x {
                        let a = i as f32 / x as f32;
                        self.cur[i] = self.cur[i] * a + self.last_good[n - 1 - i] * g * (1.0 - a);
                    }
                }
                self.last_good.copy_from_slice(&self.cur);
            }
            self.loss_run = 0;
            self.next_seq = self.next_seq.wrapping_add(1);
        } else if self.max_seq.wrapping_sub(self.next_seq) as i32 >= 0 {
            // quadro perdido (há quadros posteriores): oculta e segue
            st.concealed.fetch_add(1, Relaxed);
            self.conceal();
            self.next_seq = self.next_seq.wrapping_add(1);
        } else {
            // buffer vazio: rede atrasou — volta a acumular e aumenta a folga
            st.underruns.fetch_add(1, Relaxed);
            self.buffering = true;
            self.underrun_bonus = (self.underrun_bonus + 10.0).min(120.0);
            self.recompute_target();
            self.conceal();
        }
    }

    /// Ocultação: espelha o último quadro (a emenda fica contínua, sem estalo) e aplica
    /// um envelope de fade progressivo; após [`PLC_MAX_RUN`] perdas, silêncio.
    fn conceal(&mut self) {
        let n = self.fmt.frame_samples;
        if self.loss_run >= PLC_MAX_RUN {
            self.cur.fill(0.0);
            return;
        }
        let g0 = 1.0 - self.loss_run as f32 / PLC_MAX_RUN as f32;
        self.loss_run += 1;
        let g1 = 1.0 - self.loss_run as f32 / PLC_MAX_RUN as f32;
        for i in 0..n {
            self.cur[i] = self.last_good[n - 1 - i];
        }
        self.last_good.copy_from_slice(&self.cur);
        for i in 0..n {
            self.cur[i] *= 0.85 * (g0 + (g1 - g0) * (i as f32 / n as f32));
        }
    }

    #[inline]
    fn next_input(&mut self, st: &PlayoutStats) -> f32 {
        if self.cur_pos >= self.fmt.frame_samples {
            self.pop_frame(st);
            if self.started {
                self.voice.process(&mut self.cur);
            }
        }
        let s = self.cur[self.cur_pos];
        self.cur_pos += 1;
        s
    }

    fn control(&mut self, out_frames: usize, st: &PlayoutStats) {
        // relaxa folgas extras devagar (1 ms a cada ~1 s de áudio)
        let dt = out_frames as f64 / self.out_rate as f64;
        let block = out_frames as f64 * self.fmt.sample_rate as f64 / self.out_rate as f64;
        self.block_peak = (self.block_peak * (1.0 - dt * 0.05)).max(block);
        if self.underrun_bonus > 0.0 {
            self.underrun_bonus = (self.underrun_bonus - dt).max(0.0);
        }
        self.peak_jitter *= 1.0 - dt * 0.05;
        self.recompute_target();

        let fill = self.fill_samples();
        if !self.started || self.buffering {
            self.adj = 0.0;
        } else {
            // descarte rápido se a fila cresceu muito (ex.: rajada após travada do Wi-Fi)
            let n = self.fmt.frame_samples as f64;
            // o limite nunca passa da capacidade (menos uma folga de 4 quadros): senão,
            // com alvo alto, a fila estouraria antes e o push faria um salto de janela
            let limit = (self.target_samples * 2.0 + 0.06 * self.fmt.sample_rate as f64).min(((CAP - 4) * self.fmt.frame_samples) as f64);
            if fill > limit {
                let excess = ((fill - self.target_samples) / n).floor() as u32;
                for _ in 0..excess {
                    let idx = self.next_seq as usize % CAP;
                    self.slots[idx].valid = false;
                    self.next_seq = self.next_seq.wrapping_add(1);
                }
                st.dropped.fetch_add(excess as u64, Relaxed);
                if excess > 0 {
                    self.mark_splice();
                }
                self.fill_lp = self.fill_samples();
            }
            // controlador PI sobre a ocupação filtrada (τ ≈ 0,4 s): o termo integral
            // aprende a deriva real entre os relógios e zera o erro em regime
            let alpha = (dt / 0.4).min(1.0);
            self.fill_lp += (self.fill_samples() - self.fill_lp) * alpha;
            let err = ((self.fill_lp - self.target_samples) / self.target_samples.max(1.0)).clamp(-1.0, 2.0);
            self.integ = (self.integ + err * dt * 0.0015).clamp(-MAX_ADJ, MAX_ADJ);
            let want = (err * 0.004 + self.integ).clamp(-MAX_ADJ, MAX_ADJ);
            self.adj += (want - self.adj) * (dt / 0.2).min(1.0);
        }
        let rate = self.fmt.sample_rate as f64;
        st.jitter_us.store((self.jitter * 1e6) as u32, Relaxed);
        st.buffer_us.store((fill / rate * 1e6) as u32, Relaxed);
        st.target_us.store((self.target_samples / rate * 1e6) as u32, Relaxed);
        st.drift_ppm.store(((self.adj * 1e6) as i32) as u32, Relaxed);
        st.active.store(self.started && !self.buffering, Relaxed);
    }
}

#[inline]
fn soft_clip(x: f32) -> f32 {
    let a = x.abs();
    if a <= 0.9 {
        x
    } else {
        x.signum() * (0.9 + 0.1 * ((a - 0.9) / 0.1).tanh())
    }
}

/// Aviso de "vai chegar áudio" (veja [`Playout::set_stream_hook`]).
type StreamHook = Box<dyn Fn() + Send + Sync>;

pub struct Playout {
    state: Mutex<State>,
    pub stats: PlayoutStats,
    /// Há uma sessão que vai mandar áudio (entre [`Playout::reset`] e [`Playout::stop`]). Sem
    /// ela a saída só tocaria silêncio: o [`crate::output::AudioEngine`] pausa a placa e o
    /// callback de áudio para de acordar 200 vezes por segundo.
    stream_wanted: AtomicBool,
    stream_hook: Mutex<Option<StreamHook>>,
}

impl Playout {
    pub fn new(fmt: StreamFormat, profile: LatencyProfile) -> Self {
        Self { state: Mutex::new(State::new(fmt, profile)), stats: PlayoutStats::default(), stream_wanted: AtomicBool::new(false), stream_hook: Mutex::new(None) }
    }

    /// Há uma sessão ativa que vai alimentar este motor (desde o último [`Playout::reset`], até
    /// o [`Playout::stop`]). `false` = a saída só tocaria silêncio.
    pub fn stream_wanted(&self) -> bool {
        self.stream_wanted.load(Relaxed)
    }

    /// Função chamada a cada [`Playout::reset`] (sessão nova vai mandar áudio): o motor de saída
    /// usa para religar a placa na hora, em vez de esperar a próxima checagem.
    pub fn set_stream_hook(&self, hook: Option<StreamHook>) {
        *self.stream_hook.lock() = hook;
    }

    /// Reinicia para um novo fluxo (nova conexão).
    pub fn reset(&self, fmt: StreamFormat) {
        // aloca o estado novo (buffers + modelo de ruído) fora da trava: o callback de áudio
        // não pode esperar por alocações
        let (profile, noise) = {
            let s = self.state.lock();
            (s.profile, s.voice.mode())
        };
        let mut fresh = State::new(fmt, profile);
        fresh.voice = Voice::with_format(noise, fmt.sample_rate, fmt.frame_samples);
        let mut s = self.state.lock();
        // o modo pode ter mudado enquanto alocávamos: a troca no processador novo não aloca
        fresh.voice.set_mode(s.voice.mode());
        fresh.profile = s.profile;
        fresh.recompute_target();
        fresh.gain = s.gain;
        fresh.muted = s.muted;
        fresh.out_rate = s.out_rate;
        fresh.monitor = s.monitor.take();
        let old = std::mem::replace(&mut *s, fresh);
        drop(s);
        drop(old);
        for a in [&self.stats.received, &self.stats.concealed, &self.stats.late, &self.stats.duplicates, &self.stats.underruns, &self.stats.dropped] {
            a.store(0, Relaxed);
        }
        self.stream_wanted.store(true, Relaxed);
        if let Some(h) = self.stream_hook.lock().as_ref() {
            h();
        }
    }

    /// Para de tocar (desconexão): esvazia o buffer.
    pub fn stop(&self) {
        self.stream_wanted.store(false, Relaxed);
        let mut s = self.state.lock();
        s.clear();
        s.cur.fill(0.0);
        self.stats.active.store(false, Relaxed);
    }

    pub fn format(&self) -> StreamFormat {
        self.state.lock().fmt
    }

    pub fn set_profile(&self, p: LatencyProfile) {
        let mut s = self.state.lock();
        s.profile = p;
        s.recompute_target();
    }

    pub fn set_gain_db(&self, db: f32) {
        // NaN passaria pelo `clamp` e contaminaria a saída para sempre
        let db = if db.is_finite() { db.clamp(-30.0, 30.0) } else { 0.0 };
        self.state.lock().gain = 10f32.powf(db / 20.0);
    }

    /// Nível de redução de ruído (vale na hora, sem reconectar). A troca é feita no próprio
    /// processador, sem alocar (o modelo já existe), então pode acontecer com a trava do áudio.
    pub fn set_noise(&self, mode: NoiseMode) {
        self.state.lock().voice.set_mode(mode);
    }

    /// A redução de ruído está realmente atuando no formato atual? (`false` com o modo
    /// desligado ou com taxa/quadro que os modelos não aceitam — só o filtro de graves roda.)
    pub fn noise_active(&self) -> bool {
        self.state.lock().voice.active()
    }

    /// Atraso que a redução de ruído acrescenta agora, em ms (0 desligada).
    pub fn noise_delay_ms(&self) -> f32 {
        let s = self.state.lock();
        if s.fmt.sample_rate == 0 {
            return 0.0;
        }
        s.voice.delay_samples() as f32 * 1000.0 / s.fmt.sample_rate as f32
    }

    pub fn noise(&self) -> NoiseMode {
        self.state.lock().voice.mode()
    }

    pub fn set_muted(&self, m: bool) {
        self.state.lock().muted = m;
    }

    pub fn set_monitor(&self, p: Option<rtrb::Producer<f32>>) {
        self.state.lock().monitor = p;
    }

    /// Chamado pela thread de rede para cada quadro recebido.
    /// `primary = false` para cópias redundantes.
    pub fn push(&self, seq: u32, pcm: Option<&[u8]>, primary: bool) {
        let now = Instant::now();
        self.state.lock().push(seq, pcm, primary, now, &self.stats);
    }

    /// Callback da placa de som: preenche `out` (intercalado, `channels` canais) na taxa `out_rate`.
    pub fn render(&self, out: &mut [f32], channels: usize, out_rate: u32) {
        if out_rate == 0 {
            // passo infinito travaria o reamostrador num laço sem fim
            out.fill(0.0);
            return;
        }
        let ch = channels.max(1);
        let frames = out.len() / ch;
        let mut s = self.state.lock();
        s.out_rate = out_rate;
        s.last_tick = Instant::now();
        s.control(frames, &self.stats);
        let step = s.fmt.sample_rate as f64 / out_rate as f64 * (1.0 + s.adj);
        let g = if s.muted { 0.0 } else { s.gain };
        let mut peak = 0f32;
        let mut acc = 0f64;
        let mut res = std::mem::take(&mut s.resampler);
        let mut mon = s.monitor.take();
        for f in 0..frames {
            let st = &self.stats;
            let x = res.next(step, || {
                let v = s.next_input(st);
                if let Some(m) = mon.as_mut() {
                    let _ = m.push(soft_clip(v * g));
                }
                v
            });
            let mut y = soft_clip(x * g);
            if !y.is_finite() {
                // nunca deixa NaN/inf chegar à placa nem ficar preso no histórico do interpolador
                y = 0.0;
                res = Hermite::default();
            }
            peak = peak.max(y.abs());
            acc += (y * y) as f64;
            let base = f * ch;
            for c in 0..ch {
                out[base + c] = y;
            }
        }
        s.resampler = res;
        s.monitor = mon;
        drop(s);
        let prev = f32::from_bits(self.stats.peak.load(Relaxed));
        if peak > prev {
            self.stats.peak.store(peak.to_bits(), Relaxed);
        }
        self.stats.rms_acc.fetch_add((acc * 1e9) as u64, Relaxed);
        self.stats.rms_n.fetch_add(frames as u64, Relaxed);
    }

    /// Se a placa parou de chamar `render` (dispositivo removido), informa há quanto tempo.
    pub fn since_last_render(&self) -> Duration {
        self.state.lock().last_tick.elapsed()
    }
}

/// Saída de retorno (monitor): consome um anel SPSC e reamostra com sua própria
/// compensação de deriva.
pub struct MonitorSink {
    rx: rtrb::Consumer<f32>,
    in_rate: u32,
    res: Hermite,
    fill_lp: f64,
    adj: f64,
    primed: bool,
}

impl MonitorSink {
    /// Cria o par (produtor para o [`Playout`], consumidor para a saída de retorno).
    pub fn pair(in_rate: u32) -> (rtrb::Producer<f32>, MonitorSink) {
        let (p, c) = rtrb::RingBuffer::new(in_rate as usize / 2);
        (p, MonitorSink { rx: c, in_rate, res: Hermite::default(), fill_lp: 0.0, adj: 0.0, primed: false })
    }

    pub fn render(&mut self, out: &mut [f32], channels: usize, out_rate: u32) {
        if out_rate == 0 || self.in_rate == 0 {
            out.fill(0.0);
            return;
        }
        let ch = channels.max(1);
        let frames = out.len() / ch;
        let target = self.in_rate as f64 * 0.03;
        let avail = self.rx.slots() as f64;
        if !self.primed {
            if avail < target {
                out.fill(0.0);
                return;
            }
            self.primed = true;
            self.fill_lp = avail;
        }
        if avail > target * 4.0 {
            // muito atrasado: descarta excesso
            let drop = (avail - target) as usize;
            if let Ok(chunk) = self.rx.read_chunk(drop) {
                chunk.commit_all();
            }
        }
        let dt = frames as f64 / out_rate as f64;
        self.fill_lp += (self.rx.slots() as f64 - self.fill_lp) * (dt / 0.4).min(1.0);
        let want = ((self.fill_lp - target) / target * 0.004).clamp(-MAX_ADJ, MAX_ADJ);
        self.adj += (want - self.adj) * (dt / 0.2).min(1.0);
        let step = self.in_rate as f64 / out_rate as f64 * (1.0 + self.adj);
        let rx = &mut self.rx;
        let mut starved = false;
        for f in 0..frames {
            let y = self.res.next(step, || match rx.pop() {
                Ok(v) => v,
                Err(_) => {
                    starved = true;
                    0.0
                }
            });
            for c in 0..ch {
                out[f * ch + c] = y;
            }
        }
        if starved {
            self.primed = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `stream_wanted` acompanha a sessão (reset → stop) e o gancho avisa a cada sessão nova.
    #[test]
    fn stream_wanted_follows_session() {
        use std::sync::atomic::AtomicUsize;
        use std::sync::Arc;
        let p = Playout::new(FMT, LatencyProfile::Ultra);
        assert!(!p.stream_wanted());
        let calls = Arc::new(AtomicUsize::new(0));
        let c2 = calls.clone();
        p.set_stream_hook(Some(Box::new(move || {
            c2.fetch_add(1, Relaxed);
        })));
        p.reset(FMT);
        assert!(p.stream_wanted());
        assert_eq!(calls.load(Relaxed), 1);
        p.stop();
        assert!(!p.stream_wanted());
        p.set_stream_hook(None);
        p.reset(FMT);
        assert_eq!(calls.load(Relaxed), 1);
    }

    const N: usize = 480;
    const FMT: StreamFormat = StreamFormat { sample_rate: 48000, frame_samples: N };

    /// Simula a placa de som pedindo blocos de 10 ms, como o WASAPI faz.
    fn render_chunks(p: &Playout, out: &mut [f32], ch: usize, rate: u32) {
        let step = (rate as usize / 100) * ch;
        for c in out.chunks_mut(step) {
            p.render(c, ch, rate);
        }
    }

    fn sine_frame(seq: u32) -> Vec<u8> {
        let mut v = Vec::with_capacity(N * 2);
        for i in 0..N {
            let t = (seq as usize * N + i) as f32 / 48000.0;
            let s = ((t * 440.0 * std::f32::consts::TAU).sin() * 16000.0) as i16;
            v.extend_from_slice(&s.to_le_bytes());
        }
        v
    }

    #[test]
    fn hermite_identity_at_unit_step() {
        let mut h = Hermite::default();
        let mut i = 0f32;
        let out: Vec<f32> = (0..10)
            .map(|_| {
                h.next(1.0, || {
                    i += 1.0;
                    i
                })
            })
            .collect();
        // atraso fixo de 2 amostras, valores exatos
        assert_eq!(out[5] - out[4], 1.0);
    }

    #[test]
    fn plays_in_order_and_reorders() {
        let p = Playout::new(FMT, LatencyProfile::Ultra);
        // chega fora de ordem
        for seq in [0u32, 2, 1, 3, 4, 5] {
            p.push(seq, Some(&sine_frame(seq)), true);
        }
        let mut out = vec![0f32; N * 4];
        render_chunks(&p, &mut out, 1, 48000);
        assert_eq!(p.stats.concealed.load(Relaxed), 0);
        assert!(out.iter().any(|v| v.abs() > 0.3), "deveria tocar o seno");
    }

    #[test]
    fn conceals_losses_and_counts() {
        let p = Playout::new(FMT, LatencyProfile::Ultra);
        for seq in 0..12u32 {
            if seq == 6 || seq == 7 {
                continue;
            }
            p.push(seq, Some(&sine_frame(seq)), true);
        }
        let mut out = vec![0f32; N * 10];
        render_chunks(&p, &mut out, 1, 48000);
        assert_eq!(p.stats.concealed.load(Relaxed), 2);
        // nenhum degrau absurdo (estalo) no sinal de saída
        let max_step = out.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0f32, f32::max);
        assert!(max_step < 0.5, "salto {max_step}");
    }

    #[test]
    fn redundancy_fills_gap() {
        let p = Playout::new(FMT, LatencyProfile::Ultra);
        for seq in 0..10u32 {
            if seq == 4 {
                continue; // primário perdido...
            }
            if seq == 5 {
                p.push(4, Some(&sine_frame(4)), false); // ...mas veio redundante no pacote 5
            }
            p.push(seq, Some(&sine_frame(seq)), true);
        }
        let mut out = vec![0f32; N * 8];
        render_chunks(&p, &mut out, 2, 48000);
        assert_eq!(p.stats.concealed.load(Relaxed), 0);
    }

    #[test]
    fn duplicates_and_late_are_ignored() {
        let p = Playout::new(FMT, LatencyProfile::Ultra);
        for seq in 0..8u32 {
            p.push(seq, Some(&sine_frame(seq)), true);
        }
        p.push(3, Some(&sine_frame(3)), false);
        assert_eq!(p.stats.duplicates.load(Relaxed), 1);
        let mut out = vec![0f32; N * 4];
        render_chunks(&p, &mut out, 1, 48000);
        p.push(0, Some(&sine_frame(0)), true);
        assert_eq!(p.stats.late.load(Relaxed), 1);
    }

    #[test]
    fn resamples_to_44100() {
        let p = Playout::new(FMT, LatencyProfile::Ultra);
        // fluxo contínuo (um quadro por bloco de 10 ms da placa): sem descarte nem falta, só
        // a reamostragem aparece na contagem
        let mut seq = 0u32;
        for _ in 0..5 {
            p.push(seq, Some(&sine_frame(seq)), true);
            seq += 1;
        }
        let mut out = vec![0f32; 4410];
        for c in out.chunks_mut(441) {
            p.push(seq, Some(&sine_frame(seq)), true);
            seq += 1;
            p.render(c, 1, 44100);
        }
        assert_eq!(p.stats.underruns.load(Relaxed), 0);
        // conta cruzamentos por zero ≈ 2 × 440 Hz × 0,1 s = 88 (descontando o preenchimento inicial)
        // mede a partir do início do som (depois do pré-buffer)
        let start = out.iter().position(|v| v.abs() > 0.05).expect("sem áudio") + 200;
        assert!(out.len() - start > 1500, "pré-buffer longo demais: {start}");
        let zc = out[start..].windows(2).filter(|w| (w[0] < 0.0) != (w[1] < 0.0)).count();
        eprintln!("DBG start={start} dropped={} conc={} und={}", p.stats.dropped.load(Relaxed), p.stats.concealed.load(Relaxed), p.stats.underruns.load(Relaxed));
        let expected = 2.0 * 440.0 * (out.len() - start) as f64 / 44100.0;
        assert!((zc as f64 - expected).abs() <= 3.0, "zc={zc} esperado≈{expected}");
    }

    #[test]
    fn drift_controller_holds_buffer() {
        // celular 0,2 % mais rápido que a placa: o buffer não pode crescer sem limite
        let p = Playout::new(FMT, LatencyProfile::Balanced);
        let mut seq = 0u32;
        let mut produced = 0f64;
        let mut out = vec![0f32; 480];
        for _ in 0..6000 {
            // 60 s de áudio em blocos de 10 ms
            produced += 480.0 * 1.002;
            while produced >= 480.0 {
                p.push(seq, Some(&sine_frame(seq)), true);
                seq += 1;
                produced -= 480.0;
            }
            render_chunks(&p, &mut out, 1, 48000);
        }
        let buf_ms = p.stats.buffer_us.load(Relaxed) as f64 / 1000.0;
        let target_ms = p.stats.target_us.load(Relaxed) as f64 / 1000.0;
        assert!((buf_ms - target_ms).abs() < 25.0, "buffer {buf_ms} ms vs alvo {target_ms} ms");
        assert_eq!(p.stats.dropped.load(Relaxed), 0, "deveria compensar suavemente, sem descartar");
        assert_eq!(p.stats.underruns.load(Relaxed), 0);
    }

    #[test]
    fn big_driver_blocks_dont_starve() {
        // driver que pede 100 ms de uma vez (ex.: Bluetooth): após o aquecimento, nada de cortes
        let p = Playout::new(FMT, LatencyProfile::Ultra);
        let mut seq = 0u32;
        let mut out = vec![0f32; 4800];
        for round in 0..100 {
            for _ in 0..10 {
                p.push(seq, Some(&sine_frame(seq)), true);
                seq += 1;
            }
            p.render(&mut out, 1, 48000);
            if round == 20 {
                p.stats.underruns.store(0, Relaxed);
                p.stats.concealed.store(0, Relaxed);
            }
        }
        assert_eq!(p.stats.underruns.load(Relaxed), 0);
        assert_eq!(p.stats.concealed.load(Relaxed), 0);
        assert!(p.stats.target_us.load(Relaxed) >= 150_000, "alvo deveria cobrir o bloco de 100 ms");
    }

    #[test]
    fn monitor_ring_delivers() {
        let p = Playout::new(FMT, LatencyProfile::Ultra);
        let (tx, mut sink) = MonitorSink::pair(48000);
        p.set_monitor(Some(tx));
        for seq in 0..40u32 {
            p.push(seq, Some(&sine_frame(seq)), true);
        }
        let mut out = vec![0f32; 4800];
        render_chunks(&p, &mut out, 1, 48000);
        let mut m = vec![0f32; 960];
        sink.render(&mut m, 2, 48000);
        assert!(m.iter().any(|v| v.abs() > 0.2));
    }

    #[test]
    fn nan_gain_and_zero_rate_are_harmless() {
        let p = Playout::new(FMT, LatencyProfile::Ultra);
        p.set_gain_db(f32::NAN);
        for seq in 0..20u32 {
            p.push(seq, Some(&sine_frame(seq)), true);
        }
        let mut out = vec![0f32; N * 6];
        render_chunks(&p, &mut out, 1, 48000);
        assert!(out.iter().all(|v| v.is_finite()));
        assert!(out.iter().any(|v| v.abs() > 0.3), "ganho NaN deveria virar 0 dB");
        p.set_gain_db(f32::INFINITY);
        p.render(&mut out, 1, 0);
        assert!(out.iter().all(|v| *v == 0.0));
        let (_, mut sink) = MonitorSink::pair(48000);
        sink.render(&mut out, 1, 0);
    }

    #[test]
    fn sequence_wraparound_is_seamless() {
        let p = Playout::new(FMT, LatencyProfile::Ultra);
        let start = u32::MAX - 5;
        for i in 0..20u32 {
            let seq = start.wrapping_add(i);
            p.push(seq, Some(&sine_frame(i)), true);
        }
        let mut out = vec![0f32; N * 12];
        render_chunks(&p, &mut out, 1, 48000);
        assert_eq!(p.stats.concealed.load(Relaxed), 0);
        assert_eq!(p.stats.late.load(Relaxed), 0);
    }

    /// Entrada hostil (seq aleatórios, quadros truncados, saltos enormes) nunca pode causar
    /// pânico nem produzir amostras fora de [-1, 1].
    #[test]
    fn hostile_push_patterns() {
        use rand::{rngs::StdRng, Rng, SeedableRng};
        let mut rng = StdRng::seed_from_u64(99);
        let p = Playout::new(FMT, LatencyProfile::Ultra);
        let mut out = vec![0f32; 441 * 2];
        let frame = sine_frame(1);
        for _ in 0..3000 {
            let seq: u32 = match rng.gen_range(0..4) {
                0 => rng.gen(),
                1 => rng.gen_range(0..100),
                2 => u32::MAX - rng.gen_range(0..100),
                _ => 50,
            };
            let len = rng.gen_range(0..=frame.len());
            let pcm = if rng.gen_bool(0.2) { None } else { Some(&frame[..len]) };
            p.push(seq, pcm, rng.gen());
            if rng.gen_bool(0.3) {
                p.render(&mut out, 2, if rng.gen() { 44100 } else { 48000 });
                assert!(out.iter().all(|v| v.is_finite() && v.abs() <= 1.0));
            }
        }
    }

    #[test]
    fn target_never_exceeds_capacity() {
        // quadros de 2,5 ms: capacidade de 160 ms, bem abaixo do teto de 400 ms
        let fmt = StreamFormat { sample_rate: 48000, frame_samples: 120 };
        let p = Playout::new(fmt, LatencyProfile::Stable);
        let mut s = p.state.lock();
        s.jitter = 0.25;
        s.peak_jitter = 0.25;
        s.underrun_bonus = 120.0;
        s.recompute_target();
        assert!(s.target_samples <= 0.75 * (CAP * 120) as f64 + 0.5, "alvo {}", s.target_samples);
    }

    /// Alvo alto (400 ms) + rajada que enche quase toda a fila: o descarte rápido (limitado à
    /// capacidade) apara a fila sem ressincronizar (sem rebufferizar, integrador mantido).
    #[test]
    fn fast_drop_with_high_target_avoids_resync() {
        let p = Playout::new(FMT, LatencyProfile::Stable);
        let mut seq = 0u32;
        let mut out = vec![0f32; N];
        let force_high = |p: &Playout| {
            let mut s = p.state.lock();
            s.jitter = 0.2;
            s.peak_jitter = 0.25;
            s.underrun_bonus = 120.0;
            s.recompute_target();
        };
        force_high(&p);
        for _ in 0..45 {
            p.push(seq, Some(&sine_frame(seq)), true);
            seq += 1;
        }
        for _ in 0..20 {
            force_high(&p);
            p.push(seq, Some(&sine_frame(seq)), true);
            seq += 1;
            p.render(&mut out, 1, 48000);
        }
        assert!(p.stats.active.load(Relaxed));
        p.state.lock().integ = 0.003;
        // rajada: a fila passa do limite (60 quadros) mas sem saltar a janela de 64
        let next = p.state.lock().next_seq;
        while seq < next + 63 {
            p.push(seq, Some(&sine_frame(seq)), true);
            seq += 1;
        }
        force_high(&p);
        p.render(&mut out, 1, 48000);
        assert!(p.stats.dropped.load(Relaxed) > 0, "deveria descartar o excesso");
        // mais pacotes da rajada: com o descarte, nenhum passa da janela
        for _ in 0..10 {
            p.push(seq, Some(&sine_frame(seq)), true);
            seq += 1;
        }
        let s = p.state.lock();
        assert!(!s.buffering, "não pode ter ressincronizado");
        assert!(s.integ > 0.0, "integrador da deriva preservado");
        assert_eq!(p.stats.underruns.load(Relaxed), 0);
    }

    /// Salto moderado (CAP..4·CAP): desliza a janela sem limpar; salto enorme: ressincroniza
    /// mantendo ganho e mudo. Em nenhum caso a emenda estala.
    #[test]
    fn window_slide_and_resync_keep_settings() {
        let p = Playout::new(FMT, LatencyProfile::Ultra);
        p.set_gain_db(-6.0);
        let mut out = vec![0f32; N];
        let mut all = Vec::new();
        for seq in 0..20u32 {
            p.push(seq, Some(&sine_frame(seq)), true);
        }
        for _ in 0..5 {
            p.render(&mut out, 1, 48000);
            all.extend_from_slice(&out);
        }
        // salto moderado: os quadros seguintes chegam em sequência a partir de `base`
        let base = p.state.lock().next_seq + 100;
        for seq in base..base + 10 {
            p.push(seq, Some(&sine_frame(seq)), true);
        }
        {
            let s = p.state.lock();
            assert!(!s.buffering, "salto moderado não ressincroniza");
            assert_eq!(s.next_seq, base + 9 - (CAP as u32 - 1));
        }
        assert!(p.stats.dropped.load(Relaxed) > 0);
        for _ in 0..30 {
            p.render(&mut out, 1, 48000);
            all.extend_from_slice(&out);
        }
        let max_step = all.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0f32, f32::max);
        assert!(max_step < 0.5, "estalo na emenda: {max_step}");

        // salto enorme: ressincroniza, mas mantém ganho e mudo
        p.set_muted(true);
        let base = base + 10_000;
        for seq in base..base + 20 {
            p.push(seq, Some(&sine_frame(seq)), true);
        }
        {
            let s = p.state.lock();
            assert_eq!(s.next_seq, base);
            assert!(s.muted);
            assert!((s.gain - 10f32.powf(-6.0 / 20.0)).abs() < 1e-6);
        }
        let mut out = vec![0f32; N * 6];
        render_chunks(&p, &mut out, 1, 48000);
        assert!(out.iter().all(|v| *v == 0.0), "mudo deveria sobreviver à ressincronização");
    }

    #[test]
    fn reset_keeps_settings() {
        let p = Playout::new(FMT, LatencyProfile::Ultra);
        p.set_noise(NoiseMode::Strong);
        p.set_muted(true);
        p.reset(FMT);
        assert_eq!(p.noise(), NoiseMode::Strong);
        for seq in 0..20u32 {
            p.push(seq, Some(&sine_frame(seq)), true);
        }
        let mut out = vec![0f32; N * 6];
        render_chunks(&p, &mut out, 1, 48000);
        assert!(out.iter().all(|v| *v == 0.0), "mudo deveria sobreviver ao reset");
    }
}
