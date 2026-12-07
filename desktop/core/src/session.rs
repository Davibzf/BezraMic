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
/// Tempo máximo para uma escrita no TCP: se o celular parar de ler (janela cheia), a
/// escrita não pode travar para sempre segurando o `writer` (e com ele a interface).
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);
/// Período de leitura curto: permite checar o pedido de parada e o prazo total.
const POLL_EVERY: Duration = Duration::from_millis(200);
/// Teto para o "tente de novo em" informado pelo celular. O AUTH_FAIL chega antes de o
/// celular provar que conhece o PIN, então um impostor na rede poderia pedir horas de espera.
const MAX_RETRY_AFTER_MS: u32 = 5 * 60 * 1000;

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
            if write_msg(w, &Message::SetMute(muted)).is_err() {
                // escrita parcial deixaria o fluxo dessincronizado: derruba a conexão e
                // deixa a thread de sessão relatar a queda
                let _ = w.shutdown(Shutdown::Both);
            }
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
    u64::try_from(epoch.elapsed().as_micros()).unwrap_or(u64::MAX)
}

/// Leitura com prazo: depois de `until` (ou com parada pedida) responde "tempo esgotado".
///
/// O [`FrameReader`] só devolve o controle quando completa um quadro ou quando uma leitura
/// expira; um par que manda um byte a cada 100 ms nunca deixaria a leitura expirar e
/// prenderia o laço (sem PING, sem checar parada nem ociosidade).
struct Bounded<'a> {
    tcp: &'a mut TcpStream,
    until: Instant,
    stop: &'a AtomicBool,
}

impl std::io::Read for Bounded<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.stop.load(Relaxed) || Instant::now() >= self.until {
            return Err(ErrorKind::TimedOut.into());
        }
        self.tcp.read(buf)
    }
}

fn poll_frame<'f>(tcp: &mut TcpStream, frames: &'f mut FrameReader, until: Instant, stop: &AtomicBool) -> Result<Option<&'f [u8]>, ProtoError> {
    frames.poll(&mut Bounded { tcp, until, stop })
}

/// Lê e decodifica uma mensagem do handshake com prazo total (um celular malicioso ou
/// travado não segura a thread mandando um byte por vez) e atendendo ao pedido de parada.
fn read_handshake(tcp: &mut TcpStream, frames: &mut FrameReader, stop: &AtomicBool) -> Result<Message, RunError> {
    let deadline = Instant::now() + HANDSHAKE_TIMEOUT;
    loop {
        if stop.load(Relaxed) {
            return Err(RunError::Other("Conexão cancelada".into()));
        }
        if Instant::now() >= deadline {
            return Err(RunError::Other("Tempo esgotado: o celular não respondeu".into()));
        }
        let until = deadline.min(Instant::now() + POLL_EVERY);
        if let Some(f) = poll_frame(tcp, frames, until, stop)? {
            return Ok(Message::decode(f)?);
        }
    }
}

/// Socket UDP local da mesma família (IPv4/IPv6) do endereço do celular.
fn bind_udp_for(peer: &SocketAddr) -> std::io::Result<UdpSocket> {
    match peer {
        SocketAddr::V4(_) => UdpSocket::bind((std::net::Ipv4Addr::UNSPECIFIED, 0)),
        SocketAddr::V6(_) => UdpSocket::bind((std::net::Ipv6Addr::UNSPECIFIED, 0)),
    }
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
    tcp.set_read_timeout(Some(POLL_EVERY)).ok();
    tcp.set_write_timeout(Some(WRITE_TIMEOUT)).ok();
    let mut frames = FrameReader::new();

    // 1) HELLO do celular
    let hello = match read_handshake(&mut tcp, &mut frames, stop)? {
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
    let ok = match read_handshake(&mut tcp, &mut frames, stop)? {
        Message::AuthOk(o) => o,
        Message::AuthFail { reason, retry_after_ms } => return Err(RunError::Auth(reason, retry_after_ms.min(MAX_RETRY_AFTER_MS))),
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
        device_name: sanitize_text(&hello.name),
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
        let peer = p.addr;
        let sock = bind_udp_for(&peer).map_err(|e| RunError::from(ProtoError::Io(e)))?;
        sock.set_read_timeout(Some(Duration::from_millis(100))).ok();
        let (stop, playout, net) = (udp_stop.clone(), playout.clone(), net.clone());
        let session = ok.session_id;
        Some(
            thread::Builder::new()
                .name("bzmic-udp".into())
                .spawn(move || udp_loop(&sock, peer, session, frame_bytes, &stop, &playout, &net))
                .map_err(|e| RunError::Other(format!("Falha ao iniciar a recepção de áudio: {e}")))?,
        )
    } else {
        None
    };

    // 5) laço de controle
    let epoch = Instant::now();
    let mut last_ping: Option<Instant> = None;
    let mut last_rx = Instant::now();
    let mut last_packets = net.packets.load(Relaxed);
    let result = loop {
        if stop.load(Relaxed) {
            break Ok(());
        }
        if last_ping.is_none_or(|t| t.elapsed() >= PING_EVERY) {
            last_ping = Some(Instant::now());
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
        match poll_frame(&mut tcp, &mut frames, Instant::now() + POLL_EVERY, stop) {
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
                        net.rtt_us.store(u32::try_from(rtt).unwrap_or(u32::MAX), Relaxed);
                    }
                    Message::State(s) => {
                        let _ = events.send(SessionEvent::PhoneState(s));
                    }
                    Message::Notice { level, text } => {
                        let text = sanitize_text(&text);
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

/// Tamanho do maior datagrama de áudio válido: `[u32 sessão][u32 seq][u8 flags][quadro][quadro anterior]`.
fn max_udp_packet(frame_bytes: usize) -> usize {
    4 + 4 + 1 + 2 * frame_bytes
}

/// Aceita só datagramas vindos exatamente do socket do celular (IP **e** porta: o app
/// envia o áudio pela mesma porta em que recebe o punch) e com o id de sessão certo.
/// Devolve o corpo de áudio.
fn accept_udp(pkt: &[u8], from: SocketAddr, peer: SocketAddr, session: u32) -> Option<&[u8]> {
    if from != peer {
        return None;
    }
    let (sid, body) = pkt.split_first_chunk::<4>()?;
    (u32::from_le_bytes(*sid) == session && body.len() >= 5).then_some(body)
}

fn udp_loop(sock: &UdpSocket, peer: SocketAddr, session: u32, frame_bytes: usize, stop: &AtomicBool, playout: &Playout, net: &NetStats) {
    let punch = punch_packet(session);
    let mut last_punch: Option<Instant> = None;
    // +1: um datagrama maior que o máximo válido é detectado (e descartado) em vez de truncado
    let mut buf = vec![0u8; max_udp_packet(frame_bytes) + 1];
    while !stop.load(Relaxed) {
        if last_punch.is_none_or(|t| t.elapsed() >= PUNCH_EVERY) {
            last_punch = Some(Instant::now());
            let _ = sock.send_to(&punch, peer);
        }
        match sock.recv_from(&mut buf) {
            Ok((n, from)) => {
                if n >= buf.len() {
                    continue;
                }
                let Some(body) = accept_udp(&buf[..n], from, peer, session) else { continue };
                net.bytes.fetch_add(n as u64 + 28, Relaxed);
                net.packets.fetch_add(1, Relaxed);
                feed_audio(body, frame_bytes, playout);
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::mpsc;

    #[test]
    fn udp_filter_requires_exact_peer_and_session() {
        let peer: SocketAddr = "192.168.0.10:48650".parse().unwrap();
        let mut pkt = 77u32.to_le_bytes().to_vec();
        build_audio(&mut pkt, 1, None, None);
        assert!(accept_udp(&pkt, peer, peer, 77).is_some());
        assert!(accept_udp(&pkt, peer, peer, 78).is_none(), "sessão errada");
        assert!(accept_udp(&pkt, "192.168.0.10:5000".parse().unwrap(), peer, 77).is_none(), "porta forjada");
        assert!(accept_udp(&pkt, "192.168.0.11:48650".parse().unwrap(), peer, 77).is_none(), "IP forjado");
        for n in 0..pkt.len() {
            let _ = accept_udp(&pkt[..n], peer, peer, 77);
        }
        assert!(accept_udp(&pkt[..8], peer, peer, 77).is_none());
    }

    #[test]
    fn udp_buffer_fits_largest_frame() {
        // o maior formato aceito (4800 amostras) precisa caber no buffer de recepção
        let fb = 4800 * 2;
        let mut pkt = 1u32.to_le_bytes().to_vec();
        let frame = vec![0u8; fb];
        build_audio(&mut pkt, 1, Some(&frame), Some(Some(&frame)));
        assert_eq!(pkt.len(), max_udp_packet(fb));
    }

    /// Um "celular" que manda o cabeçalho do HELLO e fica pingando um byte por vez não pode
    /// segurar a sessão além do prazo do handshake, e `stop()` precisa voltar rápido.
    #[test]
    fn slow_handshake_is_bounded_and_stoppable() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let srv = thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let _ = s.write_all(&1000u32.to_le_bytes());
            for _ in 0..40 {
                if s.write_all(&[msg::HELLO]).is_err() {
                    break;
                }
                thread::sleep(Duration::from_millis(150));
            }
        });
        let p = Arc::new(Playout::new(StreamFormat { sample_rate: 48000, frame_samples: 480 }, crate::playout::LatencyProfile::Ultra));
        let (tx, rx) = mpsc::channel();
        let t0 = Instant::now();
        let s = Session::start(ConnectParams { addr, pin: "123456".into(), transport: Transport::Udp, client_name: "t".into() }, p, tx);
        thread::sleep(Duration::from_millis(500));
        s.stop();
        assert!(t0.elapsed() < Duration::from_secs(2), "stop demorou {:?}", t0.elapsed());
        let evs: Vec<_> = rx.try_iter().collect();
        assert!(evs.iter().any(|e| matches!(e, SessionEvent::Disconnected { by_user: true, .. })), "{evs:?}");
        let _ = srv.join();
    }

    #[test]
    fn handshake_deadline_with_trickling_peer() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let srv = thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let _ = s.write_all(&1000u32.to_le_bytes());
            for _ in 0..80 {
                if s.write_all(&[0]).is_err() {
                    break;
                }
                thread::sleep(Duration::from_millis(100));
            }
        });
        let p = Arc::new(Playout::new(StreamFormat { sample_rate: 48000, frame_samples: 480 }, crate::playout::LatencyProfile::Ultra));
        let (tx, rx) = mpsc::channel();
        let t0 = Instant::now();
        let _s = Session::start(ConnectParams { addr, pin: "123456".into(), transport: Transport::Udp, client_name: "t".into() }, p, tx);
        loop {
            match rx.recv_timeout(Duration::from_secs(10)).expect("sessão deveria desistir") {
                SessionEvent::Disconnected { by_user, .. } => {
                    assert!(!by_user);
                    break;
                }
                SessionEvent::Connecting => {}
                other => panic!("inesperado: {other:?}"),
            }
        }
        let el = t0.elapsed();
        assert!(el >= HANDSHAKE_TIMEOUT && el < HANDSHAKE_TIMEOUT + Duration::from_secs(2), "{el:?}");
        let _ = srv.join();
    }
}
