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
use crate::clock::{self, ClockEstimate, ClockSync};
use crate::playout::{Playout, StreamFormat};
use crate::protocol::*;
pub use crate::video::{MediaEvent, VideoHub, VideoOptions};
use crate::video::{KeyframeRequester, VideoChannelParams, VideoClient};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(4);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const PING_EVERY: Duration = Duration::from_millis(1000);
const IDLE_TIMEOUT: Duration = Duration::from_secs(8);
const PUNCH_EVERY: Duration = Duration::from_millis(500);
/// Tempo máximo para uma escrita no TCP: se o celular parar de ler (janela cheia), a
/// escrita não pode travar para sempre segurando o `writer` (e com ele a interface).
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);
/// Período de leitura curto no handshake: permite checar o pedido de parada e o prazo total.
const POLL_EVERY: Duration = Duration::from_millis(200);
/// Conectado: prazo de leitura do laço de controle (o mesmo período do PING).
const IDLE_POLL: Duration = PING_EVERY;
/// Teto para o "tente de novo em" informado pelo celular. O AUTH_FAIL chega antes de o
/// celular provar que conhece o PIN, então um impostor na rede poderia pedir horas de espera.
const MAX_RETRY_AFTER_MS: u32 = 5 * 60 * 1000;
/// Troca de relógio: rajada no início (estimativa boa logo de cara) e depois periódica.
const CLOCK_BURST: u32 = 6;
const CLOCK_BURST_EVERY: Duration = Duration::from_millis(60);
const CLOCK_EVERY: Duration = Duration::from_secs(2);

/// O que o usuário escolheu transmitir (vira `MEDIA_SET`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaSelection {
    pub audio: bool,
    pub video: bool,
    /// Id de [`CameraInfo::id`] (vazio = o celular escolhe).
    pub camera_id: String,
    pub width: u16,
    pub height: u16,
    pub fps: u8,
    /// 0 = automático.
    pub kbps: u16,
    pub torch: bool,
}

impl MediaSelection {
    /// Só áudio (como antes da 1.3.0).
    pub fn audio_only() -> Self {
        Self { audio: true, video: false, camera_id: String::new(), width: 1280, height: 720, fps: 30, kbps: 0, torch: false }
    }

    fn to_msg(&self) -> MediaSet {
        MediaSet {
            audio: self.audio,
            video: self.video,
            camera_id: self.camera_id.clone(),
            width: self.width.min(MAX_VIDEO_DIM),
            height: self.height.min(MAX_VIDEO_DIM),
            fps: self.fps,
            kbps: self.kbps,
            torch: self.torch,
        }
    }
}

impl Default for MediaSelection {
    fn default() -> Self {
        Self::audio_only()
    }
}

/// Opções de mídia de uma sessão ([`Session::start_with_media`]).
#[derive(Default)]
pub struct MediaOptions {
    /// Canal para os [`MediaEvent`] (separado dos [`SessionEvent`]).
    pub events: Option<Sender<MediaEvent>>,
    /// Endereço do canal de vídeo. `None` = IP do controle : [`VIDEO_PORT`] (Wi-Fi: o celular).
    ///
    /// Segurança: com o controle em loopback (USB, pelo `adb forward`), o padrão **não** é
    /// usado — `127.0.0.1:48652` só leva ao celular se o túnel do vídeo foi aberto; sem ele,
    /// qualquer processo local poderia ocupar a porta e receber o `VIDEO_HELLO`. Nesse caso
    /// o vídeo fica desligado (com [`MediaEvent::VideoError`]) até o chamador confirmar o
    /// túnel passando o endereço explicitamente (veja [`MediaOptions::usb_tunnel_video_addr`]).
    pub video_addr: Option<SocketAddr>,
    /// Seleção aplicada assim que conectar (reconexões: passe a escolha atual do usuário).
    pub selection: Option<MediaSelection>,
    pub video: VideoOptions,
    /// Destino dos quadros. Passe o mesmo `Arc` a cada sessão nova para os consumidores não
    /// precisarem assinar de novo. `None` = um novo por sessão.
    pub hub: Option<Arc<VideoHub>>,
}

impl MediaOptions {
    /// Endereço do vídeo pelo túnel USB (`adb forward tcp:48652 tcp:48652`). Passe em
    /// [`MediaOptions::video_addr`] **só** depois de confirmar que o forward do vídeo deu certo.
    pub fn usb_tunnel_video_addr() -> SocketAddr {
        SocketAddr::from(([127, 0, 0, 1], VIDEO_PORT))
    }
}

/// Endereço do canal de vídeo para esta conexão: o explícito, se houver; senão o IP do
/// controle : [`VIDEO_PORT`], exceto em loopback (USB sem túnel de vídeo confirmado).
fn resolve_video_addr(explicit: Option<SocketAddr>, control: SocketAddr) -> Option<SocketAddr> {
    match explicit {
        Some(a) => Some(a),
        None if control.ip().is_loopback() => None,
        None => Some(SocketAddr::new(control.ip(), VIDEO_PORT)),
    }
}

/// Mensagem quando o vídeo é recusado por falta de túnel confirmado.
const NO_TUNNEL_MSG: &str = "túnel do vídeo pelo cabo não confirmado: vídeo desligado por segurança (reconecte o USB ou use o Wi-Fi)";

/// O que se sabe da mídia do celular agora.
#[derive(Debug, Clone, Default)]
pub struct PhoneMedia {
    /// `None` antes de conectar; `Some(false)` = app antigo (só áudio).
    pub cap_video: Option<bool>,
    pub caps: Option<MediaCaps>,
    pub status: Option<VideoStatus>,
    /// Última seleção pedida.
    pub selection: Option<MediaSelection>,
    pub video_channel_running: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MediaError {
    #[error("o app do celular é antigo e não envia vídeo — atualize o app do celular para usar a câmera")]
    Unsupported,
    #[error("falha ao enviar o comando ao celular")]
    SendFailed,
    #[error("falha ao iniciar o vídeo: {0}")]
    Start(String),
}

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
    media: Arc<MediaCtl>,
    handle: Option<JoinHandle<()>>,
}

/// Dados do handshake que o canal de vídeo precisa (`mac_v`).
#[derive(Clone)]
struct ConnKeys {
    session_id: u32,
    mac_v: [u8; MAC_LEN],
    /// `None`: vídeo recusado (loopback sem túnel confirmado).
    video_addr: Option<SocketAddr>,
}

#[derive(Default)]
struct MediaState {
    conn: Option<ConnKeys>,
    cap_video: Option<bool>,
    caps: Option<MediaCaps>,
    status: Option<VideoStatus>,
    desired: Option<MediaSelection>,
    client: Option<VideoClient>,
}

/// Controle de mídia da sessão: seleção, capacidades, relógio e o cliente de vídeo.
struct MediaCtl {
    state: Mutex<MediaState>,
    events: Option<Sender<MediaEvent>>,
    video_addr: Option<SocketAddr>,
    opts: VideoOptions,
    hub: Arc<VideoHub>,
    clock: Arc<ClockSync>,
    streaming: Arc<AtomicBool>,
    writer: Arc<Mutex<Option<TcpStream>>>,
    keyframe: Arc<KeyframeRequester>,
}

/// Escreve uma mensagem no canal de controle; em falha derruba a conexão (escrita parcial
/// deixaria o fluxo dessincronizado) e a thread de sessão relata a queda.
fn send_ctrl(writer: &Mutex<Option<TcpStream>>, m: &Message) -> bool {
    match writer.lock().as_mut() {
        Some(w) => {
            if write_msg(w, m).is_err() {
                let _ = w.shutdown(Shutdown::Both);
                false
            } else {
                true
            }
        }
        None => false,
    }
}

impl MediaCtl {
    fn emit(&self, e: MediaEvent) {
        if let Some(tx) = &self.events {
            let _ = tx.send(e);
        }
    }

    /// Sessão autenticada.
    fn on_connected(&self, keys: ConnKeys, cap_video: bool) {
        let old = self.on_connected_locked(keys, cap_video);
        // para o cliente antigo (se houver) fora da trava
        if let Some(c) = old {
            c.stop();
        }
    }

    fn on_connected_locked(&self, keys: ConnKeys, cap_video: bool) -> Option<VideoClient> {
        let mut st = self.state.lock();
        st.conn = Some(keys);
        st.cap_video = Some(cap_video);
        self.emit(MediaEvent::Capabilities { cap_video });
        if !cap_video {
            if st.desired.as_ref().is_some_and(|d| d.video) {
                log::warn!("o celular não tem CAP_VIDEO: seguindo só com áudio");
            }
            return None;
        }
        send_ctrl(&self.writer, &Message::MediaQuery);
        let sel = st.desired.clone()?;
        let (_, old) = self.apply(&mut st, &sel);
        old
    }

    fn on_disconnected(&self) {
        let client = {
            let mut st = self.state.lock();
            st.conn = None;
            st.status = None;
            st.client.take()
        };
        if let Some(c) = client {
            c.stop();
        }
        self.streaming.store(false, Relaxed);
        self.hub.clear();
    }

    /// Envia o `MEDIA_SET` e liga/desliga o canal de vídeo. Chamado com o estado travado.
    ///
    /// Devolve também o cliente de vídeo a encerrar: o chamador o para **depois** de soltar a
    /// trava (`stop()` espera as threads, e a de rede pode estar no meio de um connect).
    fn apply(&self, st: &mut MediaState, sel: &MediaSelection) -> (Result<(), MediaError>, Option<VideoClient>) {
        let Some(keys) = st.conn.clone() else { return (Ok(()), None) };
        if st.cap_video != Some(true) {
            return (if sel.video { Err(MediaError::Unsupported) } else { Ok(()) }, None);
        }
        let mut refused = None;
        let mut sel = sel.clone();
        if sel.video && keys.video_addr.is_none() {
            // USB sem túnel do vídeo confirmado: pede só o áudio e avisa
            log::warn!("vídeo: {NO_TUNNEL_MSG}");
            self.emit(MediaEvent::VideoError(NO_TUNNEL_MSG.into()));
            sel.video = false;
            refused = Some(MediaError::Start(NO_TUNNEL_MSG.into()));
        }
        if let (true, None, Some(addr)) = (sel.video, st.client.as_ref(), keys.video_addr) {
            // abre o canal antes do MEDIA_SET: o VIDEO_CONFIG + quadro-chave do codificador
            // novo encontram o canal pronto
            self.hub.stats.reset();
            let params = VideoChannelParams { addr, session_id: keys.session_id, mac_v: keys.mac_v, options: self.opts };
            match VideoClient::start(params, self.hub.clone(), self.clock.clone(), self.keyframe.clone(), self.streaming.clone(), self.events.clone()) {
                Ok(c) => st.client = Some(c),
                Err(e) => return (Err(MediaError::Start(e.to_string())), None),
            }
        }
        let sent = send_ctrl(&self.writer, &Message::MediaSet(sel.to_msg()));
        let mut old = None;
        if !sel.video {
            old = st.client.take();
            self.streaming.store(false, Relaxed);
            self.hub.clear();
        }
        let res = if !sent {
            Err(MediaError::SendFailed)
        } else if let Some(e) = refused {
            Err(e)
        } else {
            Ok(())
        };
        (res, old)
    }

    fn on_status(&self, v: VideoStatus) {
        self.streaming.store(v.state == VideoState::Streaming, Relaxed);
        log::info!("câmera do celular: {:?} {} {}x{} {} fps {}", v.state, sanitize_text(&v.camera_id), v.width, v.height, v.fps, v.message);
        self.state.lock().status = Some(v.clone());
        self.emit(MediaEvent::VideoStatus(v));
    }

    fn on_caps(&self, c: MediaCaps) {
        log::info!("câmeras do celular: {} (permissão {}, disponível {})", c.cameras.len(), c.permission, c.available);
        self.state.lock().caps = Some(c.clone());
        self.emit(MediaEvent::MediaCaps(c));
    }
}

impl Session {
    pub fn start(p: ConnectParams, playout: Arc<Playout>, events: Sender<SessionEvent>) -> Session {
        Self::start_with_media(p, playout, events, MediaOptions::default())
    }

    /// Como [`Session::start`], com câmera: eventos de mídia, seleção inicial e destino dos quadros.
    pub fn start_with_media(p: ConnectParams, playout: Arc<Playout>, events: Sender<SessionEvent>, mo: MediaOptions) -> Session {
        let stop = Arc::new(AtomicBool::new(false));
        let writer: Arc<Mutex<Option<TcpStream>>> = Arc::new(Mutex::new(None));
        let net = Arc::new(NetStats::default());
        let w_kf = writer.clone();
        let media = Arc::new(MediaCtl {
            state: Mutex::new(MediaState { desired: mo.selection, ..Default::default() }),
            events: mo.events,
            video_addr: mo.video_addr,
            opts: mo.video,
            hub: mo.hub.unwrap_or_default(),
            clock: Arc::new(ClockSync::new()),
            streaming: Arc::new(AtomicBool::new(false)),
            writer: writer.clone(),
            keyframe: KeyframeRequester::new(move || send_ctrl(&w_kf, &Message::Keyframe)),
        });
        let (s2, w2, n2, m2) = (stop.clone(), writer.clone(), net.clone(), media.clone());
        let handle = thread::Builder::new()
            .name("bzmic-session".into())
            .spawn(move || {
                let _ = events.send(SessionEvent::Connecting);
                let res = run(&p, &playout, &events, &s2, &w2, &n2, &m2);
                m2.on_disconnected();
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
        Session { stop, writer, net, media, handle: Some(handle) }
    }

    pub fn set_mute(&self, muted: bool) {
        send_ctrl(&self.writer, &Message::SetMute(muted));
    }

    /// Escolhe o que transmitir: só áudio, só câmera ou os dois (e câmera, tamanho, fps,
    /// bitrate, lanterna). Antes de conectar, guarda e aplica ao conectar. Com um celular sem
    /// `CAP_VIDEO`, pedir vídeo devolve [`MediaError::Unsupported`] e nada é enviado.
    ///
    /// Pode ser chamado de qualquer thread; ao desligar o vídeo espera as threads de vídeo
    /// terminarem (poucos ms: o socket é fechado na hora e um connect pendente desiste em
    /// até ~250 ms). A espera acontece fora da trava da mídia: a interface (que lê
    /// [`Session::phone_media`]) não fica presa.
    ///
    /// Com USB sem túnel do vídeo confirmado (veja [`MediaOptions::video_addr`]), pedir vídeo
    /// devolve [`MediaError::Start`] e só o áudio é pedido ao celular.
    pub fn set_media(&self, sel: MediaSelection) -> Result<(), MediaError> {
        let (res, old) = {
            let mut st = self.media.state.lock();
            st.desired = Some(sel.clone());
            if st.cap_video == Some(false) && sel.video {
                return Err(MediaError::Unsupported);
            }
            self.media.apply(&mut st, &sel)
        };
        if let Some(c) = old {
            c.stop();
        }
        res
    }

    /// Pede de novo a lista de câmeras (`MEDIA_QUERY`); a resposta chega como
    /// [`MediaEvent::MediaCaps`].
    pub fn query_media(&self) -> Result<(), MediaError> {
        if self.media.state.lock().cap_video != Some(true) {
            return Err(MediaError::Unsupported);
        }
        send_ctrl(&self.writer, &Message::MediaQuery).then_some(()).ok_or(MediaError::SendFailed)
    }

    /// Pede um quadro-chave (no máximo 1 a cada 400 ms). `false` se não foi enviado.
    pub fn request_keyframe(&self) -> bool {
        self.media.state.lock().cap_video == Some(true) && self.media.keyframe.request()
    }

    /// Capacidades e estado da câmera do celular.
    pub fn phone_media(&self) -> PhoneMedia {
        let st = self.media.state.lock();
        PhoneMedia {
            cap_video: st.cap_video,
            caps: st.caps.clone(),
            status: st.status.clone(),
            selection: st.desired.clone(),
            video_channel_running: st.client.as_ref().is_some_and(|c| c.is_running()),
        }
    }

    /// Destino dos quadros de vídeo (último quadro, assinaturas, estatísticas).
    pub fn video(&self) -> Arc<VideoHub> {
        self.media.hub.clone()
    }

    /// Deslocamento estimado entre o relógio do celular e o do PC ([`clock::now_us`]).
    pub fn clock(&self) -> Option<ClockEstimate> {
        self.media.clock.estimate()
    }

    /// Derruba o canal de vídeo atual (diagnóstico/testes); ele se refaz sozinho.
    pub fn drop_video_channel(&self) {
        if let Some(c) = self.media.state.lock().client.as_ref() {
            c.drop_channel();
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
    media: &Arc<MediaCtl>,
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
    let cap_video = hello.flags & hello_flags::CAP_VIDEO != 0;
    log::info!(
        "conectado a {} ({:?}, {} Hz, {} amostras/quadro, câmera: {})",
        info.device_name,
        info.transport,
        ok.sample_rate,
        ok.frame_samples,
        if cap_video { "sim" } else { "não" }
    );
    let _ = events.send(SessionEvent::Connected(info));
    media.clock.reset();
    media.on_connected(
        ConnKeys {
            session_id: ok.session_id,
            mac_v: auth::video_mac(&pin, &hello.nonce, &nonce_c, ok.session_id),
            video_addr: resolve_video_addr(media.video_addr, p.addr),
        },
        cap_video,
    );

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
    let mut last_clock: Option<Instant> = None;
    let mut clocks_sent = 0u32;
    let mut burst_timeout = false;
    tcp.set_read_timeout(Some(IDLE_POLL)).ok();
    let result = loop {
        if stop.load(Relaxed) {
            break Ok(());
        }
        // troca de relógio só com celular novo (um antigo nunca recebe mensagens novas)
        if cap_video {
            let every = if clocks_sent < CLOCK_BURST { CLOCK_BURST_EVERY } else { CLOCK_EVERY };
            if last_clock.is_none_or(|t| t.elapsed() >= every) {
                last_clock = Some(Instant::now());
                clocks_sent = clocks_sent.saturating_add(1);
                send_ctrl(writer, &Message::Clock(clock::now_us()));
            }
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
        // durante a rajada de relógio, acorda a tempo do próximo CLOCK (o prazo de leitura do
        // socket também, senão cada leitura espera o prazo inteiro). Fora dela a leitura espera
        // até IDLE_POLL: o PING sai a cada ~1 s + RTT (o PONG acorda o laço) e o pedido de parada
        // não precisa de checagem periódica (`Session::stop` fecha o socket e a leitura volta
        // na hora).
        let in_burst = cap_video && clocks_sent < CLOCK_BURST;
        if in_burst != burst_timeout {
            burst_timeout = in_burst;
            tcp.set_read_timeout(Some(if in_burst { CLOCK_BURST_EVERY } else { IDLE_POLL })).ok();
        }
        let poll = if in_burst { CLOCK_BURST_EVERY } else { IDLE_POLL };
        match poll_frame(&mut tcp, &mut frames, Instant::now() + poll, stop) {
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
                    Message::ClockReply { t_pc, t_cel } => {
                        media.clock.add_sample(t_pc, t_cel, clock::now_us());
                    }
                    Message::MediaCaps(c) if cap_video => media.on_caps(c),
                    Message::VideoStatus(v) if cap_video => media.on_status(v),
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

/// Buffer de recepção UDP: o maior datagrama possível (alocado uma vez). Assim nenhum
/// datagrama é truncado nem vira erro (o Windows devolve `WSAEMSGSIZE` como `Err` quando o
/// buffer é menor que o datagrama), e o tamanho é checado depois.
const UDP_RECV_BUF: usize = 64 * 1024;
/// No máximo uma pausa por erro inesperado a cada intervalo destes.
const UDP_ERR_PAUSE_EVERY: Duration = Duration::from_millis(500);

/// O que fazer com um erro de `recv_from`.
#[derive(Debug, PartialEq, Eq)]
enum UdpErr {
    /// Prazo da leitura: normal, volta ao laço.
    Timeout,
    /// Erro "de datagrama" (ICMP de porta fechada, datagrama grande demais): ignora sem
    /// pausa — senão um atacante na rede mandando lixo faria o áudio passar fome.
    Ignore,
    /// Inesperado: pausa curta (limitada) para não girar a CPU.
    Other,
}

fn classify_udp_err(e: &std::io::Error) -> UdpErr {
    match e.kind() {
        ErrorKind::WouldBlock | ErrorKind::TimedOut => UdpErr::Timeout,
        ErrorKind::ConnectionReset | ErrorKind::ConnectionRefused | ErrorKind::ConnectionAborted | ErrorKind::Interrupted => UdpErr::Ignore,
        _ if is_msg_size(e) => UdpErr::Ignore,
        _ => UdpErr::Other,
    }
}

/// `WSAEMSGSIZE` (Windows) / `EMSGSIZE` (Unix): datagrama maior que o buffer.
fn is_msg_size(e: &std::io::Error) -> bool {
    #[cfg(windows)]
    let code = 10040;
    #[cfg(any(target_os = "linux", target_os = "android"))]
    let code = 90;
    #[cfg(all(unix, not(any(target_os = "linux", target_os = "android"))))]
    let code = 40;
    #[cfg(not(any(windows, unix)))]
    let code = i32::MIN;
    e.raw_os_error() == Some(code)
}

fn udp_loop(sock: &UdpSocket, peer: SocketAddr, session: u32, frame_bytes: usize, stop: &AtomicBool, playout: &Playout, net: &NetStats) {
    let punch = punch_packet(session);
    let mut last_punch: Option<Instant> = None;
    let max_pkt = max_udp_packet(frame_bytes);
    let mut buf = vec![0u8; UDP_RECV_BUF.max(max_pkt + 1)];
    let mut last_pause: Option<Instant> = None;
    while !stop.load(Relaxed) {
        if last_punch.is_none_or(|t| t.elapsed() >= PUNCH_EVERY) {
            last_punch = Some(Instant::now());
            let _ = sock.send_to(&punch, peer);
        }
        match sock.recv_from(&mut buf) {
            Ok((n, from)) => {
                // maior que o máximo válido: descarta (sem truncar)
                if n > max_pkt {
                    continue;
                }
                let Some(body) = accept_udp(&buf[..n], from, peer, session) else { continue };
                net.bytes.fetch_add(n as u64 + 28, Relaxed);
                net.packets.fetch_add(1, Relaxed);
                feed_audio(body, frame_bytes, playout);
            }
            Err(e) => match classify_udp_err(&e) {
                UdpErr::Timeout => {}
                // Windows devolve ConnectionReset (ICMP) se o celular ainda não abriu a porta
                UdpErr::Ignore => log::trace!("udp: {e}"),
                UdpErr::Other => {
                    log::trace!("udp: {e}");
                    // pausa "de verdade" no máximo uma vez a cada 500 ms; no resto só cede a
                    // CPU (um erro persistente não pode girar o laço a 100 %)
                    if last_pause.is_none_or(|t| t.elapsed() >= UDP_ERR_PAUSE_EVERY) {
                        last_pause = Some(Instant::now());
                        thread::sleep(Duration::from_millis(20));
                    } else {
                        thread::sleep(Duration::from_millis(1));
                    }
                }
            },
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

    #[test]
    fn loopback_default_video_addr_is_refused() {
        let lo: SocketAddr = "127.0.0.1:48650".parse().unwrap();
        let lan: SocketAddr = "192.168.0.10:48650".parse().unwrap();
        assert_eq!(resolve_video_addr(None, lo), None, "USB sem túnel confirmado: sem vídeo");
        assert_eq!(resolve_video_addr(None, "[::1]:48650".parse().unwrap()), None);
        assert_eq!(resolve_video_addr(Some(MediaOptions::usb_tunnel_video_addr()), lo), Some("127.0.0.1:48652".parse().unwrap()));
        assert_eq!(resolve_video_addr(None, lan), Some("192.168.0.10:48652".parse().unwrap()));
    }

    /// Sessão em loopback sem endereço de vídeo explícito: pedir vídeo é recusado (erro +
    /// evento), nenhum canal de vídeo é aberto e o áudio segue.
    #[test]
    fn usb_without_tunnel_refuses_video() {
        let phone = crate::sim::FakePhone::start(crate::sim::SimConfig::default()).unwrap();
        let addr = SocketAddr::from(([127, 0, 0, 1], phone.addr.port()));
        let p = Arc::new(Playout::new(StreamFormat { sample_rate: 48000, frame_samples: 480 }, crate::playout::LatencyProfile::Ultra));
        let (tx, rx) = mpsc::channel();
        let (mtx, mrx) = mpsc::channel();
        let s = Session::start_with_media(
            ConnectParams { addr, pin: "123456".into(), transport: Transport::Tcp, client_name: "t".into() },
            p,
            tx,
            MediaOptions { events: Some(mtx), ..Default::default() },
        );
        while !matches!(rx.recv_timeout(Duration::from_secs(5)).expect("conectar"), SessionEvent::Connected(_)) {}
        let dl = Instant::now() + Duration::from_secs(5);
        while s.phone_media().cap_video.is_none() {
            assert!(Instant::now() < dl);
            thread::sleep(Duration::from_millis(10));
        }
        let mut sel = MediaSelection::audio_only();
        sel.video = true;
        assert!(matches!(s.set_media(sel), Err(MediaError::Start(_))));
        assert!(!s.phone_media().video_channel_running);
        assert!(mrx.try_iter().any(|e| matches!(e, MediaEvent::VideoError(_))));
        s.stop();
    }

    #[test]
    fn udp_error_classification() {
        use std::io::Error;
        assert_eq!(classify_udp_err(&Error::from(ErrorKind::WouldBlock)), UdpErr::Timeout);
        assert_eq!(classify_udp_err(&Error::from(ErrorKind::ConnectionReset)), UdpErr::Ignore);
        #[cfg(windows)]
        assert_eq!(classify_udp_err(&Error::from_raw_os_error(10040)), UdpErr::Ignore);
        #[cfg(target_os = "linux")]
        assert_eq!(classify_udp_err(&Error::from_raw_os_error(90)), UdpErr::Ignore);
        assert_eq!(classify_udp_err(&Error::other("x")), UdpErr::Other);
    }

    /// Datagramas enormes (lixo de um atacante na rede) são descartados sem atrasar o áudio
    /// válido que vem logo depois.
    #[test]
    fn oversized_datagrams_are_dropped_quickly() {
        let rx_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        rx_sock.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
        let tx_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        let peer = tx_sock.local_addr().unwrap();
        let to = rx_sock.local_addr().unwrap();
        let fb = 480 * 2;
        let p = Arc::new(Playout::new(StreamFormat { sample_rate: 48000, frame_samples: 480 }, crate::playout::LatencyProfile::Ultra));
        let net = Arc::new(NetStats::default());
        let stop = Arc::new(AtomicBool::new(false));
        let (p2, n2, s2) = (p.clone(), net.clone(), stop.clone());
        let h = thread::spawn(move || udp_loop(&rx_sock, peer, 7, fb, &s2, &p2, &n2));
        let junk = vec![0u8; 60_000];
        for _ in 0..200 {
            let _ = tx_sock.send_to(&junk, to);
        }
        let frame = vec![0u8; fb];
        let mut pkt = 7u32.to_le_bytes().to_vec();
        build_audio(&mut pkt, 1, Some(&frame), None);
        // o lixo pode encher o buffer do kernel e o próprio kernel descartar o pacote válido
        // (acontece no CI): reenvia até ele passar; o que se testa é o laço não travar no lixo
        let dl = Instant::now() + Duration::from_secs(3);
        let mut last_send = Instant::now() - Duration::from_secs(1);
        while net.packets.load(Relaxed) == 0 {
            assert!(Instant::now() < dl, "pacote válido não chegou");
            if last_send.elapsed() >= Duration::from_millis(100) {
                tx_sock.send_to(&pkt, to).unwrap();
                last_send = Instant::now();
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert!(net.packets.load(Relaxed) >= 1);
        stop.store(true, Relaxed);
        h.join().unwrap();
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
