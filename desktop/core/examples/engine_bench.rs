//! Banco de medição do motor do PC: simula uma sessão inteira e mede CPU, acordadas de
//! threads, alocações e memória — para comparar versões do motor na mesma máquina.
//!
//! ```text
//! cargo run --release -p bezra-mic-core --example engine_bench -- [segundos por cenário] [opções]
//! ```
//!
//! Opções: `--detail` (CPU e acordadas por thread), `--no-noise` / `--noise-only` (pula / só faz
//! o teste isolado da redução de ruído), `--sem-pausa` (a placa nula não pausa sem sessão, como
//! antes da 1.4), `--device NOME` (usa o `AudioEngine` de verdade nessa saída; `--list-devices`).
//!
//! O celular simulado ([`FakePhone`]) roda num **processo filho** (este mesmo executável com
//! `--phone`): o custo dele (gerar o tom, codificar o H.264) não entra na conta. Neste processo
//! rodam só as peças do app do PC: descoberta, sessão (TCP de controle + UDP do áudio), jitter
//! buffer/reprodução com a redução de ruído, uma "placa de som" nula (thread que chama
//! [`Playout::render`] a cada 5 ms, como o callback do cpal com buffer de 5 ms) e, no cenário de
//! câmera, o canal de vídeo 720p30 decodificado com um consumidor como o da câmera virtual
//! (espera o quadro novo e converte para NV12).
//!
//! Por cenário: CPU do processo em % de um núcleo (getrusage), trocas de contexto voluntárias por
//! segundo (≈ acordadas de threads), alocações por segundo (alocador global contador), memória
//! residente e o detalhe por thread (/proc/self/task). Por fim, o tempo por quadro de 10 ms da
//! redução de ruído em cada modo (média e p99), fora da sessão.

use std::alloc::{GlobalAlloc, Layout, System};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read};
use std::net::SocketAddr;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

use bezra_mic_core::discovery::Discovery;
use bezra_mic_core::dsp::{Engine, NoiseMode, Voice, FRAME};
use bezra_mic_core::playout::{LatencyProfile, Playout, StreamFormat};
use bezra_mic_core::protocol::Transport;
use bezra_mic_core::session::{ConnectParams, MediaOptions, MediaSelection, Session, SessionEvent};
use bezra_mic_core::sim::{FakePhone, SimConfig};

// ---------------------------------------------------------------- alocador contador

struct Counting;
static ALLOCS: AtomicU64 = AtomicU64::new(0);
static ALLOC_BYTES: AtomicU64 = AtomicU64::new(0);
static LIVE: AtomicU64 = AtomicU64::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Relaxed);
        ALLOC_BYTES.fetch_add(l.size() as u64, Relaxed);
        LIVE.fetch_add(l.size() as u64, Relaxed);
        unsafe { System.alloc(l) }
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Relaxed);
        ALLOC_BYTES.fetch_add(l.size() as u64, Relaxed);
        LIVE.fetch_add(l.size() as u64, Relaxed);
        unsafe { System.alloc_zeroed(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        LIVE.fetch_sub(l.size() as u64, Relaxed);
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        ALLOCS.fetch_add(1, Relaxed);
        ALLOC_BYTES.fetch_add(n as u64, Relaxed);
        LIVE.fetch_add(n as u64, Relaxed);
        LIVE.fetch_sub(l.size() as u64, Relaxed);
        unsafe { System.realloc(p, l, n) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

// ---------------------------------------------------------------- medidas do processo

#[derive(Clone, Copy, Default)]
struct Usage {
    cpu_us: u64,
    vol_cs: u64,
    invol_cs: u64,
    allocs: u64,
    alloc_bytes: u64,
}

fn usage() -> Usage {
    // SAFETY: getrusage só escreve na estrutura passada.
    let mut ru: libc::rusage = unsafe { std::mem::zeroed() };
    unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut ru) };
    let us = |t: libc::timeval| t.tv_sec as u64 * 1_000_000 + t.tv_usec as u64;
    Usage {
        cpu_us: us(ru.ru_utime) + us(ru.ru_stime),
        vol_cs: ru.ru_nvcsw as u64,
        invol_cs: ru.ru_nivcsw as u64,
        allocs: ALLOCS.load(Relaxed),
        alloc_bytes: ALLOC_BYTES.load(Relaxed),
    }
}

fn status_kb(field: &str) -> u64 {
    let s = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    s.lines()
        .find(|l| l.starts_with(field))
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
}

/// Por thread: nome → (tempo de CPU em ns, trocas voluntárias).
fn threads() -> HashMap<u32, (String, u64, u64)> {
    let mut m = HashMap::new();
    let Ok(dir) = std::fs::read_dir("/proc/self/task") else { return m };
    for e in dir.flatten() {
        let Ok(tid) = e.file_name().to_string_lossy().parse::<u32>() else { continue };
        let p = e.path();
        let name = std::fs::read_to_string(p.join("comm")).unwrap_or_default().trim().to_string();
        let ns = std::fs::read_to_string(p.join("schedstat")).ok().and_then(|s| s.split_whitespace().next().and_then(|v| v.parse().ok())).unwrap_or(0);
        let st = std::fs::read_to_string(p.join("status")).unwrap_or_default();
        let vol = st
            .lines()
            .find(|l| l.starts_with("voluntary_ctxt_switches"))
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        m.insert(tid, (name, ns, vol));
    }
    m
}

struct Row {
    name: String,
    cpu: f64,
    wake: f64,
    allocs: f64,
    alloc_kb: f64,
    rss_mb: f64,
    heap_mb: f64,
}

fn measure(name: &str, secs: f64, detail: bool) -> Row {
    let (u0, t0, w0) = (usage(), threads(), Instant::now());
    thread::sleep(Duration::from_secs_f64(secs));
    let (u1, t1, dt) = (usage(), threads(), w0.elapsed().as_secs_f64());
    let row = Row {
        name: name.into(),
        cpu: (u1.cpu_us - u0.cpu_us) as f64 / 1e6 / dt * 100.0,
        wake: (u1.vol_cs - u0.vol_cs) as f64 / dt,
        allocs: (u1.allocs - u0.allocs) as f64 / dt,
        alloc_kb: (u1.alloc_bytes - u0.alloc_bytes) as f64 / 1024.0 / dt,
        rss_mb: status_kb("VmRSS") as f64 / 1024.0,
        heap_mb: LIVE.load(Relaxed) as f64 / 1048576.0,
    };
    let _ = u1.invol_cs;
    if detail {
        let mut per: HashMap<String, (f64, f64, usize)> = HashMap::new();
        for (tid, (n, ns, vol)) in &t1 {
            let (ns0, vol0) = t0.get(tid).map(|x| (x.1, x.2)).unwrap_or((0, 0));
            let e = per.entry(n.clone()).or_default();
            e.0 += (ns - ns0) as f64 / 1e9 / dt * 100.0;
            e.1 += (vol - vol0) as f64 / dt;
            e.2 += 1;
        }
        let mut v: Vec<_> = per.into_iter().collect();
        v.sort_by(|a, b| b.1 .0.total_cmp(&a.1 .0));
        for (n, (cpu, wk, k)) in v.iter().filter(|x| x.1 .0 > 0.005 || x.1 .1 > 0.5) {
            println!("      {n:<18} ×{k}  CPU {cpu:6.2} %  acordadas {wk:7.1}/s");
        }
    }
    row
}

// ---------------------------------------------------------------- placa de som nula

static PAUSE: AtomicBool = AtomicBool::new(true);

/// Chama `render` a cada 5 ms (240 quadros estéreo a 48 kHz), como o callback do cpal.
struct NullSink {
    stop: Arc<AtomicBool>,
    h: Option<thread::JoinHandle<()>>,
}

impl NullSink {
    fn start(p: Arc<Playout>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let s2 = stop.clone();
        let h = thread::Builder::new()
            .name("placa-nula".into())
            .spawn(move || {
                let mut buf = vec![0f32; 240 * 2];
                let mut next = Instant::now();
                let mut idle_since: Option<Instant> = None;
                while !s2.load(Relaxed) {
                    // imita a pausa do `AudioEngine`: sem sessão por 3 s, a placa para de chamar
                    // o callback (`--sem-pausa` mede como era antes)
                    if PAUSE.load(Relaxed) {
                        if p.stream_wanted() {
                            idle_since = None;
                        } else if idle_since.get_or_insert_with(Instant::now).elapsed() >= Duration::from_secs(3) {
                            thread::sleep(Duration::from_millis(100));
                            next = Instant::now();
                            continue;
                        }
                    }
                    p.render(&mut buf, 2, 48_000);
                    next += Duration::from_millis(5);
                    let now = Instant::now();
                    if next > now {
                        thread::sleep(next - now);
                    } else {
                        next = now;
                    }
                }
            })
            .unwrap();
        Self { stop, h: Some(h) }
    }
}

impl Drop for NullSink {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some(h) = self.h.take() {
            let _ = h.join();
        }
    }
}

// ---------------------------------------------------------------- celular no processo filho

fn phone_main() {
    let phone = FakePhone::start(SimConfig { discovery: false, video: true, ..Default::default() }).expect("celular simulado");
    println!("ADDR {} {}", phone.addr, phone.video_addr);
    // vive até o pai fechar a entrada
    let mut sink = Vec::new();
    let _ = std::io::stdin().read_to_end(&mut sink);
}

// ---------------------------------------------------------------- redução de ruído isolada

fn noise_frames(n: usize) -> Vec<[f32; FRAME]> {
    // voz grosseira (harmônicos com envelope de sílabas) + ruído rosa-ish: o custo da rede não
    // depende do conteúdo, só não pode ser silêncio digital
    let mut seed = 0x9E37_79B9u32;
    let mut lp = 0f32;
    (0..n)
        .map(|k| {
            let mut f = [0f32; FRAME];
            for (i, s) in f.iter_mut().enumerate() {
                let t = (k * FRAME + i) as f32 / 48_000.0;
                let env = (t * 3.0 * std::f32::consts::TAU).sin().max(0.0);
                let v: f32 = (1..8).map(|h| (t * 140.0 * h as f32 * std::f32::consts::TAU).sin() / h as f32).sum();
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                let w = seed as f32 / u32::MAX as f32 * 2.0 - 1.0;
                lp = 0.95 * lp + 0.05 * w;
                *s = 0.1 * env * v + 0.02 * w + 0.1 * lp;
            }
            f
        })
        .collect()
}

/// Como os quadros chegam entre uma chamada e outra.
#[derive(Clone, Copy, PartialEq)]
enum Pace {
    /// Um atrás do outro (pesos sempre no cache: o melhor caso).
    Back,
    /// A cada 10 ms, como na sessão de verdade.
    Real,
    /// Com 32 MB de outras memórias tocadas entre os quadros (cache frio: o pior caso).
    Cold,
}

fn bench_voice(engine: Engine, mode: NoiseMode, frames: &[[f32; FRAME]], silent: bool, pace: Pace) -> (f64, f64) {
    let mut v = Voice::with_engine(mode, 48_000, FRAME, engine);
    let mut t = Vec::with_capacity(frames.len());
    let mut junk = if pace == Pace::Cold { vec![1u8; 32 << 20] } else { Vec::new() };
    let mut next = Instant::now();
    for (k, f) in frames.iter().enumerate() {
        match pace {
            Pace::Back => {}
            Pace::Real => {
                next += Duration::from_millis(10);
                if let Some(d) = next.checked_duration_since(Instant::now()) {
                    thread::sleep(d);
                }
            }
            Pace::Cold => {
                for c in junk.chunks_mut(64) {
                    c[0] = c[0].wrapping_add(k as u8);
                }
                std::hint::black_box(&junk);
            }
        }
        let mut buf = if silent { [0.0; FRAME] } else { *f };
        let a = Instant::now();
        v.process(&mut buf);
        t.push(a.elapsed().as_secs_f64() * 1e6);
        std::hint::black_box(&buf);
    }
    let t = &mut t[100..];
    t.sort_by(f64::total_cmp);
    (t.iter().sum::<f64>() / t.len() as f64, t[(t.len() as f64 * 0.99) as usize])
}

// ---------------------------------------------------------------- principal

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "--phone") {
        return phone_main();
    }
    let secs: f64 = args.first().and_then(|s| s.parse().ok()).unwrap_or(10.0);
    let only_noise = args.iter().any(|a| a == "--noise-only");
    let detail = args.iter().any(|a| a == "--detail");
    // `--device NOME`: usa o motor de saída de verdade (cpal) nessa placa em vez da placa nula
    let device = args.iter().position(|a| a == "--device").and_then(|i| args.get(i + 1)).cloned();
    if args.iter().any(|a| a == "--list-devices") {
        println!("{:?}", bezra_mic_core::output::output_device_names());
        return;
    }

    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let skip_noise = args.iter().any(|a| a == "--no-noise");
    PAUSE.store(!args.iter().any(|a| a == "--sem-pausa"), Relaxed);
    if !skip_noise {
        bench_noise();
    }
    if only_noise {
        return;
    }
    session_bench(secs, detail, device);
}

fn bench_noise() {
    println!("== redução de ruído, µs por quadro de 10 ms (média / p99)");
    println!("  {:<13} {:<7} {:>17} {:>17} {:>17}", "motor", "modo", "seguidos", "a cada 10 ms", "cache frio");
    let frames = noise_frames(1500);
    for engine in [Engine::DeepFilter, Engine::RNNoise] {
        if engine == Engine::DeepFilter && Engine::preferred() != Engine::DeepFilter {
            println!("  {:<13} (CPU sem AVX2: o app usa o RNNoise)", engine.label());
        }
        let row = |mode: NoiseMode, silent: bool, note: &str| {
            let cols: Vec<String> = [Pace::Back, Pace::Real, Pace::Cold]
                .iter()
                .map(|&p| {
                    let (avg, p99) = bench_voice(engine, mode, &frames, silent, p);
                    format!("{avg:7.1} / {p99:7.1}")
                })
                .collect();
            println!("  {:<13} {:<7} {:>17} {:>17} {:>17} {note}", engine.label(), mode.name(), cols[0], cols[1], cols[2]);
        };
        for mode in [NoiseMode::Off, NoiseMode::Soft, NoiseMode::Normal, NoiseMode::Strong] {
            row(mode, false, "");
        }
        row(NoiseMode::Normal, true, "(silêncio digital)");
    }
}

fn session_bench(secs: f64, detail: bool, device: Option<String>) {

    let exe = std::env::current_exe().unwrap();
    let mut child = Command::new(exe).arg("--phone").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().expect("processo do celular");
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
    let mut it = line.split_whitespace().skip(1);
    let addr: SocketAddr = it.next().unwrap().parse().unwrap();
    let video_addr: SocketAddr = it.next().unwrap().parse().unwrap();

    let fmt = StreamFormat { sample_rate: 48_000, frame_samples: FRAME };
    let playout = Arc::new(Playout::new(fmt, LatencyProfile::Balanced));
    let mut rows = Vec::new();

    println!("\n== sessão simulada ({secs:.0} s por cenário; CPU em % de um núcleo)");
    let base = measure("vazio (só o banco)", 1.0, false);
    let disc = Discovery::start().expect("descoberta");
    let (sink, engine) = match &device {
        Some(d) => {
            let e = bezra_mic_core::output::AudioEngine::start(playout.clone());
            e.set_main(Some(d.clone()));
            thread::sleep(Duration::from_millis(500));
            println!("  saída: {:?}", e.status.lock());
            // a placa pausa sozinha depois de alguns segundos sem sessão
            thread::sleep(Duration::from_secs(4));
            (None, Some(e))
        }
        None => (Some(NullSink::start(playout.clone())), None),
    };
    thread::sleep(Duration::from_millis(3500));
    println!("  ocioso");
    rows.push(measure("ocioso (descoberta + placa)", secs, detail));

    let (tx, rx) = mpsc::channel();
    let (mtx, _mrx) = mpsc::channel();
    let hub = bezra_mic_core::video::VideoHub::new();
    let params = ConnectParams { addr, pin: "123456".into(), transport: Transport::Udp, client_name: "banco".into() };
    let mo = MediaOptions { events: Some(mtx), video_addr: Some(video_addr), selection: Some(MediaSelection::audio_only()), hub: Some(hub.clone()), ..Default::default() };
    let session = Session::start_with_media(params, playout.clone(), tx, mo);
    loop {
        match rx.recv_timeout(Duration::from_secs(5)).expect("conectar") {
            SessionEvent::Connected(_) => break,
            SessionEvent::Disconnected { reason, .. } => panic!("{reason}"),
            SessionEvent::AuthFailed { reason, .. } => panic!("{reason:?}"),
            _ => {}
        }
    }
    for mode in [NoiseMode::Off, NoiseMode::Soft, NoiseMode::Normal, NoiseMode::Strong] {
        playout.set_noise(mode);
        thread::sleep(Duration::from_millis(1500));
        println!("  áudio, ruído {}", mode.name());
        rows.push(measure(&format!("áudio, ruído {}", mode.name()), secs, detail));
    }

    // câmera 720p30 decodificada + consumidor tipo câmera virtual (NV12)
    playout.set_noise(NoiseMode::Normal);
    let vstop = Arc::new(AtomicBool::new(false));
    let consumer = {
        let (hub, vstop) = (hub.clone(), vstop.clone());
        thread::Builder::new()
            .name("cam-virtual".into())
            .spawn(move || {
                let mut last = 0;
                let mut nv12 = Vec::new();
                while !vstop.load(Relaxed) {
                    if let Some(f) = hub.wait_newer(&mut last, Duration::from_millis(100)) {
                        nv12.resize(f.yuv420_len(), 0);
                        f.write_nv12_packed(&mut nv12);
                    }
                }
            })
            .unwrap()
    };
    let sel = MediaSelection { video: true, width: 1280, height: 720, fps: 30, ..MediaSelection::audio_only() };
    session.set_media(sel).expect("vídeo");
    let t = Instant::now();
    while hub.stats.snapshot().frames_delivered < 30 && t.elapsed() < Duration::from_secs(10) {
        thread::sleep(Duration::from_millis(100));
    }
    thread::sleep(Duration::from_secs(1));
    println!("  áudio (normal) + câmera 720p30");
    rows.push(measure("áudio normal + câmera 720p30", secs, detail));
    let vs = hub.stats.snapshot();
    vstop.store(true, Relaxed);
    let _ = consumer.join();
    session.stop();
    drop(sink);
    drop(engine);
    drop(disc);
    drop(child.stdin.take());
    let _ = child.wait();

    println!("\n  {:<30} {:>8} {:>11} {:>10} {:>10} {:>8} {:>8}", "cenário", "CPU %", "acordadas/s", "aloc/s", "KB/s", "RSS MB", "heap MB");
    for r in std::iter::once(&base).chain(&rows) {
        println!(
            "  {:<30} {:>8.2} {:>11.0} {:>10.0} {:>10.1} {:>8.1} {:>8.1}",
            r.name, r.cpu, r.wake, r.allocs, r.alloc_kb, r.rss_mb, r.heap_mb
        );
    }
    println!("  vídeo: {:.0} fps entregues, decodificação {:.2} ms (média)", vs.fps_out, vs.decode_ms_avg);
}
