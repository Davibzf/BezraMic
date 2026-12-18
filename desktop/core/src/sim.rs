//! Celular simulado: implementa o lado servidor do protocolo (o mesmo que o app Android)
//! gerando um tom e, com `CAP_VIDEO`, uma câmera sintética em H.264 (padrão em movimento com o
//! instante de captura gravado na imagem). Usado nos testes ponta a ponta e pelo exemplo
//! `fake_phone` para testar o app desktop sem um celular por perto.

use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use crate::auth;
use crate::protocol::*;

pub struct SimConfig {
    pub pin: String,
    pub port: u16,
    pub name: String,
    pub tone_hz: f32,
    /// Fração de pacotes UDP descartados de propósito (0.0–1.0).
    pub loss: f32,
    pub redundancy: bool,
    pub discovery: bool,
    /// Simula falha no microfone: manda BYE(MIC_ERROR) depois desse tempo.
    pub mic_error_after: Option<Duration>,
    /// Anuncia `CAP_VIDEO` e serve o canal de vídeo (`false` = app antigo, 1.2 ou anterior).
    pub video: bool,
    /// Porta do canal de vídeo (0 = qualquer livre; o app real usa [`VIDEO_PORT`]).
    pub video_port: u16,
    pub cameras: Vec<CameraInfo>,
    /// Rotação informada no `VIDEO_CONFIG` (celular em pé com câmera traseira: 90).
    pub rotation: u16,
    /// `versão` enviada no HELLO (o app real manda [`PROTO_VERSION`]).
    pub hello_version: u16,
    /// Bits extras de `HELLO.flags` (ex.: `CAP_SECURE`, `REQUIRE_SECURE`).
    pub extra_hello_flags: u16,
}

/// Câmeras do simulador: traseira (com lanterna) e frontal.
pub fn default_cameras() -> Vec<CameraInfo> {
    let sz = |width, height, max_fps| CameraSize { width, height, max_fps };
    vec![
        CameraInfo {
            id: "0".into(),
            facing: CameraFacing::Back,
            label: "Traseira · simulada".into(),
            torch: true,
            sizes: vec![sz(1920, 1080, 30), sz(1280, 720, 30), sz(640, 360, 30), sz(320, 240, 30)],
        },
        CameraInfo {
            id: "1".into(),
            facing: CameraFacing::Front,
            label: "Frontal · simulada".into(),
            torch: false,
            sizes: vec![sz(1280, 720, 30), sz(640, 480, 30), sz(320, 240, 30)],
        },
    ]
}

impl Default for SimConfig {
    fn default() -> Self {
        Self {
            pin: "123456".into(),
            port: 0,
            name: "Celular simulado".into(),
            tone_hz: 440.0,
            loss: 0.0,
            redundancy: true,
            discovery: false,
            mic_error_after: None,
            video: true,
            video_port: 0,
            cameras: default_cameras(),
            rotation: 0,
            hello_version: PROTO_VERSION,
            extra_hello_flags: 0,
        }
    }
}

/// Contadores do lado "celular" (verificados pelos testes).
#[derive(Default)]
pub struct SimCounters {
    pub media_sets: AtomicU64,
    pub media_queries: AtomicU64,
    pub keyframe_requests: AtomicU64,
    pub clock_requests: AtomicU64,
    /// Canais de vídeo aceitos (com `mac_v` válido).
    pub video_channels: AtomicU64,
    /// Canais de vídeo recusados (`mac_v` errado, sessão inexistente, lixo).
    pub video_auth_failures: AtomicU64,
    pub video_frames_sent: AtomicU64,
    pub video_keyframes_sent: AtomicU64,
    pub video_configs_sent: AtomicU64,
    /// Mensagens de mídia recebidas por um celular sem `CAP_VIDEO` (nunca deveria acontecer).
    pub unexpected_msgs: AtomicU64,
}

pub struct FakePhone {
    pub addr: SocketAddr,
    /// Canal de vídeo (só com `SimConfig::video`).
    pub video_addr: SocketAddr,
    pub frames_sent: Arc<AtomicU64>,
    pub auth_failures: Arc<AtomicU64>,
    pub counters: Arc<SimCounters>,
    shared: Arc<VideoShared>,
    stop: Arc<AtomicBool>,
    handles: Vec<JoinHandle<()>>,
}

const N: usize = 480;
const RATE: u32 = 48_000;
/// O relógio do "celular" fica deslocado do relógio do PC (como num aparelho de verdade): a
/// estimativa por `CLOCK` precisa descobrir isso.
const PHONE_CLOCK_BASE_US: u64 = 7_777_000_000;

/// Sessão ativa (para conferir o `mac_v` do canal de vídeo).
#[derive(Clone, Copy)]
struct Active {
    session_id: u32,
    nonce_cel: [u8; NONCE_LEN],
    nonce_pc: [u8; NONCE_LEN],
}

#[derive(Default)]
struct VideoShared {
    active: Mutex<Option<Active>>,
    channel: Mutex<Option<TcpStream>>,
    /// Incrementado a cada canal novo aceito.
    channel_gen: AtomicU64,
}

impl FakePhone {
    pub fn start(cfg: SimConfig) -> std::io::Result<FakePhone> {
        let listener = TcpListener::bind(("0.0.0.0", cfg.port))?;
        let port = listener.local_addr()?.port();
        let udp = UdpSocket::bind(("0.0.0.0", port))?;
        udp.set_nonblocking(true)?;
        listener.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let frames_sent = Arc::new(AtomicU64::new(0));
        let auth_failures = Arc::new(AtomicU64::new(0));
        let counters = Arc::new(SimCounters::default());
        let shared = Arc::new(VideoShared::default());
        let cfg = Arc::new(cfg);
        let device_id: [u8; DEVICE_ID_LEN] = rand::random();
        let mut handles = Vec::new();
        let phone_epoch = Instant::now();

        let mut video_port = 0;
        if cfg.video {
            let vl = TcpListener::bind(("0.0.0.0", cfg.video_port))?;
            video_port = vl.local_addr()?.port();
            vl.set_nonblocking(true)?;
            let (stop, shared, counters, cfg) = (stop.clone(), shared.clone(), counters.clone(), cfg.clone());
            handles.push(thread::spawn(move || video_accept_loop(&vl, &stop, &shared, &counters, &cfg.pin)));
        }

        if cfg.discovery {
            let (stop, cfg) = (stop.clone(), cfg.clone());
            handles.push(thread::spawn(move || {
                let Ok(s) = UdpSocket::bind(("0.0.0.0", DISCOVERY_PORT)) else { return };
                s.set_read_timeout(Some(Duration::from_millis(200))).ok();
                let mut b = [0u8; 64];
                while !stop.load(Relaxed) {
                    if let Ok((n, from)) = s.recv_from(&mut b) {
                        if n >= 4 && &b[..4] == DISCOVER_QUERY {
                            let r = build_discovery_reply(&DiscoveryReply {
                                version: PROTO_VERSION,
                                tcp_port: port,
                                busy: false,
                                cap_video: cfg.video,
                                device_id,
                                name: cfg.name.clone(),
                            });
                            let _ = s.send_to(&r, from);
                        }
                    }
                }
            }));
        }

        {
            let (stop, frames_sent, auth_failures, cfg, counters, shared) =
                (stop.clone(), frames_sent.clone(), auth_failures.clone(), cfg.clone(), counters.clone(), shared.clone());
            handles.push(thread::spawn(move || {
                while !stop.load(Relaxed) {
                    match listener.accept() {
                        Ok((tcp, _)) => {
                            let ctx = ServeCtx { cfg: &cfg, device_id, stop: &stop, frames_sent: &frames_sent, auth_failures: &auth_failures, counters: &counters, shared: &shared, phone_epoch };
                            let _ = serve(tcp, &udp, &ctx);
                            // sessão acabou: o canal de vídeo dela não vale mais
                            *shared.active.lock() = None;
                            if let Some(c) = shared.channel.lock().take() {
                                let _ = c.shutdown(Shutdown::Both);
                            }
                        }
                        Err(e) if e.kind() == ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(20)),
                        Err(_) => break,
                    }
                }
            }));
        }
        Ok(FakePhone {
            addr: SocketAddr::from(([127, 0, 0, 1], port)),
            video_addr: SocketAddr::from(([127, 0, 0, 1], video_port)),
            frames_sent,
            auth_failures,
            counters,
            shared,
            stop,
            handles,
        })
    }

    /// Derruba o canal de vídeo atual (simula Wi-Fi piscando); o PC deve reconectar.
    pub fn drop_video_channel(&self) {
        if let Some(c) = self.shared.channel.lock().take() {
            let _ = c.shutdown(Shutdown::Both);
        }
    }
}

impl Drop for FakePhone {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        self.drop_video_channel();
        for h in self.handles.drain(..) {
            let _ = h.join();
        }
    }
}

fn video_accept_loop(l: &TcpListener, stop: &Arc<AtomicBool>, shared: &Arc<VideoShared>, counters: &Arc<SimCounters>, pin: &str) {
    while !stop.load(Relaxed) {
        match l.accept() {
            Ok((tcp, _)) => {
                let (shared, counters, pin) = (shared.clone(), counters.clone(), pin.to_string());
                // o hello é lido fora do laço de accept: um cliente lento não segura os outros
                thread::spawn(move || {
                    let _ = tcp.set_nonblocking(false);
                    let _ = tcp.set_read_timeout(Some(Duration::from_secs(5)));
                    let mut h = [0u8; VIDEO_HELLO_LEN];
                    let mut tcp = tcp;
                    let ok = tcp.read_exact(&mut h).is_ok()
                        && match (parse_video_hello(&h), *shared.active.lock()) {
                            (Some((sid, mac)), Some(a)) => sid == a.session_id && auth::verify_video(&pin, &a.nonce_cel, &a.nonce_pc, sid, &mac),
                            _ => false,
                        };
                    if !ok {
                        // como o app: fecha sem responder
                        counters.video_auth_failures.fetch_add(1, Relaxed);
                        let _ = tcp.shutdown(Shutdown::Both);
                        return;
                    }
                    let _ = tcp.set_nodelay(true);
                    let _ = tcp.set_write_timeout(Some(Duration::from_secs(2)));
                    // um canal novo da mesma sessão substitui o anterior
                    if let Some(old) = shared.channel.lock().replace(tcp) {
                        let _ = old.shutdown(Shutdown::Both);
                    }
                    shared.channel_gen.fetch_add(1, Relaxed);
                    counters.video_channels.fetch_add(1, Relaxed);
                });
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(10)),
            Err(_) => break,
        }
    }
}

struct ServeCtx<'a> {
    cfg: &'a SimConfig,
    device_id: [u8; DEVICE_ID_LEN],
    stop: &'a AtomicBool,
    frames_sent: &'a AtomicU64,
    auth_failures: &'a AtomicU64,
    counters: &'a Arc<SimCounters>,
    shared: &'a Arc<VideoShared>,
    phone_epoch: Instant,
}

fn phone_now_us(epoch: Instant) -> u64 {
    PHONE_CLOCK_BASE_US + epoch.elapsed().as_micros() as u64
}

/// O que o PC pediu por `MEDIA_SET` (lido pela thread da câmera).
#[derive(Clone, PartialEq)]
struct SimMedia {
    video: bool,
    cam: usize,
    width: u16,
    height: u16,
    fps: u8,
    kbps: u16,
}

/// Tamanho suportado mais próximo do pedido e fps limitado ao máximo do tamanho.
fn pick_size(cam: &CameraInfo, w: u16, h: u16, fps: u8) -> (u16, u16, u8) {
    let best = cam
        .sizes
        .iter()
        .min_by_key(|s| (s.width as i32 - w as i32).abs() + (s.height as i32 - h as i32).abs())
        .copied()
        .unwrap_or(CameraSize { width: 640, height: 360, max_fps: 30 });
    let fps = if fps == 0 { best.max_fps } else { fps.min(best.max_fps).max(1) };
    (best.width, best.height, fps)
}

fn serve(mut tcp: TcpStream, udp: &UdpSocket, ctx: &ServeCtx<'_>) -> Result<(), ProtoError> {
    let cfg = ctx.cfg;
    tcp.set_nonblocking(false)?;
    tcp.set_nodelay(true)?;
    tcp.set_read_timeout(Some(Duration::from_secs(5)))?;
    let nonce_s = auth::random_nonce();
    let flags = if cfg.video { hello_flags::CAP_VIDEO } else { 0 } | cfg.extra_hello_flags;
    write_msg(&mut tcp, &Message::Hello(Hello { version: cfg.hello_version, flags, device_id: ctx.device_id, nonce: nonce_s, name: cfg.name.clone() }))?;
    let mut buf = Vec::new();
    let a = match Message::decode(read_frame(&mut tcp, &mut buf)?)? {
        Message::Auth(a) => a,
        _ => return Err(ProtoError::Malformed),
    };
    if !auth::verify_client(&cfg.pin, &nonce_s, &a.nonce, &a.mac) {
        ctx.auth_failures.fetch_add(1, Relaxed);
        write_msg(&mut tcp, &Message::AuthFail { reason: FailReason::BadPin, retry_after_ms: 0 })?;
        return Ok(());
    }
    let session_id: u32 = rand::random();
    // a sessão vale para o canal de vídeo antes do AUTH_OK: o PC pode abrir o canal assim que
    // o recebe
    if cfg.video {
        *ctx.shared.active.lock() = Some(Active { session_id, nonce_cel: nonce_s, nonce_pc: a.nonce });
    }
    write_msg(
        &mut tcp,
        &Message::AuthOk(AuthOk {
            mac: auth::server_mac(&cfg.pin, &a.nonce, &nonce_s),
            session_id,
            sample_rate: RATE,
            channels: 1,
            frame_samples: N as u16,
            codec: Codec::Pcm16,
            flags: cfg.redundancy as u8,
        }),
    )?;
    write_msg(&mut tcp, &Message::State(PhoneState { muted: false, battery: 80, source: 0 }))?;
    tcp.set_read_timeout(Some(Duration::from_millis(1)))?;

    // câmera: thread própria durante a sessão
    let media = Arc::new(Mutex::new(SimMedia { video: false, cam: 0, width: 640, height: 360, fps: 30, kbps: 0 }));
    let keyframe_req = Arc::new(AtomicBool::new(false));
    let session_stop = Arc::new(AtomicBool::new(false));
    let mut cam_thread = None;
    if cfg.video {
        let (media, kf, st, shared, counters) = (media.clone(), keyframe_req.clone(), session_stop.clone(), ctx.shared.clone(), ctx.counters.clone());
        let (cams, rotation, epoch) = (cfg.cameras.clone(), cfg.rotation, ctx.phone_epoch);
        cam_thread = Some(thread::spawn(move || camera_loop(&media, &kf, &st, &shared, &counters, &cams, rotation, epoch)));
    }
    let res = serve_loop(&mut tcp, udp, ctx, &a, session_id, &mut buf, &media, &keyframe_req);
    session_stop.store(true, Relaxed);
    if let Some(h) = cam_thread {
        let _ = h.join();
    }
    res
}

#[allow(clippy::too_many_arguments)]
fn serve_loop(
    tcp: &mut TcpStream,
    udp: &UdpSocket,
    ctx: &ServeCtx<'_>,
    a: &Auth,
    session_id: u32,
    buf: &mut Vec<u8>,
    media: &Mutex<SimMedia>,
    keyframe_req: &AtomicBool,
) -> Result<(), ProtoError> {
    let cfg = ctx.cfg;
    let mut udp_peer: Option<SocketAddr> = None;
    let mut muted = false;
    let mut audio_on = true;
    let start = Instant::now();
    let mut seq: u32 = 0;
    let mut prev = vec![0u8; N * 2];
    let mut cur = vec![0u8; N * 2];
    let mut pkt = Vec::with_capacity(2048);
    let mut ub = [0u8; 64];
    let mut rng_state: u32 = 0x1234_5678;
    let cfg_mic_error = cfg.mic_error_after;
    loop {
        if ctx.stop.load(Relaxed) {
            return Ok(());
        }
        if cfg_mic_error.is_some_and(|d| start.elapsed() >= d) {
            write_msg(tcp, &Message::Bye(crate::protocol::bye::MIC_ERROR))?;
            return Ok(());
        }
        // controle
        match read_frame(tcp, buf) {
            Ok(f) => {
                let kind = f[0];
                if !cfg.video && (msg::MEDIA_QUERY..=msg::CLOCK_REPLY).contains(&kind) {
                    // app antigo: tipo desconhecido, ignorado (e contado: o PC não devia mandar)
                    ctx.counters.unexpected_msgs.fetch_add(1, Relaxed);
                    continue;
                }
                match Message::decode(f)? {
                    Message::Ping(t) => write_msg(tcp, &Message::Pong(t))?,
                    Message::SetMute(m) => {
                        muted = m;
                        write_msg(tcp, &Message::State(PhoneState { muted, battery: 80, source: 0 }))?;
                    }
                    Message::Bye(_) => return Ok(()),
                    Message::Clock(t) => {
                        ctx.counters.clock_requests.fetch_add(1, Relaxed);
                        write_msg(tcp, &Message::ClockReply { t_pc: t, t_cel: phone_now_us(ctx.phone_epoch) })?;
                    }
                    Message::MediaQuery => {
                        ctx.counters.media_queries.fetch_add(1, Relaxed);
                        write_msg(tcp, &Message::MediaCaps(MediaCaps { permission: true, available: true, cameras: cfg.cameras.clone() }))?;
                    }
                    Message::Keyframe => {
                        ctx.counters.keyframe_requests.fetch_add(1, Relaxed);
                        keyframe_req.store(true, Relaxed);
                    }
                    Message::MediaSet(m) => {
                        ctx.counters.media_sets.fetch_add(1, Relaxed);
                        audio_on = m.audio;
                        let cam = cfg.cameras.iter().position(|c| c.id == m.camera_id).unwrap_or(0);
                        let status = match cfg.cameras.get(cam) {
                            Some(c) if m.video => {
                                let (w, h, fps) = pick_size(c, m.width, m.height, m.fps);
                                *media.lock() = SimMedia { video: true, cam, width: w, height: h, fps, kbps: m.kbps };
                                VideoStatus { state: VideoState::Streaming, camera_id: c.id.clone(), width: w, height: h, fps, message: String::new() }
                            }
                            _ => {
                                media.lock().video = false;
                                let state = if m.video { VideoState::Error } else { VideoState::Off };
                                VideoStatus { state, camera_id: m.camera_id.clone(), width: 0, height: 0, fps: 0, message: String::new() }
                            }
                        };
                        write_msg(tcp, &Message::VideoStatus(status))?;
                    }
                    _ => {}
                }
            }
            Err(ProtoError::Io(e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(e) => return Err(e),
        }
        if a.transport == Transport::Udp {
            if let Ok((n, from)) = udp.recv_from(&mut ub) {
                if n == 8 && &ub[..4] == PUNCH_MAGIC && u32::from_le_bytes(ub[4..8].try_into().unwrap()) == session_id {
                    udp_peer = Some(from);
                }
            }
        }
        // relógio de amostras: envia todos os quadros "devidos"
        let silent = muted || !audio_on;
        let due = (start.elapsed().as_secs_f64() * RATE as f64 / N as f64) as u32;
        while seq < due {
            for i in 0..N {
                let t = (seq as usize * N + i) as f32 / RATE as f32;
                let s = ((t * cfg.tone_hz * std::f32::consts::TAU).sin() * 12000.0) as i16;
                cur[i * 2..i * 2 + 2].copy_from_slice(&s.to_le_bytes());
            }
            pkt.clear();
            let prev_opt = if cfg.redundancy && seq > 0 { Some(if silent { None } else { Some(&prev[..]) }) } else { None };
            match a.transport {
                Transport::Udp => {
                    if let Some(peer) = udp_peer {
                        pkt.extend_from_slice(&session_id.to_le_bytes());
                        build_audio(&mut pkt, seq, if silent { None } else { Some(&cur) }, prev_opt);
                        rng_state ^= rng_state << 13;
                        rng_state ^= rng_state >> 17;
                        rng_state ^= rng_state << 5;
                        let drop = (rng_state as f32 / u32::MAX as f32) < cfg.loss;
                        if !drop {
                            let _ = udp.send_to(&pkt, peer);
                        }
                    }
                }
                Transport::Tcp => {
                    build_audio(&mut pkt, seq, if silent { None } else { Some(&cur) }, None);
                    tcp.write_all(&Message::Audio(std::mem::take(&mut pkt)).encode())?;
                }
            }
            std::mem::swap(&mut prev, &mut cur);
            seq += 1;
            ctx.frames_sent.fetch_add(1, Relaxed);
        }
        thread::sleep(Duration::from_millis(2));
    }
}

#[allow(clippy::too_many_arguments)]
fn camera_loop(
    media: &Mutex<SimMedia>,
    keyframe_req: &AtomicBool,
    stop: &AtomicBool,
    shared: &VideoShared,
    counters: &SimCounters,
    cams: &[CameraInfo],
    rotation: u16,
    epoch: Instant,
) {
    let mut cur: Option<SimMedia> = None;
    let mut cam: Option<SyntheticCamera> = None;
    let mut seq: u32 = 0;
    let mut last_gen = shared.channel_gen.load(Relaxed);
    let mut config_pending = true;
    let mut next_at = Instant::now();
    let mut au = Vec::with_capacity(256 * 1024);
    let mut pkt = Vec::with_capacity(256 * 1024);
    while !stop.load(Relaxed) {
        let want = media.lock().clone();
        if !want.video {
            cam = None;
            cur = None;
            thread::sleep(Duration::from_millis(10));
            continue;
        }
        if cur.as_ref() != Some(&want) {
            // codificador novo (troca de câmera, tamanho ou fps)
            let kbps = if want.kbps == 0 { None } else { Some(want.kbps as u32) };
            match SyntheticCamera::new(want.width as usize, want.height as usize, want.fps as u32, kbps) {
                Ok(mut c) => {
                    c.label = cams.get(want.cam).map(|c| c.id.clone()).unwrap_or_default();
                    c.hue = want.cam as u8;
                    cam = Some(c);
                }
                Err(e) => {
                    log::error!("simulador: codificador falhou: {e}");
                    thread::sleep(Duration::from_millis(100));
                    continue;
                }
            }
            cur = Some(want.clone());
            config_pending = true;
            next_at = Instant::now();
        }
        let gen = shared.channel_gen.load(Relaxed);
        if gen != last_gen {
            last_gen = gen;
            config_pending = true;
        }
        let Some(c) = cam.as_mut() else { continue };
        let now = Instant::now();
        if now < next_at {
            thread::sleep((next_at - now).min(Duration::from_millis(5)));
            continue;
        }
        let period = Duration::from_secs_f64(1.0 / want.fps.max(1) as f64);
        next_at += period;
        if next_at < Instant::now() {
            next_at = Instant::now() + period; // atrasou muito: não tenta recuperar quadros
        }
        if shared.channel.lock().is_none() {
            config_pending = true;
            continue;
        }
        if config_pending || keyframe_req.swap(false, Relaxed) {
            c.force_keyframe();
        }
        let ts = phone_now_us(epoch);
        let key = match c.next_frame(ts, &mut au) {
            Ok(k) => k,
            Err(e) => {
                log::error!("simulador: falha ao codificar: {e}");
                continue;
            }
        };
        if au.is_empty() {
            continue;
        }
        let mut ch = shared.channel.lock();
        let Some(sock) = ch.as_mut() else { continue };
        let mut ok = true;
        if config_pending {
            if !key {
                continue;
            }
            let face_mirror = cams.get(want.cam).is_some_and(|c| c.facing == CameraFacing::Front);
            let cfg = VideoConfig {
                codec: VIDEO_CODEC_H264,
                width: want.width,
                height: want.height,
                rotation,
                mirror: face_mirror,
                fps: want.fps,
                sps_pps: extract_sps_pps(&au),
            };
            ok = sock.write_all(&build_video_config(&cfg)).is_ok();
            if ok {
                counters.video_configs_sent.fetch_add(1, Relaxed);
                config_pending = false;
            }
        }
        if ok {
            build_video_frame(&mut pkt, seq, ts, key, &au);
            ok = sock.write_all(&pkt).is_ok();
        }
        if ok {
            seq = seq.wrapping_add(1);
            counters.video_frames_sent.fetch_add(1, Relaxed);
            if key {
                counters.video_keyframes_sent.fetch_add(1, Relaxed);
            }
        } else if let Some(s) = ch.take() {
            let _ = s.shutdown(Shutdown::Both);
        }
    }
}

// ---------------------------------------------------------------- câmera sintética

/// Planos I420 próprios (o `YUVBuffer` do openh264 não dá acesso de escrita).
struct Planes {
    w: usize,
    h: usize,
    y: Vec<u8>,
    u: Vec<u8>,
    v: Vec<u8>,
}

impl openh264::formats::YUVSource for Planes {
    fn dimensions(&self) -> (usize, usize) {
        (self.w, self.h)
    }
    fn strides(&self) -> (usize, usize, usize) {
        (self.w, self.w / 2, self.w / 2)
    }
    fn y(&self) -> &[u8] {
        &self.y
    }
    fn u(&self) -> &[u8] {
        &self.u
    }
    fn v(&self) -> &[u8] {
        &self.v
    }
}

/// Fonte 3×5 dos dígitos 0–9 (bits da esquerda para a direita, linha a linha).
const DIGITS: [[u8; 5]; 10] = [
    [7, 5, 5, 5, 7],
    [2, 6, 2, 2, 7],
    [7, 1, 7, 4, 7],
    [7, 1, 7, 1, 7],
    [5, 5, 7, 1, 1],
    [7, 4, 7, 1, 7],
    [7, 4, 7, 5, 7],
    [7, 1, 1, 1, 1],
    [7, 5, 7, 5, 7],
    [7, 5, 7, 1, 7],
];

/// Câmera sintética: padrão em movimento + instante de captura (ms) gravado na imagem,
/// codificado em H.264 Constrained Baseline pelo OpenH264 (como o celular faria).
pub struct SyntheticCamera {
    enc: openh264::encoder::Encoder,
    planes: Planes,
    frame_no: u64,
    /// Texto (dígitos) desenhado abaixo do relógio — o id da câmera.
    pub label: String,
    /// Muda as cores (distinguir câmeras).
    pub hue: u8,
}

impl SyntheticCamera {
    /// `w`/`h` pares. `kbps = None`: automático (~0,1 bit por pixel).
    pub fn new(w: usize, h: usize, fps: u32, kbps: Option<u32>) -> Result<Self, String> {
        use openh264::encoder::{BitRate, Complexity, Encoder, EncoderConfig, FrameRate, IntraFramePeriod, Profile, RateControlMode, UsageType};
        if w < 16 || h < 16 || w % 2 == 1 || h % 2 == 1 {
            return Err(format!("tamanho inválido {w}x{h}"));
        }
        let fps = fps.max(1);
        let bps = kbps.map(|k| k * 1000).unwrap_or_else(|| ((w * h) as u32 * fps / 10).clamp(300_000, 12_000_000));
        let cfg = EncoderConfig::new()
            .bitrate(BitRate::from_bps(bps))
            .max_frame_rate(FrameRate::from_hz(fps as f32))
            .usage_type(UsageType::CameraVideoRealTime)
            .rate_control_mode(RateControlMode::Bitrate)
            .profile(Profile::Baseline)
            .complexity(Complexity::Low)
            .skip_frames(false)
            .intra_frame_period(IntraFramePeriod::from_num_frames(fps * 2));
        let enc = Encoder::with_api_config(openh264::OpenH264API::from_source(), cfg).map_err(|e| e.to_string())?;
        let planes = Planes { w, h, y: vec![0; w * h], u: vec![128; w * h / 4], v: vec![128; w * h / 4] };
        Ok(Self { enc, planes, frame_no: 0, label: String::new(), hue: 0 })
    }

    pub fn force_keyframe(&mut self) {
        self.enc.force_intra_frame();
    }

    /// Desenha o próximo quadro (com `ts_us/1000` gravado) e codifica em `out` (Annex B).
    /// Devolve se é quadro-chave (IDR).
    pub fn next_frame(&mut self, ts_us: u64, out: &mut Vec<u8>) -> Result<bool, String> {
        self.draw(ts_us / 1000);
        self.frame_no += 1;
        let bs = self.enc.encode(&self.planes).map_err(|e| e.to_string())?;
        out.clear();
        bs.write_vec(out);
        Ok(matches!(bs.frame_type(), openh264::encoder::FrameType::IDR) || has_nal(out, 5))
    }

    fn draw(&mut self, ms: u64) {
        let Planes { w, h, y, u, v } = &mut self.planes;
        let (w, h) = (*w, *h);
        let t = self.frame_no as usize;
        // fundo: gradiente diagonal que anda + barra vertical
        let bar = (t * 8) % w;
        for row in 0..h {
            let line = &mut y[row * w..(row + 1) * w];
            let base = row + t * 3;
            for (x, p) in line.iter_mut().enumerate() {
                *p = (((x + base) & 0xFF) as u8 >> 1) + 48;
            }
            let bw = (w / 32).max(2);
            for p in line.iter_mut().skip(bar).take(bw) {
                *p = 235;
            }
        }
        let (cw, ch) = (w / 2, h / 2);
        for row in 0..ch {
            for x in 0..cw {
                u[row * cw + x] = (64 + ((x * 128 / cw.max(1)) as u8)).wrapping_add(self.hue.wrapping_mul(40));
                v[row * cw + x] = (64 + ((row * 128 / ch.max(1)) as u8)).wrapping_sub(self.hue.wrapping_mul(40));
            }
        }
        // relógio gravado: milissegundos de captura (8 dígitos) e o id da câmera
        let scale = (h / 60).max(2);
        let text = format!("{:08}", ms % 100_000_000);
        draw_text(y, w, h, scale, scale, text.bytes(), scale);
        let label = self.label.clone();
        draw_text(y, w, h, scale, scale * 8, label.bytes().filter(u8::is_ascii_digit), scale);
    }
}

fn draw_text(y: &mut [u8], w: usize, h: usize, x0: usize, y0: usize, text: impl Iterator<Item = u8>, scale: usize) {
    let mut x = x0;
    for c in text {
        let Some(glyph) = DIGITS.get((c.wrapping_sub(b'0')) as usize) else { continue };
        // caixa preta atrás do dígito (legível sobre qualquer fundo)
        for gy in 0..7 * scale {
            for gx in 0..4 * scale {
                let (px, py) = (x + gx, y0 + gy);
                if px < w && py < h {
                    y[py * w + px] = 16;
                }
            }
        }
        for (gy, bits) in glyph.iter().enumerate() {
            for gx in 0..3 {
                if bits & (4 >> gx) != 0 {
                    for sy in 0..scale {
                        for sx in 0..scale {
                            let (px, py) = (x + scale / 2 + gx * scale + sx, y0 + scale + gy * scale + sy);
                            if px < w && py < h {
                                y[py * w + px] = 235;
                            }
                        }
                    }
                }
            }
        }
        x += 4 * scale;
    }
}

/// Percorre as NAL units de um fluxo Annex B: `(tipo, nal com código de início)`.
pub fn nal_units(au: &[u8]) -> Vec<(u8, &[u8])> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= au.len() {
        if au[i] == 0 && au[i + 1] == 0 && au[i + 2] == 1 {
            let s = if i > 0 && au[i - 1] == 0 { i - 1 } else { i };
            starts.push((s, i + 3));
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut out = Vec::with_capacity(starts.len());
    for (k, &(s, payload)) in starts.iter().enumerate() {
        let end = starts.get(k + 1).map(|n| n.0).unwrap_or(au.len());
        if payload < end {
            out.push((au[payload] & 0x1F, &au[s..end]));
        }
    }
    out
}

fn has_nal(au: &[u8], kind: u8) -> bool {
    nal_units(au).iter().any(|(t, _)| *t == kind)
}

/// SPS + PPS (Annex B) de uma unidade de acesso com quadro-chave.
pub fn extract_sps_pps(au: &[u8]) -> Vec<u8> {
    let mut v = Vec::new();
    for (t, n) in nal_units(au) {
        if t == 7 || t == 8 {
            v.extend_from_slice(n);
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthetic_camera_round_trip() {
        let mut cam = SyntheticCamera::new(320, 240, 30, None).unwrap();
        let mut au = Vec::new();
        let key = cam.next_frame(1_234_000, &mut au).unwrap();
        assert!(key, "primeiro quadro é IDR");
        let sps = extract_sps_pps(&au);
        assert!(nal_units(&sps).iter().any(|(t, _)| *t == 7));
        assert!(nal_units(&sps).iter().any(|(t, _)| *t == 8));
        let mut dec = openh264::decoder::Decoder::new().unwrap();
        use openh264::formats::YUVSource;
        let yuv = dec.decode(&au).unwrap().expect("imagem");
        assert_eq!(yuv.dimensions(), (320, 240));
        for _ in 0..5 {
            assert!(!cam.next_frame(1_300_000, &mut au).unwrap());
            assert!(dec.decode(&au).unwrap().is_some());
        }
        cam.force_keyframe();
        assert!(cam.next_frame(1_400_000, &mut au).unwrap());
    }

    #[test]
    fn nal_parser_handles_3_and_4_byte_codes() {
        let s = [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 0, 1, 0x65, 4];
        let n = nal_units(&s);
        assert_eq!(n.iter().map(|x| x.0).collect::<Vec<_>>(), [7, 8, 5]);
        assert_eq!(n[1].1, &[0, 0, 1, 0x68, 3]);
        assert_eq!(extract_sps_pps(&s), [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3]);
        assert!(nal_units(&[0, 0, 1]).is_empty());
        assert!(nal_units(&[]).is_empty());
    }

    #[test]
    fn size_picking() {
        let c = &default_cameras()[0];
        assert_eq!(pick_size(c, 1280, 720, 60), (1280, 720, 30));
        assert_eq!(pick_size(c, 1000, 600, 0), (1280, 720, 30));
        assert_eq!(pick_size(c, 100, 100, 15), (320, 240, 15));
    }
}
