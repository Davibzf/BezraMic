mod engine;
#[cfg(test)]
mod e2e_tests;
mod preview;
mod settings;
mod updater;
mod vcam;
mod vmic;

use std::sync::Arc;

use engine::{Engine, Snapshot, UsbView};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, State, WindowEvent};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};

type Eng<'a> = State<'a, Arc<Engine>>;

#[tauri::command]
fn get_state(e: Eng) -> Snapshot {
    e.snapshot()
}

/// Roda `f` numa thread própria para tarefas que bloqueiam (adb, parar sessão, instaladores).
/// `#[tauri::command(async)]` em função comum roda numa thread do tokio, que fica presa.
async fn blocking<T: Send + 'static>(e: &Eng<'_>, f: impl FnOnce(&Engine) -> T + Send + 'static) -> Result<T, String> {
    let e = e.inner().clone();
    tauri::async_runtime::spawn_blocking(move || f(&e)).await.map_err(|err| format!("falha interna: {err}"))
}

#[tauri::command]
async fn connect_wifi(e: Eng<'_>, address: String, pin: Option<String>, device_id: Option<String>) -> Result<(), String> {
    blocking(&e, move |e| e.connect_wifi(&address, pin, device_id)).await?
}

#[tauri::command]
async fn connect_usb(e: Eng<'_>, serial: String, pin: Option<String>) -> Result<(), String> {
    blocking(&e, move |e| e.connect_usb(&serial, pin)).await?
}

#[tauri::command]
async fn disconnect(e: Eng<'_>) -> Result<(), String> {
    blocking(&e, |e| e.disconnect()).await
}

#[tauri::command]
async fn refresh_usb(e: Eng<'_>) -> Result<UsbView, String> {
    blocking(&e, |e| e.refresh_usb()).await
}

#[tauri::command]
fn set_output(e: Eng, name: Option<String>) {
    e.set_output(name)
}

#[tauri::command]
fn set_monitor(e: Eng, enabled: bool, name: Option<String>) {
    e.set_monitor(enabled, name)
}

/// `persist`: grava no disco (a interface manda `false` durante o arrasto e `true` ao soltar).
#[tauri::command]
fn set_gain(e: Eng, db: f32, persist: Option<bool>) {
    e.set_gain(db, persist.unwrap_or(true))
}

#[tauri::command]
fn set_muted(e: Eng, muted: bool) {
    e.set_muted(muted)
}

#[tauri::command]
fn set_latency(e: Eng, profile: String) {
    e.set_latency(profile)
}

#[tauri::command]
async fn install_update(e: Eng<'_>) -> Result<(), String> {
    blocking(&e, |e| e.install_update()).await?
}

#[tauri::command]
fn set_noise(e: Eng, mode: String) {
    e.set_noise(mode)
}

#[tauri::command]
fn set_pref(e: Eng, key: String, value: serde_json::Value) -> Result<(), String> {
    e.set_pref(&key, &value)
}

#[tauri::command]
fn forget_device(e: Eng, id: String) {
    e.forget_device(&id)
}

#[tauri::command]
async fn create_virtual_mic(e: Eng<'_>) -> Result<(), String> {
    blocking(&e, |e| e.create_linux_virtual_mic()).await?
}

#[tauri::command]
async fn install_virtual_mic(e: Eng<'_>) -> Result<String, String> {
    blocking(&e, |e| e.install_windows_virtual_mic().map(String::from)).await?
}

// ------------------------------------------------------------ câmera

#[tauri::command]
fn set_media_mode(e: Eng, mode: String) -> Result<(), String> {
    e.set_media_mode(&mode)
}

#[tauri::command]
fn set_camera(e: Eng, id: String) -> Result<(), String> {
    e.set_camera(&id)
}

#[tauri::command]
fn set_video_format(e: Eng, resolution: String, fps: u8, kbps: u16) -> Result<(), String> {
    e.set_video_format(&resolution, fps, kbps)
}

#[tauri::command]
fn set_mirror(e: Eng, mode: String) -> Result<(), String> {
    e.set_mirror(&mode)
}

#[tauri::command]
fn set_torch(e: Eng, on: bool) -> Result<(), String> {
    e.set_torch(on)
}

#[tauri::command]
fn set_av_sync(e: Eng, on: bool) -> Result<(), String> {
    e.set_av_sync(on)
}

#[tauri::command]
fn request_keyframe(e: Eng) -> bool {
    e.request_keyframe()
}

#[tauri::command]
fn refresh_cameras(e: Eng) -> Result<(), String> {
    e.refresh_cameras()
}

#[tauri::command]
async fn set_vcam(e: Eng<'_>, enabled: bool, height: Option<u16>) -> Result<(), String> {
    blocking(&e, move |e| e.set_vcam(enabled, height)).await?
}

#[tauri::command]
async fn install_vcam(e: Eng<'_>) -> Result<String, String> {
    blocking(&e, |e| e.install_vcam()).await?
}

/// Prévia ao vivo: as mensagens binárias chegam pelo `channel` (formato em `preview.rs`).
#[tauri::command]
fn preview_start(e: Eng, channel: tauri::ipc::Channel<tauri::ipc::InvokeResponseBody>, codec: String, max_width: Option<u32>, max_fps: Option<u32>) -> Result<(), String> {
    e.inner().start_preview(channel, &codec, max_width.unwrap_or(640), max_fps.unwrap_or(20))
}

#[tauri::command]
fn preview_stop(e: Eng) {
    e.stop_preview()
}

#[tauri::command]
fn open_logs() -> Result<(), String> {
    let dir = log_dir().ok_or("pasta de logs indisponível")?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    tauri_plugin_opener::open_path(&dir, None::<&str>).map_err(|e| e.to_string())
}

/// `%LOCALAPPDATA%\br.com.bezratech.mic\logs` (Windows) ou `~/.local/share/br.com.bezratech.mic/logs`.
fn log_dir() -> Option<std::path::PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("XDG_DATA_HOME").map(std::path::PathBuf::from))
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".local").join("share")))?;
    Some(base.join("br.com.bezratech.mic").join("logs"))
}

const LOG_MAX_BYTES: u64 = 2 * 1024 * 1024;

/// Arquivo de log com tamanho limitado: passou de `max` bytes, vira `<nome>.1` (o `.1`
/// anterior é descartado) e recomeça vazio. Conferido a cada gravação, não só ao abrir o app.
struct RotatingLog {
    path: std::path::PathBuf,
    file: Option<std::fs::File>,
    len: u64,
    max: u64,
}

impl RotatingLog {
    fn open(path: std::path::PathBuf, max: u64) -> std::io::Result<Self> {
        let file = std::fs::OpenOptions::new().create(true).append(true).open(&path)?;
        let len = file.metadata().map(|m| m.len()).unwrap_or(0);
        Ok(Self { path, file: Some(file), len, max })
    }

    fn rotate(&mut self) {
        // fecha antes de renomear (no Windows não dá para renomear um arquivo aberto)
        self.file = None;
        let mut old = self.path.clone().into_os_string();
        old.push(".1");
        let _ = std::fs::remove_file(&old);
        let renamed = std::fs::rename(&self.path, &old).is_ok();
        // sem conseguir renomear (arquivo preso por outro programa): recomeça o mesmo arquivo
        let file = std::fs::OpenOptions::new().create(true).write(true).append(renamed).truncate(!renamed).open(&self.path);
        self.file = file.ok();
        self.len = 0;
    }
}

impl std::io::Write for RotatingLog {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.len >= self.max || self.file.is_none() {
            self.rotate();
        }
        let Some(f) = self.file.as_mut() else { return Ok(buf.len()) }; // sem arquivo: descarta
        let n = f.write(buf)?;
        self.len += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.as_mut().map_or(Ok(()), |f| f.flush())
    }
}

/// Log em arquivo (o app não tem console no Windows): ajuda a diagnosticar quedas.
fn init_logging() {
    let mut b = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info,bezra_mic_core=info"));
    b.format_timestamp_millis();
    if let Some(dir) = log_dir() {
        if std::fs::create_dir_all(&dir).is_ok() {
            // mantém o arquivo pequeno: passou de 2 MB, guarda o anterior em .1 e recomeça
            if let Ok(f) = RotatingLog::open(dir.join("bezra-mic.log"), LOG_MAX_BYTES) {
                b.target(env_logger::Target::Pipe(Box::new(f)));
            }
        }
    }
    b.init();
    log::info!("Bezra Mic {} iniciado", env!("CARGO_PKG_VERSION"));
}

#[tauri::command]
fn open_link(app: AppHandle, which: String) -> Result<(), String> {
    // somente destinos conhecidos — a interface não abre URLs arbitrárias
    let url = match which.as_str() {
        "vbcable" => "https://vb-audio.com/Cable/",
        "blackhole" => "https://existential.audio/blackhole/",
        "platform-tools" => "https://developer.android.com/tools/releases/platform-tools",
        "bezratech" => "https://www.bezratech.com.br",
        _ => return Err("link desconhecido".into()),
    };
    updater::open_in_browser(&app, url)
}

#[tauri::command]
fn hide_window(app: AppHandle, e: Eng) {
    if let Some(w) = app.get_webview_window("main") {
        if e.settings().close_to_tray {
            let _ = w.hide();
            e.set_window_visible(false);
        } else {
            quit(&app);
        }
    }
}

#[tauri::command]
fn quit_app(app: AppHandle) {
    quit(&app)
}

pub(crate) fn quit(app: &AppHandle) {
    if let Some(e) = app.try_state::<Arc<Engine>>() {
        e.shutdown();
    }
    app.exit(0);
}

fn show_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
    if let Some(e) = app.try_state::<Arc<Engine>>() {
        e.set_window_visible(true);
        e.schedule_emit();
    }
}

pub fn run() {
    init_logging();

    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| show_main(app)))
        .plugin(tauri_plugin_opener::init())
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, _shortcut, ev| {
                    if ev.state() == ShortcutState::Pressed {
                        if let Some(e) = app.try_state::<Arc<Engine>>() {
                            e.toggle_mute();
                        }
                    }
                })
                .build(),
        )
        .setup(|app| {
            let handle = app.handle().clone();
            let engine = Engine::new(handle.clone());
            app.manage(engine.clone());

            // bandeja do sistema
            let show = MenuItem::with_id(app, "show", "Abrir Bezra Mic", true, None::<&str>)?;
            let mute = MenuItem::with_id(app, "mute", "Silenciar microfone", true, None::<&str>)?;
            let quit_i = MenuItem::with_id(app, "quit", "Sair", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&show, &mute, &PredefinedMenuItem::separator(app)?, &quit_i])?;
            *engine.tray_mute_item.lock() = Some(mute);
            let mut tray = TrayIconBuilder::with_id("main")
                .tooltip("Bezra Mic")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, ev| match ev.id.as_ref() {
                    "show" => show_main(app),
                    "mute" => {
                        if let Some(e) = app.try_state::<Arc<Engine>>() {
                            e.toggle_mute();
                        }
                    }
                    "quit" => quit(app),
                    _ => {}
                })
                .on_tray_icon_event(|tray, ev| {
                    if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = ev {
                        show_main(tray.app_handle());
                    }
                });
            if let Some(icon) = app.default_window_icon() {
                tray = tray.icon(icon.clone());
            }
            tray.build(app)?;

            // atalho global de mudo
            let shortcut = engine.settings().mute_shortcut;
            if let Err(e) = app.global_shortcut().register(shortcut.as_str()) {
                log::warn!("atalho {shortcut} indisponível: {e}");
                // a tela de ajustes avisa que outro programa já usa o atalho
                engine.set_shortcut_ok(false);
            }

            let settings = engine.settings();
            if let Some(w) = app.get_webview_window("main") {
                if settings.start_minimized {
                    engine.set_window_visible(false);
                } else {
                    let _ = w.show();
                }
            }
            Ok(())
        })
        .on_window_event(|window, ev| {
            if let WindowEvent::CloseRequested { api, .. } = ev {
                let app = window.app_handle();
                if let Some(e) = app.try_state::<Arc<Engine>>() {
                    if e.settings().close_to_tray {
                        api.prevent_close();
                        let _ = window.hide();
                        e.set_window_visible(false);
                        return;
                    }
                }
                quit(app);
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_state,
            connect_wifi,
            connect_usb,
            disconnect,
            refresh_usb,
            set_output,
            set_monitor,
            set_gain,
            set_muted,
            set_latency,
            set_noise,
            install_update,
            set_pref,
            forget_device,
            create_virtual_mic,
            install_virtual_mic,
            open_logs,
            open_link,
            hide_window,
            quit_app,
            set_media_mode,
            set_camera,
            set_video_format,
            set_mirror,
            set_torch,
            set_av_sync,
            request_keyframe,
            refresh_cameras,
            set_vcam,
            install_vcam,
            preview_start,
            preview_stop
        ])
        .run(tauri::generate_context!())
        .expect("erro ao iniciar o Bezra Mic");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn log_rotates_when_big() {
        let dir = std::env::temp_dir().join(format!("bzmic-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("app.log");
        let mut log = RotatingLog::open(path.clone(), 100).unwrap();
        for _ in 0..30 {
            log.write_all(b"0123456789").unwrap();
        }
        log.flush().unwrap();
        let cur = std::fs::metadata(&path).unwrap().len();
        let old = std::fs::metadata(dir.join("app.log.1")).unwrap().len();
        assert!(cur <= 100, "atual: {cur}");
        assert!((100..=110).contains(&old), "anterior: {old}");
        let _ = std::fs::remove_dir_all(dir);
    }
}
