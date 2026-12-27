//! Orquestrador do app desktop: liga sessão, áudio, descoberta, USB e preferências, e
//! publica o estado, os medidores e os números do vídeo para a interface (trait [`Notify`]).

use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering::{Relaxed, SeqCst};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use bezra_mic_core::adb::{Adb, AdbDevice};
use bezra_mic_core::auth::normalize_pin;
use bezra_mic_core::avsync;
use bezra_mic_core::discovery::Discovery;
use bezra_mic_core::dsp::{Engine as NoiseEngine, NoiseMode};
use bezra_mic_core::output::{self, AudioEngine, OutputInfo};
use bezra_mic_core::playout::{LatencyProfile, Playout, StreamFormat};
use bezra_mic_core::protocol::{CameraFacing, FailReason, MediaCaps, PhoneState, Transport, VideoState, VideoStatus, TCP_PORT};
use bezra_mic_core::session::{ConnectParams, MediaError, MediaEvent, MediaOptions, MediaSelection, Session, SessionEvent, SessionInfo};
use bezra_mic_core::video::{MirrorMode, VideoHub, VideoOptions, VideoStreamInfo};
use parking_lot::Mutex;
use serde::Serialize;

use crate::preview::{FrameSink, Preview, PreviewSize};
use crate::settings::{SavedDevice, Settings};
use crate::vcam::{self, Feeder, FeederCtl, FeederState, VcamProbe};

/// Quem mostra o motor na tela. Os métodos são chamados de threads do motor (nunca da thread
/// da interface): a implementação repassa para o laço de eventos da janela.
pub trait Notify: Send + Sync + 'static {
    /// Estado novo (só quando mudou).
    fn state(&self, snap: Snapshot);
    /// Medidores do áudio, ~20 Hz, só com a janela visível.
    fn meter(&self, m: Meter);
    /// Números do vídeo, ~4 Hz, só com a janela visível e a câmera em uso.
    fn video(&self, v: VideoMeter);
    /// O instalador da atualização começou: o app precisa fechar.
    fn quit(&self);
}

#[derive(Debug, Clone, PartialEq)]
enum TargetKind {
    Wifi(SocketAddr),
    Usb(String),
}

#[derive(Debug, Clone)]
struct Target {
    kind: TargetKind,
    pin: String,
    device_id: Option<String>,
    /// USB: o túnel do vídeo (48652) foi criado.
    video_tunnel: bool,
}

#[derive(Debug, Clone, Serialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ConnView {
    /// idle | connecting | connected | reconnecting | error
    pub status: String,
    pub message: Option<String>,
    pub device_name: Option<String>,
    pub device_id: Option<String>,
    /// wifi | usb
    pub transport: Option<String>,
    pub address: Option<String>,
    pub sample_rate: Option<u32>,
    pub frame_ms: Option<f32>,
    pub redundancy: bool,
    pub connected_at_ms: Option<u64>,
    pub attempt: u32,
    /// Aviso enviado pelo celular (ex.: falha no microfone), mostrado na tela.
    pub phone_notice: Option<String>,
    /// 1 = atenção, 2 = erro
    pub phone_notice_level: u8,
    /// Motivo do erro para a interface agir (ex.: "bad_pin" = pedir o PIN de novo).
    pub code: Option<String>,
    /// Para tentar de novo após o erro: Wi-Fi = "ip:porta"; USB = serial.
    pub retry_address: Option<String>,
}

/// Atualização do app (aparece como faixa no topo da janela).
#[derive(Debug, Clone, Serialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UpdateView {
    /// checking | available | downloading | ready | installing | error
    pub state: String,
    pub version: String,
    pub notes: String,
    pub progress: f32,
    pub message: Option<String>,
    /// Instala pelo próprio app (Windows); nos outros sistemas abre a página de download.
    pub in_app: bool,
}

#[derive(Debug, Clone, Serialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UsbView {
    pub adb_found: bool,
    pub adb_path: Option<String>,
    pub devices: Vec<UsbDeviceView>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UsbDeviceView {
    pub serial: String,
    pub state: String,
    pub model: String,
    pub saved: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FoundView {
    pub id: String,
    pub name: String,
    pub address: String,
    pub busy: bool,
    pub saved: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SavedView {
    pub id: String,
    pub name: String,
    pub last_address: Option<String>,
    pub usb: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct OutputView {
    pub name: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub buffer_frames: Option<u32>,
}

impl From<OutputInfo> for OutputView {
    fn from(o: OutputInfo) -> Self {
        Self { name: o.name, sample_rate: o.sample_rate, channels: o.channels, buffer_frames: o.buffer_frames }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub conn: ConnView,
    pub phone_muted: bool,
    pub phone_battery: Option<u8>,
    pub muted: bool,
    pub gain_db: f32,
    pub latency: String,
    pub noise: String,
    /// Rede neural da redução de ruído nesta CPU ("DeepFilterNet" ou "RNNoise").
    pub noise_engine: String,
    pub auto_reconnect: bool,
    pub connect_on_start: bool,
    pub start_minimized: bool,
    pub close_to_tray: bool,
    pub theme: String,
    pub shortcut: String,
    /// O atalho global de mudo foi registrado (falso = outro programa já usa).
    pub shortcut_ok: bool,
    pub outputs: Vec<String>,
    pub output_device: Option<String>,
    pub output: Option<OutputView>,
    pub output_error: Option<String>,
    pub virtual_cable: Option<String>,
    pub monitor_enabled: bool,
    pub monitor_device: Option<String>,
    pub monitor: Option<OutputView>,
    pub monitor_error: Option<String>,
    pub discovered: Vec<FoundView>,
    pub saved: Vec<SavedView>,
    pub usb: UsbView,
    pub platform: String,
    pub version: String,
    pub pc_name: String,
    pub linux_virtual_mic: bool,
    /// Windows: instalação do microfone virtual em andamento.
    pub vmic_installing: bool,
    pub update: Option<UpdateView>,
    pub video: VideoView,
}

/// Uma câmera do celular, como a interface mostra.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CameraView {
    pub id: String,
    pub label: String,
    /// front | back | external | other
    pub facing: String,
    pub torch: bool,
    /// Resoluções (480p/720p/1080p) que esta câmera entrega.
    pub resolutions: Vec<String>,
    pub fps60: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StreamView {
    pub width: u16,
    pub height: u16,
    pub coded_width: u16,
    pub coded_height: u16,
    pub rotation: u16,
    pub mirror: bool,
    pub fps: u8,
}

impl From<VideoStreamInfo> for StreamView {
    fn from(i: VideoStreamInfo) -> Self {
        Self { width: i.width, height: i.height, coded_width: i.coded_width, coded_height: i.coded_height, rotation: i.rotation, mirror: i.mirror, fps: i.fps }
    }
}

#[derive(Debug, Clone, Serialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct VcamView {
    pub enabled: bool,
    /// 720 | 1080
    pub height: u16,
    pub probe: VcamProbe,
    pub state: FeederState,
}

/// Câmera do celular: escolhas do usuário, o que o celular oferece e o estado agora.
#[derive(Debug, Clone, Serialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct VideoView {
    /// audio | camera | both
    pub mode: String,
    /// off | waiting | starting | streaming | reconnecting | unsupported | permission |
    /// unavailable | usb_tunnel | error
    pub state: String,
    pub message: Option<String>,
    /// `None` antes de conectar; `false` = app do celular antigo.
    pub cap_video: Option<bool>,
    pub cameras: Vec<CameraView>,
    pub camera_id: Option<String>,
    pub resolution: String,
    pub fps: u8,
    pub kbps: u16,
    /// auto | on | off
    pub mirror: String,
    pub torch: bool,
    pub torch_available: bool,
    pub av_sync: bool,
    pub stream: Option<StreamView>,
    pub preview_overlay: bool,
    pub preview_visible: bool,
    pub vcam: VcamView,
}

/// Números do vídeo para a sobreposição da prévia (`bzmic://video`, ~4 Hz).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoMeter {
    pub active: bool,
    pub fps: f32,
    pub fps_in: f32,
    pub kbps: f32,
    pub latency_ms: Option<f32>,
    pub latency_p95_ms: Option<f32>,
    pub decode_ms: f32,
    pub width: u32,
    pub height: u32,
    pub dropped: u64,
    pub gaps: u64,
    pub reconnects: u64,
    pub av_delay_ms: f32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Meter {
    pub peak_db: f32,
    pub rms_db: f32,
    pub active: bool,
    pub rtt_ms: f32,
    pub jitter_ms: f32,
    pub buffer_ms: f32,
    pub target_ms: f32,
    pub latency_ms: f32,
    pub received: u64,
    pub concealed: u64,
    pub late: u64,
    pub underruns: u64,
    pub loss_pct: f32,
    pub kbps: f32,
    pub drift_ppm: i32,
}

/// O que se sabe da câmera do celular na sessão atual.
#[derive(Debug, Clone, Default)]
struct MediaInfo {
    cap_video: Option<bool>,
    caps: Option<MediaCaps>,
    status: Option<VideoStatus>,
    stream: Option<VideoStreamInfo>,
    channel_connected: bool,
    channel_message: Option<String>,
    error: Option<String>,
}

type SessionSlot = Option<(Session, Receiver<SessionEvent>)>;

struct Inner {
    settings: Settings,
    session: SessionSlot,
    /// Muda a cada troca de sessão: eventos de uma sessão antiga (já lidos da fila) são ignorados.
    session_gen: u64,
    media_rx: Option<Receiver<MediaEvent>>,
    media: MediaInfo,
    /// Última seleção entregue à sessão (evita reenviar a mesma).
    applied: Option<MediaSelection>,
    target: Option<Target>,
    conn: ConnView,
    connected_info: Option<SessionInfo>,
    phone: Option<PhoneState>,
    muted: bool,
    /// Tenta conectar sozinho a celulares conhecidos (desligado quando o usuário desconecta).
    auto_mode: bool,
    reconnect_at: Option<Instant>,
    attempts: u32,
    /// Falhas seguidas da conexão automática (sem nunca conectar) e quando tentar de novo.
    auto_fails: u32,
    auto_next: Option<Instant>,
    /// Quando a sessão atual ficou "conectada" (para detectar conexões que caem logo).
    connected_since: Option<Instant>,
    /// Quedas seguidas logo após conectar.
    flaps: u32,
    /// Motivo da última queda (mostrado enquanto reconecta).
    last_reason: Option<String>,
    vmic_installing: bool,
    update: Option<UpdateView>,
    /// Instalador baixado e o SHA-256 conferido (conferido de novo antes de executar).
    update_file: Option<(PathBuf, String)>,
    outputs: Vec<String>,
    usb: UsbView,
    last_net: (Instant, u64),
    kbps: f32,
    last_snapshot: Option<Snapshot>,
    window_visible: bool,
}

impl Inner {
    /// Tira a sessão atual (para parar fora da trava: parar espera as threads por alguns
    /// segundos) e invalida os eventos dela que ainda estejam na fila.
    fn take_session(&mut self) -> SessionSlot {
        self.session_gen = self.session_gen.wrapping_add(1);
        self.session.take()
    }

    /// Conexão automática falhou: espera 2, 4, 8… até 60 s antes de tentar de novo.
    fn note_auto_fail(&mut self) {
        self.auto_fails = self.auto_fails.saturating_add(1);
        self.auto_next = Some(Instant::now() + auto_backoff(self.auto_fails));
    }
}

/// Espera da conexão automática depois de `fails` falhas seguidas.
fn auto_backoff(fails: u32) -> Duration {
    Duration::from_secs((1u64 << fails.clamp(1, 6)).min(60))
}

/// Para uma sessão (espera as threads). Chame sem a trava `inner`.
fn stop_session(old: SessionSlot) {
    if let Some((s, _)) = old {
        s.stop();
    }
}

pub struct Engine {
    /// `None` no motor sem janela dos testes.
    app: Option<Arc<dyn Notify>>,
    /// Pasta de dados locais do usuário (instaladores baixados da atualização).
    local_data_dir: Option<PathBuf>,
    settings_path: PathBuf,
    inner: Mutex<Inner>,
    /// Serializa as gravações do `settings.json` (feitas fora da trava `inner`).
    save_lock: Mutex<()>,
    /// O `settings.json` já existia ao abrir.
    had_settings: bool,
    /// Uma verificação de atualização por vez.
    update_busy: AtomicBool,
    shortcut_ok: AtomicBool,
    playout: Arc<Playout>,
    audio: AudioEngine,
    discovery: Option<Discovery>,
    adb: Mutex<Option<Adb>>,
    resource_dir: Option<PathBuf>,
    pc_name: String,
    started: Instant,
    /// Destino dos quadros da câmera, o mesmo para todas as sessões (a prévia e a câmera
    /// virtual não precisam assinar de novo a cada reconexão).
    hub: Arc<VideoHub>,
    preview: Mutex<Option<Preview>>,
    vcam: Mutex<Option<Feeder>>,
    vcam_ctl: Arc<FeederCtl>,
    vcam_probe: Mutex<(Option<Instant>, VcamProbe)>,
    /// Porta do canal de vídeo (testes: o celular simulado em outra porta). `None` = 48652.
    #[cfg(test)]
    pub video_port: Mutex<Option<u16>>,
}

fn pc_name() -> String {
    std::env::var("COMPUTERNAME")
        .ok()
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok().map(|s| s.trim().to_string()))
        .or_else(|| std::env::var("HOSTNAME").ok())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "PC".into())
}

fn platform() -> &'static str {
    if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    }
}

fn to_db(x: f32) -> f32 {
    if x <= 1e-6 {
        -120.0
    } else {
        20.0 * x.log10()
    }
}

fn fail_message(r: FailReason, retry_ms: u32) -> String {
    match r {
        FailReason::BadPin => "PIN incorreto. Confira o PIN que aparece na tela do celular.".into(),
        FailReason::LockedOut => format!("Muitas tentativas erradas. Tente de novo em {} s.", retry_ms.div_ceil(1000)),
        FailReason::Busy => "O celular já está transmitindo para outro computador.".into(),
        FailReason::Version => "Versões incompatíveis: atualize o app do celular e do PC.".into(),
        FailReason::Unknown(c) => format!("Conexão recusada (código {c})."),
    }
}

/// Texto vindo da rede (nome do celular, avisos, motivos de queda): sem caracteres de
/// controle nem de direção do texto (evita nomes "disfarçados") e com tamanho limitado.
pub fn display_text(s: &str, max_chars: usize) -> String {
    let clean: String = s
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'))
        .take(max_chars)
        .collect();
    clean.trim().to_string()
}

const NAME_MAX: usize = 64;
const MESSAGE_MAX: usize = 300;

/// PIN digitado pelo usuário: `Ok(None)` = não informado (usa o salvo).
fn user_pin(pin: Option<String>) -> Result<Option<String>, String> {
    let Some(p) = pin else { return Ok(None) };
    if p.len() > 32 {
        return Err("O PIN tem 6 dígitos.".into());
    }
    let p = normalize_pin(&p);
    if p.is_empty() {
        Ok(None)
    } else if valid_pin(&p) {
        Ok(Some(p))
    } else {
        Err("O PIN tem 6 dígitos.".into())
    }
}

fn valid_pin(p: &str) -> bool {
    (4..=8).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit())
}

fn latency_name(s: &str) -> &'static str {
    match LatencyProfile::from_name(s) {
        LatencyProfile::Ultra => "ultra",
        LatencyProfile::Balanced => "balanced",
        LatencyProfile::Stable => "stable",
    }
}

pub fn parse_address(s: &str) -> Result<SocketAddr, String> {
    let s = s.trim();
    if s.is_empty() {
        return Err("Digite o IP que aparece no celular.".into());
    }
    if s.len() > 253 || s.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("Endereço inválido.".into());
    }
    if let Ok(a) = s.parse::<SocketAddr>() {
        return Ok(a);
    }
    if let Ok(ip) = s.parse::<IpAddr>() {
        return Ok(SocketAddr::new(ip, TCP_PORT));
    }
    let with_port = if s.contains(':') { s.to_string() } else { format!("{s}:{TCP_PORT}") };
    with_port
        .to_socket_addrs()
        .ok()
        .and_then(|mut it| it.find(|a| a.is_ipv4()))
        .ok_or_else(|| format!("Endereço inválido: \"{s}\""))
}

// ------------------------------------------------------------ câmera: escolhas

pub const MEDIA_MODES: [&str; 3] = ["audio", "camera", "both"];
pub const RESOLUTIONS: [(&str, u16); 3] = [("480p", 480), ("720p", 720), ("1080p", 1080)];
const MAX_KBPS: u16 = 20_000;
const CAMERA_ID_MAX: usize = 64;

fn res_height(name: &str) -> u16 {
    RESOLUTIONS.iter().find(|(n, _)| *n == name).map(|(_, h)| *h).unwrap_or(720)
}

fn mirror_code(m: &str) -> u8 {
    match m {
        "on" => 1,
        "off" => 2,
        _ => 0,
    }
}

fn facing_name(f: CameraFacing) -> &'static str {
    match f {
        CameraFacing::Front => "front",
        CameraFacing::Back => "back",
        CameraFacing::External => "external",
        CameraFacing::Unknown(_) => "other",
    }
}

/// A câmera que vale para este celular: a preferida (se ainda existir), senão a traseira.
fn chosen_camera<'a>(s: &Settings, device_id: Option<&str>, caps: Option<&'a MediaCaps>) -> (String, Option<&'a bezra_mic_core::protocol::CameraInfo>) {
    let pref = device_id.and_then(|d| s.camera_by_device.get(d)).cloned();
    let Some(caps) = caps.filter(|c| !c.cameras.is_empty()) else { return (pref.unwrap_or_default(), None) };
    let cam = pref
        .as_deref()
        .and_then(|p| caps.cameras.iter().find(|c| c.id == p))
        .or_else(|| caps.cameras.iter().find(|c| c.facing == CameraFacing::Back))
        .unwrap_or(&caps.cameras[0]);
    (cam.id.clone(), Some(cam))
}

/// Tamanho pedido ao celular: o da câmera mais perto da resolução escolhida (lado menor),
/// preferindo 16:9; sem a lista do celular, o tamanho nominal.
fn pick_size(cam: Option<&bezra_mic_core::protocol::CameraInfo>, target: u16, fps: u8) -> (u16, u16, u8) {
    let nominal = (((target as u32 * 16 / 9 + 1) & !1) as u16, target, fps);
    let Some(cam) = cam.filter(|c| !c.sizes.is_empty()) else { return nominal };
    let score = |z: &bezra_mic_core::protocol::CameraSize| {
        let short = z.width.min(z.height) as i32;
        let long = z.width.max(z.height) as i32;
        let aspect = (long * 9 - short * 16).abs() * 100 / (short * 16).max(1);
        ((short - target as i32).abs(), aspect, -(long))
    };
    let best = cam.sizes.iter().filter(|z| z.width > 0 && z.height > 0).min_by_key(|z| score(z));
    match best {
        Some(z) => (z.width, z.height, if z.max_fps > 0 { fps.min(z.max_fps) } else { fps }),
        None => nominal,
    }
}

/// Resoluções que a câmera entrega (pelo lado menor do maior tamanho).
fn camera_resolutions(cam: &bezra_mic_core::protocol::CameraInfo) -> Vec<String> {
    let best = cam.sizes.iter().map(|z| z.width.min(z.height)).max().unwrap_or(0);
    if cam.sizes.is_empty() {
        return RESOLUTIONS.iter().map(|(n, _)| n.to_string()).collect();
    }
    RESOLUTIONS.iter().filter(|(_, h)| best + 8 >= *h).map(|(n, _)| n.to_string()).collect()
}

/// A seleção de mídia a partir das preferências (e da lista de câmeras, quando já chegou).
pub fn build_selection(s: &Settings, device_id: Option<&str>, caps: Option<&MediaCaps>) -> MediaSelection {
    let mode = s.media_mode.as_str();
    let (camera_id, cam) = chosen_camera(s, device_id, caps);
    let (width, height, fps) = pick_size(cam, res_height(&s.video_resolution), if s.video_fps == 60 { 60 } else { 30 });
    MediaSelection {
        audio: mode != "camera",
        video: mode == "camera" || mode == "both",
        camera_id,
        width,
        height,
        fps,
        kbps: s.video_kbps.min(MAX_KBPS),
        torch: s.torch && cam.is_none_or(|c| c.torch),
    }
}

fn media_error(e: MediaError) -> String {
    match e {
        MediaError::Unsupported => "Atualize o app do celular para usar a câmera.".into(),
        MediaError::SendFailed => "Não consegui falar com o celular. Ele vai reconectar sozinho.".into(),
        MediaError::Start(m) => format!("Não consegui abrir o vídeo: {m}"),
    }
}

impl Engine {
    /// Motor do app com janela: pastas do usuário e de recursos em [`crate::paths`].
    pub fn new(app: Arc<dyn Notify>) -> Arc<Engine> {
        let config_dir = crate::paths::config_dir().unwrap_or_else(|| PathBuf::from("."));
        Self::build(Some(app), config_dir, crate::paths::local_data_dir(), crate::paths::resource_dir())
    }

    /// Motor sem janela (testes ponta a ponta): nada é emitido.
    #[cfg(test)]
    pub fn new_headless(config_dir: PathBuf) -> Arc<Engine> {
        Self::build(None, config_dir, None, None)
    }

    fn build(app: Option<Arc<dyn Notify>>, config_dir: PathBuf, local_data_dir: Option<PathBuf>, resource_dir: Option<PathBuf>) -> Arc<Engine> {
        let settings_path = config_dir.join("settings.json");
        // já havia preferências (app instalado antes): serve para avisar da atualização
        let had_settings = settings_path.exists();
        let settings = Settings::load(&settings_path);

        #[cfg(target_os = "linux")]
        if settings.output_device.as_deref() == Some(LINUX_VIRTUAL_OUTPUT) {
            let _ = linux_virtual_mic(true);
        }

        let playout = Arc::new(Playout::new(
            StreamFormat { sample_rate: 48_000, frame_samples: 480 },
            LatencyProfile::from_name(&settings.latency),
        ));
        playout.set_gain_db(settings.gain_db);
        playout.set_noise(NoiseMode::from_name(&settings.noise));
        let audio = AudioEngine::start(playout.clone());
        let discovery = Discovery::start().map_err(|e| log::error!("descoberta indisponível: {e}")).ok();
        let adb = Adb::locate(resource_dir.as_deref());
        if let Some(a) = &adb {
            log::info!("ADB: {}", a.path().display());
        }

        let outputs = output::output_device_names();
        let auto_mode = settings.connect_on_start;
        let vcam_ctl = Arc::new(FeederCtl::default());
        vcam_ctl.mirror.store(mirror_code(&settings.video_mirror), Relaxed);
        let vcam_on = settings.vcam_enabled;
        vcam::set_resource_dir(resource_dir.clone());
        let engine = Arc::new(Engine {
            app,
            local_data_dir,
            settings_path,
            inner: Mutex::new(Inner {
                settings,
                session: None,
                session_gen: 0,
                media_rx: None,
                media: MediaInfo::default(),
                applied: None,
                target: None,
                conn: ConnView { status: "idle".into(), ..Default::default() },
                connected_info: None,
                phone: None,
                muted: false,
                auto_mode,
                reconnect_at: None,
                attempts: 0,
                auto_fails: 0,
                auto_next: None,
                connected_since: None,
                flaps: 0,
                last_reason: None,
                vmic_installing: false,
                update: None,
                update_file: None,
                outputs,
                usb: UsbView::default(),
                last_net: (Instant::now(), 0),
                kbps: 0.0,
                last_snapshot: None,
                window_visible: true,
            }),
            save_lock: Mutex::new(()),
            had_settings,
            update_busy: AtomicBool::new(false),
            shortcut_ok: AtomicBool::new(true),
            playout,
            audio,
            discovery,
            adb: Mutex::new(adb),
            resource_dir,
            pc_name: pc_name(),
            started: Instant::now(),
            hub: VideoHub::new(),
            preview: Mutex::new(None),
            vcam: Mutex::new(None),
            vcam_ctl,
            vcam_probe: Mutex::new((None, VcamProbe::default())),
            #[cfg(test)]
            video_port: Mutex::new(None),
        });
        engine.apply_outputs();
        if vcam_on {
            engine.start_vcam();
        }
        let e2 = engine.clone();
        thread::Builder::new().name("bzmic-supervisor".into()).spawn(move || e2.supervise()).expect("supervisor");
        if engine.app.is_some() {
            let e3 = engine.clone();
            thread::Builder::new().name("bzmic-update".into()).spawn(move || e3.update_loop()).expect("update");
        }
        engine
    }

    // ------------------------------------------------------------ atualização

    /// Confere novas versões 10 s depois de abrir e a cada 6 h. No Windows já baixa o
    /// instalador em segundo plano, para a atualização ser um clique só.
    fn update_loop(self: Arc<Self>) {
        thread::sleep(Duration::from_secs(10));
        loop {
            self.check_update_once();
            thread::sleep(Duration::from_secs(6 * 3600));
        }
    }

    fn set_update(&self, f: impl FnOnce(&mut UpdateView)) {
        let mut g = self.inner.lock();
        if let Some(u) = g.update.as_mut() {
            f(u);
        }
        drop(g);
        self.schedule_emit();
    }

    fn check_update_once(&self) {
        // a verificação periódica e o "Tentar de novo" não podem baixar duas vezes ao mesmo tempo
        if self.update_busy.swap(true, SeqCst) {
            return;
        }
        self.check_update_inner();
        self.update_busy.store(false, SeqCst);
    }

    fn check_update_inner(&self) {
        {
            let g = self.inner.lock();
            if matches!(g.update.as_ref().map(|u| u.state.as_str()), Some("downloading" | "ready" | "installing")) {
                return;
            }
        }
        // o usuário pediu para tentar de novo: a faixa mostra "procurando" até sair o resultado
        let checking = || self.inner.lock().update.as_ref().is_some_and(|u| u.state == "checking");
        let rel = match crate::updater::check() {
            Ok(Some(r)) => r,
            Ok(None) => {
                if checking() {
                    self.inner.lock().update = None;
                    self.schedule_emit();
                }
                return;
            }
            Err(e) => {
                log::info!("atualização: {e}");
                // verificação em segundo plano sem faixa na tela: não incomoda (tenta de novo em 6 h)
                if checking() {
                    self.set_update(|u| {
                        u.state = "error".into();
                        u.message = Some("Não consegui procurar a atualização. Verifique a conexão com a internet e tente de novo mais tarde.".into());
                    });
                }
                return;
            }
        };
        log::info!("atualização disponível: {}", rel.version);
        let in_app = cfg!(windows) && rel.asset.is_some();
        {
            let mut g = self.inner.lock();
            g.update = Some(UpdateView {
                state: "available".into(),
                version: rel.version.clone(),
                notes: rel.notes.clone(),
                progress: 0.0,
                message: None,
                in_app,
            });
        }
        self.schedule_emit();
        if !in_app {
            return;
        }
        let Some(asset) = rel.asset else { return };
        self.set_update(|u| u.state = "downloading".into());
        // pasta do próprio app (por usuário), não a pasta temporária compartilhada
        let dir = self
            .local_data_dir
            .clone()
            .unwrap_or_else(|| std::env::temp_dir().join("br.com.bezratech.mic"))
            .join("updates");
        match crate::updater::download(&asset, &dir, |p| self.set_update(|u| u.progress = p)) {
            Ok(file) => {
                self.inner.lock().update_file = Some(file);
                self.set_update(|u| {
                    u.state = "ready".into();
                    u.progress = 1.0;
                });
            }
            Err(e) => {
                log::warn!("atualização: {e}");
                self.set_update(|u| {
                    u.state = "error".into();
                    u.message = Some(format!("Não consegui baixar a atualização: {e}"));
                });
            }
        }
    }

    /// Botão "Atualizar agora". Windows: instala por cima e reabre o app. Outros sistemas:
    /// abre a página de download.
    pub fn install_update(self: &Arc<Self>) -> Result<(), String> {
        // um clique = uma ação, por mais chamadas que a interface mande em sequência
        if !crate::updater::UPDATE_CLICK_GATE.try_pass() {
            log::warn!("clique repetido em \"atualizar\" ignorado");
            return Ok(());
        }
        let (file, state) = {
            let g = self.inner.lock();
            (g.update_file.clone(), g.update.as_ref().map(|u| u.state.clone()))
        };
        match (state.as_deref(), file) {
            (Some("ready"), Some((path, sha256))) => {
                // primeiro a tela "Atualizando o Bezra Mic" aparece; só depois o instalador
                // (silencioso) começa e o app fecha. O instalador reabre o app ao terminar.
                self.set_update(|u| u.state = "installing".into());
                let eng = self.clone();
                thread::spawn(move || {
                    thread::sleep(Duration::from_millis(1600));
                    log::info!("instalando atualização: {}", path.display());
                    let r = crate::updater::launch_installer(&path, &sha256);
                    match r {
                        Ok(()) => {
                            thread::sleep(Duration::from_millis(400));
                            // fecha o app (o instalador troca os arquivos e o abre de novo)
                            eng.shutdown();
                            match &eng.app {
                                Some(app) => app.quit(),
                                None => log::warn!("instalador aberto sem janela para fechar"),
                            }
                        }
                        Err(e) => {
                            log::warn!("atualização: {e}");
                            eng.inner.lock().update_file = None;
                            eng.set_update(|u| {
                                u.state = "error".into();
                                u.message = Some(e);
                            });
                        }
                    }
                });
                Ok(())
            }
            (Some("error"), _) => {
                // tenta de novo, mostrando "procurando" (antes a faixa sumia como se estivesse tudo certo)
                self.set_update(|u| {
                    u.state = "checking".into();
                    u.message = None;
                    u.progress = 0.0;
                });
                if self.app.is_some() {
                    let me = self.clone();
                    thread::spawn(move || me.check_update_once());
                }
                Ok(())
            }
            (Some("downloading"), _) => Err("A atualização ainda está sendo baixada.".into()),
            (Some("installing"), _) => Ok(()), // clique repetido: o instalador já foi aberto
            // só abre a página quando há mesmo uma versão nova sem download pelo app
            (Some("available"), _) => {
                if self.app.is_none() {
                    return Err("sem janela".into());
                }
                crate::updater::open_in_browser(crate::updater::RELEASES_PAGE)
            }
            _ => Ok(()),
        }
    }

    // ------------------------------------------------------------ saídas

    /// Grava o `settings.json` com as preferências atuais. Nunca com a trava `inner`: gravar
    /// espera o disco (fsync) e travaria a interface e o supervisor.
    fn save_settings(&self) {
        let _w = self.save_lock.lock();
        // cópia feita já com a vez de gravar: a última gravação sempre leva o estado mais novo
        let s = self.inner.lock().settings.clone();
        s.save(&self.settings_path);
    }

    fn apply_outputs(&self) {
        let mut g = self.inner.lock();
        let mut save = false;
        if g.settings.output_device.is_none() {
            // primeira execução: escolhe o cabo virtual automaticamente
            if let Some(cable) = g.outputs.iter().find(|n| output::is_virtual_cable(n) && n.to_lowercase().contains("input")).or_else(|| g.outputs.iter().find(|n| output::is_virtual_cable(n))) {
                g.settings.output_device = Some(cable.clone());
                save = true;
            }
        }
        let main = g.settings.output_device.clone();
        let monitor = if g.settings.monitor_enabled { g.settings.monitor_device.clone().or_else(output::default_output_name) } else { None };
        drop(g);
        if save {
            self.save_settings();
        }
        self.audio.set_main(main.map(|n| if n == LINUX_VIRTUAL_OUTPUT { linux_output_device() } else { n }));
        self.audio.set_monitor(monitor);
    }

    pub fn set_output(&self, name: Option<String>) {
        self.inner.lock().settings.output_device = name.clone();
        self.save_settings();
        match name {
            Some(n) if n == LINUX_VIRTUAL_OUTPUT => self.audio.set_main(Some(linux_output_device())),
            Some(n) => self.audio.set_main(Some(n)),
            None => self.audio.set_main(None),
        }
        self.schedule_emit();
    }

    pub fn set_monitor(&self, enabled: bool, name: Option<String>) {
        let target = {
            let mut g = self.inner.lock();
            g.settings.monitor_enabled = enabled;
            if name.is_some() {
                g.settings.monitor_device = name;
            }
            if enabled { g.settings.monitor_device.clone().or_else(output::default_output_name) } else { None }
        };
        self.save_settings();
        self.audio.set_monitor(target);
        self.schedule_emit();
    }

    /// Ganho vale na hora; `persist` grava no disco (a interface só pede ao soltar o controle,
    /// e não a cada passo do arrasto).
    pub fn set_gain(&self, db: f32, persist: bool) {
        if !db.is_finite() {
            return;
        }
        let db = db.clamp(-24.0, 24.0);
        self.playout.set_gain_db(db);
        self.inner.lock().settings.gain_db = db;
        if persist {
            self.save_settings();
        }
    }

    pub fn set_noise(&self, mode: String) {
        let m = NoiseMode::from_name(&mode);
        self.playout.set_noise(m);
        self.inner.lock().settings.noise = m.name().into();
        self.save_settings();
        self.schedule_emit();
    }

    pub fn set_latency(&self, profile: String) {
        let name = latency_name(&profile);
        self.playout.set_profile(LatencyProfile::from_name(name));
        self.inner.lock().settings.latency = name.into();
        self.save_settings();
        self.schedule_emit();
    }

    pub fn set_pref(&self, key: &str, value: &serde_json::Value) -> Result<(), String> {
        let mut g = self.inner.lock();
        let s = &mut g.settings;
        match key {
            "autoReconnect" => s.auto_reconnect = value.as_bool().unwrap_or(true),
            "connectOnStart" => s.connect_on_start = value.as_bool().unwrap_or(true),
            "startMinimized" => s.start_minimized = value.as_bool().unwrap_or(false),
            "closeToTray" => s.close_to_tray = value.as_bool().unwrap_or(true),
            "theme" => s.theme = if value.as_str() == Some("light") { "light" } else { "dark" }.into(),
            "previewOverlay" => s.preview_overlay = value.as_bool().unwrap_or(true),
            "previewVisible" => s.preview_visible = value.as_bool().unwrap_or(true),
            _ => return Err(format!("preferência desconhecida: {key}")),
        }
        drop(g);
        self.save_settings();
        self.schedule_emit();
        Ok(())
    }

    #[cfg(test)]
    pub fn settings(&self) -> Settings {
        self.inner.lock().settings.clone()
    }

    /// Chamado uma vez ao abrir: devolve a versão atual se o app acabou de ser atualizado
    /// (outra versão na última abertura) e grava a atual. A 1.3.x guardava a versão no
    /// navegador embutido; com preferências já gravadas e sem versão, conta como atualização.
    pub fn take_updated_version(&self) -> Option<String> {
        let current = env!("CARGO_PKG_VERSION");
        let prev = {
            let mut g = self.inner.lock();
            let prev = g.settings.last_version.clone();
            if prev.as_deref() == Some(current) {
                return None;
            }
            g.settings.last_version = Some(current.into());
            prev
        };
        self.save_settings();
        match prev {
            Some(p) => (p != current).then(|| current.into()),
            None => self.had_settings.then(|| current.into()),
        }
    }

    // ------------------------------------------------------------ mudo

    pub fn set_muted(&self, muted: bool) {
        self.playout.set_muted(muted);
        let mut g = self.inner.lock();
        g.muted = muted;
        if let Some((s, _)) = &g.session {
            s.set_mute(muted);
        }
        drop(g);
        // o menu da bandeja acompanha pelo estado (`muted`)
        self.schedule_emit();
    }

    /// lib.rs avisa se o atalho global de mudo não pôde ser registrado.
    pub fn set_shortcut_ok(&self, ok: bool) {
        self.shortcut_ok.store(ok, Relaxed);
        self.schedule_emit();
    }

    pub fn toggle_mute(&self) {
        let m = self.inner.lock().muted;
        self.set_muted(!m);
    }

    // ------------------------------------------------------------ conexão

    pub fn connect_wifi(&self, address: &str, pin: Option<String>, device_id: Option<String>) -> Result<(), String> {
        let addr = parse_address(address)?;
        let pin = match user_pin(pin)? {
            Some(p) => p,
            None => {
                let g = self.inner.lock();
                let saved = device_id
                    .as_deref()
                    .and_then(|id| g.settings.device(id))
                    .or_else(|| g.settings.devices.iter().find(|d| d.last_addr.as_deref().and_then(|a| a.parse::<IpAddr>().ok()) == Some(addr.ip())));
                saved.map(|d| d.pin.clone()).filter(|p| valid_pin(p)).ok_or("PIN_REQUIRED")?
            }
        };
        self.start(Target { kind: TargetKind::Wifi(addr), pin, device_id, video_tunnel: true }, true);
        Ok(())
    }

    pub fn connect_usb(&self, serial: &str, pin: Option<String>) -> Result<(), String> {
        self.connect_usb_as(serial, pin, true)
    }

    /// `user` = pedido pelo usuário (zera as esperas da conexão automática).
    fn connect_usb_as(&self, serial: &str, pin: Option<String>, user: bool) -> Result<(), String> {
        // o serial vai como argumento para o adb: nada de opções ("-x") nem textos enormes
        if serial.is_empty() || serial.len() > 128 || serial.starts_with('-') || serial.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err("Celular não encontrado no cabo. Reconecte o USB.".into());
        }
        let pin = match user_pin(pin)? {
            Some(p) => p,
            None => self.inner.lock().settings.device_by_serial(serial).map(|d| d.pin.clone()).filter(|p| valid_pin(p)).ok_or("PIN_REQUIRED")?,
        };
        let video_tunnel = self.prepare_usb(serial)?;
        let device_id = self.inner.lock().settings.device_by_serial(serial).map(|d| d.id.clone());
        self.start(Target { kind: TargetKind::Usb(serial.to_string()), pin, device_id, video_tunnel }, user);
        Ok(())
    }

    fn adb(&self) -> Option<Adb> {
        let mut g = self.adb.lock();
        if g.is_none() {
            *g = Adb::locate(self.resource_dir.as_deref());
        }
        g.clone()
    }

    /// Prepara os túneis do cabo. `Ok(false)`: o áudio funciona, mas o túnel do vídeo falhou.
    fn prepare_usb(&self, serial: &str) -> Result<bool, String> {
        let adb = self.adb().ok_or("ADB não encontrado. Reinstale o Bezra Mic ou instale o Android Platform-Tools.")?;
        let devs = adb.devices()?;
        let d = devs.iter().find(|d| d.serial == serial).ok_or("Celular não encontrado no cabo. Reconecte o USB.")?;
        match d.state.as_str() {
            "device" => {}
            "unauthorized" => return Err("Toque em \"Permitir\" na janela de depuração USB que apareceu no celular.".into()),
            other => return Err(format!("Celular em estado \"{other}\". Reconecte o cabo.")),
        }
        adb.forward_media(serial).map_err(|e| format!("Falha ao preparar o túnel USB: {e}"))
    }

    fn start(&self, target: Target, user: bool) {
        let (old, auto_retry) = {
            let mut g = self.inner.lock();
            if user {
                g.attempts = 0;
                g.flaps = 0;
                g.last_reason = None;
                g.auto_mode = true;
                g.auto_fails = 0;
                g.auto_next = None;
            }
            g.reconnect_at = None;
            (g.take_session(), !user && g.auto_fails > 0)
        };
        stop_session(old);
        let (addr, transport) = match &target.kind {
            TargetKind::Wifi(a) => (*a, Transport::Udp),
            TargetKind::Usb(_) => (SocketAddr::from(([127, 0, 0, 1], TCP_PORT)), Transport::Tcp),
        };
        let (tx, rx) = mpsc::channel();
        let (mtx, mrx) = mpsc::channel();
        // a escolha do usuário (áudio/câmera, câmera preferida deste celular, tamanho) vai junto
        // e é aplicada assim que a sessão autentica — vale para conexão nova e reconexão
        let selection = {
            let g = self.inner.lock();
            build_selection(&g.settings, target.device_id.as_deref(), None)
        };
        let session = Session::start_with_media(
            ConnectParams { addr, pin: target.pin.clone(), transport, client_name: self.pc_name.clone() },
            self.playout.clone(),
            tx,
            MediaOptions {
                events: Some(mtx),
                // USB: vídeo só pelo túnel confirmado do adb (sem ele, 127.0.0.1:48652 pode ser outro programa)
                video_addr: self.video_addr_override(addr).or_else(|| {
                    (matches!(target.kind, TargetKind::Usb(_)) && target.video_tunnel)
                        .then(bezra_mic_core::session::MediaOptions::usb_tunnel_video_addr)
                }),
                selection: Some(selection.clone()),
                // o espelho é aplicado na prévia e na câmera virtual (dá para mudar sem reconectar)
                video: VideoOptions { decode: true, mirror: MirrorMode::Never, apply_rotation: true },
                hub: Some(self.hub.clone()),
            },
        );
        let mut g = self.inner.lock();
        // outra conexão pode ter começado ao mesmo tempo (dois cliques, conexão automática):
        // a anterior é parada depois de soltar a trava, nunca destruída com ela presa
        let prev = g.take_session();
        g.media_rx = Some(mrx);
        g.media = MediaInfo::default();
        g.applied = Some(selection);
        let attempt = g.attempts;
        g.conn = ConnView {
            status: if attempt > 0 { "reconnecting" } else { "connecting" }.into(),
            transport: Some(if transport == Transport::Tcp { "usb" } else { "wifi" }.into()),
            address: Some(match &target.kind {
                TargetKind::Wifi(a) => a.ip().to_string(),
                TargetKind::Usb(s) => format!("USB · {s}"),
            }),
            device_name: g.conn.device_name.clone().filter(|_| attempt > 0),
            // nova tentativa automática: continua mostrando por que a anterior falhou
            message: g.last_reason.clone().filter(|_| attempt > 0 || auto_retry),
            attempt,
            ..Default::default()
        };
        g.target = Some(target);
        g.session = Some((session, rx));
        drop(g);
        stop_session(prev);
        self.schedule_emit();
    }

    pub fn disconnect(&self) {
        let old = {
            let mut g = self.inner.lock();
            g.auto_mode = false;
            g.reconnect_at = None;
            g.target = None;
            g.connected_info = None;
            g.phone = None;
            g.media = MediaInfo::default();
            g.media_rx = None;
            g.applied = None;
            g.conn = ConnView { status: "idle".into(), ..Default::default() };
            g.take_session()
        };
        stop_session(old);
        self.schedule_emit();
    }

    pub fn forget_device(&self, id: &str) {
        let mut g = self.inner.lock();
        g.settings.devices.retain(|d| d.id != id);
        if g.settings.last_device.as_deref() == Some(id) {
            g.settings.last_device = None;
        }
        drop(g);
        self.save_settings();
        self.schedule_emit();
    }

    pub fn refresh_usb(&self) -> UsbView {
        let view = match self.adb() {
            None => UsbView { adb_found: false, ..Default::default() },
            Some(adb) => {
                let saved: Vec<String> = self.inner.lock().settings.devices.iter().filter_map(|d| d.usb_serial.clone()).collect();
                match adb.devices() {
                    Ok(list) => UsbView {
                        adb_found: true,
                        adb_path: Some(adb.path().display().to_string()),
                        devices: list
                            .into_iter()
                            .map(|AdbDevice { serial, state, model }| UsbDeviceView { saved: saved.contains(&serial), serial, state, model })
                            .collect(),
                        error: None,
                    },
                    Err(e) => UsbView { adb_found: true, adb_path: Some(adb.path().display().to_string()), devices: vec![], error: Some(e) },
                }
            }
        };
        self.inner.lock().usb = view.clone();
        self.schedule_emit();
        view
    }

    /// Windows: baixa e instala o VB-CABLE (bloqueia até terminar; chame fora da thread da UI).
    pub fn install_windows_virtual_mic(&self) -> Result<&'static str, String> {
        {
            let mut g = self.inner.lock();
            if g.vmic_installing {
                return Err("A instalação já está em andamento.".into());
            }
            g.vmic_installing = true;
        }
        self.schedule_emit();
        let script = self
            .resource_dir
            .as_ref()
            .map(|r| r.join("resources").join("windows").join("install-virtual-mic.ps1"))
            .filter(|p| p.exists())
            .or_else(|| self.resource_dir.as_ref().map(|r| r.join("windows").join("install-virtual-mic.ps1")))
            .unwrap_or_default();
        let res = crate::vmic::install(&script);
        // o dispositivo novo aparece na lista: escolhe o cabo sozinho
        let outs = output::output_device_names();
        {
            let mut g = self.inner.lock();
            g.vmic_installing = false;
            g.outputs = outs;
            if res.is_ok() && !g.settings.output_device.as_deref().map(output::is_virtual_cable).unwrap_or(false) {
                g.settings.output_device = None; // apply_outputs escolhe o cabo
            }
        }
        self.apply_outputs();
        self.schedule_emit();
        res
    }

    pub fn create_linux_virtual_mic(&self) -> Result<(), String> {
        linux_virtual_mic(true)?;
        self.inner.lock().outputs = output::output_device_names();
        self.set_output(Some(LINUX_VIRTUAL_OUTPUT.into()));
        Ok(())
    }

    pub fn set_window_visible(&self, v: bool) {
        self.inner.lock().window_visible = v;
        if !v {
            // janela na bandeja: ninguém vê a prévia (a interface liga de novo ao voltar)
            self.stop_preview();
        }
    }

    pub fn shutdown(&self) {
        self.stop_preview();
        if let Some(f) = self.vcam.lock().take() {
            f.stop();
        }
        let (old, serial) = {
            let mut g = self.inner.lock();
            g.auto_mode = false;
            g.reconnect_at = None;
            let serial = match g.target.take().map(|t| t.kind) {
                Some(TargetKind::Usb(s)) => Some(s),
                _ => None,
            };
            (g.take_session(), serial)
        };
        let usb = serial.and_then(|s| self.adb.lock().clone().map(|a| (a, s)));
        // parar a sessão e desfazer os túneis do adb pode levar segundos (adb travado, celular
        // sumido): faz em segundo plano e espera pouco, para o app fechar na hora
        let (tx, rx) = mpsc::channel();
        let spawned = thread::Builder::new().name("bzmic-shutdown".into()).spawn(move || {
            stop_session(old);
            if let Some((adb, serial)) = usb {
                adb.remove_media_forwards(&serial);
            }
            let _ = tx.send(());
        });
        if spawned.is_ok() && rx.recv_timeout(Duration::from_millis(1500)).is_err() {
            log::warn!("encerramento demorou; saindo sem esperar a limpeza");
        }
    }

    // ------------------------------------------------------------ câmera

    #[cfg(test)]
    fn video_addr_override(&self, control: SocketAddr) -> Option<SocketAddr> {
        self.video_port.lock().map(|p| SocketAddr::new(control.ip(), p))
    }

    #[cfg(not(test))]
    fn video_addr_override(&self, _control: SocketAddr) -> Option<SocketAddr> {
        None // IP do controle : 48652 (USB: 127.0.0.1, pelo túnel do adb)
    }


    #[cfg(test)]
    pub fn hub(&self) -> Arc<VideoHub> {
        self.hub.clone()
    }

    /// Recalcula a seleção e entrega à sessão, se mudou. Sem sessão, fica para a próxima conexão.
    fn apply_media(&self) -> Result<(), String> {
        let mut g = self.inner.lock();
        let device = g.conn.device_id.clone().or_else(|| g.target.as_ref().and_then(|t| t.device_id.clone()));
        let sel = build_selection(&g.settings, device.as_deref(), g.media.caps.as_ref());
        if g.applied.as_ref() == Some(&sel) {
            return Ok(());
        }
        let Some((session, _)) = &g.session else { return Ok(()) };
        let res = session.set_media(sel.clone());
        g.applied = Some(sel.clone());
        if sel.video {
            g.media.error = None;
        }
        drop(g);
        self.schedule_emit();
        res.map_err(media_error)
    }

    fn save_and_apply(&self, f: impl FnOnce(&mut Settings)) -> Result<(), String> {
        f(&mut self.inner.lock().settings);
        self.save_settings();
        let r = self.apply_media();
        self.schedule_emit();
        r
    }

    /// audio | camera | both
    pub fn set_media_mode(&self, mode: &str) -> Result<(), String> {
        if !MEDIA_MODES.contains(&mode) {
            return Err("Modo inválido.".into());
        }
        let r = self.save_and_apply(|s| s.media_mode = mode.into());
        if mode == "audio" {
            self.stop_preview();
        } else {
            // primeira vez usando a câmera: a Bezra Cam já liga, para aparecer nos outros apps
            let first = {
                let g = self.inner.lock();
                !g.settings.vcam_touched && !g.settings.vcam_enabled && vcam::probe().supported
            };
            if first {
                let _ = self.set_vcam(true, None);
            }
        }
        r
    }

    /// Câmera do celular conectado (lembrada para este celular).
    pub fn set_camera(&self, id: &str) -> Result<(), String> {
        let device = {
            let g = self.inner.lock();
            if id.is_empty() || id.len() > CAMERA_ID_MAX || id.chars().any(char::is_control) {
                return Err("Câmera inválida.".into());
            }
            let known = g.media.caps.as_ref().is_some_and(|c| c.cameras.iter().any(|c| c.id == id));
            if !known {
                return Err("Essa câmera não está mais disponível no celular.".into());
            }
            g.conn.device_id.clone().ok_or("Conecte o celular primeiro.")?
        };
        self.save_and_apply(|s| {
            s.camera_by_device.insert(device, id.to_string());
        })
    }

    pub fn set_video_format(&self, resolution: &str, fps: u8, kbps: u16) -> Result<(), String> {
        if !RESOLUTIONS.iter().any(|(n, _)| *n == resolution) {
            return Err("Resolução inválida.".into());
        }
        if fps != 30 && fps != 60 {
            return Err("Use 30 ou 60 quadros por segundo.".into());
        }
        if kbps > MAX_KBPS {
            return Err("Qualidade inválida.".into());
        }
        self.save_and_apply(|s| {
            s.video_resolution = resolution.into();
            s.video_fps = fps;
            s.video_kbps = kbps;
        })
    }

    pub fn set_mirror(&self, mode: &str) -> Result<(), String> {
        if !matches!(mode, "auto" | "on" | "off") {
            return Err("Opção de espelho inválida.".into());
        }
        self.vcam_ctl.mirror.store(mirror_code(mode), Relaxed);
        self.save_and_apply(|s| s.video_mirror = mode.into())
    }

    pub fn set_torch(&self, on: bool) -> Result<(), String> {
        self.save_and_apply(|s| s.torch = on)
    }

    pub fn set_av_sync(&self, on: bool) -> Result<(), String> {
        if !on {
            self.vcam_ctl.delay_ms.store(0, Relaxed);
        }
        self.save_and_apply(|s| s.av_sync = on)
    }

    /// Pede de novo a lista de câmeras ao celular (ex.: depois de dar a permissão lá).
    pub fn refresh_cameras(&self) -> Result<(), String> {
        let g = self.inner.lock();
        let (s, _) = g.session.as_ref().ok_or("Conecte o celular primeiro.")?;
        s.query_media().map_err(media_error)
    }

    // ------------------------------------------------------------ câmera virtual

    fn start_vcam(&self) {
        let h = self.inner.lock().settings.vcam_height;
        let (w, h) = if h == 1080 { (1920, 1080) } else { (1280, 720) };
        let old = self.vcam.lock().replace(Feeder::start(self.hub.clone(), self.vcam_ctl.clone(), w, h, 30, vcam::open));
        if let Some(f) = old {
            f.stop();
        }
    }

    pub fn set_vcam(&self, enabled: bool, height: Option<u16>) -> Result<(), String> {
        if let Some(h) = height {
            if h != 720 && h != 1080 {
                return Err("Tamanho inválido.".into());
            }
        }
        let restart = {
            let mut g = self.inner.lock();
            let changed = height.is_some_and(|h| h != g.settings.vcam_height);
            g.settings.vcam_enabled = enabled;
            g.settings.vcam_touched = true;
            if let Some(h) = height {
                g.settings.vcam_height = h;
            }
            changed
        };
        self.save_settings();
        let running = self.vcam.lock().is_some();
        if enabled && (!running || restart) {
            self.start_vcam();
        } else if !enabled {
            let old = self.vcam.lock().take();
            if let Some(f) = old {
                f.stop();
            }
        }
        self.vcam_probe.lock().0 = None;
        self.schedule_emit();
        Ok(())
    }

    /// Windows: registra a Bezra Cam (botão "Instalar/Reparar"). Nos outros sistemas, explica.
    pub fn install_vcam(&self) -> Result<String, String> {
        let r = vcam::install();
        self.vcam_probe.lock().0 = None;
        self.schedule_emit();
        r
    }

    fn vcam_view(&self, s: &Settings) -> VcamView {
        let probe = {
            let mut p = self.vcam_probe.lock();
            if p.0.is_none_or(|t| t.elapsed() > Duration::from_secs(5)) {
                *p = (Some(Instant::now()), vcam::probe());
            }
            p.1.clone()
        };
        VcamView { enabled: s.vcam_enabled, height: s.vcam_height, probe, state: self.vcam_ctl.state.lock().clone() }
    }

    // ------------------------------------------------------------ prévia

    /// Liga a prévia: quadros já decodificados, reduzidos para `size` (o tamanho em pixels em
    /// que a interface mostra a prévia) e entregues em RGBA a `sink`, a no máximo `max_fps`.
    pub fn start_preview(&self, sink: FrameSink, size: Arc<PreviewSize>, max_fps: u32) -> Result<(), String> {
        let p = Preview::start(self.hub.clone(), self.vcam_ctl.clone(), sink, size, max_fps);
        let old = self.preview.lock().replace(p);
        if let Some(o) = old {
            o.stop();
        }
        Ok(())
    }

    pub fn stop_preview(&self) {
        let old = self.preview.lock().take();
        if let Some(o) = old {
            o.stop();
        }
    }

    fn video_view(&self, g: &Inner) -> VideoView {
        let s = &g.settings;
        let m = &g.media;
        let connected = g.conn.status == "connected";
        let device = g.conn.device_id.as_deref();
        let (camera_id, cam) = chosen_camera(s, device, m.caps.as_ref());
        let cameras = m
            .caps
            .as_ref()
            .map(|c| {
                c.cameras
                    .iter()
                    .map(|c| CameraView {
                        id: c.id.clone(),
                        label: display_text(&c.label, NAME_MAX),
                        facing: facing_name(c.facing).into(),
                        torch: c.torch,
                        resolutions: camera_resolutions(c),
                        fps60: c.sizes.iter().any(|z| z.max_fps >= 60),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let usb_no_tunnel = matches!(g.target.as_ref(), Some(Target { kind: TargetKind::Usb(_), video_tunnel: false, .. }));
        let video_on = s.media_mode != "audio";
        let status_msg = m.status.as_ref().map(|v| display_text(&v.message, MESSAGE_MAX)).filter(|t| !t.is_empty());
        let (state, message): (&str, Option<String>) = if !video_on {
            ("off", None)
        } else if !connected {
            ("waiting", None)
        } else if m.cap_video == Some(false) {
            ("unsupported", Some("O app do celular é de uma versão sem câmera. Atualize o Bezra Mic no celular para usar a câmera.".into()))
        } else if usb_no_tunnel {
            ("usb_tunnel", Some("Não consegui abrir o túnel do vídeo pelo cabo. Reconecte o USB ou use o Wi-Fi.".into()))
        } else if m.caps.as_ref().is_some_and(|c| !c.permission) {
            ("permission", Some("Falta a permissão de câmera no celular. Abra o Bezra Mic no celular e toque em Permitir.".into()))
        } else if let Some(e) = &m.error {
            ("error", Some(e.clone()))
        } else if m.status.as_ref().is_some_and(|v| v.state == VideoState::Error) {
            ("error", Some(status_msg.clone().unwrap_or_else(|| "A câmera do celular não abriu. Ela pode estar em uso por outro app.".into())))
        } else if m.caps.as_ref().is_some_and(|c| !c.available) {
            ("unavailable", Some("A câmera do celular está ocupada (outro app usando ou celular bloqueado).".into()))
        } else if m.status.as_ref().is_some_and(|v| v.state == VideoState::Streaming) {
            if m.channel_connected {
                ("streaming", None)
            } else if m.channel_message.is_some() {
                ("reconnecting", m.channel_message.clone())
            } else {
                ("starting", None)
            }
        } else {
            ("starting", status_msg)
        };
        VideoView {
            mode: s.media_mode.clone(),
            state: state.into(),
            message,
            cap_video: if connected { m.cap_video } else { None },
            cameras,
            camera_id: (!camera_id.is_empty()).then_some(camera_id),
            resolution: s.video_resolution.clone(),
            fps: s.video_fps,
            kbps: s.video_kbps,
            mirror: s.video_mirror.clone(),
            torch: s.torch,
            torch_available: cam.is_some_and(|c| c.torch),
            av_sync: s.av_sync,
            stream: m.stream.map(Into::into),
            preview_overlay: s.preview_overlay,
            preview_visible: s.preview_visible,
            vcam: self.vcam_view(s),
        }
    }

    fn handle_media_event(&self, gen: u64, ev: MediaEvent) {
        let mut reapply = false;
        {
            let mut g = self.inner.lock();
            if g.session_gen != gen {
                return;
            }
            let m = &mut g.media;
            match ev {
                MediaEvent::Capabilities { cap_video } => m.cap_video = Some(cap_video),
                MediaEvent::MediaCaps(c) => {
                    m.caps = Some(c);
                    reapply = true;
                }
                MediaEvent::VideoStatus(v) => {
                    if v.state == VideoState::Streaming {
                        m.error = None;
                    }
                    m.status = Some(v);
                }
                MediaEvent::VideoConfig(i) => m.stream = Some(i),
                MediaEvent::VideoChannel { connected, message } => {
                    m.channel_connected = connected;
                    m.channel_message = (!connected).then(|| display_text(&message, MESSAGE_MAX)).filter(|t| !t.is_empty());
                }
                MediaEvent::VideoError(e) => m.error = Some(display_text(&e, MESSAGE_MAX)),
            }
        }
        if reapply {
            // a lista de câmeras chegou: câmera preferida, tamanho exato e lanterna
            if let Err(e) = self.apply_media() {
                log::warn!("câmera: {e}");
            }
        }
    }

    fn video_meter(&self) -> VideoMeter {
        let st = self.hub.stats.snapshot();
        let streaming = self.inner.lock().media.channel_connected;
        VideoMeter {
            active: streaming && st.frames_delivered > 0,
            fps: st.fps_out,
            fps_in: st.fps_in,
            kbps: st.kbps,
            latency_ms: st.latency_ms_median,
            latency_p95_ms: st.latency_ms_p95,
            decode_ms: st.decode_ms_avg,
            width: st.width,
            height: st.height,
            dropped: st.frames_dropped,
            gaps: st.seq_gaps,
            reconnects: st.reconnects,
            av_delay_ms: self.vcam_ctl.delay_ms.load(Relaxed) as f32,
        }
    }

    /// Sincronia com o áudio: atrasa a câmera virtual pela diferença das latências.
    fn update_av_delay(&self) {
        let g = self.inner.lock();
        let on = g.settings.av_sync && g.settings.media_mode == "both";
        let delay = match (&g.session, on) {
            (Some((s, _)), true) => {
                let out = self.audio.status.lock().main.clone();
                let a = avsync::audio_latency(&self.playout, &s.net, out.as_ref());
                let v = self.hub.stats.snapshot().latency_ms_median.unwrap_or(0.0);
                avsync::video_delay_for_sync(a.total_ms, v)
            }
            _ => 0.0,
        };
        drop(g);
        self.vcam_ctl.delay_ms.store(delay.round() as u32, Relaxed);
    }

    // ------------------------------------------------------------ estado

    pub fn snapshot(&self) -> Snapshot {
        let g = self.inner.lock();
        let audio = self.audio.status.lock().clone();
        let discovered = self
            .discovery
            .as_ref()
            .map(|d| d.list())
            .unwrap_or_default()
            .into_iter()
            .map(|f| FoundView { saved: g.settings.device(&f.id).is_some(), name: display_text(&f.name, NAME_MAX), id: f.id, address: f.addr.ip().to_string(), busy: f.busy })
            .collect();
        let s = &g.settings;
        let linux_vm = cfg!(target_os = "linux") && s.output_device.as_deref() == Some(LINUX_VIRTUAL_OUTPUT);
        Snapshot {
            conn: g.conn.clone(),
            phone_muted: g.phone.map(|p| p.muted).unwrap_or(false),
            phone_battery: g.phone.and_then(|p| (p.battery <= 100).then_some(p.battery)),
            muted: g.muted,
            gain_db: s.gain_db,
            latency: s.latency.clone(),
            noise: s.noise.clone(),
            noise_engine: NoiseEngine::preferred().label().into(),
            auto_reconnect: s.auto_reconnect,
            connect_on_start: s.connect_on_start,
            start_minimized: s.start_minimized,
            close_to_tray: s.close_to_tray,
            theme: s.theme.clone(),
            shortcut: s.mute_shortcut.clone(),
            shortcut_ok: self.shortcut_ok.load(Relaxed),
            outputs: g.outputs.clone(),
            output_device: s.output_device.clone(),
            output: audio.main.map(Into::into),
            output_error: audio.main_error,
            virtual_cable: if linux_vm { Some(LINUX_VIRTUAL_OUTPUT.into()) } else { g.outputs.iter().find(|n| output::is_virtual_cable(n)).cloned() },
            monitor_enabled: s.monitor_enabled,
            monitor_device: s.monitor_device.clone(),
            monitor: audio.monitor.map(Into::into),
            monitor_error: audio.monitor_error,
            discovered,
            saved: s
                .devices
                .iter()
                .map(|d| SavedView { id: d.id.clone(), name: d.name.clone(), last_address: d.last_addr.clone(), usb: d.usb_serial.is_some() })
                .collect(),
            usb: g.usb.clone(),
            platform: platform().into(),
            version: env!("CARGO_PKG_VERSION").into(),
            pc_name: self.pc_name.clone(),
            linux_virtual_mic: linux_vm,
            vmic_installing: g.vmic_installing,
            update: g.update.clone(),
            video: self.video_view(&g),
        }
    }

    /// Emite o estado se mudou (chamado a qualquer momento; barato).
    pub fn schedule_emit(&self) {
        let snap = self.snapshot();
        let mut g = self.inner.lock();
        if g.last_snapshot.as_ref() != Some(&snap) {
            g.last_snapshot = Some(snap.clone());
            drop(g);
            if let Some(app) = &self.app {
                app.state(snap);
            }
        }
    }

    fn meter(&self) -> Meter {
        let st = &self.playout.stats;
        let (peak, rms) = st.take_levels();
        let dsp_ms = self.playout.noise_delay_ms();
        let mut g = self.inner.lock();
        let (rtt_us, bytes) = g.session.as_ref().map(|(s, _)| (s.net.rtt_us.load(Relaxed), s.net.bytes.load(Relaxed))).unwrap_or((0, 0));
        let dt = g.last_net.0.elapsed().as_secs_f32();
        if dt >= 0.5 {
            let db = bytes.saturating_sub(g.last_net.1);
            let inst = if bytes >= g.last_net.1 { db as f32 * 8.0 / 1000.0 / dt } else { 0.0 };
            g.kbps = g.kbps * 0.5 + inst * 0.5;
            g.last_net = (Instant::now(), bytes);
        }
        let connected = g.conn.status == "connected";
        let frame_ms = g.conn.frame_ms.unwrap_or(10.0);
        let out_buf_ms = self
            .audio
            .status
            .lock()
            .main
            .as_ref()
            .map(|o| o.buffer_frames.unwrap_or(o.sample_rate / 100) as f32 / o.sample_rate as f32 * 1000.0)
            .unwrap_or(10.0);
        let received = st.received.load(Relaxed);
        let concealed = st.concealed.load(Relaxed);
        let buffer_ms = st.buffer_us.load(Relaxed) as f32 / 1000.0;
        let rtt_ms = rtt_us as f32 / 1000.0;
        Meter {
            peak_db: to_db(peak),
            rms_db: to_db(rms),
            active: connected && st.active.load(Relaxed),
            rtt_ms,
            jitter_ms: st.jitter_us.load(Relaxed) as f32 / 1000.0,
            buffer_ms,
            target_ms: st.target_us.load(Relaxed) as f32 / 1000.0,
            // captura no celular (1 quadro + buffer do AudioRecord ≈ 2 quadros) + rede (RTT/2)
            // + jitter buffer + redução de ruído + buffer da placa
            latency_ms: if connected { frame_ms * 2.0 + rtt_ms / 2.0 + buffer_ms + dsp_ms + out_buf_ms } else { 0.0 },
            received,
            concealed,
            late: st.late.load(Relaxed),
            underruns: st.underruns.load(Relaxed),
            loss_pct: if received + concealed > 0 { concealed as f32 * 100.0 / (received + concealed) as f32 } else { 0.0 },
            kbps: if connected { g.kbps } else { 0.0 },
            drift_ppm: st.drift_ppm.load(Relaxed) as i32,
        }
    }

    // ------------------------------------------------------------ supervisor

    /// `gen`: geração da sessão que produziu o evento (eventos de sessões antigas são ignorados).
    fn handle_event(&self, gen: u64, ev: SessionEvent) {
        let mut g = self.inner.lock();
        if g.session_gen != gen {
            log::debug!("evento de uma sessão antiga ignorado: {ev:?}");
            return;
        }
        // a sessão encerrada é parada só depois de soltar a trava
        let mut old: SessionSlot = None;
        let mut save = false;
        let mut apply = false;
        match ev {
            SessionEvent::Connecting => {}
            SessionEvent::Connected(mut info) => {
                info.device_name = display_text(&info.device_name, NAME_MAX);
                let target = g.target.clone();
                g.attempts = 0;
                g.auto_fails = 0;
                g.auto_next = None;
                g.connected_since = Some(Instant::now());
                g.conn = ConnView {
                    status: "connected".into(),
                    device_name: Some(info.device_name.clone()),
                    device_id: Some(info.device_id.clone()),
                    transport: g.conn.transport.clone(),
                    address: g.conn.address.clone(),
                    sample_rate: Some(info.sample_rate),
                    frame_ms: (info.sample_rate > 0).then_some(info.frame_samples as f32 * 1000.0 / info.sample_rate.max(1) as f32),
                    redundancy: info.redundancy,
                    connected_at_ms: Some(self.started.elapsed().as_millis() as u64),
                    ..Default::default()
                };
                if let Some(t) = target {
                    let (last_addr, usb_serial) = match &t.kind {
                        TargetKind::Wifi(a) => (Some(a.ip().to_string()), None),
                        TargetKind::Usb(s) => (None, Some(s.clone())),
                    };
                    g.settings.last_transport = Some(if usb_serial.is_some() { "usb" } else { "wifi" }.into());
                    g.settings.upsert_device(SavedDevice { id: info.device_id.clone(), name: info.device_name.clone(), pin: t.pin.clone(), last_addr, usb_serial });
                    g.settings.last_device = Some(info.device_id.clone());
                    save = true;
                    if let Some(t) = g.target.as_mut() {
                        t.device_id = Some(info.device_id.clone());
                    }
                }
                let muted = g.muted;
                if let Some((s, _)) = &g.session {
                    s.set_mute(muted);
                }
                g.connected_info = Some(info);
                // conexão pelo IP digitado: só agora se sabe qual celular é (câmera preferida dele)
                apply = true;
            }
            SessionEvent::PhoneState(p) => g.phone = Some(p),
            SessionEvent::PhoneNotice { level, text } => {
                if level == 0 {
                    g.conn.phone_notice = None;
                    g.conn.phone_notice_level = 0;
                } else {
                    g.conn.phone_notice = Some(display_text(&text, MESSAGE_MAX));
                    g.conn.phone_notice_level = level;
                }
            }
            SessionEvent::AuthFailed { reason, retry_after_ms } => {
                let msg = fail_message(reason, retry_after_ms);
                old = g.take_session();
                g.media = MediaInfo::default();
                g.reconnect_at = None;
                // PIN recusado: não apaga o aparelho salvo, porque essa resposta chega antes de o
                // "celular" provar que conhece o PIN (um falso na rede poderia apagar os pareamentos).
                // A conexão automática para; a interface pede o PIN novo, que substitui o salvo.
                let target = g.target.take();
                g.auto_mode = false;
                let (transport, retry_address) = match target.as_ref().map(|t| &t.kind) {
                    Some(TargetKind::Wifi(a)) => (Some("wifi".to_string()), Some(a.to_string())),
                    Some(TargetKind::Usb(s)) => (Some("usb".to_string()), Some(s.clone())),
                    None => (None, None),
                };
                let device_id = target.and_then(|t| t.device_id);
                let device_name = device_id.as_deref().and_then(|id| g.settings.device(id)).map(|d| d.name.clone()).or_else(|| g.conn.device_name.clone());
                g.conn = ConnView {
                    status: "error".into(),
                    message: Some(msg),
                    code: (reason == FailReason::BadPin).then(|| "bad_pin".into()),
                    retry_address,
                    transport,
                    device_id,
                    device_name,
                    ..Default::default()
                };
            }
            SessionEvent::Disconnected { reason, by_user, fatal } => {
                let reason = display_text(&reason, MESSAGE_MAX);
                old = g.take_session();
                g.phone = None;
                g.media = MediaInfo::default();
                let was_connected = g.connected_info.take().is_some();
                // conexão que cai em poucos segundos, várias vezes seguidas, não vai se resolver
                // reconectando: para e mostra o motivo, em vez de ficar num laço infinito
                let short = g.connected_since.take().map(|t| t.elapsed() < Duration::from_secs(10)).unwrap_or(false);
                if was_connected {
                    g.flaps = if short { g.flaps + 1 } else { 0 };
                }
                log::warn!("desconectado: {reason} (usuário: {by_user}, fatal: {fatal}, quedas seguidas: {})", g.flaps);
                g.last_reason = Some(reason.clone());
                if by_user || g.target.is_none() {
                    g.conn = ConnView { status: "idle".into(), ..Default::default() };
                } else if fatal || g.flaps >= 3 {
                    let msg = if fatal || g.flaps < 3 {
                        reason
                    } else {
                        format!("{reason}. A conexão caiu {} vezes seguidas, então parei de tentar.", g.flaps)
                    };
                    g.flaps = 0;
                    g.target = None;
                    g.auto_mode = false; // não reconectar sozinho até o usuário pedir
                    g.reconnect_at = None;
                    g.conn = ConnView { status: "error".into(), message: Some(msg), ..Default::default() };
                } else if g.settings.auto_reconnect && (was_connected || g.attempts > 0) {
                    g.attempts += 1;
                    let delay = Duration::from_millis((500 * g.attempts as u64).min(4000) + 700 * g.flaps as u64);
                    g.reconnect_at = Some(Instant::now() + delay);
                    let name = g.conn.device_name.clone();
                    g.conn = ConnView {
                        status: "reconnecting".into(),
                        message: Some(reason),
                        device_name: name,
                        transport: g.conn.transport.clone(),
                        address: g.conn.address.clone(),
                        attempt: g.attempts,
                        ..Default::default()
                    };
                } else {
                    // nunca conectou: a conexão automática espera cada vez mais antes de tentar de
                    // novo (antes tentava a cada segundo e o erro sumia antes de dar para ler)
                    g.target = None;
                    g.note_auto_fail();
                    g.conn = ConnView { status: "error".into(), message: Some(reason), ..Default::default() };
                }
            }
        }
        drop(g);
        stop_session(old);
        if save {
            self.save_settings();
        }
        if apply {
            let _ = self.apply_media();
        }
    }

    fn try_reconnect(&self) {
        let target = {
            let mut g = self.inner.lock();
            match g.reconnect_at {
                Some(t) if Instant::now() >= t => {}
                _ => return,
            }
            g.reconnect_at = None;
            let Some(mut t) = g.target.clone() else { return };
            // celular pode ter trocado de IP: usa o endereço visto pela descoberta
            if let (TargetKind::Wifi(addr), Some(id)) = (&t.kind, &t.device_id) {
                if let Some(f) = self.discovery.as_ref().and_then(|d| d.list().into_iter().find(|f| &f.id == id)) {
                    if f.addr != *addr {
                        t.kind = TargetKind::Wifi(f.addr);
                    }
                }
            }
            t
        };
        let mut target = target;
        if let TargetKind::Usb(serial) = &target.kind {
            match self.prepare_usb(serial) {
                Ok(v) => target.video_tunnel = v,
                Err(e) => {
                    let mut g = self.inner.lock();
                    g.attempts += 1;
                    g.reconnect_at = Some(Instant::now() + Duration::from_secs(2));
                    g.conn.message = Some(e);
                    g.conn.attempt = g.attempts;
                    return;
                }
            }
        }
        self.start(target, false);
    }

    /// Conecta sozinho a um celular conhecido assim que ele aparece (rede ou cabo).
    fn auto_connect(&self, check_usb: bool) {
        let (idle, auto, last, devices, last_transport) = {
            let g = self.inner.lock();
            let waiting = g.auto_next.is_some_and(|t| Instant::now() < t);
            let idle = !waiting && g.session.is_none() && g.reconnect_at.is_none() && matches!(g.conn.status.as_str(), "idle" | "error");
            (idle, g.auto_mode, g.settings.last_device.clone(), g.settings.devices.clone(), g.settings.last_transport.clone())
        };
        if !idle || !auto || devices.is_empty() {
            return;
        }
        if check_usb && devices.iter().any(|d| d.usb_serial.is_some()) {
            let usb = self.refresh_usb();
            let prefer_usb = last_transport.as_deref() == Some("usb");
            for d in usb.devices.iter().filter(|d| d.state == "device") {
                if let Some(saved) = devices.iter().find(|s| s.usb_serial.as_deref() == Some(&d.serial)) {
                    if prefer_usb || last.as_deref() == Some(&saved.id) {
                        if let Err(e) = self.connect_usb_as(&d.serial, Some(saved.pin.clone()), false) {
                            log::info!("conexão automática pelo cabo falhou: {e}");
                            self.inner.lock().note_auto_fail();
                        }
                        return;
                    }
                }
            }
        }
        if let Some(disc) = &self.discovery {
            let found = disc.list();
            let pick = found
                .iter()
                .filter(|f| !f.busy)
                .filter_map(|f| devices.iter().find(|d| d.id == f.id).map(|d| (f, d)))
                .max_by_key(|(f, _)| last.as_deref() == Some(&f.id));
            if let Some((f, d)) = pick {
                log::info!("conectando automaticamente a {}", d.name);
                self.start(Target { kind: TargetKind::Wifi(f.addr), pin: d.pin.clone(), device_id: Some(d.id.clone()), video_tunnel: true }, false);
            }
        }
    }

    fn supervise(self: Arc<Self>) {
        let mut tick: u64 = 0;
        loop {
            thread::sleep(Duration::from_millis(50));
            tick += 1;

            // eventos da sessão atual, marcados com a geração dela: se outra conexão começar
            // enquanto são tratados, os que sobraram da antiga não derrubam a nova
            let (gen, events, media) = {
                let g = self.inner.lock();
                let events: Vec<SessionEvent> = g.session.as_ref().map(|(_, rx)| rx.try_iter().collect()).unwrap_or_default();
                let media: Vec<MediaEvent> = g.media_rx.as_ref().map(|rx| rx.try_iter().collect()).unwrap_or_default();
                (g.session_gen, events, media)
            };
            let changed = !events.is_empty() || !media.is_empty();
            for ev in events {
                self.handle_event(gen, ev);
            }
            for ev in media {
                self.handle_media_event(gen, ev);
            }
            self.try_reconnect();

            // medidores a 20 Hz (só com a janela visível)
            let visible = self.inner.lock().window_visible;
            if let (true, Some(app)) = (visible, &self.app) {
                app.meter(self.meter());
                if tick.is_multiple_of(5) && self.inner.lock().settings.media_mode != "audio" {
                    app.video(self.video_meter());
                }
            }
            if tick.is_multiple_of(10) {
                self.update_av_delay();
                // só decodifica com alguém vendo: prévia aberta ou Bezra Cam ligada
                let watching = self.preview.lock().is_some() || self.vcam.lock().is_some();
                self.hub.set_decode_enabled(watching);
            }

            // listas lentas
            if tick.is_multiple_of(20) {
                if tick.is_multiple_of(60) {
                    let outs = output::output_device_names();
                    self.inner.lock().outputs = outs;
                }
                self.auto_connect(tick.is_multiple_of(60));
                self.schedule_emit();
            } else if changed {
                self.schedule_emit();
            }
        }
    }
}

// ------------------------------------------------------------ Linux: mic virtual

pub const LINUX_VIRTUAL_OUTPUT: &str = "Bezra Mic (virtual)";

fn linux_output_device() -> String {
    let outs = output::output_device_names();
    for want in ["pulse", "pipewire", "default"] {
        if let Some(n) = outs.iter().find(|n| n.as_str() == want) {
            return n.clone();
        }
    }
    "default".into()
}

#[cfg(target_os = "linux")]
fn linux_virtual_mic(create: bool) -> Result<(), String> {
    use std::process::Command;
    let sinks = Command::new("pactl").args(["list", "short", "sinks"]).output().map_err(|_| "pactl não encontrado (instale pulseaudio-utils ou pipewire-pulse)".to_string())?;
    let exists = String::from_utf8_lossy(&sinks.stdout).contains("BezraMic");
    if !exists && create {
        let run = |args: &[&str]| -> Result<(), String> {
            let o = Command::new("pactl").args(args).output().map_err(|e| e.to_string())?;
            if o.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&o.stderr).trim().to_string()) }
        };
        run(&["load-module", "module-null-sink", "sink_name=BezraMic", "sink_properties=device.description=Bezra-Mic-Cabo"])?;
        run(&["load-module", "module-remap-source", "master=BezraMic.monitor", "source_name=BezraMicIn", "source_properties=device.description=Bezra-Mic"])?;
    }
    // o plugin ALSA "pulse" respeita PULSE_SINK: nosso fluxo vai direto para o cabo virtual
    std::env::set_var("PULSE_SINK", "BezraMic");
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn linux_virtual_mic(_create: bool) -> Result<(), String> {
    Err("Disponível apenas no Linux".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_network_text() {
        assert_eq!(display_text("  Moto\u{202E}G84\n\u{0007} ", 64), "MotoG84");
        assert_eq!(display_text(&"a".repeat(500), 64).len(), 64);
    }

    #[test]
    fn validates_user_pin() {
        assert_eq!(user_pin(None), Ok(None));
        assert_eq!(user_pin(Some("".into())), Ok(None));
        assert_eq!(user_pin(Some("482 913".into())), Ok(Some("482913".into())));
        assert!(user_pin(Some("12".into())).is_err());
        assert!(user_pin(Some("1".repeat(40))).is_err());
        assert!(!valid_pin(""));
    }

    #[test]
    fn auto_connect_backs_off() {
        assert_eq!(auto_backoff(1), Duration::from_secs(2));
        assert_eq!(auto_backoff(2), Duration::from_secs(4));
        assert_eq!(auto_backoff(5), Duration::from_secs(32));
        assert_eq!(auto_backoff(6), Duration::from_secs(60));
        assert_eq!(auto_backoff(40), Duration::from_secs(60));
    }

    #[test]
    fn validates_address_and_latency() {
        assert_eq!(parse_address("192.168.0.14").unwrap(), SocketAddr::from(([192, 168, 0, 14], TCP_PORT)));
        assert_eq!(parse_address("10.0.0.2:5000").unwrap().port(), 5000);
        assert!(parse_address("").is_err());
        assert!(parse_address("1.2.3.4 -x").is_err());
        assert!(parse_address(&"a".repeat(300)).is_err());
        assert_eq!(latency_name("ultra"), "ultra");
        assert_eq!(latency_name("<script>"), "balanced");
    }

    #[test]
    fn announces_update_once() {
        let dir = std::env::temp_dir().join(format!("bzmic-ver-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // instalação nova: nada a avisar
        let e = Engine::new_headless(dir.clone());
        assert_eq!(e.take_updated_version(), None);
        e.shutdown();
        // versão antiga gravada: avisa uma vez só
        let path = dir.join("settings.json");
        let mut s = Settings::load(&path);
        s.last_version = Some("1.3.6".into());
        s.save(&path);
        let e = Engine::new_headless(dir.clone());
        assert_eq!(e.take_updated_version().as_deref(), Some(env!("CARGO_PKG_VERSION")).filter(|v| *v != "1.3.6"));
        assert_eq!(e.take_updated_version(), None);
        e.shutdown();
        // preferências da 1.3.x (sem versão gravada): conta como atualização
        let mut s = Settings::load(&path);
        s.last_version = None;
        s.save(&path);
        let e = Engine::new_headless(dir.clone());
        assert_eq!(e.take_updated_version().as_deref(), Some(env!("CARGO_PKG_VERSION")));
        e.shutdown();
        let _ = std::fs::remove_dir_all(dir);
    }
}
