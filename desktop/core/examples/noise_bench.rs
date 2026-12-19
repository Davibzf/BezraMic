//! Banco de medidas da redução de ruído: mistura fala com ruído, passa por cada modo e mede
//! o que importa para quem fala — se o começo e o fim das palavras sobrevivem, se há quedas
//! ("cortes") no meio da fala, quanto ruído sobra nas pausas e se ele "bombeia".
//!
//! ```text
//! cargo run --release -p bezra-mic-core --example noise_bench
//! cargo run --release -p bezra-mic-core --example noise_bench -- --clean fala.wav --noise ruido.wav
//! ```
//!
//! Sem arquivos, usa fala sintética (pulsos glotais com formantes, fricativas, ataques e caudas)
//! e ruídos gerados (branco, rosa, ventilador com zumbido de 60 Hz, teclado). Com `--clean`
//! (fala limpa) e `--noise` (ruído), WAV mono 48 kHz PCM16/float32, mede com gravações reais.
//! Prefira gravações reais: a fala sintética é só um substituto e engana as redes neurais (o
//! DeepFilterNet3 trata parte dos ataques sintéticos como ruído, o que não acontece com voz de
//! verdade). Os ajustes dos modos foram escolhidos com fala real (MS-SNSD) e estes critérios.
//!
//! Colunas (média dos casos; SNR 0, 10 e 20 dB):
//! - `ataque p10` / `cauda p10`: ganho da voz nos primeiros/últimos 50 ms de cada palavra
//!   (projeção na fala limpa), 10º percentil — muito negativo = começo/fim de palavra cortado;
//! - `quedas %`: quadros de 10 ms com voz forte cuja energia de saída ficou >6 dB abaixo da
//!   fala limpa (a voz "some" no meio);
//! - `SNRseg`: SNR segmentar (dB) nos quadros de fala;
//! - `ruído`: quanto o ruído caiu nas pausas (dB);
//! - `oscil.`: desvio padrão (dB) do nível do ruído nas pausas — alto = ruído "bombeando".

use std::time::Instant;

use bezra_mic_core::dsp::{Engine, NoiseMode, Voice, FRAME};

const RATE: f32 = 48_000.0;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 40) as f32 / (1u64 << 24) as f32
    }
    fn range(&mut self, a: f32, b: f32) -> f32 {
        a + (b - a) * self.next()
    }
    fn gauss(&mut self) -> f32 {
        let (u, v) = (self.next().max(1e-7), self.next());
        (-2.0 * u.ln()).sqrt() * (2.0 * std::f32::consts::PI * v).cos()
    }
}

/// Ressonador de 2 polos (formante) com ganho unitário no pico, aproximadamente.
struct Reson {
    a1: f32,
    a2: f32,
    g: f32,
    y1: f32,
    y2: f32,
}
impl Reson {
    fn new(f: f32, bw: f32) -> Self {
        let r = (-std::f32::consts::PI * bw / RATE).exp();
        let a1 = -2.0 * r * (2.0 * std::f32::consts::PI * f / RATE).cos();
        Self { a1, a2: r * r, g: 1.0 - r, y1: 0.0, y2: 0.0 }
    }
    fn run(&mut self, x: f32) -> f32 {
        let y = self.g * x - self.a1 * self.y1 - self.a2 * self.y2;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }
}

/// Fala sintética: palavras de 1–3 sílabas separadas por pausas. Devolve o sinal e as palavras.
fn synth_speech(secs: f32, rng: &mut Rng) -> (Vec<f32>, Vec<(usize, usize)>) {
    let n = (secs * RATE) as usize;
    let mut x = vec![0f32; n];
    let mut words = Vec::new();
    let mut pos = (0.8 * RATE) as usize;
    let vowels = [(700.0, 1200.0, 2600.0), (400.0, 2000.0, 2800.0), (300.0, 2300.0, 3000.0), (500.0, 900.0, 2500.0), (350.0, 800.0, 2400.0)];
    while pos + ((1.0 * RATE) as usize) < n {
        let start = pos;
        let level = 10f32.powf(rng.range(-38.0, -20.0) / 20.0);
        let f0_base = rng.range(100.0, 220.0);
        for _ in 0..1 + (rng.next() * 3.0) as usize {
            // fricativa opcional (s, f, x): ruído agudo
            if rng.next() < 0.4 {
                let len = (rng.range(0.04, 0.09) * RATE) as usize;
                let mut bp = Reson::new(rng.range(3500.0, 6500.0), 2500.0);
                for i in 0..len {
                    let env = (i as f32 / (0.01 * RATE)).min(1.0) * ((len - i) as f32 / (0.01 * RATE)).min(1.0);
                    if pos + i < n {
                        x[pos + i] += bp.run(rng.gauss()) * env * level * 4.0;
                    }
                }
                pos += len;
            }
            // vogal: pulsos glotais filtrados por 3 formantes
            let len = (rng.range(0.08, 0.22) * RATE) as usize;
            let (f1, f2, f3) = vowels[(rng.next() * vowels.len() as f32) as usize % vowels.len()];
            let (mut r1, mut r2, mut r3) = (Reson::new(f1, 90.0), Reson::new(f2, 120.0), Reson::new(f3, 180.0));
            let mut phase = 0f32;
            let mut glot = 0f32;
            for i in 0..len {
                let t = i as f32 / RATE;
                let f0 = f0_base * (1.0 - 0.15 * t / 0.22) * (1.0 + 0.01 * (2.0 * std::f32::consts::PI * 5.0 * t).sin());
                phase += f0 / RATE;
                let pulse = if phase >= 1.0 {
                    phase -= 1.0;
                    1.0
                } else {
                    0.0
                };
                glot = glot * 0.97 + pulse; // fonte com queda de ~12 dB/oitava
                let src = glot - 0.03 * rng.gauss();
                let y = r1.run(src) * 1.0 + r2.run(src) * 0.5 + r3.run(src) * 0.25;
                let env = (i as f32 / (0.012 * RATE)).min(1.0) * ((len - i) as f32 / (0.035 * RATE)).min(1.0);
                if pos + i < n {
                    x[pos + i] += y * env * level * 6.0;
                }
            }
            pos += len;
        }
        words.push((start, pos.min(n)));
        pos += (rng.range(0.15, 0.6) * RATE) as usize;
    }
    // normaliza o nível ativo médio para −26 dBFS
    let act: f32 = words.iter().map(|&(a, b)| x[a..b].iter().map(|v| v * v).sum::<f32>()).sum();
    let len: usize = words.iter().map(|&(a, b)| b - a).sum();
    let g = 10f32.powf(-26.0 / 20.0) / (act / len as f32).sqrt();
    x.iter_mut().for_each(|v| *v *= g);
    (x, words)
}

fn noise(kind: &str, n: usize, rng: &mut Rng) -> Vec<f32> {
    let mut v: Vec<f32> = match kind {
        "branco" => (0..n).map(|_| rng.gauss()).collect(),
        "rosa" => pink(n, rng),
        "ventilador" => {
            let p = pink(n, rng);
            let mut lp = 0f32;
            (0..n)
                .map(|i| {
                    let t = i as f32 / RATE;
                    lp += (p[i] - lp) * 0.1;
                    let hum: f32 = (1..8).map(|k| 0.3 / k as f32 * (2.0 * std::f32::consts::PI * 60.0 * k as f32 * t + k as f32).sin()).sum();
                    lp * 3.0 * (1.0 + 0.15 * (2.0 * std::f32::consts::PI * 0.7 * t).sin()) + hum * 0.4
                })
                .collect()
        }
        "teclado" => {
            let mut x: Vec<f32> = pink(n, rng).into_iter().map(|v| v * 0.05).collect();
            let mut t = 0usize;
            loop {
                t += (-(rng.next().max(1e-6)).ln() * 0.16 * RATE) as usize + 400;
                if t + 3000 >= n {
                    break;
                }
                let len = (rng.range(0.004, 0.012) * RATE) as usize;
                let mut bp = Reson::new(rng.range(2000.0, 6000.0), 3000.0);
                let a = rng.range(0.5, 1.5) * 8.0;
                for i in 0..len {
                    x[t + i] += bp.run(rng.gauss()) * (-(i as f32) / (len as f32 / 5.0)).exp() * a;
                }
            }
            x
        }
        _ => unreachable!(),
    };
    let r = rms(&v);
    v.iter_mut().for_each(|s| *s /= r);
    v
}

fn pink(n: usize, rng: &mut Rng) -> Vec<f32> {
    // Paul Kellet (econômico)
    let (mut b0, mut b1, mut b2) = (0f32, 0f32, 0f32);
    (0..n)
        .map(|_| {
            let w = rng.gauss();
            b0 = 0.99765 * b0 + w * 0.0990460;
            b1 = 0.96300 * b1 + w * 0.2965164;
            b2 = 0.57000 * b2 + w * 1.0526913;
            b0 + b1 + b2 + w * 0.1848
        })
        .collect()
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
}

fn db(x: f64) -> f64 {
    10.0 * x.max(1e-20).log10()
}

/// Lê WAV mono 48 kHz (PCM16 ou float32).
fn read_wav(path: &str) -> Vec<f32> {
    let b = std::fs::read(path).unwrap_or_else(|e| panic!("{path}: {e}"));
    assert!(&b[0..4] == b"RIFF" && &b[8..12] == b"WAVE", "{path}: não é WAV");
    let mut i = 12;
    let (mut fmt, mut bits, mut ch, mut rate) = (0u16, 0u16, 0u16, 0u32);
    while i + 8 <= b.len() {
        let id = &b[i..i + 4];
        let len = u32::from_le_bytes(b[i + 4..i + 8].try_into().unwrap()) as usize;
        let body = &b[i + 8..(i + 8 + len).min(b.len())];
        if id == b"fmt " {
            fmt = u16::from_le_bytes([body[0], body[1]]);
            ch = u16::from_le_bytes([body[2], body[3]]);
            rate = u32::from_le_bytes(body[4..8].try_into().unwrap());
            bits = u16::from_le_bytes([body[14], body[15]]);
        } else if id == b"data" {
            assert!(ch == 1 && rate == 48_000, "{path}: precisa ser mono 48 kHz (tem {ch} canais, {rate} Hz)");
            return match (fmt, bits) {
                (1, 16) => body.as_chunks::<2>().0.iter().map(|c| i16::from_le_bytes(*c) as f32 / 32768.0).collect(),
                (3, 32) | (0xFFFE, 32) => body.as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes(*c)).collect(),
                _ => panic!("{path}: formato {fmt}/{bits} bits não suportado"),
            };
        }
        i += 8 + len + (len & 1);
    }
    panic!("{path}: sem dados");
}

/// Palavras (trechos de fala) de um sinal limpo: quadros acima de −50 dBFS, unidos se a pausa
/// for menor que 100 ms, com no mínimo 60 ms.
fn find_words(x: &[f32]) -> Vec<(usize, usize)> {
    let active: Vec<bool> = x.chunks(FRAME).map(|f| rms(f) > 10f32.powf(-50.0 / 20.0)).collect();
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut k = 0;
    while k < active.len() {
        if active[k] {
            let s = k;
            while k < active.len() && active[k] {
                k += 1;
            }
            match runs.last_mut() {
                Some(last) if s - last.1 < 10 => last.1 = k,
                _ => runs.push((s, k)),
            }
        } else {
            k += 1;
        }
    }
    runs.into_iter().filter(|r| r.1 - r.0 >= 6).map(|(a, b)| (a * FRAME, (b * FRAME).min(x.len()))).collect()
}

#[derive(Default, Clone, Copy)]
struct Metrics {
    onset_p10: f64,
    tail_p10: f64,
    drops: f64,
    segsnr: f64,
    nr: f64,
    flux: f64,
}

fn keep_db(y: &[f32], s: &[f32]) -> f64 {
    let ss: f64 = s.iter().map(|v| (*v as f64).powi(2)).sum();
    let ys: f64 = y.iter().zip(s).map(|(a, b)| *a as f64 * *b as f64).sum();
    20.0 * (ys / ss.max(1e-20)).max(1e-4).log10()
}

fn p10(mut v: Vec<f64>) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[v.len() / 10]
}

fn measure(clean: &[f32], noisy: &[f32], out: &[f32], words: &[(usize, usize)]) -> Metrics {
    let w50 = (0.05 * RATE) as usize;
    let (mut on, mut tl) = (Vec::new(), Vec::new());
    for &(a, b) in words {
        if b - a >= 2 * w50 {
            on.push(keep_db(&out[a..a + w50], &clean[a..a + w50]));
            tl.push(keep_db(&out[b - w50..b], &clean[b - w50..b]));
        }
    }
    let nf = clean.len() / FRAME;
    let fe = |x: &[f32], k: usize| x[k * FRAME..(k + 1) * FRAME].iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / FRAME as f64;
    let in_word = |k: usize| words.iter().any(|&(a, b)| k * FRAME >= a && (k + 1) * FRAME <= b);
    let (mut drops, mut loud, mut seg, mut nseg) = (0usize, 0usize, 0f64, 0usize);
    let (mut sil_y, mut sil_x, mut sil_db) = (0f64, 0f64, Vec::new());
    // máximo local (±250 ms) da fala limpa, para só contar quadros de voz forte
    let es: Vec<f64> = (0..nf).map(|k| fe(clean, k)).collect();
    for k in 0..nf {
        let ey = fe(out, k);
        if in_word(k) && es[k] > 1e-7 {
            let lo = k.saturating_sub(25);
            let hi = (k + 25).min(nf - 1);
            let local = es[lo..=hi].iter().cloned().fold(0.0, f64::max);
            if es[k] > local * 1e-3 {
                loud += 1;
                if db(ey / es[k]) < -6.0 {
                    drops += 1;
                }
            }
            let err: f64 = (k * FRAME..(k + 1) * FRAME).map(|i| ((clean[i] - out[i]) as f64).powi(2)).sum();
            let sig: f64 = es[k] * FRAME as f64;
            seg += db(sig / err.max(1e-20)).clamp(-10.0, 35.0);
            nseg += 1;
        } else if es[k] == 0.0 && k * FRAME > RATE as usize {
            sil_y += ey;
            sil_x += fe(noisy, k);
            sil_db.push(db(ey));
        }
    }
    let mean = sil_db.iter().sum::<f64>() / sil_db.len().max(1) as f64;
    let flux = (sil_db.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / sil_db.len().max(1) as f64).sqrt();
    Metrics {
        onset_p10: p10(on),
        tail_p10: p10(tl),
        drops: drops as f64 * 100.0 / loud.max(1) as f64,
        segsnr: seg / nseg.max(1) as f64,
        nr: db(sil_y / sil_x.max(1e-20)),
        flux,
    }
}

/// Passa o sinal pelo processador em quadros de 10 ms e compensa o atraso.
fn run(v: &mut Voice, x: &[f32], times: &mut Vec<f64>) -> Vec<f32> {
    let d = v.delay_samples();
    let mut y = Vec::with_capacity(x.len() + d + FRAME);
    let mut f = [0f32; FRAME];
    let mut k = 0;
    while y.len() < x.len() + d {
        for (i, s) in f.iter_mut().enumerate() {
            *s = *x.get(k * FRAME + i).unwrap_or(&0.0);
        }
        let t = Instant::now();
        v.process(&mut f);
        times.push(t.elapsed().as_secs_f64() * 1e6);
        y.extend_from_slice(&f);
        k += 1;
    }
    y[d..d + x.len()].to_vec()
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let arg = |k: &str| args.iter().position(|a| a == k).map(|i| args[i + 1].clone());
    let mut rng = Rng(0x5eed_b3a7_u64);

    type Words = Vec<(usize, usize)>;
    type Noises = Vec<(String, Vec<f32>)>;
    let (clean, words, noises): (Vec<f32>, Words, Noises) = match (arg("--clean"), arg("--noise")) {
        (Some(c), Some(n)) => {
            let clean = read_wav(&c);
            let mut nz = read_wav(&n);
            while nz.len() < clean.len() {
                nz.extend_from_within(..);
            }
            nz.truncate(clean.len());
            let r = rms(&nz);
            nz.iter_mut().for_each(|s| *s /= r);
            let words = find_words(&clean);
            (clean, words, vec![(n, nz)])
        }
        _ => {
            let (clean, words) = synth_speech(40.0, &mut rng);
            let n = clean.len();
            let noises = ["branco", "rosa", "ventilador", "teclado"].iter().map(|k| (k.to_string(), noise(k, n, &mut rng))).collect();
            (clean, words, noises)
        }
    };
    let act: f32 = words.iter().map(|&(a, b)| clean[a..b].iter().map(|v| v * v).sum::<f32>()).sum();
    let len: usize = words.iter().map(|&(a, b)| b - a).sum();
    let speech_rms = (act / len.max(1) as f32).sqrt();

    let preferred = Engine::preferred();
    println!("fala: {:.1} s, {} palavras; motor desta CPU: {}", clean.len() as f32 / RATE, words.len(), preferred.label());
    let mut variants: Vec<(String, Engine, NoiseMode)> = vec![("desligada".into(), preferred, NoiseMode::Off)];
    for engine in [Engine::DeepFilter, Engine::RNNoise] {
        for (name, m) in [("leve", NoiseMode::Soft), ("normal", NoiseMode::Normal), ("forte", NoiseMode::Strong)] {
            variants.push((format!("{} {name}", engine.label()), engine, m));
        }
    }
    println!("\n{:22} {:>10} {:>10} {:>8} {:>8} {:>8} {:>8} {:>10} {:>10}", "variante", "ataque p10", "cauda p10", "quedas %", "SNRseg", "ruído", "oscil.", "µs/quadro", "p99 µs");
    for (name, engine, mode) in variants {
        let mut sum = Metrics::default();
        let mut cases = 0.0;
        let mut times = Vec::new();
        for (_, nz) in &noises {
            for snr in [0.0f32, 10.0, 20.0] {
                let g = speech_rms / 10f32.powf(snr / 20.0);
                let noisy: Vec<f32> = clean.iter().zip(nz).map(|(s, n)| s + n * g).collect();
                let mut v = Voice::with_engine(mode, 48_000, FRAME, engine);
                let out = run(&mut v, &noisy, &mut times);
                let m = measure(&clean, &noisy, &out, &words);
                sum.onset_p10 += m.onset_p10;
                sum.tail_p10 += m.tail_p10;
                sum.drops += m.drops;
                sum.segsnr += m.segsnr;
                sum.nr += m.nr;
                sum.flux += m.flux;
                cases += 1.0;
            }
        }
        times.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let avg = times.iter().sum::<f64>() / times.len() as f64;
        let p99 = times[times.len() * 99 / 100];
        println!(
            "{:22} {:>10.1} {:>10.1} {:>8.1} {:>8.1} {:>8.1} {:>8.1} {:>10.1} {:>10.1}",
            name,
            sum.onset_p10 / cases,
            sum.tail_p10 / cases,
            sum.drops / cases,
            sum.segsnr / cases,
            sum.nr / cases,
            sum.flux / cases,
            avg,
            p99
        );
    }
}
