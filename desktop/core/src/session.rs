//! Cliente de sessão (PC → celular): conecta, autentica, recebe áudio e mede RTT.
//!
//! Threads bloqueantes dedicadas (sem runtime assíncrono) — o caminho do pacote até o
//! jitter buffer não passa por agendador nenhum.

use std::io::{ErrorKind, Write};
use std::net::{Shutdown, SocketAddr, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use crate::auth;
use crate::playout::{Playout, StreamFormat};
use crate::protocol::*;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(4);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const PING_EVERY: Duration = Duration::from_millis(1000);
const IDLE_TIMEOUT: Duration = Duration::from_secs(8);
const PUNCH_EVERY: Duration = Duration::from_millis(500);

#[derive(Debug, Clone)]
pub struct ConnectParams {
    pub addr: SocketAddr,
    pub pin: String,
    pub transport: Transport,
    pub client_name: String,
}

#[derive(Debug, Clone)]
pub struct SessionInfo {
    pub device_name: String,
    pub device_id: String,
    pub addr: SocketAddr,
    pub transport: Transport,
    pub sample_rate: u32,
    pub frame_samples: u16,
    pub redundancy: bool,
}

#[derive(Debug, Clone)]
pub enum SessionEvent {
    Connecting,
    Connected(SessionInfo),
    AuthFailed { reason: FailReason, retry_after_ms: u32 },
    PhoneState(PhoneState),
    /// Aviso do celular (`level` 0 = tudo certo de novo / limpa o aviso).
    PhoneNotice { level: u8, text: String },
    /// `fatal`: não adianta reconectar sozinho (ex.: microfone do celular falhou).
    Disconnected { reason: String, by_user: bool, fatal: bool },
}

#[derive(Default)]
pub struct NetStats {
    pub rtt_us: AtomicU32,
    pub bytes: AtomicU64,
    pub packets: AtomicU64,
}

pub struct Session {
    stop: Arc<AtomicBool>,
    writer: Arc<Mutex<Option<TcpStream>>>,
    pub net: Arc<NetStats>,
    handle: Option<JoinHandle<()>>,
}

impl Session {
    pub fn start(p: ConnectParams, playout: Arc<Playout>, events: Sender<SessionEvent>) -> Session {
        let stop = Arc::new(AtomicBool::new(false));
        let writer: Arc<Mutex<Option<TcpStream>>> = Arc::new(Mutex::new(None));
        let net = Arc::new(NetStats::default());
        let (s2, w2, n2) = (stop.clone(), writer.clone(), net.clone());
        let handle = thread::Builder::new()
            .name("bzmic-session".into())
            .spawn(move || {
                let _ = events.send(SessionEvent::Connecting);
                let res = run(&p, &playout, &events, &s2, &w2, &n2);
                playout.stop();
                *w2.lock() = None;
                let by_user = s2.load(Relaxed);
                match res {
                    Ok(()) => {
                        let _ = events.send(SessionEvent::Disconnected { reason: "Conexão encerrada".into(), by_user, fatal: false });
                    }
                    Err(RunError::Auth(reason, retry_after_ms)) => {
                        let _ = events.send(SessionEvent::AuthFailed { reason, retry_after_ms });
                    }
                    Err(RunError::Other(reason)) => {
                        let _ = events.send(SessionEvent::Disconnected { reason, by_user, fatal: false });
                    }
                    Err(RunError::Fatal(reason)) => {
                        let _ = events.send(SessionEvent::Disconnected { reason, by_user, fatal: true });
                    }
                }
            })
            .expect("thread de sessão");
        Session { stop, writer, net, handle: Some(handle) }
    }

    pub fn set_mute(&self, muted: bool) {
        if let Some(w) = self.writer.lock().as_mut() {
            let _ = write_msg(w, &Message::SetMute(muted));
        }
    }

    pub fn is_finished(&self) -> bool {
        self.handle.as_ref().map(|h| h.is_finished()).unwrap_or(true)
    }

    /// Encerra a sessão e aguarda as threads.
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some(w) = self.writer.lock().as_mut() {
            let _ = write_msg(w, &Message::Bye(0));
            let _ = w.shutdown(Shutdown::Both);
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.shutdown();
    }
}

enum RunError {
    Auth(FailReason, u32),
    Other(String),
    Fatal(String),
}

impl From<ProtoError> for RunError {
    fn from(e: ProtoError) -> Self {
        RunError::Other(describe_io(&e))
    }
}

fn describe_io(e: &ProtoError) -> String {
    match e {
        ProtoError::Io(io) => match io.kind() {
            ErrorKind::ConnectionRefused => "O celular recusou a conexão (o app está ativo?)".into(),
            ErrorKind::TimedOut | ErrorKind::WouldBlock => "Tempo esgotado: o celular não respondeu".into(),
            ErrorKind::UnexpectedEof | ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted => {
                "O celular encerrou a conexão".into()
            }
            _ => format!("Falha de rede: {io}"),
        },
        other => format!("Erro de protocolo: {other}"),
    }
}

fn now_us(epoch: Instant) -> u64 {
    epoch.elapsed().as_micros() as u64
}

fn run(
    p: &ConnectParams,
    playout: &Arc<Playout>,
    events: &Sender<SessionEvent>,
    stop: &Arc<AtomicBool>,
    writer: &Arc<Mutex<Option<TcpStream>>>,
    net: &Arc<NetStats>,
) -> Result<(), RunError> {
    let mut tcp = TcpStream::connect_timeout(&p.addr, CONNECT_TIMEOUT).map_err(|e| RunError::from(ProtoError::Io(e)))?;
    tcp.set_nodelay(true).ok();
    tcp.set_read_timeout(Some(HANDSHAKE_TIMEOUT)).ok();
    let mut buf = Vec::with_capacity(4096);

    // 1) HELLO do celular
    let hello = match Message::decode(read_frame(&mut tcp, &mut buf)?)? {
        Message::Hello(h) => h,
        _ => return Err(RunError::Other("Resposta inesperada: isso é um Bezra Mic?".into())),
    };
    if hello.version != PROTO_VERSION {
        return Err(RunError::Auth(FailReason::Version, 0));
    }

    // 2) AUTH
    let pin = auth::normalize_pin(&p.pin);
    let nonce_c = auth::random_nonce();
    let mac = auth::client_mac(&pin, &hello.nonce, &nonce_c);
    write_msg(
        &mut tcp,
        &Message::Auth(Auth { version: PROTO_VERSION, nonce: nonce_c, mac, transport: p.transport, name: p.client_name.clone() }),
    )
    .map_err(|e| RunError::from(ProtoError::Io(e)))?;

    // 3) AUTH_OK / AUTH_FAIL
    let ok = match Message::decode(read_frame(&mut tcp, &mut buf)?)? {
        Message::AuthOk(o) => o,
        Message::AuthFail { reason, retry_after_ms } => return Err(RunError::Auth(reason, retry_after_ms)),
        _ => return Err(RunError::Other("Resposta inesperada na autenticação".into())),
    };
    if !auth::verify_server(&pin, &nonce_c, &hello.nonce, &ok.mac) {
        return Err(RunError::Other("O dispositivo não comprovou o PIN — conexão abortada por segurança".into()));
    }
    if ok.channels != 1 || ok.frame_samples == 0 || ok.frame_samples > 4800 || !(8000..=192_000).contains(&ok.sample_rate) {
        return Err(RunError::Other("Formato de áudio não suportado".into()));
    }

    let fmt = StreamFormat { sample_rate: ok.sample_rate, frame_samples: ok.frame_samples as usize };
    let frame_bytes = fmt.frame_samples * 2;
    playout.reset(fmt);
    *writer.lock() = Some(tcp.try_clone().map_err(|e| RunError::from(ProtoError::Io(e)))?);

    let info = SessionInfo {
        device_name: hello.name.clone(),
        device_id: device_id_hex(&hello.device_id),
        addr: p.addr,
        transport: p.transport,
        sample_rate: ok.sample_rate,
        frame_samples: ok.frame_samples,
        redundancy: ok.flags & 1 != 0,
    };
    log::info!("conectado a {} ({:?}, {} Hz, {} amostras/quadro)", info.device_name, info.transport, ok.sample_rate, ok.frame_samples);
    let _ = events.send(SessionEvent::Connected(info));

    // 4) UDP (Wi-Fi): o PC envia "punch" ao celular; o celular responde com o áudio para
    //    a origem do punch. Para o firewall é tráfego de resposta — sem regra de entrada.
    let udp_stop = Arc::new(AtomicBool::new(false));
    let udp_thread = if p.transport == Transport::Udp {
        let sock = UdpSocket::bind(("0.0.0.0", 0)).map_err(|e| RunError::from(ProtoError::Io(e)))?;
        sock.set_read_timeout(Some(Duration::from_millis(100))).ok();
        let peer = SocketAddr::new(p.addr.ip(), p.addr.port());
        let (stop, playout, net) = (udp_stop.clone(), playout.clone(), net.clone());
        let session = ok.session_id;
        Some(
            thread::Builder::new()
                .name("bzmic-udp".into())
                .spawn(move || udp_loop(sock, peer, session, frame_bytes, &stop, &playout, &net))
                .expect("thread udp"),
        )
    } else {
        None
    };

    // 5) laço de controle
    tcp.set_read_timeout(Some(Duration::from_millis(200))).ok();
    let epoch = Instant::now();
    let mut last_ping = Instant::now() - PING_EVERY;
    let mut last_rx = Instant::now();
    let mut last_packets = net.packets.load(Relaxed);
    let mut frames = FrameReader::new();
    let result = loop {
        if stop.load(Relaxed) {
            break Ok(());
        }
        if last_ping.elapsed() >= PING_EVERY {
            last_ping = Instant::now();
            if let Some(w) = writer.lock().as_mut() {
                if let Err(e) = w.write_all(&Message::Ping(now_us(epoch)).encode()) {
                    break Err(RunError::from(ProtoError::Io(e)));
                }
            }
        }
        // áudio chegando por UDP também prova que o celular está vivo
        let pk = net.packets.load(Relaxed);
        if pk != last_packets {
            last_packets = pk;
            last_rx = Instant::now();
        }
        if last_rx.elapsed() > IDLE_TIMEOUT {
            break Err(RunError::Other("O celular parou de responder (Wi-Fi caiu ou app foi fechado)".into()));
        }
        match frames.poll(&mut tcp) {
            Ok(None) => continue,
            Ok(Some(frame)) => {
                last_rx = Instant::now();
                if frame[0] == msg::AUDIO {
                    // caminho quente via TCP (USB): sem cópia extra
                    net.bytes.fetch_add(frame.len() as u64 + 4, Relaxed);
                    net.packets.fetch_add(1, Relaxed);
                    feed_audio(&frame[1..], frame_bytes, playout);
                    continue;
                }
                match Message::decode(frame)? {
                    Message::Pong(t) => {
                        let rtt = now_us(epoch).saturating_sub(t);
                        net.rtt_us.store(rtt.min(u32::MAX as u64) as u32, Relaxed);
                    }
                    Message::State(s) => {
                        let _ = events.send(SessionEvent::PhoneState(s));
                    }
                    Message::Notice { level, text } => {
                        log::warn!("aviso do celular (nível {level}): {text}");
                        let _ = events.send(SessionEvent::PhoneNotice { level, text });
                    }
                    Message::Bye(bye::STOPPED) => break Err(RunError::Other("A transmissão foi parada no celular".into())),
                    Message::Bye(bye::MIC_ERROR) => {
                        break Err(RunError::Fatal("O celular não conseguiu abrir o microfone. Veja a mensagem no app do celular.".into()))
                    }
                    Message::Bye(_) => break Err(RunError::Other("O celular encerrou a transmissão".into())),
                    _ => {}
                }
            }
            Err(e) => {
                if stop.load(Relaxed) {
                    break Ok(());
                }
                break Err(e.into());
            }
        }
    };
    udp_stop.store(true, Relaxed);
    if let Some(h) = udp_thread {
        let _ = h.join();
    }
    result
}

#[inline]
fn feed_audio(body: &[u8], frame_bytes: usize, playout: &Playout) {
    if let Ok(pkt) = parse_audio(body, frame_bytes) {
        if let Some(prev) = pkt.prev {
            playout.push(pkt.seq.wrapping_sub(1), prev, false);
        }
        playout.push(pkt.seq, pkt.primary, true);
    }
}

fn udp_loop(sock: UdpSocket, peer: SocketAddr, session: u32, frame_bytes: usize, stop: &AtomicBool, playout: &Playout, net: &NetStats) {
    let punch = punch_packet(session);
    let mut last_punch = Instant::now() - PUNCH_EVERY;
    let mut buf = [0u8; 2048];
    while !stop.load(Relaxed) {
        if last_punch.elapsed() >= PUNCH_EVERY {
            last_punch = Instant::now();
            let _ = sock.send_to(&punch, peer);
        }
        match sock.recv_from(&mut buf) {
            Ok((n, from)) => {
                if from.ip() != peer.ip() || n < 9 {
                    continue;
                }
                if u32::from_le_bytes(buf[..4].try_into().unwrap()) != session {
                    continue;
                }
                net.bytes.fetch_add(n as u64 + 28, Relaxed);
                net.packets.fetch_add(1, Relaxed);
                feed_audio(&buf[4..n], frame_bytes, playout);
            }
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(e) => {
                // Windows devolve ConnectionReset (ICMP) se o celular ainda não abriu a porta
                log::trace!("udp: {e}");
                thread::sleep(Duration::from_millis(20));
            }
        }
    }
}
