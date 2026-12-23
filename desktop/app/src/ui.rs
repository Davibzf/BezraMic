//! A janela: liga a interface Slint ao motor. O estado do motor chega por [`UiNotify`] (de
//! qualquer thread) e é aplicado na thread da interface; as ações da tela viram chamadas ao
//! motor, as demoradas numa thread à parte para a janela nunca travar.
//!
//! Economia: nada é redesenhado sem dado novo. As animações de fundo (pulso, radar, giro)
//! andam por um relógio de ~12 Hz que só corre com algo animado à mostra e a janela visível;
//! com a janela minimizada ou na bandeja o motor também para de mandar medidas e a prévia.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, Instant};

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::backend::Backend;
use crate::engine::{Meter, Notify, Snapshot, VideoMeter};
use crate::preview::{FrameSink, PreviewFrame, PreviewSize};
use crate::view::{self, CableAction, Levels};
use crate::{AppWindow, Device, Opt, Part, Saved, SegOpt, Stat, Toast, Tray, A, S, T};

const SITE: &str = "https://www.bezratech.com.br";
const SLINT_SITE: &str = "https://slint.dev";
const PLATFORM_TOOLS: &str = "https://developer.android.com/tools/releases/platform-tools";
const BLACKHOLE: &str = "https://existential.audio/blackhole/";

/// Eventos do motor → thread da interface.
pub struct UiNotify {
    ui: slint::Weak<AppWindow>,
}

impl UiNotify {
    pub fn new(ui: slint::Weak<AppWindow>) -> Arc<UiNotify> {
        Arc::new(UiNotify { ui })
    }
}

impl Notify for UiNotify {
    fn state(&self, snap: Snapshot) {
        let _ = self.ui.upgrade_in_event_loop(move |ui| with_ctx(move |c| c.apply(&ui, snap)));
    }
    fn meter(&self, m: Meter) {
        let _ = self.ui.upgrade_in_event_loop(move |ui| with_ctx(move |c| c.on_meter(&ui, &m)));
    }
    fn video(&self, v: VideoMeter) {
        let _ = self.ui.upgrade_in_event_loop(move |ui| with_ctx(move |c| c.on_video(&ui, v)));
    }
    fn quit(&self) {
        let _ = slint::invoke_from_event_loop(|| {
            let _ = slint::quit_event_loop();
        });
    }
}

#[derive(Clone)]
enum PinTarget {
    Wifi { address: String, device_id: Option<String>, label: String },
    Usb { serial: String, label: String },
}

impl PinTarget {
    fn label(&self) -> &str {
        match self {
            PinTarget::Wifi { label, .. } | PinTarget::Usb { label, .. } => label,
        }
    }
}

struct ToastItem {
    id: i32,
    text: String,
    kind: &'static str,
    until: Instant,
}

/// Prévia ao vivo: ligada só com a câmera ativa, a prévia à mostra e a janela visível.
struct PreviewCtl {
    running: bool,
    /// O quadro anterior ainda não foi mostrado: os seguintes são descartados até lá.
    pending: Arc<AtomicBool>,
    /// Desliga o envio de quadros da prévia que parou.
    alive: Arc<AtomicBool>,
    size: Arc<PreviewSize>,
    live: bool,
    last_frame: Instant,
}

/// Tudo o que a thread da interface guarda entre um evento e outro.
pub struct Ctx {
    backend: Arc<dyn Backend>,
    ui: slint::Weak<AppWindow>,
    tray: Option<Tray>,
    demo: bool,
    last: Option<Snapshot>,
    last_status: Option<String>,
    bad_pin_asked: bool,
    pin: Option<PinTarget>,
    connecting: bool,
    levels: Levels,
    wave: Rc<VecModel<f32>>,
    wave_zero: bool,
    meter_n: u32,
    video: Option<VideoMeter>,
    toasts: Vec<ToastItem>,
    next_toast: i32,
    toast_timer: slint::Timer,
    anim_timer: slint::Timer,
    /// Intervalo do relógio das animações em ms (0 = parado).
    anim_on: u64,
    t0: Instant,
    usb_timer: slint::Timer,
    usb_busy: Arc<AtomicBool>,
    preview: PreviewCtl,
    /// A janela está aberta (não escondida na bandeja) — minimizada conta à parte.
    shown: bool,
    visible: bool,
    // listas já entregues à tela (só troca quando mudam: trocar um modelo redesenha)
    l_discovered: Vec<Device>,
    l_usb: Vec<Device>,
    l_saved: Vec<Saved>,
    l_parts: Vec<Part>,
    stats: Rc<VecModel<Stat>>,
    l_outputs: Vec<Opt>,
    l_monitors: Vec<Opt>,
    l_cameras: Vec<Opt>,
    l_quality: Vec<Opt>,
    l_res: Vec<SegOpt>,
    l_fps: Vec<SegOpt>,
    ov: Rc<VecModel<Stat>>,
}

thread_local! {
    static CTX: RefCell<Option<Ctx>> = const { RefCell::new(None) };
}

/// Roda `f` com o contexto da interface (só na thread da interface). Se ele já estiver em
/// uso (um evento chegou no meio de outro), tenta de novo logo em seguida.
fn with_ctx(f: impl FnOnce(&mut Ctx) + 'static) {
    let mut f = Some(f);
    let done = CTX.with(|c| match c.try_borrow_mut() {
        Ok(mut g) => {
            if let Some(ctx) = g.as_mut() {
                (f.take().expect("uma vez"))(ctx);
            }
            true
        }
        Err(_) => false,
    });
    if !done {
        if let Some(f) = f {
            slint::Timer::single_shot(Duration::ZERO, move || with_ctx(f));
        }
    }
}

/// Lê o contexto sem alterar (fora de `with_ctx`); `None` se ocupado ou ainda não criado.
fn peek<R>(f: impl FnOnce(&Ctx) -> Option<R>) -> Option<R> {
    CTX.with(|c| c.try_borrow().ok().and_then(|g| g.as_ref().and_then(f)))
}

/// Chama o motor numa thread à parte (conexão, drivers e câmera podem demorar).
fn bg(backend: &Arc<dyn Backend>, f: impl FnOnce(&Arc<dyn Backend>) + Send + 'static) {
    let b = backend.clone();
    let _ = std::thread::Builder::new().name("bzmic-acao".into()).spawn(move || f(&b));
}

/// Aviso na tela a partir de qualquer thread.
fn toast_any(text: impl Into<String>, kind: &'static str) {
    let text = text.into();
    let _ = slint::invoke_from_event_loop(move || with_ctx(move |c| c.toast(&text, kind)));
}

fn toast_err(r: Result<(), String>) {
    if let Err(e) = r {
        toast_any(e, "err");
    }
}

fn model<T: Clone + 'static>(v: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(v))
}

/// Atualiza um modelo já na tela item a item (as linhas que mudaram): a lista não é
/// recriada, só os textos/valores trocam — o que importa para o que muda a 20 Hz.
fn sync_rows<T: Clone + PartialEq + 'static>(m: &VecModel<T>, new: Vec<T>) {
    use slint::Model;
    if m.row_count() != new.len() {
        m.set_vec(new);
        return;
    }
    for (i, v) in new.into_iter().enumerate() {
        if m.row_data(i).as_ref() != Some(&v) {
            m.set_row_data(i, v);
        }
    }
}

/// Troca a lista na tela só se ela mudou.
fn set_list<T: Clone + PartialEq + 'static>(cache: &mut Vec<T>, new: Vec<T>, set: impl FnOnce(ModelRc<T>)) {
    if *cache != new {
        *cache = new.clone();
        set(model(new));
    }
}

fn ss(s: impl AsRef<str>) -> SharedString {
    SharedString::from(s.as_ref())
}

impl Ctx {
    // ------------------------------------------------------------ estado do motor

    fn apply(&mut self, ui: &AppWindow, sn: Snapshot) {
        let s = ui.global::<S>();
        let prev = self.last_status.replace(sn.conn.status.clone());
        if prev.as_deref().is_some_and(|p| p != "connected") && sn.conn.status == "connected" {
            self.toast(&format!("Conectado a {}", sn.conn.device_name.as_deref().unwrap_or("celular")), "ok");
        }
        self.check_bad_pin(ui, &sn);

        ui.global::<T>().set_dark(sn.theme != "light");
        s.set_platform(ss(&sn.platform));
        s.set_about(ss(format!("Bezra Mic v{} · {} · {}", sn.version, sn.pc_name, sn.platform)));
        let sc = view::pretty_shortcut(&sn.shortcut, &sn.platform);
        s.set_shortcut_warn(if sn.shortcut_ok { SharedString::new() } else { ss(format!("O atalho {sc} está em uso por outro programa.")) });
        s.set_shortcut(ss(sc));
        s.set_auto_reconnect(sn.auto_reconnect);
        s.set_connect_on_start(sn.connect_on_start);
        s.set_start_minimized(sn.start_minimized);
        s.set_close_to_tray(sn.close_to_tray);

        // atualização
        let u = view::update(&sn);
        s.set_upd_show(u.show);
        s.set_upd_kind(ss(u.kind));
        s.set_upd_icon(ss(u.icon));
        s.set_upd_title(ss(u.title));
        s.set_upd_ver(ss(&u.ver));
        s.set_upd_sub(ss(&u.sub));
        s.set_upd_progress_show(u.progress_show);
        s.set_upd_progress(u.progress);
        s.set_upd_pct(ss(&u.pct));
        s.set_upd_action(ss(u.action));
        s.set_uo_show(u.overlay);
        s.set_uo_ver(ss(&u.overlay_ver));

        // conexão
        set_list(&mut self.l_discovered, view::discovered(&sn), |m| s.set_discovered(m));
        let (usb, empty) = view::usb(&sn);
        set_list(&mut self.l_usb, usb, |m| s.set_usb(m));
        s.set_adb_missing(!sn.usb.adb_found);
        s.set_usb_empty_text(ss(empty));
        set_list(&mut self.l_saved, view::saved(&sn), |m| s.set_saved(m));

        // painel ao vivo
        let h = view::hero(&sn);
        s.set_status(ss(&sn.conn.status));
        s.set_pill(ss(&h.pill));
        s.set_hero_title(ss(&h.title));
        set_list(&mut self.l_parts, h.sub, |m| s.set_hero_sub(m));
        s.set_hero_muted(h.hero_muted);
        s.set_muted(sn.muted);
        s.set_mute_tip(ss(&h.mute_tip));
        s.set_show_disconnect(h.show_disconnect);
        s.set_viz_text(ss(&h.viz_text));
        s.set_viz_warn(h.viz_warn);
        if sn.conn.status != "connected" {
            sync_rows(&self.stats, view::stats(false, None));
        }

        // microfone virtual
        let o = view::output(&sn);
        s.set_out_badge(ss(&o.badge));
        s.set_out_badge_cls(ss(o.badge_cls));
        set_list(&mut self.l_outputs, o.options, |m| s.set_outputs(m));
        s.set_output(ss(&o.value));
        s.set_cable_show(o.cable.is_some());
        if let Some(c) = &o.cable {
            s.set_cable_title(ss(&c.title));
            s.set_cable_text(view::md(&c.text));
            s.set_cable_action(ss(&c.action));
            s.set_cable_action_enabled(c.enabled);
            s.set_cable_action_ext(c.ext);
        }
        s.set_out_hint(view::md(&o.hint));
        let noise = if sn.noise.is_empty() { "normal" } else { sn.noise.as_str() };
        s.set_noise(ss(noise));
        s.set_noise_hint(ss(view::noise_hint(noise)));
        s.set_noise_val(ss(if noise == "off" {
            ""
        } else if sn.noise_engine.is_empty() {
            "IA"
        } else {
            &sn.noise_engine
        }));
        s.set_gain(sn.gain_db);
        s.set_gain_label(ss(view::gain_label(sn.gain_db)));
        s.set_latency(ss(&sn.latency));
        s.set_monitor_on(sn.monitor_enabled);
        set_list(&mut self.l_monitors, o.monitors, |m| s.set_monitors(m));
        s.set_monitor(ss(sn.monitor_device.as_deref().unwrap_or("")));

        // câmera
        let v = &sn.video;
        let cv = view::camera(&sn);
        s.set_cam_mode(ss(&v.mode));
        s.set_cam_badge(ss(&cv.badge));
        s.set_cam_badge_cls(ss(cv.badge_cls));
        s.set_cam_callout_show(cv.callout.is_some());
        if let Some((cls, title, text, action)) = &cv.callout {
            s.set_cam_callout_cls(ss(cls));
            s.set_cam_callout_title(ss(title));
            s.set_cam_callout_text(ss(text));
            s.set_cam_callout_action(ss(action));
        }
        set_list(&mut self.l_cameras, cv.cameras, |m| s.set_cameras(m));
        s.set_camera_id(ss(&cv.camera_id));
        s.set_cameras_enabled(cv.cameras_enabled);
        set_list(&mut self.l_res, cv.res, |m| s.set_res_options(m));
        s.set_resolution(ss(&v.resolution));
        set_list(&mut self.l_fps, cv.fps, |m| s.set_fps_options(m));
        s.set_fps(ss(v.fps.to_string()));
        s.set_mirror(ss(&v.mirror));
        set_list(&mut self.l_quality, cv.quality, |m| s.set_quality_options(m));
        s.set_quality(ss(v.kbps.to_string()));
        s.set_torch_visible(v.torch_available);
        s.set_torch(v.torch);
        s.set_av_sync(v.av_sync);
        s.set_av_sync_hint(ss(view::av_sync_hint(&sn, self.video.as_ref())));
        s.set_preview_visible(v.preview_visible);
        s.set_preview_overlay(v.preview_overlay);
        s.set_preview_msg(ss(view::preview_msg(&sn)));
        s.set_vcam_on(v.vcam.enabled);
        s.set_vcam_toggle_enabled(cv.vcam_toggle_enabled);
        s.set_vcam_status(ss(&cv.vcam_status));
        s.set_vcam_status_cls(ss(cv.vcam_cls));
        s.set_vcam_hint(view::md(&cv.vcam_hint));
        s.set_vcam_cmd_show(cv.vcam_cmd.is_some());
        s.set_vcam_cmd(ss(cv.vcam_cmd.as_deref().unwrap_or("")));
        s.set_vcam_row_show(cv.vcam_row);
        s.set_vcam_install_show(cv.vcam_install);
        s.set_vcam_size(ss(if v.vcam.height >= 1080 { "1080" } else { "720" }));

        if let Some(t) = &self.tray {
            t.set_muted(sn.muted);
        }
        self.last = Some(sn);
        self.sync_preview(ui);
        self.sync_anim(ui);
    }

    /// PIN recusado por um celular já pareado (o PIN dele mudou): pede o novo uma vez por falha.
    fn check_bad_pin(&mut self, ui: &AppWindow, sn: &Snapshot) {
        let c = &sn.conn;
        if c.status != "error" {
            self.bad_pin_asked = false;
            return;
        }
        let Some(addr) = c.retry_address.clone() else { return };
        if c.code.as_deref() != Some("bad_pin") || self.bad_pin_asked {
            return;
        }
        self.bad_pin_asked = true;
        let label = c.device_name.clone().unwrap_or_else(|| addr.clone());
        let desc = format!("O PIN de “{label}” não confere (ele pode ter mudado). Digite o PIN que aparece agora no celular.");
        let target = if c.transport.as_deref() == Some("usb") {
            PinTarget::Usb { serial: addr, label }
        } else {
            PinTarget::Wifi { address: addr, device_id: c.device_id.clone(), label }
        };
        self.ask_pin(ui, target, Some(desc));
    }

    fn on_meter(&mut self, ui: &AppWindow, m: &Meter) {
        let connected = self.last.as_ref().is_some_and(|s| s.conn.status == "connected");
        // desconectado e tudo já zerado: nada muda na tela
        if !connected && !m.active && self.wave_zero && self.levels.vu == 0.0 && self.levels.lvl == 0.0 && self.levels.peak == 0.0 {
            return;
        }
        self.levels.push(m);
        let s = ui.global::<S>();
        let zero = self.levels.hist.iter().all(|v| *v == 0.0);
        // silêncio contínuo: a onda já está zerada, nada a redesenhar
        if !(zero && self.wave_zero) {
            sync_rows(&self.wave, self.levels.hist.clone());
        }
        self.wave_zero = zero;
        s.set_vu(self.levels.vu);
        s.set_peak(self.levels.peak);
        s.set_lvl(self.levels.lvl);
        // os números a 5 Hz (a 20 Hz ninguém lê, e cada troca redesenha a faixa de números)
        self.meter_n = self.meter_n.wrapping_add(1);
        if self.meter_n % 4 == 1 || !connected {
            sync_rows(&self.stats, view::stats(connected, Some(m)));
        }
    }

    fn on_video(&mut self, ui: &AppWindow, v: VideoMeter) {
        let s = ui.global::<S>();
        if let Some(sn) = &self.last {
            s.set_av_sync_hint(ss(view::av_sync_hint(sn, Some(&v))));
            if sn.video.preview_overlay && self.preview.live {
                sync_rows(&self.ov, view::preview_overlay(&v));
            }
        }
        self.video = Some(v);
    }

    // ------------------------------------------------------------ avisos

    fn toast(&mut self, text: &str, kind: &'static str) {
        let ttl = Duration::from_millis(if kind == "err" { 6500 } else { 3200 });
        // mesma mensagem já na tela: só renova o tempo, sem empilhar
        if let Some(t) = self.toasts.iter_mut().find(|t| t.text == text) {
            t.until = Instant::now() + ttl;
        } else {
            self.next_toast += 1;
            self.toasts.push(ToastItem { id: self.next_toast, text: text.into(), kind, until: Instant::now() + ttl });
            // no máximo 3 de uma vez
            let extra = self.toasts.len().saturating_sub(3);
            self.toasts.drain(..extra);
        }
        self.show_toasts();
    }

    fn show_toasts(&mut self) {
        let now = Instant::now();
        self.toasts.retain(|t| t.until > now);
        if let Some(ui) = self.ui.upgrade() {
            let v: Vec<Toast> = self.toasts.iter().map(|t| Toast { id: t.id, text: ss(&t.text), kind: ss(t.kind) }).collect();
            ui.global::<S>().set_toasts(model(v));
        }
        if let Some(next) = self.toasts.iter().map(|t| t.until).min() {
            let wait = next.saturating_duration_since(now) + Duration::from_millis(20);
            self.toast_timer.start(slint::TimerMode::SingleShot, wait, || with_ctx(|c| c.show_toasts()));
        }
    }

    // ------------------------------------------------------------ PIN e conexão

    fn ask_pin(&mut self, ui: &AppWindow, target: PinTarget, desc: Option<String>) {
        let s = ui.global::<S>();
        let desc = desc.unwrap_or_else(|| format!("PIN que aparece no Bezra Mic de “{}”. Só é pedido na primeira vez.", target.label()));
        s.set_pin_desc(ss(desc));
        s.set_pin_serial(s.get_pin_serial() + 1);
        s.set_pin_open(true);
        self.pin = Some(target);
    }

    fn set_connecting(&mut self, on: bool) {
        self.connecting = on;
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<S>().set_connect_busy(on);
        }
    }

    /// Conecta com trava: um pedido por vez; "PIN_REQUIRED" abre a janela do PIN.
    fn connect(&mut self, target: PinTarget, pin: Option<String>) {
        if self.connecting {
            return;
        }
        self.set_connecting(true);
        let t = target.clone();
        bg(&self.backend, move |b| {
            let r = match &t {
                PinTarget::Wifi { address, device_id, .. } => b.connect_wifi(address, pin, device_id.clone()),
                PinTarget::Usb { serial, .. } => b.connect_usb(serial, pin),
            };
            let _ = slint::invoke_from_event_loop(move || {
                with_ctx(move |c| {
                    c.set_connecting(false);
                    match r {
                        Err(e) if e == "PIN_REQUIRED" => {
                            if let Some(ui) = c.ui.upgrade() {
                                c.ask_pin(&ui, t, None);
                            }
                        }
                        Err(e) => c.toast(&e, "err"),
                        Ok(()) => {}
                    }
                })
            });
        });
    }

    // ------------------------------------------------------------ janela, prévia e animação

    fn set_visible(&mut self, ui: &AppWindow, vis: bool) {
        if self.visible == vis {
            return;
        }
        self.visible = vis;
        self.backend.set_window_visible(vis);
        if vis {
            // o estado pode ter mudado com a janela escondida
            let sn = self.backend.snapshot();
            self.apply(ui, sn);
        } else {
            self.sync_preview(ui);
            self.sync_anim(ui);
        }
    }

    fn check_visibility(&mut self, ui: &AppWindow) {
        let vis = self.shown && !ui.window().is_minimized();
        self.set_visible(ui, vis);
        // prévia parada sem quadros há 3 s com o vídeo no ar: recomeça
        if self.preview.running && self.preview.live && self.preview.last_frame.elapsed() > Duration::from_secs(3) {
            self.stop_preview(ui);
            self.sync_preview(ui);
        }
    }

    fn sync_preview(&mut self, ui: &AppWindow) {
        let Some(sn) = &self.last else { return };
        let (mode, preview_visible, state, connected) = (sn.video.mode.clone(), sn.video.preview_visible, sn.video.state.clone(), sn.conn.status == "connected");
        let want = mode != "audio" && preview_visible && self.visible && (connected || self.demo);
        if want && !self.preview.running {
            self.start_preview(ui);
        } else if !want && self.preview.running {
            self.stop_preview(ui);
        }
        let streaming = state == "streaming";
        if !streaming && self.preview.live {
            self.preview.live = false;
        }
        let s = ui.global::<S>();
        s.set_preview_state(ss(if !preview_visible {
            "hidden"
        } else if self.preview.live && streaming {
            "live"
        } else {
            "off"
        }));
        s.set_preview_path(ss(if !self.preview.running {
            ""
        } else if self.demo {
            "demonstração"
        } else {
            "H.264 · decodificada no app"
        }));
    }

    fn start_preview(&mut self, ui: &AppWindow) {
        let alive = Arc::new(AtomicBool::new(true));
        let pending = Arc::new(AtomicBool::new(false));
        let weak = ui.as_weak();
        let (a, p) = (alive.clone(), pending.clone());
        let sink: FrameSink = Arc::new(move |f: PreviewFrame| {
            if !a.load(Relaxed) {
                return false;
            }
            // a tela ainda não mostrou o anterior: descarta este (sem fila acumulando)
            if p.swap(true, Relaxed) {
                return true;
            }
            let p2 = p.clone();
            let a2 = a.clone();
            weak.upgrade_in_event_loop(move |ui| {
                p2.store(false, Relaxed);
                if !a2.load(Relaxed) {
                    return;
                }
                ui.global::<S>().set_preview_image(slint::Image::from_rgba8(f.rgba));
                with_ctx(move |c| {
                    c.preview.last_frame = Instant::now();
                    if !c.preview.live {
                        c.preview.live = true;
                        if let Some(ui) = c.ui.upgrade() {
                            c.sync_preview(&ui);
                            c.sync_anim(&ui);
                        }
                    }
                });
            })
            .is_ok()
        });
        match self.backend.start_preview(sink, self.preview.size.clone(), 20) {
            Ok(()) => {
                self.preview.running = true;
                self.preview.alive = alive;
                self.preview.pending = pending;
                self.preview.last_frame = Instant::now();
            }
            Err(e) => log::warn!("prévia: {e}"),
        }
    }

    fn stop_preview(&mut self, ui: &AppWindow) {
        self.preview.alive.store(false, Relaxed);
        self.backend.stop_preview();
        self.preview.running = false;
        self.preview.live = false;
        // solta a última imagem (memória)
        ui.global::<S>().set_preview_image(slint::Image::default());
    }

    /// Liga o relógio das animações só com algo animado à mostra.
    fn sync_anim(&mut self, ui: &AppWindow) {
        let s = ui.global::<S>();
        let want = self.visible
            && self.last.as_ref().is_some_and(|sn| {
                let st = sn.conn.status.as_str();
                let upd = sn.update.as_ref().map(|u| u.state.as_str());
                matches!(st, "connected" | "connecting" | "reconnecting")
                    || s.get_tab() == "wifi"
                    || matches!(upd, Some("checking") | Some("installing"))
                    || (self.preview.live && sn.video.preview_visible)
            });
        // pulsos e anéis a 10 quadros/s bastam; giros (procurando/instalando atualização) a 15
        let spin = self.last.as_ref().and_then(|sn| sn.update.as_ref()).is_some_and(|u| u.state == "checking" || u.state == "installing");
        let rate = if !want { 0 } else if spin { 66 } else { 100 };
        if rate == self.anim_on {
            return;
        }
        self.anim_on = rate;
        if want {
            let weak = ui.as_weak();
            let t0 = self.t0;
            self.anim_timer.start(slint::TimerMode::Repeated, Duration::from_millis(rate), move || {
                if let Some(ui) = weak.upgrade() {
                    ui.global::<T>().set_t((t0.elapsed().as_secs_f64() % 36_000.0) as f32);
                }
            });
        } else {
            self.anim_timer.stop();
        }
    }

    fn sync_usb_poll(&mut self, ui: &AppWindow) {
        if ui.global::<S>().get_tab() == "usb" {
            self.refresh_usb();
            let b = self.backend.clone();
            let busy = self.usb_busy.clone();
            // a próxima consulta só sai quando a anterior terminar
            self.usb_timer.start(slint::TimerMode::Repeated, Duration::from_secs(2), move || poll_usb(&b, &busy));
        } else {
            self.usb_timer.stop();
        }
    }

    fn refresh_usb(&self) {
        poll_usb(&self.backend, &self.usb_busy);
    }
}

fn poll_usb(b: &Arc<dyn Backend>, busy: &Arc<AtomicBool>) {
    if busy.swap(true, Relaxed) {
        return;
    }
    let busy = busy.clone();
    bg(b, move |b| {
        b.refresh_usb();
        busy.store(false, Relaxed);
    });
}

/// Mostra a janela (bandeja, segunda cópia do app, atalho).
pub fn show_window() {
    with_ctx(|c| {
        let Some(ui) = c.ui.upgrade() else { return };
        let _ = ui.show();
        ui.window().set_minimized(false);
        {
            use slint::winit_030::WinitWindowAccessor;
            ui.window().with_winit_window(|w| w.focus_window());
        }
        c.shown = true;
        c.check_visibility(&ui);
    });
}

fn hide_window() {
    with_ctx(|c| {
        let Some(ui) = c.ui.upgrade() else { return };
        let _ = ui.hide();
        c.shown = false;
        c.check_visibility(&ui);
    });
}

/// Fecha o app de vez (motor parado antes de sair).
pub fn quit() {
    with_ctx(|c| {
        if let Some(ui) = c.ui.upgrade() {
            let _ = ui.hide();
        }
        c.backend.shutdown();
        let _ = slint::quit_event_loop();
    });
}

/// O botão X ou o fechar do sistema: para a bandeja (se ligado) ou sai.
fn close_requested() {
    let to_tray = peek(|c| c.last.as_ref().map(|s| s.close_to_tray)).unwrap_or(true);
    let has_tray = peek(|c| Some(c.tray.is_some())).unwrap_or(false);
    if to_tray && has_tray {
        hide_window();
    } else {
        quit();
    }
}

fn open_url(url: &'static str) {
    if let Err(e) = crate::updater::open_in_browser(url) {
        log::warn!("link {url}: {e}");
    }
}

/// Liga tudo e devolve a janela (ainda não mostrada).
pub fn setup(ui: &AppWindow, backend: Arc<dyn Backend>, tray: Option<Tray>, demo: bool) {
    let wave = Rc::new(VecModel::from(vec![0.0f32; view::HIST]));
    ui.global::<S>().set_wave(ModelRc::from(wave.clone()));
    let stats = Rc::new(VecModel::from(view::stats(false, None)));
    ui.global::<S>().set_stats(ModelRc::from(stats.clone()));
    let ov = Rc::new(VecModel::<Stat>::default());
    ui.global::<S>().set_preview_ov(ModelRc::from(ov.clone()));
    ui.global::<S>().set_mode_options(model(view::mode_options()));
    ui.global::<S>().set_mirror_options(model(view::mirror_options()));
    let size = PreviewSize::new(640, 360);
    let ctx = Ctx {
        backend: backend.clone(),
        ui: ui.as_weak(),
        tray,
        demo,
        last: None,
        last_status: None,
        bad_pin_asked: false,
        pin: None,
        connecting: false,
        levels: Levels::default(),
        wave,
        wave_zero: true,
        meter_n: 0,
        video: None,
        toasts: Vec::new(),
        next_toast: 0,
        toast_timer: slint::Timer::default(),
        anim_timer: slint::Timer::default(),
        anim_on: 0,
        t0: Instant::now(),
        usb_timer: slint::Timer::default(),
        usb_busy: Arc::new(AtomicBool::new(false)),
        preview: PreviewCtl {
            running: false,
            pending: Arc::new(AtomicBool::new(false)),
            alive: Arc::new(AtomicBool::new(false)),
            size: size.clone(),
            live: false,
            last_frame: Instant::now(),
        },
        shown: false,
        visible: false,
        l_discovered: vec![],
        l_usb: vec![],
        l_saved: vec![],
        l_parts: vec![],
        stats,
        l_outputs: vec![],
        l_monitors: vec![],
        l_cameras: vec![],
        l_quality: vec![],
        l_res: vec![],
        l_fps: vec![],
        ov,
    };
    CTX.with(|c| *c.borrow_mut() = Some(ctx));

    if let Some(t) = peek(|c| c.tray.as_ref().map(|t| t.as_weak())) {
        if let Some(t) = t.upgrade() {
            t.on_show_window(show_window);
            let b = backend.clone();
            t.on_toggle_mute(move || b.toggle_mute());
            t.on_quit(quit);
        }
    }

    ui.window().on_close_requested(|| {
        close_requested();
        slint::CloseRequestResponse::KeepWindowShown
    });

    let a = ui.global::<A>();
    let w = ui.as_weak();
    a.on_minimize(move || {
        if let Some(ui) = w.upgrade() {
            ui.window().set_minimized(true);
            with_ctx(move |c| {
                if let Some(ui) = c.ui.upgrade() {
                    c.set_visible(&ui, false);
                }
            });
        }
    });
    a.on_close(close_requested);
    let (b, w) = (backend.clone(), ui.as_weak());
    a.on_toggle_theme(move || {
        let Some(ui) = w.upgrade() else { return };
        let light = ui.global::<T>().get_dark();
        // troca na hora; o motor grava e confirma pelo estado
        ui.global::<T>().set_dark(!light);
        toast_err(b.set_pref("theme", &serde_json::Value::from(if light { "light" } else { "dark" })));
    });
    a.on_tab_changed(|_| {
        with_ctx(|c| {
            if let Some(ui) = c.ui.upgrade() {
                c.sync_usb_poll(&ui);
                c.sync_anim(&ui);
            }
        })
    });
    a.on_connect_wifi(|key| {
        let key = key.to_string();
        with_ctx(move |c| {
            let Some(d) = c.last.as_ref().and_then(|s| s.discovered.iter().find(|d| d.id == key).cloned()) else { return };
            c.connect(PinTarget::Wifi { address: d.address.clone(), device_id: Some(d.id.clone()), label: d.name.clone() }, None);
        })
    });
    a.on_connect_usb(|serial| {
        let serial = serial.to_string();
        with_ctx(move |c| {
            let label = c.last.as_ref().and_then(|s| s.usb.devices.iter().find(|d| d.serial == serial).map(|d| d.model.clone())).unwrap_or_else(|| serial.clone());
            c.connect(PinTarget::Usb { serial, label }, None);
        })
    });
    a.on_connect_manual(|ip, pin| {
        let ip = ip.trim().to_string();
        let pin: String = pin.chars().filter(char::is_ascii_digit).take(6).collect();
        with_ctx(move |c| {
            if ip.is_empty() {
                c.toast("Digite o IP que aparece no celular.", "");
                return;
            }
            c.connect(PinTarget::Wifi { address: ip.clone(), device_id: None, label: ip }, (!pin.is_empty()).then_some(pin));
        })
    });
    a.on_refresh_usb(|| with_ctx(|c| c.refresh_usb()));
    let b = backend.clone();
    a.on_forget(move |id| {
        let id = id.to_string();
        let name = peek(|c| c.last.as_ref().and_then(|s| s.saved.iter().find(|d| d.id == id).map(|d| d.name.clone())));
        bg(&b, move |b| {
            b.forget_device(&id);
            toast_any(format!("“{}” esquecido.", name.unwrap_or(id)), "");
        });
    });
    a.on_open_platform_tools(|| open_url(PLATFORM_TOOLS));

    let b = backend.clone();
    a.on_toggle_mute(move || b.toggle_mute());
    let b = backend.clone();
    a.on_disconnect(move || bg(&b, |b| b.disconnect()));
    let b = backend.clone();
    a.on_update_action(move || {
        // um clique = uma ação (o motor ainda confere UPDATE_CLICK_GATE)
        bg(&b, |b| toast_err(b.clone().install_update()));
    });

    let b = backend.clone();
    a.on_set_output(move |name| {
        let name = (!name.is_empty()).then(|| name.to_string());
        bg(&b, move |b| b.set_output(name));
    });
    let b = backend.clone();
    a.on_cable_action(move || {
        let Some(sn) = peek(|c| c.last.clone()) else { return };
        let Some(cable) = view::output(&sn).cable else { return };
        match cable.kind {
            CableAction::Retry => {
                let name = sn.output_device.clone();
                bg(&b, move |b| b.set_output(name));
            }
            CableAction::UseCable => {
                let name = sn.virtual_cable.clone();
                bg(&b, move |b| b.set_output(name));
            }
            CableAction::Blackhole => open_url(BLACKHOLE),
            CableAction::CreateLinux => bg(&b, |b| match b.create_linux_virtual_mic() {
                Ok(()) => toast_any("Microfone virtual criado: escolha “Bezra-Mic” nos seus apps.", "ok"),
                Err(e) => toast_any(e, "err"),
            }),
            CableAction::InstallWindows => {
                if let Some(ui) = peek(|c| c.ui.upgrade()) {
                    let s = ui.global::<S>();
                    s.set_cable_action_enabled(false);
                    s.set_cable_action(ss("Instalando…"));
                }
                bg(&b, |b| {
                    match b.install_windows_virtual_mic() {
                        Ok(m) => toast_any(m, "ok"),
                        Err(e) => toast_any(e, "err"),
                    }
                    let sn = b.snapshot();
                    let _ = slint::invoke_from_event_loop(move || {
                        with_ctx(move |c| {
                            if let Some(ui) = c.ui.upgrade() {
                                c.apply(&ui, sn);
                            }
                        })
                    });
                });
            }
        }
    });
    let b = backend.clone();
    a.on_set_noise(move |m| b.set_noise(m.to_string()));
    let (b, w) = (backend.clone(), ui.as_weak());
    a.on_set_gain(move |db, persist| {
        if let Some(ui) = w.upgrade() {
            ui.global::<S>().set_gain(db);
            ui.global::<S>().set_gain_label(ss(view::gain_label(db)));
        }
        // gravar no disco só ao soltar (a cada passo do arrasto travava gravando o arquivo)
        b.set_gain(db, persist);
    });
    let b = backend.clone();
    a.on_set_latency(move |p| b.set_latency(p.to_string()));
    let b = backend.clone();
    a.on_set_monitor(move |on, name| {
        let name = (!name.is_empty()).then(|| name.to_string());
        bg(&b, move |b| b.set_monitor(on, name));
    });

    // câmera
    let b = backend.clone();
    a.on_set_mode(move |m| {
        let m = m.to_string();
        bg(&b, move |b| toast_err(b.set_media_mode(&m)));
    });
    let b = backend.clone();
    a.on_set_camera(move |id| {
        if id.is_empty() {
            return;
        }
        let id = id.to_string();
        bg(&b, move |b| toast_err(b.set_camera(&id)));
    });
    let fmt = |f: fn(&mut (String, u8, u16), &str)| {
        let b = backend.clone();
        move |v: SharedString| {
            let Some(sn) = peek(|c| c.last.clone()) else { return };
            let mut cur = (sn.video.resolution.clone(), sn.video.fps, sn.video.kbps);
            f(&mut cur, &v);
            bg(&b, move |b| toast_err(b.set_video_format(&cur.0, cur.1, cur.2)));
        }
    };
    a.on_set_resolution(fmt(|c, v| c.0 = v.to_string()));
    a.on_set_fps(fmt(|c, v| c.1 = v.parse().unwrap_or(30)));
    a.on_set_quality(fmt(|c, v| c.2 = v.parse().unwrap_or(0)));
    let b = backend.clone();
    a.on_set_mirror(move |m| {
        let m = m.to_string();
        bg(&b, move |b| toast_err(b.set_mirror(&m)));
    });
    let b = backend.clone();
    a.on_set_torch(move |on| bg(&b, move |b| toast_err(b.set_torch(on))));
    let b = backend.clone();
    a.on_set_av_sync(move |on| bg(&b, move |b| toast_err(b.set_av_sync(on))));
    let pref_toggle = |key: &'static str, get: fn(&Snapshot) -> bool| {
        let b = backend.clone();
        move || {
            let Some(cur) = peek(|c| c.last.as_ref().map(get)) else { return };
            toast_err(b.set_pref(key, &serde_json::Value::Bool(!cur)));
        }
    };
    a.on_toggle_preview(pref_toggle("previewVisible", |s| s.video.preview_visible));
    a.on_toggle_overlay(pref_toggle("previewOverlay", |s| s.video.preview_overlay));
    let b = backend.clone();
    a.on_cam_callout_action(move || bg(&b, |b| toast_err(b.refresh_cameras())));
    let b = backend.clone();
    a.on_set_vcam(move |on| bg(&b, move |b| toast_err(b.set_vcam(on, None))));
    let b = backend.clone();
    a.on_set_vcam_size(move |h| {
        let h: u16 = h.parse().unwrap_or(720);
        let on = peek(|c| c.last.as_ref().map(|s| s.video.vcam.enabled)).unwrap_or(false);
        bg(&b, move |b| toast_err(b.set_vcam(on, Some(h))));
    });
    let b = backend.clone();
    a.on_install_vcam(move || {
        bg(&b, |b| match b.install_vcam() {
            Ok(m) => toast_any(m, "ok"),
            Err(e) => toast_any(e, "err"),
        })
    });
    a.on_copy_vcam_cmd(|| with_ctx(|c| c.toast("Comando copiado. Cole no terminal.", "ok")));
    let w = ui.as_weak();
    a.on_preview_size(move |lw, lh| {
        let sf = w.upgrade().map(|ui| ui.window().scale_factor()).unwrap_or(1.0);
        size.set((lw * sf).round().max(1.0) as u32, (lh * sf).round().max(1.0) as u32);
    });

    // ajustes
    let b = backend.clone();
    a.on_set_pref(move |k, v| toast_err(b.set_pref(&k, &serde_json::Value::Bool(v))));
    a.on_open_site(|| open_url(SITE));
    a.on_open_slint(|| open_url(SLINT_SITE));
    a.on_open_logs(|| {
        let r = crate::paths::log_dir().ok_or_else(|| "pasta de logs indisponível".to_string()).and_then(|d| {
            std::fs::create_dir_all(&d).map_err(|e| e.to_string())?;
            open::that_detached(&d).map_err(|e| e.to_string())
        });
        if let Err(e) = r {
            with_ctx(move |c| c.toast(&e, "err"));
        }
    });
    a.on_quit(quit);

    // PIN
    let w = ui.as_weak();
    a.on_pin_submit(move |pin| {
        if let Some(ui) = w.upgrade() {
            ui.global::<S>().set_pin_open(false);
        }
        let pin = pin.to_string();
        with_ctx(move |c| {
            if let Some(t) = c.pin.take() {
                c.connect(t, Some(pin));
            }
        });
    });
    let w = ui.as_weak();
    a.on_pin_cancel(move || {
        if let Some(ui) = w.upgrade() {
            ui.global::<S>().set_pin_open(false);
        }
        with_ctx(|c| c.pin = None);
    });
    a.on_digits(|t, n| ss(t.chars().filter(char::is_ascii_digit).take(n.max(0) as usize).collect::<String>()));
    a.on_char_at(|t, i| t.chars().nth(i.max(0) as usize).map(|c| ss(c.to_string())).unwrap_or_default());

    // primeiro estado
    let sn = backend.snapshot();
    let w = ui.as_weak();
    with_ctx(move |c| {
        if let Some(ui) = w.upgrade() {
            c.last_status = Some(sn.conn.status.clone());
            c.apply(&ui, sn);
        }
    });

    // janela minimizada/oculta: confere 1×/s (não redesenha nada)
    let vis = slint::Timer::default();
    let w = ui.as_weak();
    vis.start(slint::TimerMode::Repeated, Duration::from_secs(1), move || {
        if let Some(ui) = w.upgrade() {
            with_ctx(move |c| c.check_visibility(&ui));
        }
    });
    std::mem::forget(vis);
}

/// Depois de abrir: avisa se o app acabou de ser atualizado.
pub fn announce_update(backend: &Arc<dyn Backend>) {
    if let Some(v) = backend.take_updated_version() {
        with_ctx(move |c| c.toast(&format!("Bezra Mic atualizado para a versão {v}"), "ok"));
    }
}

/// Abre já numa tela (demonstração/capturas).
pub fn open_demo_screen(ui: &AppWindow, which: &str) {
    match which {
        "settings" => ui.set_settings_open(true),
        "usb" => {
            ui.global::<S>().set_tab(ss("usb"));
            with_ctx(|c| {
                if let Some(ui) = c.ui.upgrade() {
                    c.sync_usb_poll(&ui);
                    c.sync_anim(&ui);
                }
            });
        }
        "pin" => with_ctx(|c| {
            if let Some(ui) = c.ui.upgrade() {
                c.ask_pin(&ui, PinTarget::Wifi { address: "192.168.0.31".into(), device_id: Some("b2".into()), label: "Moto G84".into() }, None);
            }
        }),
        _ => {}
    }
}

/// Marca a janela como aberta (depois do `show()` inicial).
pub fn mark_shown() {
    with_ctx(|c| {
        c.shown = true;
        if let Some(ui) = c.ui.upgrade() {
            c.check_visibility(&ui);
        }
    });
}

