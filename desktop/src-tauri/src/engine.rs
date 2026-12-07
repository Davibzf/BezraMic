//! Orquestrador do app desktop: liga sessão, áudio, descoberta, USB e preferências, e
//! publica o estado para a interface (`bzmic://state`) e os medidores (`bzmic://meter`).

use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::path::PathBuf;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use bezra_mic_core::adb::{Adb, AdbDevice};
use bezra_mic_core::auth::normalize_pin;
use bezra_mic_core::discovery::Discovery;
use bezra_mic_core::dsp::NoiseMode;
use bezra_mic_core::output::{self, AudioEngine, OutputInfo};
use bezra_mic_core::playout::{LatencyProfile, Playout, StreamFormat};
use bezra_mic_core::protocol::{FailReason, PhoneState, Transport, TCP_PORT};
use bezra_mic_core::session::{ConnectParams, Session, SessionEvent, SessionInfo};
use parking_lot::Mutex;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

use crate::settings::{SavedDevice, Settings};

pub const EV_STATE: &str = "bzmic://state";
pub const EV_METER: &str = "bzmic://meter";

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
}

/// Atualização do app (aparece como faixa no topo da janela).
#[derive(Debug, Clone, Serialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UpdateView {
    /// available | downloading | ready | installing | error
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
    pub auto_reconnect: bool,
    pub connect_on_start: bool,
    pub start_minimized: bool,
    pub close_to_tray: bool,
    pub theme: String,
    pub shortcut: String,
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

struct Inner {
    settings: Settings,
    session: Option<(Session, Receiver<SessionEvent>)>,
    target: Option<Target>,
    conn: ConnView,
    connected_info: Option<SessionInfo>,
    phone: Option<PhoneState>,
    muted: bool,
    /// Tenta conectar sozinho a celulares conhecidos (desligado quando o usuário desconecta).
    auto_mode: bool,
    reconnect_at: Option<Instant>,
    attempts: u32,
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

pub struct Engine {
    app: AppHandle,
    settings_path: PathBuf,
    inner: Mutex<Inner>,
    playout: Arc<Playout>,
    audio: AudioEngine,
    discovery: Option<Discovery>,
    adb: Mutex<Option<Adb>>,
    resource_dir: Option<PathBuf>,
    pc_name: String,
    started: Instant,
    pub tray_mute_item: Mutex<Option<tauri::menu::MenuItem<tauri::Wry>>>,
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

impl Engine {
    pub fn new(app: AppHandle) -> Arc<Engine> {
        let config_dir = app.path().app_config_dir().unwrap_or_else(|_| PathBuf::from("."));
        let settings_path = config_dir.join("settings.json");
        let settings = Settings::load(&settings_path);
        let resource_dir = app.path().resource_dir().ok();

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
        let engine = Arc::new(Engine {
            app,
            settings_path,
            inner: Mutex::new(Inner {
                settings,
                session: None,
                target: None,
                conn: ConnView { status: "idle".into(), ..Default::default() },
                connected_info: None,
                phone: None,
                muted: false,
                auto_mode,
                reconnect_at: None,
                attempts: 0,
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
            playout,
            audio,
            discovery,
            adb: Mutex::new(adb),
            resource_dir,
            pc_name: pc_name(),
            started: Instant::now(),
            tray_mute_item: Mutex::new(None),
        });
        engine.apply_outputs();
        let e2 = engine.clone();
        thread::Builder::new().name("bzmic-supervisor".into()).spawn(move || e2.supervise()).expect("supervisor");
        let e3 = engine.clone();
        thread::Builder::new().name("bzmic-update".into()).spawn(move || e3.update_loop()).expect("update");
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
        {
            let g = self.inner.lock();
            if matches!(g.update.as_ref().map(|u| u.state.as_str()), Some("downloading" | "ready" | "installing")) {
                return;
            }
        }
        let rel = match crate::updater::check() {
            Ok(Some(r)) => r,
            Ok(None) => return,
            Err(e) => {
                log::info!("atualização: {e}");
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
            .app
            .path()
            .app_local_data_dir()
            .unwrap_or_else(|_| std::env::temp_dir().join("br.com.bezratech.mic"))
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
    pub fn install_update(&self) -> Result<(), String> {
        let (file, state) = {
            let g = self.inner.lock();
            (g.update_file.clone(), g.update.as_ref().map(|u| u.state.clone()))
        };
        match (state.as_deref(), file) {
            (Some("ready"), Some((path, sha256))) => {
                self.set_update(|u| u.state = "installing".into());
                log::info!("instalando atualização: {}", path.display());
                if let Err(e) = crate::updater::launch_installer(&path, &sha256) {
                    log::warn!("atualização: {e}");
                    self.inner.lock().update_file = None;
                    self.set_update(|u| {
                        u.state = "error".into();
                        u.message = Some(e.clone());
                    });
                    return Err(e);
                }
                // o instalador precisa do app fechado; ele reabre o Bezra Mic ao terminar
                let app = self.app.clone();
                thread::spawn(move || {
                    thread::sleep(Duration::from_millis(400));
                    crate::quit(&app);
                });
                Ok(())
            }
            (Some("error"), _) => {
                // tenta de novo
                self.inner.lock().update = None;
                let me = self.app.state::<Arc<Engine>>().inner().clone();
                thread::spawn(move || me.check_update_once());
                Ok(())
            }
            (Some("downloading"), _) => Err("A atualização ainda está sendo baixada.".into()),
            (Some("installing"), _) => Ok(()), // clique repetido: o instalador já foi aberto
            _ => {
                use tauri_plugin_opener::OpenerExt;
                self.app.opener().open_url(crate::updater::RELEASES_PAGE, None::<&str>).map_err(|e| e.to_string())
            }
        }
    }

    // ------------------------------------------------------------ saídas

    fn apply_outputs(&self) {
        let mut g = self.inner.lock();
        if g.settings.output_device.is_none() {
            // primeira execução: escolhe o cabo virtual automaticamente
            if let Some(cable) = g.outputs.iter().find(|n| output::is_virtual_cable(n) && n.to_lowercase().contains("input")).or_else(|| g.outputs.iter().find(|n| output::is_virtual_cable(n))) {
                g.settings.output_device = Some(cable.clone());
                g.settings.save(&self.settings_path);
            }
        }
        let main = g.settings.output_device.clone();
        let monitor = if g.settings.monitor_enabled { g.settings.monitor_device.clone().or_else(output::default_output_name) } else { None };
        drop(g);
        self.audio.set_main(main.map(|n| if n == LINUX_VIRTUAL_OUTPUT { linux_output_device() } else { n }));
        self.audio.set_monitor(monitor);
    }

    pub fn set_output(&self, name: Option<String>) {
        {
            let mut g = self.inner.lock();
            g.settings.output_device = name.clone();
            g.settings.save(&self.settings_path);
        }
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
            g.settings.save(&self.settings_path);
            if enabled { g.settings.monitor_device.clone().or_else(output::default_output_name) } else { None }
        };
        self.audio.set_monitor(target);
        self.schedule_emit();
    }

    pub fn set_gain(&self, db: f32) {
        if !db.is_finite() {
            return;
        }
        let db = db.clamp(-24.0, 24.0);
        self.playout.set_gain_db(db);
        let mut g = self.inner.lock();
        g.settings.gain_db = db;
        g.settings.save(&self.settings_path);
    }

    pub fn set_noise(&self, mode: String) {
        let m = NoiseMode::from_name(&mode);
        self.playout.set_noise(m);
        let mut g = self.inner.lock();
        g.settings.noise = m.name().into();
        g.settings.save(&self.settings_path);
        drop(g);
        self.schedule_emit();
    }

    pub fn set_latency(&self, profile: String) {
        let name = latency_name(&profile);
        self.playout.set_profile(LatencyProfile::from_name(name));
        let mut g = self.inner.lock();
        g.settings.latency = name.into();
        g.settings.save(&self.settings_path);
        drop(g);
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
            _ => return Err(format!("preferência desconhecida: {key}")),
        }
        g.settings.save(&self.settings_path);
        drop(g);
        self.schedule_emit();
        Ok(())
    }

    pub fn settings(&self) -> Settings {
        self.inner.lock().settings.clone()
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
        if let Some(item) = self.tray_mute_item.lock().as_ref() {
            let _ = item.set_text(if muted { "Ativar microfone" } else { "Silenciar microfone" });
        }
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
        self.start(Target { kind: TargetKind::Wifi(addr), pin, device_id }, true);
        Ok(())
    }

    pub fn connect_usb(&self, serial: &str, pin: Option<String>) -> Result<(), String> {
        // o serial vai como argumento para o adb: nada de opções ("-x") nem textos enormes
        if serial.is_empty() || serial.len() > 128 || serial.starts_with('-') || serial.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err("Celular não encontrado no cabo. Reconecte o USB.".into());
        }
        let pin = match user_pin(pin)? {
            Some(p) => p,
            None => self.inner.lock().settings.device_by_serial(serial).map(|d| d.pin.clone()).filter(|p| valid_pin(p)).ok_or("PIN_REQUIRED")?,
        };
        self.prepare_usb(serial)?;
        self.start(Target { kind: TargetKind::Usb(serial.to_string()), pin, device_id: None }, true);
        Ok(())
    }

    fn adb(&self) -> Option<Adb> {
        let mut g = self.adb.lock();
        if g.is_none() {
            *g = Adb::locate(self.resource_dir.as_deref());
        }
        g.clone()
    }

    fn prepare_usb(&self, serial: &str) -> Result<(), String> {
        let adb = self.adb().ok_or("ADB não encontrado. Reinstale o Bezra Mic ou instale o Android Platform-Tools.")?;
        let devs = adb.devices()?;
        let d = devs.iter().find(|d| d.serial == serial).ok_or("Celular não encontrado no cabo. Reconecte o USB.")?;
        match d.state.as_str() {
            "device" => {}
            "unauthorized" => return Err("Toque em \"Permitir\" na janela de depuração USB que apareceu no celular.".into()),
            other => return Err(format!("Celular em estado \"{other}\". Reconecte o cabo.")),
        }
        adb.forward(serial, TCP_PORT, TCP_PORT).map_err(|e| format!("Falha ao preparar o túnel USB: {e}"))
    }

    fn start(&self, target: Target, user: bool) {
        let old = {
            let mut g = self.inner.lock();
            if user {
                g.attempts = 0;
                g.flaps = 0;
                g.last_reason = None;
                g.auto_mode = true;
            }
            g.reconnect_at = None;
            g.session.take()
        };
        if let Some((s, _)) = old {
            s.stop();
        }
        let (addr, transport) = match &target.kind {
            TargetKind::Wifi(a) => (*a, Transport::Udp),
            TargetKind::Usb(_) => (SocketAddr::from(([127, 0, 0, 1], TCP_PORT)), Transport::Tcp),
        };
        let (tx, rx) = mpsc::channel();
        let session = Session::start(
            ConnectParams { addr, pin: target.pin.clone(), transport, client_name: self.pc_name.clone() },
            self.playout.clone(),
            tx,
        );
        let mut g = self.inner.lock();
        let attempt = g.attempts;
        g.conn = ConnView {
            status: if attempt > 0 { "reconnecting" } else { "connecting" }.into(),
            transport: Some(if transport == Transport::Tcp { "usb" } else { "wifi" }.into()),
            address: Some(match &target.kind {
                TargetKind::Wifi(a) => a.ip().to_string(),
                TargetKind::Usb(s) => format!("USB · {s}"),
            }),
            device_name: g.conn.device_name.clone().filter(|_| attempt > 0),
            message: g.last_reason.clone().filter(|_| attempt > 0),
            attempt,
            ..Default::default()
        };
        g.target = Some(target);
        g.session = Some((session, rx));
        drop(g);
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
            g.conn = ConnView { status: "idle".into(), ..Default::default() };
            g.session.take()
        };
        if let Some((s, _)) = old {
            s.stop();
        }
        self.schedule_emit();
    }

    pub fn forget_device(&self, id: &str) {
        let mut g = self.inner.lock();
        g.settings.devices.retain(|d| d.id != id);
        if g.settings.last_device.as_deref() == Some(id) {
            g.settings.last_device = None;
        }
        g.settings.save(&self.settings_path);
        drop(g);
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
    }

    pub fn shutdown(&self) {
        let old = self.inner.lock().session.take();
        if let Some((s, _)) = old {
            s.stop();
        }
        if let Some(adb) = self.adb.lock().as_ref() {
            if let Some(TargetKind::Usb(serial)) = self.inner.lock().target.as_ref().map(|t| t.kind.clone()) {
                adb.remove_forward(&serial, TCP_PORT);
            }
        }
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
            auto_reconnect: s.auto_reconnect,
            connect_on_start: s.connect_on_start,
            start_minimized: s.start_minimized,
            close_to_tray: s.close_to_tray,
            theme: s.theme.clone(),
            shortcut: s.mute_shortcut.clone(),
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
        }
    }

    /// Emite o estado se mudou (chamado a qualquer momento; barato).
    pub fn schedule_emit(&self) {
        let snap = self.snapshot();
        let mut g = self.inner.lock();
        if g.last_snapshot.as_ref() != Some(&snap) {
            g.last_snapshot = Some(snap.clone());
            drop(g);
            let _ = self.app.emit(EV_STATE, snap);
        }
    }

    fn meter(&self) -> Meter {
        let st = &self.playout.stats;
        let (peak, rms) = st.take_levels();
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
            // + jitter buffer + buffer da placa
            latency_ms: if connected { frame_ms * 2.0 + rtt_ms / 2.0 + buffer_ms + out_buf_ms } else { 0.0 },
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

    fn handle_event(&self, ev: SessionEvent) {
        let mut g = self.inner.lock();
        match ev {
            SessionEvent::Connecting => {}
            SessionEvent::Connected(mut info) => {
                info.device_name = display_text(&info.device_name, NAME_MAX);
                let target = g.target.clone();
                g.attempts = 0;
                g.connected_since = Some(Instant::now());
                g.conn = ConnView {
                    status: "connected".into(),
                    device_name: Some(info.device_name.clone()),
                    device_id: Some(info.device_id.clone()),
                    transport: g.conn.transport.clone(),
                    address: g.conn.address.clone(),
                    sample_rate: Some(info.sample_rate),
                    frame_ms: (info.sample_rate > 0).then(|| info.frame_samples as f32 * 1000.0 / info.sample_rate as f32),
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
                    g.settings.save(&self.settings_path);
                    if let Some(t) = g.target.as_mut() {
                        t.device_id = Some(info.device_id.clone());
                    }
                }
                let muted = g.muted;
                if let Some((s, _)) = &g.session {
                    s.set_mute(muted);
                }
                g.connected_info = Some(info);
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
                g.session = None;
                g.reconnect_at = None;
                // PIN recusado: não apaga o aparelho salvo, porque essa resposta chega antes de o
                // "celular" provar que conhece o PIN (um falso na rede poderia apagar os pareamentos).
                // A conexão automática para; ao digitar o PIN novo, o salvo é substituído.
                g.target = None;
                g.auto_mode = false;
                g.conn = ConnView { status: "error".into(), message: Some(msg), ..Default::default() };
            }
            SessionEvent::Disconnected { reason, by_user, fatal } => {
                let reason = display_text(&reason, MESSAGE_MAX);
                g.session = None;
                g.phone = None;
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
                    g.target = None;
                    g.conn = ConnView { status: "error".into(), message: Some(reason), ..Default::default() };
                }
            }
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
        if let TargetKind::Usb(serial) = &target.kind {
            if let Err(e) = self.prepare_usb(serial) {
                let mut g = self.inner.lock();
                g.attempts += 1;
                g.reconnect_at = Some(Instant::now() + Duration::from_secs(2));
                g.conn.message = Some(e);
                g.conn.attempt = g.attempts;
                return;
            }
        }
        self.start(target, false);
    }

    /// Conecta sozinho a um celular conhecido assim que ele aparece (rede ou cabo).
    fn auto_connect(&self, check_usb: bool) {
        let (idle, auto, last, devices, last_transport) = {
            let g = self.inner.lock();
            let idle = g.session.is_none() && g.reconnect_at.is_none() && matches!(g.conn.status.as_str(), "idle" | "error");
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
                        let _ = self.connect_usb(&d.serial, Some(saved.pin.clone()));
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
                self.start(Target { kind: TargetKind::Wifi(f.addr), pin: d.pin.clone(), device_id: Some(d.id.clone()) }, false);
            }
        }
    }

    fn supervise(self: Arc<Self>) {
        let mut tick: u64 = 0;
        loop {
            thread::sleep(Duration::from_millis(50));
            tick += 1;

            // eventos da sessão atual
            let events: Vec<SessionEvent> = {
                let g = self.inner.lock();
                match &g.session {
                    Some((_, rx)) => rx.try_iter().collect(),
                    None => Vec::new(),
                }
            };
            let changed = !events.is_empty();
            for ev in events {
                self.handle_event(ev);
            }
            self.try_reconnect();

            // medidores a 20 Hz (só com a janela visível)
            let visible = self.inner.lock().window_visible;
            if visible {
                let _ = self.app.emit(EV_METER, self.meter());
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
    fn validates_address_and_latency() {
        assert_eq!(parse_address("192.168.0.14").unwrap(), SocketAddr::from(([192, 168, 0, 14], TCP_PORT)));
        assert_eq!(parse_address("10.0.0.2:5000").unwrap().port(), 5000);
        assert!(parse_address("").is_err());
        assert!(parse_address("1.2.3.4 -x").is_err());
        assert!(parse_address(&"a".repeat(300)).is_err());
        assert_eq!(latency_name("ultra"), "ultra");
        assert_eq!(latency_name("<script>"), "balanced");
    }
}
