//! Modo demonstração: a interface com dados fictícios, sem celular, rede nem áudio — para
//! revisar o visual e tirar capturas (o equivalente do `?demo=` da interface web da 1.3.x).
//!
//! Variáveis de ambiente:
//! - `BZMIC_DEMO` = connected | idle | nocable | light | badpin (liga o modo)
//! - `BZMIC_UPDATE` = available | downloading | ready | checking | error | installing
//! - `BZMIC_VIDEO` = on | starting | old | perm | busy | usb | err | reconnecting
//! - `BZMIC_PLATFORM` = windows | linux | macos; `BZMIC_VCAM=on`; `BZMIC_SHORTCUT=busy`
//! - `BZMIC_OPEN` = settings | pin | usb (abre já nessa tela)

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Weak};
use std::thread;
use std::time::Duration;

use parking_lot::Mutex;

use crate::backend::Backend;
use crate::engine::*;
use crate::preview::{FrameSink, PreviewFrame, PreviewSize};
use crate::vcam::{FeederState, VcamProbe};

#[derive(Debug, Clone)]
pub struct Demo {
    pub scene: String,
    pub update: Option<String>,
    pub video: Option<String>,
    pub platform: String,
    pub vcam_on: bool,
    pub shortcut_busy: bool,
    pub open: Option<String>,
}

impl Default for Demo {
    fn default() -> Self {
        Self { scene: "connected".into(), update: None, video: None, platform: "windows".into(), vcam_on: false, shortcut_busy: false, open: None }
    }
}

impl Demo {
    pub fn from_env() -> Option<Demo> {
        let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        let scene = var("BZMIC_DEMO")?;
        Some(Demo {
            scene,
            update: var("BZMIC_UPDATE"),
            video: var("BZMIC_VIDEO"),
            platform: var("BZMIC_PLATFORM").unwrap_or_else(|| "windows".into()),
            vcam_on: var("BZMIC_VCAM").as_deref() == Some("on"),
            shortcut_busy: var("BZMIC_SHORTCUT").as_deref() == Some("busy"),
            open: var("BZMIC_OPEN"),
        })
    }
}

const CABLE: &str = "CABLE Input (VB-Audio Virtual Cable)";

fn cam(id: &str, label: &str, facing: &str, torch: bool, res: &[&str], fps60: bool) -> CameraView {
    CameraView { id: id.into(), label: label.into(), facing: facing.into(), torch, resolutions: res.iter().map(|r| r.to_string()).collect(), fps60 }
}

/// O estado inicial da demonstração.
pub fn snapshot(d: &Demo) -> Snapshot {
    let q = d.scene.as_str();
    let vstate = match d.video.as_deref() {
        Some("on") => "streaming",
        Some("starting") => "starting",
        Some("old") => "unsupported",
        Some("perm") => "permission",
        Some("busy") => "unavailable",
        Some("usb") => "usb_tunnel",
        Some("err") => "error",
        Some("reconnecting") => "reconnecting",
        _ => "off",
    };
    let vmsg = match vstate {
        "unsupported" => Some("O app do celular é de uma versão sem câmera. Atualize o Bezra Mic no celular para usar a câmera."),
        "permission" => Some("Falta a permissão de câmera no celular. Abra o Bezra Mic no celular e toque em Permitir."),
        "unavailable" => Some("A câmera do celular está ocupada (outro app usando ou celular bloqueado)."),
        "usb_tunnel" => Some("Não consegui abrir o túnel do vídeo pelo cabo. Reconecte o USB ou use o Wi-Fi."),
        "error" => Some("A câmera traseira está em uso por outro app."),
        "reconnecting" => Some("Canal de vídeo caiu; reconectando…"),
        _ => None,
    };
    let probe = match d.platform.as_str() {
        "macos" => VcamProbe::default(),
        "linux" => VcamProbe {
            supported: true,
            ready: d.vcam_on,
            device: Some("Bezra Cam (/dev/video10)".into()),
            message: "Instale o v4l2loopback (pacote v4l2loopback-dkms) e crie a câmera com o comando abaixo.".into(),
            command: Some(r#"sudo modprobe v4l2loopback devices=1 video_nr=10 card_label="Bezra Cam" exclusive_caps=1"#.into()),
        },
        _ => VcamProbe { supported: true, ready: true, device: Some("Bezra Cam".into()), message: "Bezra Cam registrada. Nos seus apps, escolha “Bezra Cam” como câmera.".into(), command: None },
    };
    let video = VideoView {
        mode: if d.video.is_some() { "both" } else { "audio" }.into(),
        state: vstate.into(),
        message: vmsg.map(str::to_string),
        cap_video: Some(vstate != "unsupported"),
        cameras: if vstate == "unsupported" {
            vec![]
        } else {
            vec![
                cam("0", "Traseira · principal", "back", true, &["480p", "720p", "1080p"], true),
                cam("2", "Traseira · grande-angular", "back", true, &["480p", "720p", "1080p"], false),
                cam("1", "Frontal", "front", false, &["480p", "720p"], false),
            ]
        },
        camera_id: Some("0".into()),
        resolution: "720p".into(),
        fps: 30,
        kbps: 0,
        mirror: "auto".into(),
        torch: false,
        torch_available: true,
        av_sync: true,
        stream: (vstate == "streaming").then_some(StreamView { width: 1280, height: 720, coded_width: 1280, coded_height: 720, rotation: 0, mirror: false, fps: 30 }),
        preview_overlay: true,
        preview_visible: true,
        vcam: VcamView {
            enabled: d.vcam_on,
            height: 720,
            state: if d.vcam_on { FeederState { running: true, in_use: true, placeholder: vstate != "streaming", width: 1280, height: 720, ..Default::default() } } else { FeederState::default() },
            probe,
        },
    };
    let nocable = q == "nocable";
    let conn = match q {
        "badpin" => ConnView {
            status: "error".into(),
            message: Some("PIN incorreto. Confira o PIN que aparece na tela do celular.".into()),
            code: Some("bad_pin".into()),
            retry_address: Some("192.168.0.14:48650".into()),
            transport: Some("wifi".into()),
            device_id: Some("a1".into()),
            device_name: Some("Galaxy S24 do Davi".into()),
            ..Default::default()
        },
        "idle" | "nocable" => ConnView { status: "idle".into(), ..Default::default() },
        _ => ConnView {
            status: "connected".into(),
            device_name: Some("Galaxy S24 do Davi".into()),
            device_id: Some("a1".into()),
            transport: Some("wifi".into()),
            address: Some("192.168.0.14".into()),
            sample_rate: Some(48_000),
            frame_ms: Some(10.0),
            redundancy: true,
            ..Default::default()
        },
    };
    let mut outputs = vec!["Alto-falantes (Realtek(R) Audio)".to_string(), "Fones (WH-1000XM5)".into()];
    if !nocable {
        outputs.insert(0, CABLE.into());
    }
    let discovered = if nocable {
        vec![]
    } else {
        vec![
            FoundView { id: "a1".into(), name: "Galaxy S24 do Davi".into(), address: "192.168.0.14".into(), busy: false, saved: true },
            FoundView { id: "b2".into(), name: "Moto G84".into(), address: "192.168.0.31".into(), busy: false, saved: false },
        ]
    };
    Snapshot {
        conn,
        phone_muted: false,
        phone_battery: Some(82),
        muted: false,
        gain_db: 3.0,
        latency: "balanced".into(),
        noise: "normal".into(),
        noise_engine: "DeepFilterNet".into(),
        auto_reconnect: true,
        connect_on_start: true,
        start_minimized: false,
        close_to_tray: true,
        theme: if q == "light" { "light" } else { "dark" }.into(),
        shortcut: "CommandOrControl+Shift+M".into(),
        shortcut_ok: !d.shortcut_busy,
        outputs,
        output_device: (!nocable).then(|| CABLE.into()),
        output: (!nocable).then(|| OutputView { name: CABLE.into(), sample_rate: 48_000, channels: 2, buffer_frames: Some(240) }),
        output_error: None,
        virtual_cable: (!nocable).then(|| CABLE.into()),
        monitor_enabled: false,
        monitor_device: None,
        monitor: None,
        monitor_error: None,
        discovered,
        saved: if nocable { vec![] } else { vec![SavedView { id: "a1".into(), name: "Galaxy S24 do Davi".into(), last_address: Some("192.168.0.14".into()), usb: true }] },
        usb: UsbView { adb_found: true, adb_path: None, devices: vec![UsbDeviceView { serial: "R5CT80ABCD".into(), state: "device".into(), model: "SM S921B".into(), saved: true }], error: None },
        platform: d.platform.clone(),
        version: env!("CARGO_PKG_VERSION").into(),
        pc_name: "DAVI-PC".into(),
        linux_virtual_mic: false,
        vmic_installing: false,
        update: d.update.as_ref().map(|u| UpdateView { state: u.clone(), version: "1.4.1".into(), notes: String::new(), progress: 0.62, message: Some("sem internet".into()), in_app: true }),
        video,
    }
}

/// Medida fictícia do áudio no instante `t` (segundos).
pub fn meter(t: f32, active: bool) -> Meter {
    // ruído determinístico (sem gerador aleatório)
    let r = |k: f32| ((t * 12.9898 + k * 78.233).sin() * 43758.547).fract().abs();
    let env = if active { ((t * 1.7).sin() * 0.5 + (t * 5.3).sin() * 0.35 + r(1.0) * 0.3).max(0.0) } else { 0.0 };
    let db = if env > 0.02 { -50.0 + env * 46.0 } else { -120.0 };
    Meter {
        peak_db: db + 6.0,
        rms_db: db,
        active,
        rtt_ms: 3.4 + r(2.0),
        jitter_ms: 1.2 + r(3.0) * 0.4,
        buffer_ms: 31.0 + r(4.0) * 3.0,
        target_ms: 32.0,
        latency_ms: 58.0 + r(5.0) * 3.0,
        received: 1,
        concealed: 0,
        late: 0,
        underruns: 0,
        loss_pct: 0.0,
        kbps: 1534.0 + r(6.0) * 8.0,
        drift_ppm: 120,
    }
}

fn video_meter(live: bool, av_sync: bool, t: f32) -> VideoMeter {
    let r = ((t * 7.77).sin() * 9631.1).fract().abs();
    VideoMeter {
        active: live,
        fps: if live { 29.8 + r * 0.4 } else { 0.0 },
        fps_in: 30.0,
        kbps: if live { 2380.0 + r * 90.0 } else { 0.0 },
        latency_ms: live.then_some(41.0 + r * 6.0),
        latency_p95_ms: live.then_some(58.0),
        decode_ms: 3.1,
        width: if live { 1280 } else { 0 },
        height: if live { 720 } else { 0 },
        dropped: 0,
        gaps: 0,
        reconnects: 0,
        av_delay_ms: if av_sync { 22.0 } else { 0.0 },
    }
}

/// "Motor" da demonstração: guarda o estado e responde às ações como o de verdade.
pub struct DemoBackend {
    st: Mutex<Snapshot>,
    app: Arc<dyn Notify>,
    visible: AtomicBool,
    preview: Mutex<Option<Arc<AtomicBool>>>,
    me: Weak<DemoBackend>,
}

impl DemoBackend {
    pub fn start(d: &Demo, app: Arc<dyn Notify>) -> Arc<DemoBackend> {
        let b = Arc::new_cyclic(|me| DemoBackend { st: Mutex::new(snapshot(d)), app, visible: AtomicBool::new(true), preview: Mutex::new(None), me: me.clone() });
        let w = Arc::downgrade(&b);
        thread::Builder::new()
            .name("bzmic-demo".into())
            .spawn(move || {
                let mut t = 0.0f32;
                let mut n = 0u32;
                while let Some(b) = w.upgrade() {
                    t += 0.05;
                    n += 1;
                    if b.visible.load(Relaxed) {
                        let (on, live, video, av) = {
                            let s = b.st.lock();
                            (s.conn.status == "connected", s.conn.status == "connected" && !s.muted, s.video.mode != "audio", s.video.av_sync)
                        };
                        let mut m = meter(t, on);
                        if !live {
                            m.peak_db = -120.0;
                            m.rms_db = -120.0;
                        }
                        b.app.meter(m);
                        if video && n.is_multiple_of(5) {
                            let streaming = b.st.lock().video.state == "streaming";
                            b.app.video(video_meter(streaming, av, t));
                        }
                    }
                    drop(b);
                    thread::sleep(Duration::from_millis(50));
                }
            })
            .expect("thread da demonstração");
        b
    }

    fn emit(&self) {
        self.app.state(self.st.lock().clone());
    }

    fn edit(&self, f: impl FnOnce(&mut Snapshot)) {
        f(&mut self.st.lock());
        self.emit();
    }
}

impl Backend for DemoBackend {
    fn snapshot(&self) -> Snapshot {
        self.st.lock().clone()
    }
    fn connect_wifi(&self, address: &str, pin: Option<String>, device_id: Option<String>) -> Result<(), String> {
        thread::sleep(Duration::from_millis(300));
        let known = self.st.lock().saved.iter().any(|d| Some(&d.id) == device_id.as_ref());
        if pin.is_none() && !known {
            return Err("PIN_REQUIRED".into());
        }
        let addr = address.split(':').next().unwrap_or(address).to_string();
        self.edit(|s| {
            s.conn = ConnView {
                status: "connected".into(),
                device_name: Some(if known { "Galaxy S24 do Davi" } else { "Moto G84" }.into()),
                device_id: Some(device_id.unwrap_or_else(|| "b2".into())),
                transport: Some("wifi".into()),
                address: Some(addr),
                sample_rate: Some(48_000),
                redundancy: true,
                ..Default::default()
            }
        });
        Ok(())
    }
    fn connect_usb(&self, serial: &str, _pin: Option<String>) -> Result<(), String> {
        thread::sleep(Duration::from_millis(300));
        self.edit(|s| {
            s.conn = ConnView {
                status: "connected".into(),
                device_name: Some("SM S921B".into()),
                device_id: Some("a1".into()),
                transport: Some("usb".into()),
                address: Some(format!("USB · {serial}")),
                sample_rate: Some(48_000),
                ..Default::default()
            }
        });
        Ok(())
    }
    fn disconnect(&self) {
        self.edit(|s| s.conn = ConnView { status: "idle".into(), ..Default::default() });
    }
    fn forget_device(&self, id: &str) {
        self.edit(|s| s.saved.retain(|d| d.id != id));
    }
    fn refresh_usb(&self) {}
    fn set_output(&self, name: Option<String>) {
        self.edit(|s| {
            s.output = name.as_ref().map(|n| OutputView { name: n.clone(), sample_rate: 48_000, channels: 2, buffer_frames: Some(240) });
            s.output_device = name;
        });
    }
    fn set_monitor(&self, enabled: bool, name: Option<String>) {
        self.edit(|s| {
            s.monitor_enabled = enabled;
            s.monitor_device = name;
        });
    }
    fn set_gain(&self, db: f32, _persist: bool) {
        self.edit(|s| s.gain_db = db);
    }
    fn set_noise(&self, mode: String) {
        self.edit(|s| s.noise = mode);
    }
    fn set_latency(&self, profile: String) {
        self.edit(|s| s.latency = profile);
    }
    fn set_pref(&self, key: &str, value: &serde_json::Value) -> Result<(), String> {
        let b = value.as_bool().unwrap_or(false);
        self.edit(|s| match key {
            "autoReconnect" => s.auto_reconnect = b,
            "connectOnStart" => s.connect_on_start = b,
            "startMinimized" => s.start_minimized = b,
            "closeToTray" => s.close_to_tray = b,
            "theme" => s.theme = value.as_str().unwrap_or("dark").into(),
            "previewOverlay" => s.video.preview_overlay = b,
            "previewVisible" => s.video.preview_visible = b,
            _ => {}
        });
        Ok(())
    }
    fn toggle_mute(&self) {
        self.edit(|s| s.muted = !s.muted);
    }
    fn install_update(self: Arc<Self>) -> Result<(), String> {
        let state = self.st.lock().update.as_ref().map(|u| u.state.clone());
        match state.as_deref() {
            Some("ready") => self.edit(|s| s.update.as_mut().expect("atualização").state = "installing".into()),
            Some("error") => {
                self.edit(|s| s.update.as_mut().expect("atualização").state = "checking".into());
                let me = self.clone();
                thread::spawn(move || {
                    thread::sleep(Duration::from_millis(800));
                    me.edit(|s| {
                        let u = s.update.as_mut().expect("atualização");
                        u.state = "error".into();
                        u.message = Some("Não consegui procurar a atualização. Verifique a conexão com a internet e tente de novo mais tarde.".into());
                    });
                });
            }
            _ => {}
        }
        Ok(())
    }
    fn install_windows_virtual_mic(&self) -> Result<String, String> {
        self.edit(|s| s.vmic_installing = true);
        thread::sleep(Duration::from_millis(1500));
        self.edit(|s| {
            s.vmic_installing = false;
            s.virtual_cable = Some(CABLE.into());
            s.outputs.insert(0, CABLE.into());
            s.output_device = Some(CABLE.into());
            s.output = Some(OutputView { name: CABLE.into(), sample_rate: 48_000, channels: 2, buffer_frames: Some(240) });
        });
        Ok("Microfone virtual instalado! Nos seus apps, escolha “CABLE Output” como microfone.".into())
    }
    fn create_linux_virtual_mic(&self) -> Result<(), String> {
        self.edit(|s| {
            s.virtual_cable = Some(LINUX_VIRTUAL_OUTPUT.into());
            s.output_device = Some(LINUX_VIRTUAL_OUTPUT.into());
            s.linux_virtual_mic = true;
            s.output = Some(OutputView { name: LINUX_VIRTUAL_OUTPUT.into(), sample_rate: 48_000, channels: 1, buffer_frames: None });
        });
        Ok(())
    }
    fn set_media_mode(&self, mode: &str) -> Result<(), String> {
        let cap = self.st.lock().video.cap_video != Some(false);
        if mode != "audio" && !cap {
            self.edit(|s| s.video.mode = mode.into());
            return Err("Atualize o app do celular para usar a câmera.".into());
        }
        let start = {
            let mut s = self.st.lock();
            s.video.mode = mode.into();
            if mode == "audio" {
                s.video.state = "off".into();
                s.video.stream = None;
                false
            } else if s.video.state == "off" {
                s.video.state = "starting".into();
                true
            } else {
                false
            }
        };
        self.emit();
        if start {
            // a "câmera" abre depois de 0,9 s
            let me = self.me.clone();
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(900));
                if let Some(me) = me.upgrade() {
                    me.edit(|s| {
                        s.video.state = "streaming".into();
                        s.video.stream = Some(StreamView { width: 1280, height: 720, coded_width: 1280, coded_height: 720, rotation: 0, mirror: false, fps: 30 });
                    });
                }
            });
        }
        Ok(())
    }
    fn set_camera(&self, id: &str) -> Result<(), String> {
        self.edit(|s| {
            s.video.camera_id = Some(id.into());
            let c = s.video.cameras.iter().find(|c| c.id == id).cloned();
            s.video.torch_available = c.as_ref().is_some_and(|c| c.torch);
            if let Some(c) = c {
                if !c.resolutions.contains(&s.video.resolution) {
                    s.video.resolution = c.resolutions.last().cloned().unwrap_or_default();
                }
                if !c.fps60 {
                    s.video.fps = 30;
                }
            }
        });
        Ok(())
    }
    fn set_video_format(&self, resolution: &str, fps: u8, kbps: u16) -> Result<(), String> {
        self.edit(|s| {
            s.video.resolution = resolution.into();
            s.video.fps = fps;
            s.video.kbps = kbps;
        });
        Ok(())
    }
    fn set_mirror(&self, mode: &str) -> Result<(), String> {
        self.edit(|s| s.video.mirror = mode.into());
        Ok(())
    }
    fn set_torch(&self, on: bool) -> Result<(), String> {
        self.edit(|s| s.video.torch = on);
        Ok(())
    }
    fn set_av_sync(&self, on: bool) -> Result<(), String> {
        self.edit(|s| s.video.av_sync = on);
        Ok(())
    }
    fn refresh_cameras(&self) -> Result<(), String> {
        Ok(())
    }
    fn set_vcam(&self, enabled: bool, height: Option<u16>) -> Result<(), String> {
        let linux = self.st.lock().platform == "linux";
        self.edit(|s| {
            let v = &mut s.video.vcam;
            v.enabled = enabled;
            if let Some(h) = height {
                v.height = h;
            }
            v.state = if enabled && v.probe.ready {
                FeederState { running: true, placeholder: s.video.state != "streaming", ..Default::default() }
            } else if enabled {
                FeederState { error: linux.then(|| "Nenhum dispositivo v4l2loopback encontrado.".into()), ..Default::default() }
            } else {
                FeederState::default()
            };
        });
        Ok(())
    }
    fn install_vcam(&self) -> Result<String, String> {
        Ok("Bezra Cam instalada! Nos seus apps, escolha “Bezra Cam” como câmera.".into())
    }
    /// Prévia fictícia: um degradê que se move, já no tamanho pedido.
    fn start_preview(&self, sink: FrameSink, size: Arc<PreviewSize>, max_fps: u32) -> Result<(), String> {
        self.stop_preview();
        let stop = Arc::new(AtomicBool::new(false));
        *self.preview.lock() = Some(stop.clone());
        thread::Builder::new()
            .name("bzmic-demo-preview".into())
            .spawn(move || {
                let mut k = 0u32;
                while !stop.load(Relaxed) {
                    let (mw, mh) = size.get();
                    let (w, h) = crate::preview::target_size((1280, 720), (mw, mh));
                    let mut buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(w as u32, h as u32);
                    let shift = (k * 3) as usize;
                    for (i, p) in buf.make_mut_slice().iter_mut().enumerate() {
                        let (x, y) = (i % w, i / w);
                        let fx = ((x + shift) % w) as f32 / w as f32;
                        let fy = y as f32 / h as f32;
                        *p = slint::Rgba8Pixel { r: (40.0 + 160.0 * fx) as u8, g: (60.0 + 70.0 * fy) as u8, b: (90.0 + 60.0 * (1.0 - fx)) as u8, a: 255 };
                    }
                    if !sink(PreviewFrame { width: w as u32, height: h as u32, rgba: buf, mirrored: false }) {
                        break;
                    }
                    k += 1;
                    thread::sleep(Duration::from_millis(1000 / max_fps.clamp(1, 30) as u64));
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(())
    }
    fn stop_preview(&self) {
        if let Some(s) = self.preview.lock().take() {
            s.store(true, Relaxed);
        }
    }
    fn set_window_visible(&self, visible: bool) {
        self.visible.store(visible, Relaxed);
        if !visible {
            self.stop_preview();
        }
    }
    fn set_shortcut_ok(&self, ok: bool) {
        // na demonstração o aviso de "atalho ocupado" vem de BZMIC_SHORTCUT
        let _ = ok;
    }
    fn take_updated_version(&self) -> Option<String> {
        None
    }
    fn shutdown(&self) {
        self.stop_preview();
    }
}
