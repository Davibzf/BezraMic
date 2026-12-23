//! Bezra Mic para PC: o celular como microfone e webcam.
//!
//! Interface nativa em Slint (renderizador por software, sem navegador embutido) sobre o
//! mesmo motor da 1.3.x (`engine.rs` + `bezra-mic-core`).
//!
//! Argumentos: `--minimized` abre direto na bandeja (além da preferência "Iniciar minimizado").

// sem janela de console no Windows (só no build de lançamento, para ver logs no desenvolvimento)
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

slint::include_modules!();

mod backend;
mod demo;
mod engine;
mod instance;
mod logging;
mod paths;
mod preview;
mod settings;
mod ui;
mod updater;
mod vcam;
mod view;
mod vmic;

#[cfg(test)]
mod e2e_tests;

use std::sync::Arc;

use backend::Backend;

/// Nome da janela para o sistema (WM_CLASS no X11, app_id no Wayland), igual ao do .desktop.
#[cfg(target_os = "linux")]
const WM_CLASS: &str = "bezra-mic";

fn select_backend() -> Result<(), slint::PlatformError> {
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("software".into())
        .with_winit_window_attributes_hook(|attrs| {
            #[cfg(target_os = "linux")]
            let attrs = {
                use slint::winit_030::winit::platform::{wayland::WindowAttributesExtWayland, x11::WindowAttributesExtX11};
                let a = WindowAttributesExtX11::with_name(attrs, WM_CLASS, WM_CLASS);
                WindowAttributesExtWayland::with_name(a, WM_CLASS, WM_CLASS)
            };
            attrs
        })
        .select()
}

fn main() {
    logging::init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let demo = demo::Demo::from_env();

    // uma cópia só: a segunda pede para a primeira se mostrar e sai
    if demo.is_none() {
        match instance::claim(|| {
            let _ = slint::invoke_from_event_loop(ui::show_window);
        }) {
            Ok(true) => {}
            Ok(false) => {
                log::info!("o Bezra Mic já está aberto: mostrando a janela dele");
                return;
            }
            Err(e) => log::warn!("instância única indisponível: {e}"),
        }
    }

    if let Err(e) = select_backend() {
        log::error!("interface: {e}");
        eprintln!("Bezra Mic: não consegui abrir a janela ({e})");
        std::process::exit(1);
    }

    let window = match AppWindow::new() {
        Ok(w) => w,
        Err(e) => {
            log::error!("janela: {e}");
            eprintln!("Bezra Mic: não consegui abrir a janela ({e})");
            std::process::exit(1);
        }
    };
    let notify = ui::UiNotify::new(window.as_weak());
    let backend: Arc<dyn Backend> = match &demo {
        Some(d) => demo::DemoBackend::start(d, notify),
        None => engine::Engine::new(notify),
    };

    // bandeja do sistema (sem ela, "fechar para a bandeja" vira "sair")
    let tray = match Tray::new() {
        Ok(t) => {
            if let Err(e) = t.show() {
                log::warn!("bandeja indisponível: {e}");
            }
            Some(t)
        }
        Err(e) => {
            log::warn!("bandeja indisponível: {e}");
            None
        }
    };
    let has_tray = tray.is_some();
    ui::setup(&window, backend.clone(), tray, demo.is_some());

    // atalho global de mudo (funciona com a janela escondida)
    let _hotkeys = if demo.is_none() { register_shortcut(&backend) } else { None };

    let settings = backend.snapshot();
    let minimized = has_tray && (settings.start_minimized || args.iter().any(|a| a == "--minimized"));
    if minimized {
        backend.set_window_visible(false);
    } else {
        if let Err(e) = window.show() {
            log::error!("janela: {e}");
        }
        ui::mark_shown();
    }
    ui::announce_update(&backend);
    if let Some(screen) = demo.as_ref().and_then(|d| d.open.clone()) {
        ui::open_demo_screen(&window, &screen);
    }

    if let Err(e) = slint::run_event_loop_until_quit() {
        log::error!("laço de eventos: {e}");
    }
    backend.shutdown();
}

/// Registra o atalho de mudo das preferências; se outro programa já usa, a tela de ajustes avisa.
fn register_shortcut(backend: &Arc<dyn Backend>) -> Option<global_hotkey::GlobalHotKeyManager> {
    use global_hotkey::{hotkey::HotKey, GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
    let shortcut = backend.snapshot().shortcut;
    let mgr = match GlobalHotKeyManager::new() {
        Ok(m) => m,
        Err(e) => {
            log::warn!("atalhos globais indisponíveis: {e}");
            backend.set_shortcut_ok(false);
            return None;
        }
    };
    let hk: HotKey = match shortcut.parse() {
        Ok(h) => h,
        Err(e) => {
            log::warn!("atalho {shortcut} inválido: {e}");
            backend.set_shortcut_ok(false);
            return Some(mgr);
        }
    };
    if let Err(e) = mgr.register(hk) {
        log::warn!("atalho {shortcut} indisponível: {e}");
        backend.set_shortcut_ok(false);
        return Some(mgr);
    }
    let b = backend.clone();
    let id = hk.id();
    GlobalHotKeyEvent::set_event_handler(Some(move |ev: GlobalHotKeyEvent| {
        if ev.id == id && ev.state == HotKeyState::Pressed {
            b.toggle_mute();
        }
    }));
    Some(mgr)
}
