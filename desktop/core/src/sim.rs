//! Celular simulado: implementa o lado servidor do protocolo (o mesmo que o app Android)
//! gerando um tom. Usado nos testes ponta a ponta e pelo exemplo `fake_phone` para
//! testar o app desktop sem um celular por perto.

use std::io::{ErrorKind, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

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
}

impl Default for SimConfig {
    fn default() -> Self {
        Self { pin: "123456".into(), port: 0, name: "Celular simulado".into(), tone_hz: 440.0, loss: 0.0, redundancy: true, discovery: false, mic_error_after: None }
    }
}

pub struct FakePhone {
    pub addr: SocketAddr,
    pub frames_sent: Arc<AtomicU64>,
    pub auth_failures: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    handles: Vec<JoinHandle<()>>,
}

const N: usize = 480;
const RATE: u32 = 48_000;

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
        let cfg = Arc::new(cfg);
        let device_id: [u8; DEVICE_ID_LEN] = rand::random();
        let mut handles = Vec::new();

        if cfg.discovery {
            let (stop, cfg) = (stop.clone(), cfg.clone());
            handles.push(thread::spawn(move || {
                let Ok(s) = UdpSocket::bind(("0.0.0.0", DISCOVERY_PORT)) else { return };
                s.set_read_timeout(Some(Duration::from_millis(200))).ok();
                let mut b = [0u8; 64];
                while !stop.load(Relaxed) {
                    if let Ok((n, from)) = s.recv_from(&mut b) {
                        if n >= 4 && &b[..4] == DISCOVER_QUERY {
                            let r = build_discovery_reply(&DiscoveryReply { version: PROTO_VERSION, tcp_port: port, busy: false, device_id, name: cfg.name.clone() });
                            let _ = s.send_to(&r, from);
                        }
                    }
                }
            }));
        }

        {
            let (stop, frames_sent, auth_failures, cfg) = (stop.clone(), frames_sent.clone(), auth_failures.clone(), cfg.clone());
            handles.push(thread::spawn(move || {
                while !stop.load(Relaxed) {
                    match listener.accept() {
                        Ok((tcp, _)) => {
                            let _ = serve(tcp, &udp, &cfg, device_id, &stop, &frames_sent, &auth_failures);
                        }
                        Err(e) if e.kind() == ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(20)),
                        Err(_) => break,
                    }
                }
            }));
        }
        Ok(FakePhone { addr: SocketAddr::from(([127, 0, 0, 1], port)), frames_sent, auth_failures, stop, handles })
    }
}

impl Drop for FakePhone {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        for h in self.handles.drain(..) {
            let _ = h.join();
        }
    }
}

fn serve(
    mut tcp: TcpStream,
    udp: &UdpSocket,
    cfg: &SimConfig,
    device_id: [u8; DEVICE_ID_LEN],
    stop: &AtomicBool,
    frames_sent: &AtomicU64,
    auth_failures: &AtomicU64,
) -> Result<(), ProtoError> {
    tcp.set_nonblocking(false)?;
    tcp.set_nodelay(true)?;
    tcp.set_read_timeout(Some(Duration::from_secs(5)))?;
    let nonce_s = auth::random_nonce();
    write_msg(&mut tcp, &Message::Hello(Hello { version: PROTO_VERSION, flags: 0, device_id, nonce: nonce_s, name: cfg.name.clone() }))?;
    let mut buf = Vec::new();
    let a = match Message::decode(read_frame(&mut tcp, &mut buf)?)? {
        Message::Auth(a) => a,
        _ => return Err(ProtoError::Malformed),
    };
    if !auth::verify_client(&cfg.pin, &nonce_s, &a.nonce, &a.mac) {
        auth_failures.fetch_add(1, Relaxed);
        write_msg(&mut tcp, &Message::AuthFail { reason: FailReason::BadPin, retry_after_ms: 0 })?;
        return Ok(());
    }
    let session_id: u32 = rand::random();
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

    let mut udp_peer: Option<SocketAddr> = None;
    let mut muted = false;
    let start = Instant::now();
    let mut seq: u32 = 0;
    let mut prev = vec![0u8; N * 2];
    let mut cur = vec![0u8; N * 2];
    let mut pkt = Vec::with_capacity(2048);
    let mut ub = [0u8; 64];
    let mut rng_state: u32 = 0x1234_5678;
    let cfg_mic_error = cfg.mic_error_after;
    loop {
        if stop.load(Relaxed) {
            return Ok(());
        }
        if cfg_mic_error.is_some_and(|d| start.elapsed() >= d) {
            write_msg(&mut tcp, &Message::Bye(crate::protocol::bye::MIC_ERROR))?;
            return Ok(());
        }
        // controle
        match read_frame(&mut tcp, &mut buf) {
            Ok(f) => match Message::decode(f)? {
                Message::Ping(t) => write_msg(&mut tcp, &Message::Pong(t))?,
                Message::SetMute(m) => {
                    muted = m;
                    write_msg(&mut tcp, &Message::State(PhoneState { muted, battery: 80, source: 0 }))?;
                }
                Message::Bye(_) => return Ok(()),
                _ => {}
            },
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
        let due = (start.elapsed().as_secs_f64() * RATE as f64 / N as f64) as u32;
        while seq < due {
            for i in 0..N {
                let t = (seq as usize * N + i) as f32 / RATE as f32;
                let s = ((t * cfg.tone_hz * std::f32::consts::TAU).sin() * 12000.0) as i16;
                cur[i * 2..i * 2 + 2].copy_from_slice(&s.to_le_bytes());
            }
            pkt.clear();
            let prev_opt = if cfg.redundancy && seq > 0 { Some(if muted { None } else { Some(&prev[..]) }) } else { None };
            match a.transport {
                Transport::Udp => {
                    if let Some(peer) = udp_peer {
                        pkt.extend_from_slice(&session_id.to_le_bytes());
                        build_audio(&mut pkt, seq, if muted { None } else { Some(&cur) }, prev_opt);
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
                    build_audio(&mut pkt, seq, if muted { None } else { Some(&cur) }, None);
                    tcp.write_all(&Message::Audio(std::mem::take(&mut pkt)).encode())?;
                }
            }
            std::mem::swap(&mut prev, &mut cur);
            seq += 1;
            frames_sent.fetch_add(1, Relaxed);
        }
        thread::sleep(Duration::from_millis(2));
    }
}
