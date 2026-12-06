mod engine;
mod settings;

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

#[tauri::command(async)]
fn connect_wifi(e: Eng, address: String, pin: Option<String>, device_id: Option<String>) -> Result<(), String> {
    e.connect_wifi(&address, pin, device_id)
}

#[tauri::command(async)]
fn connect_usb(e: Eng, serial: String, pin: Option<String>) -> Result<(), String> {
    e.connect_usb(&serial, pin)
}

#[tauri::command(async)]
fn disconnect(e: Eng) {
    e.disconnect()
}

#[tauri::command(async)]
fn refresh_usb(e: Eng) -> UsbView {
    e.refresh_usb()
}

#[tauri::command]
fn set_output(e: Eng, name: Option<String>) {
    e.set_output(name)
}

#[tauri::command]
fn set_monitor(e: Eng, enabled: bool, name: Option<String>) {
    e.set_monitor(enabled, name)
}

#[tauri::command]
fn set_gain(e: Eng, db: f32) {
    e.set_gain(db)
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
fn set_pref(e: Eng, key: String, value: serde_json::Value) -> Result<(), String> {
    e.set_pref(&key, &value)
}

#[tauri::command]
fn forget_device(e: Eng, id: String) {
    e.forget_device(&id)
}

#[tauri::command(async)]
fn create_virtual_mic(e: Eng) -> Result<(), String> {
    e.create_linux_virtual_mic()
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
    use tauri_plugin_opener::OpenerExt;
    app.opener().open_url(url, None::<&str>).map_err(|e| e.to_string())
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

fn quit(app: &AppHandle) {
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
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info,bezra_mic_core=info")).init();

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
            set_pref,
            forget_device,
            create_virtual_mic,
            open_link,
            hide_window,
            quit_app
        ])
        .run(tauri::generate_context!())
        .expect("erro ao iniciar o Bezra Mic");
}
