//! O que a tela mostra, calculado a partir do estado do motor (o equivalente das funções
//! `render*` do app.js da 1.3.x). Tudo aqui é puro e testável; `ui.rs` só copia para o Slint.

use slint::{SharedString, StyledText};

use crate::engine::{Meter, Snapshot, VideoMeter};
use crate::{Device, Opt, Part, Saved, SegOpt, Stat};

pub const LINUX_VIRTUAL: &str = crate::engine::LINUX_VIRTUAL_OUTPUT;

fn s(v: impl Into<SharedString>) -> SharedString {
    v.into()
}

pub fn md(text: &str) -> StyledText {
    StyledText::from_markdown(text).unwrap_or_else(|_| StyledText::from_plain_text(text))
}

/// Escapa texto vindo de fora (nome de dispositivo) para entrar num markdown.
fn md_escape(t: &str) -> String {
    let mut o = String::with_capacity(t.len());
    for c in t.chars() {
        if "\\`*_{}[]<>()#+-.!|~&".contains(c) {
            o.push('\\');
        }
        o.push(c);
    }
    o
}

/// "CABLE Input (VB-Audio Virtual Cable)" → "CABLE Input"; "Speakers (X)" → "X".
pub fn short_name(n: &str) -> String {
    let mut n = n.to_string();
    if let Some(i) = n.to_ascii_lowercase().find(" (vb-audio virtual cable)") {
        n.replace_range(i..i + " (vb-audio virtual cable)".len(), "");
    }
    for p in ["Speakers (", "Speaker ("] {
        if n.starts_with(p) && n.ends_with(')') {
            return n[p.len()..n.len() - 1].to_string();
        }
    }
    n
}

/// "CommandOrControl+Shift+M" → "Ctrl + Shift + M" (⌘ no macOS).
pub fn pretty_shortcut(sc: &str, platform: &str) -> String {
    sc.replace("CommandOrControl", if platform == "macos" { "⌘" } else { "Ctrl" }).split('+').collect::<Vec<_>>().join(" + ")
}

fn fmt0(v: f32) -> String {
    if v.is_finite() { format!("{v:.0}") } else { "—".into() }
}
fn fmt1(v: f32) -> String {
    if v.is_finite() { format!("{v:.1}") } else { "—".into() }
}

pub fn gain_label(db: f32) -> String {
    let t = format!("{}{:.1}", if db > 0.0 { "+" } else { "" }, db);
    format!("{} dB", t.strip_suffix(".0").unwrap_or(&t))
}

// ------------------------------------------------------------ conexão

pub fn discovered(sn: &Snapshot) -> Vec<Device> {
    let live = (sn.conn.status == "connected").then_some(sn.conn.device_id.as_deref()).flatten();
    sn.discovered
        .iter()
        .map(|d| {
            let current = live == Some(d.id.as_str());
            let tag = if current {
                "• conectado"
            } else if d.busy {
                "• em uso"
            } else if d.saved {
                "• pareado"
            } else {
                ""
            };
            Device {
                key: s(d.id.as_str()),
                name: s(d.name.as_str()),
                meta: s(d.address.as_str()),
                tag: s(tag),
                tag_warn: !current && d.busy,
                current,
                label: s(if current { "Conectado" } else { "Conectar" }),
                primary: !current,
                enabled: !current && !d.busy,
                arrow: !current,
            }
        })
        .collect()
}

pub fn usb(sn: &Snapshot) -> (Vec<Device>, String) {
    let u = &sn.usb;
    let live = sn.conn.status == "connected" && sn.conn.transport.as_deref() == Some("usb");
    let devs = u
        .devices
        .iter()
        .map(|d| {
            let ready = d.state == "device";
            let tag = if ready {
                if live {
                    "• conectado".to_string()
                } else if d.saved {
                    "• pareado".into()
                } else {
                    "• pronto".into()
                }
            } else if d.state == "unauthorized" {
                "• toque em Permitir no celular".into()
            } else {
                format!("• {}", d.state)
            };
            Device {
                key: s(d.serial.as_str()),
                name: s(d.model.as_str()),
                meta: s(d.serial.as_str()),
                tag: s(tag),
                tag_warn: !ready,
                current: live && ready,
                label: s(if live && ready { "Conectado" } else { "Conectar" }),
                primary: true,
                enabled: ready && !live,
                arrow: !live,
            }
        })
        .collect();
    let empty = match &u.error {
        _ if !u.adb_found => String::new(),
        Some(e) => e.clone(),
        None => "Nenhum celular no cabo. Conecte e confirme a depuração USB.".into(),
    };
    (devs, empty)
}

pub fn saved(sn: &Snapshot) -> Vec<Saved> {
    sn.saved
        .iter()
        .map(|d| {
            let meta = [d.last_address.clone(), d.usb.then(|| "USB".to_string())].into_iter().flatten().collect::<Vec<_>>().join(" · ");
            Saved { id: s(d.id.as_str()), name: s(d.name.as_str()), meta: s(meta) }
        })
        .collect()
}

// ------------------------------------------------------------ painel ao vivo

pub struct HeroView {
    pub pill: String,
    pub title: String,
    pub sub: Vec<Part>,
    pub hero_muted: bool,
    pub show_disconnect: bool,
    pub viz_text: String,
    pub viz_warn: bool,
    pub mute_tip: String,
}

fn part(text: impl Into<String>, icon: &str, mono: bool) -> Part {
    Part { text: s(text.into()), icon: s(icon), mono }
}

pub fn hero(sn: &Snapshot) -> HeroView {
    let c = &sn.conn;
    let mut sub = Vec::new();
    let (pill, title) = match c.status.as_str() {
        "connected" => {
            let usb = c.transport.as_deref() == Some("usb");
            sub.push(part(if usb { "Cabo USB" } else { "Wi-Fi" }, if usb { "usb" } else { "wifi" }, false));
            if !usb {
                sub.push(part(c.address.clone().unwrap_or_default(), "", true));
            }
            let khz = c.sample_rate.unwrap_or(48_000) as f32 / 1000.0;
            let khz = if khz.fract() == 0.0 { format!("{khz:.0}") } else { format!("{khz}") };
            sub.push(part(format!("{khz} kHz · 16 bits"), "", false));
            if let Some(b) = sn.phone_battery {
                sub.push(part(format!("{b}%"), "battery", false));
            }
            if c.redundancy && !usb {
                sub.push(part("anti-perda ativo", "", false));
            }
            let pill = if sn.muted {
                "Silenciado"
            } else if sn.phone_muted {
                "Silenciado no celular"
            } else {
                "Ao vivo"
            };
            (pill.to_string(), c.device_name.clone().unwrap_or_else(|| "Celular".into()))
        }
        "connecting" => {
            sub.push(part(c.address.clone().unwrap_or_default(), "", true));
            // tentativa automática depois de uma falha: continua mostrando o motivo
            if let Some(m) = &c.message {
                sub.push(part(format!("Última tentativa: {m}"), "", false));
            }
            ("Conectando".into(), "Conectando…".into())
        }
        "reconnecting" => {
            sub.push(part(c.message.clone().unwrap_or_else(|| "Tentando de novo…".into()), "", false));
            (format!("Reconectando · {}", c.attempt), c.device_name.clone().unwrap_or_else(|| "Reconectando…".into()))
        }
        "error" => {
            sub.push(part(c.message.clone().unwrap_or_default(), "", false));
            ("Falhou".into(), "Não foi possível conectar".into())
        }
        _ => {
            sub.push(part(
                if sn.saved.is_empty() {
                    "Escolha um celular ao lado para começar."
                } else {
                    "Abra o app no celular: a conexão com celulares pareados é automática."
                },
                "",
                false,
            ));
            ("Desconectado".into(), "Nenhum celular conectado".into())
        }
    };
    sub.retain(|p| !p.text.is_empty());
    let notice = (c.status == "connected").then_some(c.phone_notice.as_deref()).flatten().unwrap_or("");
    let viz_text = if !notice.is_empty() {
        format!("Celular: {notice}")
    } else {
        match c.status.as_str() {
            "connected" if sn.output.is_some() => String::new(),
            "connected" => "Escolha abaixo para onde enviar o áudio.".into(),
            "connecting" | "reconnecting" => "Aguardando o áudio do celular…".into(),
            _ => "O áudio do celular aparece aqui ao vivo.".into(),
        }
    };
    HeroView {
        pill,
        title,
        sub,
        hero_muted: c.status == "connected" && (sn.muted || sn.phone_muted),
        show_disconnect: !(c.status == "idle" || c.status == "error"),
        viz_text,
        viz_warn: !notice.is_empty(),
        mute_tip: format!("{} ({})", if sn.muted { "Ativar microfone" } else { "Silenciar" }, pretty_shortcut(&sn.shortcut, &sn.platform)),
    }
}

/// Os seis números do painel (Latência, Rede, Jitter, Buffer, Perda, Taxa).
pub fn stats(connected: bool, m: Option<&Meter>) -> Vec<Stat> {
    let st = |label: &str, value: String, unit: &str, cls: &str| Stat { label: s(label), value: s(value), unit: s(unit), cls: s(cls) };
    let labels = ["LATÊNCIA", "REDE", "JITTER", "BUFFER", "PERDA", "TAXA"];
    let Some(m) = m.filter(|_| connected) else {
        return labels.iter().map(|l| st(l, "—".into(), "", "")).collect();
    };
    let lat = m.latency_ms;
    let grade = |v: f32, a: f32, b: f32, good: &'static str| if v < a { good } else if v < b { "warn" } else { "bad" };
    vec![
        st(labels[0], format!("≈{}", fmt0(lat)), "ms", grade(lat, 80.0, 150.0, "good")),
        st(labels[1], if m.rtt_ms < 10.0 { fmt1(m.rtt_ms) } else { fmt0(m.rtt_ms) }, "ms", grade(m.rtt_ms, 20.0, 60.0, "")),
        st(labels[2], fmt1(m.jitter_ms), "ms", grade(m.jitter_ms, 5.0, 15.0, "")),
        st(labels[3], fmt0(m.buffer_ms), "ms", ""),
        st(labels[4], if m.loss_pct < 10.0 { fmt1(m.loss_pct) } else { fmt0(m.loss_pct) }, "%", grade(m.loss_pct, 1.0, 5.0, "")),
        st(labels[5], fmt0(m.kbps), "kb/s", ""),
    ]
}

/// dB → 0..1 na escala de −60 a 0 dB.
pub fn db_norm(db: f32) -> f32 {
    ((db + 60.0) / 60.0).clamp(0.0, 1.0)
}

/// Medidor de nível com ataque rápido e retorno suave, mais o marcador de pico (1,2 s), e o
/// histórico da onda. Atualizado a cada medida (~20 Hz).
pub struct Levels {
    pub hist: Vec<f32>,
    pub vu: f32,
    pub peak: f32,
    peak_age: u32,
    pub lvl: f32,
}

pub const HIST: usize = 180;

impl Default for Levels {
    fn default() -> Self {
        Self { hist: vec![0.0; HIST], vu: 0.0, peak: 0.0, peak_age: 0, lvl: 0.0 }
    }
}

impl Levels {
    pub fn push(&mut self, m: &Meter) {
        self.hist.rotate_left(1);
        *self.hist.last_mut().expect("histórico") = if m.active { db_norm(m.rms_db) } else { 0.0 };
        let target = if m.active { db_norm(m.peak_db) } else { 0.0 };
        // coeficientes do app.js (a 60 quadros/s) ajustados para 20 medidas/s
        self.vu += (target - self.vu) * if target > self.vu { 0.94 } else { 0.32 };
        if self.vu < 0.002 {
            self.vu = 0.0;
        }
        self.peak_age += 1;
        if target >= self.peak || self.peak_age > 24 {
            self.peak = target;
            self.peak_age = 0;
        }
        let rms = if m.active { db_norm(m.rms_db) } else { 0.0 };
        self.lvl += (rms - self.lvl) * 0.58;
        if self.lvl < 0.002 {
            self.lvl = 0.0;
        }
    }
}

// ------------------------------------------------------------ saída de áudio

pub struct OutputView {
    pub badge: String,
    pub badge_cls: &'static str,
    pub options: Vec<Opt>,
    pub value: String,
    pub cable: Option<Cable>,
    pub hint: String,
    pub monitors: Vec<Opt>,
}

/// O aviso do microfone virtual e o que o botão faz.
#[derive(Debug, Clone, PartialEq)]
pub struct Cable {
    pub title: String,
    pub text: String,
    pub action: String,
    pub kind: CableAction,
    pub enabled: bool,
    pub ext: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CableAction {
    Retry,
    CreateLinux,
    Blackhole,
    InstallWindows,
    UseCable,
}

pub fn output(sn: &Snapshot) -> OutputView {
    let mut options = vec![Opt { value: s(""), label: s("Nenhuma (pausado)") }];
    if sn.platform == "linux" {
        options.push(Opt { value: s(LINUX_VIRTUAL), label: s("Bezra Mic — microfone virtual") });
    }
    options.extend(sn.outputs.iter().map(|o| Opt { value: s(o.as_str()), label: s(o.as_str()) }));
    let is_virtual = (sn.virtual_cable.is_some() && sn.output_device == sn.virtual_cable) || sn.linux_virtual_mic;
    let (badge, badge_cls) = if let Some(o) = &sn.output {
        let name = if sn.linux_virtual_mic { LINUX_VIRTUAL.to_string() } else { short_name(&o.name) };
        let khz = o.sample_rate as f32 / 1000.0;
        (format!("{}{} · {} kHz", if is_virtual { "✓ " } else { "" }, name, if khz.fract() == 0.0 { format!("{khz:.0}") } else { format!("{khz}") }), if is_virtual { "ok" } else { "warn" })
    } else if sn.output_error.is_some() {
        ("Erro na saída".into(), "err")
    } else {
        ("Pausado".into(), "")
    };
    let cable = if let Some(e) = &sn.output_error {
        Some(Cable { title: "A saída de áudio falhou".into(), text: md_escape(e), action: "Tentar de novo".into(), kind: CableAction::Retry, enabled: true, ext: false })
    } else if sn.virtual_cable.is_none() {
        Some(match sn.platform.as_str() {
            "linux" => Cable {
                title: "Crie o microfone virtual".into(),
                text: "Um clique cria o dispositivo **Bezra-Mic** no PulseAudio/PipeWire. Ele aparece como microfone em qualquer app.".into(),
                action: "Criar microfone virtual".into(),
                kind: CableAction::CreateLinux,
                enabled: true,
                ext: false,
            },
            "macos" => Cable {
                title: "Falta o driver de microfone virtual".into(),
                text: "Instale o **BlackHole 2ch** (gratuito) e reabra o Bezra Mic.".into(),
                action: "Baixar BlackHole".into(),
                kind: CableAction::Blackhole,
                enabled: true,
                ext: true,
            },
            _ if sn.vmic_installing => Cable {
                title: "Instalando o microfone virtual…".into(),
                text: "Confirme as janelas do Windows (permissão e driver de áudio). Leva menos de um minuto.".into(),
                action: "Instalando…".into(),
                kind: CableAction::InstallWindows,
                enabled: false,
                ext: false,
            },
            _ => Cable {
                title: "Ative o microfone virtual".into(),
                text: "Um clique instala o driver gratuito **VB-CABLE** e o Windows passa a enxergar o celular como microfone.".into(),
                action: "Instalar agora".into(),
                kind: CableAction::InstallWindows,
                enabled: true,
                ext: false,
            },
        })
    } else if !is_virtual {
        Some(Cable {
            title: if sn.output_device.is_some() { "O áudio não está indo para o microfone virtual" } else { "Saída pausada" }.into(),
            text: format!("Encontramos **{}**. Use-o para os apps receberem o celular como microfone.", md_escape(&short_name(sn.virtual_cable.as_deref().unwrap_or_default()))),
            action: "Usar microfone virtual".into(),
            kind: CableAction::UseCable,
            enabled: true,
            ext: false,
        })
    } else {
        None
    };
    let mic = match sn.platform.as_str() {
        "linux" => "Bezra-Mic",
        "macos" => "BlackHole 2ch",
        _ => "CABLE Output",
    };
    let mut monitors = vec![Opt { value: s(""), label: s("Saída padrão do sistema") }];
    monitors.extend(sn.outputs.iter().filter(|o| Some(o.as_str()) != sn.output_device.as_deref()).map(|o| Opt { value: s(o.as_str()), label: s(o.as_str()) }));
    OutputView {
        badge,
        badge_cls,
        options,
        value: sn.output_device.clone().unwrap_or_default(),
        cable,
        hint: format!("Nos seus apps (Discord, OBS, Meet, Zoom, WhatsApp…), escolha **{mic}** como microfone."),
        monitors,
    }
}

pub fn noise_hint(mode: &str) -> &'static str {
    match mode {
        "off" => "Áudio original do celular, sem tratamento e sem atraso.",
        "soft" => "Tira cerca de 12 dB do ruído e mantém um pouco do ambiente. O som mais natural.",
        "strong" => "Tira cerca de 40 dB: quase silêncio entre as falas. Para lugares bem barulhentos.",
        _ => "A IA tira cerca de 24 dB de ventilador, ar-condicionado, rua, teclado e chiado, sem cortar a voz.",
    }
}

// ------------------------------------------------------------ atualização

pub struct UpdateBar {
    pub show: bool,
    pub kind: &'static str,
    pub icon: &'static str,
    pub title: &'static str,
    pub ver: String,
    pub sub: String,
    pub progress_show: bool,
    pub progress: f32,
    pub pct: String,
    pub action: &'static str,
    pub overlay: bool,
    pub overlay_ver: String,
}

pub fn update(sn: &Snapshot) -> UpdateBar {
    let Some(u) = &sn.update else {
        return UpdateBar { show: false, kind: "", icon: "download", title: "", ver: String::new(), sub: String::new(), progress_show: false, progress: 0.0, pct: String::new(), action: "", overlay: false, overlay_ver: String::new() };
    };
    let (title, sub, action, icon): (&str, String, &str, &str) = match u.state.as_str() {
        "checking" => ("Procurando atualização…", String::new(), "", "spin"),
        "available" => ("Nova versão disponível", if u.in_app { "Preparando o download…" } else { "Baixe a versão nova no site." }.into(), if u.in_app { "" } else { "Baixar" }, "download"),
        "downloading" => ("Baixando a atualização", "Pode continuar usando o app normalmente.".into(), "", "download"),
        "ready" => ("Atualização pronta", "Leva poucos segundos: o app fecha, atualiza e abre de novo sozinho.".into(), "Atualizar agora", "ready"),
        "error" => ("Não deu para atualizar", u.message.clone().unwrap_or_default(), "Tentar de novo", "error"),
        _ => ("Nova versão disponível", String::new(), "Atualizar", "download"),
    };
    let ver = u.version.trim_start_matches('v');
    let installing = u.state == "installing";
    UpdateBar {
        show: !installing,
        kind: match u.state.as_str() {
            "ready" => "ready",
            "error" => "error",
            _ => "",
        },
        icon,
        title,
        ver: if !ver.is_empty() && u.state != "checking" { format!("v{ver}") } else { String::new() },
        sub,
        progress_show: u.state == "downloading",
        progress: u.progress,
        pct: format!("{}%", (u.progress * 100.0).round() as i32),
        action,
        overlay: installing,
        overlay_ver: if ver.is_empty() { String::new() } else { format!("Versão {ver}") },
    }
}

// ------------------------------------------------------------ câmera

pub struct CameraView {
    pub badge: String,
    pub badge_cls: &'static str,
    pub callout: Option<(&'static str, &'static str, String, &'static str)>,
    pub cameras: Vec<Opt>,
    pub camera_id: String,
    pub cameras_enabled: bool,
    pub res: Vec<SegOpt>,
    pub fps: Vec<SegOpt>,
    pub quality: Vec<Opt>,
    pub vcam_status: String,
    pub vcam_cls: &'static str,
    pub vcam_hint: String,
    pub vcam_cmd: Option<String>,
    pub vcam_install: bool,
    pub vcam_row: bool,
    pub vcam_toggle_enabled: bool,
}

pub fn cam_state(state: &str) -> (&'static str, &'static str) {
    match state {
        "off" => ("", "Desligada"),
        "waiting" => ("", "Aguardando o celular"),
        "starting" => ("coral", "Iniciando…"),
        "streaming" => ("ok", "Ao vivo"),
        "reconnecting" => ("warn", "Reconectando o vídeo…"),
        "unsupported" => ("warn", "App do celular antigo"),
        "permission" => ("warn", "Sem permissão no celular"),
        "unavailable" => ("warn", "Câmera ocupada"),
        "usb_tunnel" => ("warn", "Vídeo indisponível no cabo"),
        "error" => ("err", "Erro na câmera"),
        _ => ("", ""),
    }
}

fn seg(value: &str, label: &str, enabled: bool) -> SegOpt {
    SegOpt { value: s(value), label: s(label), icon: s(""), enabled }
}

pub fn mode_options() -> Vec<SegOpt> {
    vec![
        SegOpt { value: s("audio"), label: s("Áudio"), icon: s("mic"), enabled: true },
        SegOpt { value: s("camera"), label: s("Câmera"), icon: s("camera"), enabled: true },
        SegOpt { value: s("both"), label: s("Áudio + Câmera"), icon: s("camera"), enabled: true },
    ]
}

pub fn mirror_options() -> Vec<SegOpt> {
    vec![seg("auto", "Auto", true), seg("on", "Sim", true), seg("off", "Não", true)]
}

const FACING: [(&str, &str); 4] = [("front", "Frontal"), ("back", "Traseira"), ("external", "Externa"), ("other", "Câmera")];

pub fn camera(sn: &Snapshot) -> CameraView {
    let v = &sn.video;
    let (cls, text) = cam_state(&v.state);
    let badge = match (&v.stream, v.state.as_str()) {
        (Some(st), "streaming") => format!("● {text} · {}×{}", st.width, st.height),
        _ if v.mode == "audio" => "Só áudio".into(),
        _ => if text.is_empty() { v.state.clone() } else { text.into() },
    };
    let callout = match v.state.as_str() {
        "unsupported" => Some(("warn", "Atualize o app do celular", "")),
        "permission" => Some(("warn", "Permita a câmera no celular", "Verificar de novo")),
        "unavailable" => Some(("warn", "A câmera do celular está ocupada", "Verificar de novo")),
        "usb_tunnel" => Some(("warn", "Vídeo pelo cabo indisponível", "")),
        "reconnecting" => Some(("", "Reconectando o vídeo…", "")),
        "error" => Some(("err", "A câmera não abriu", "Tentar de novo")),
        _ => None,
    }
    .filter(|_| v.mode != "audio")
    .and_then(|(c, t, a)| v.message.clone().map(|m| (c, t, m, a)));
    let cameras: Vec<Opt> = if v.cameras.is_empty() {
        vec![Opt { value: s(""), label: s(if sn.conn.status == "connected" { "Carregando as câmeras…" } else { "Conecte o celular" }) }]
    } else {
        v.cameras
            .iter()
            .map(|c| {
                let l = c.label.trim();
                let label = if l.is_empty() { FACING.iter().find(|f| f.0 == c.facing).map(|f| f.1).unwrap_or("Câmera").to_string() } else { l.to_string() };
                Opt { value: s(c.id.as_str()), label: s(label) }
            })
            .collect()
    };
    let cam = v.cameras.iter().find(|c| Some(&c.id) == v.camera_id.as_ref());
    let res = ["480p", "720p", "1080p"].iter().map(|r| seg(r, r, cam.is_none_or(|c| c.resolutions.iter().any(|x| x == r)))).collect();
    let fps = vec![seg("30", "30", true), seg("60", "60", cam.is_none_or(|c| c.fps60))];
    let mut quality = vec![
        Opt { value: s("0"), label: s("Automática (recomendada)") },
        Opt { value: s("1500"), label: s("Econômica · 1,5 Mb/s") },
        Opt { value: s("3000"), label: s("Boa · 3 Mb/s") },
        Opt { value: s("6000"), label: s("Alta · 6 Mb/s") },
        Opt { value: s("10000"), label: s("Máxima · 10 Mb/s") },
    ];
    if !quality.iter().any(|o| o.value == v.kbps.to_string().as_str()) {
        quality.push(Opt { value: s(v.kbps.to_string()), label: s(format!("{} Mb/s", (v.kbps as f32 / 1000.0).to_string().replace('.', ","))) });
    }

    // Bezra Cam
    let vc = &v.vcam;
    let (p, fs) = (&vc.probe, &vc.state);
    let (vcam_cls, vcam_status) = if !p.supported {
        ("", "Indisponível neste sistema".to_string())
    } else if !vc.enabled {
        ("", if p.ready { "Desligada · pronta para usar" } else { "Desligada" }.to_string())
    } else if fs.running && fs.in_use {
        ("ok", format!("● Em uso por um app{}", if fs.placeholder { " · aguardando o celular" } else { "" }))
    } else if fs.running {
        ("ok", if fs.placeholder { "Ligada · mostrando “aguardando o celular”" } else { "Ligada · enviando a câmera" }.to_string())
    } else if let Some(e) = &fs.error {
        ("warn", e.clone())
    } else {
        ("warn", "Ligando…".to_string())
    };
    let mut vcam_cmd = None;
    let mut vcam_install = false;
    let vcam_hint = match sn.platform.as_str() {
        "macos" => "A câmera virtual ainda não existe no macOS. Por enquanto, no OBS adicione **Captura de janela** desta janela e use a **Câmera virtual do OBS**.".to_string(),
        "linux" if p.ready => format!(
            "Nos seus apps (Meet, Zoom, OBS, Discord…), escolha **Bezra Cam** como câmera.{}",
            p.device.as_ref().map(|d| format!(" Dispositivo: {}.", md_escape(d))).unwrap_or_default()
        ),
        "linux" => {
            vcam_cmd = p.command.clone();
            md_escape(if p.message.is_empty() { "Crie a câmera virtual com o v4l2loopback:" } else { &p.message })
        }
        _ => {
            vcam_install = p.supported && !p.ready && !p.message.to_lowercase().contains("em breve");
            if p.ready {
                "Nos seus apps (Meet, Zoom, Teams, OBS, Discord…), escolha **Bezra Cam** como câmera.".into()
            } else {
                md_escape(&p.message)
            }
        }
    };
    CameraView {
        badge,
        badge_cls: if v.mode == "audio" && v.state != "streaming" { "" } else { cls },
        callout,
        camera_id: v.camera_id.clone().or_else(|| v.cameras.first().map(|c| c.id.clone())).unwrap_or_default(),
        cameras_enabled: !v.cameras.is_empty(),
        cameras,
        res,
        fps,
        quality,
        vcam_status,
        vcam_cls,
        vcam_hint,
        vcam_cmd,
        vcam_row: p.supported && (p.ready || vc.enabled || vcam_install),
        vcam_install,
        vcam_toggle_enabled: p.supported,
    }
}

/// Mensagem da área da prévia quando não há imagem.
pub fn preview_msg(sn: &Snapshot) -> &'static str {
    let v = &sn.video;
    if !v.preview_visible {
        return "Prévia oculta (economiza CPU). A câmera continua indo para a Bezra Cam.";
    }
    match v.state.as_str() {
        "waiting" => "Conecte o celular para ver a câmera.",
        "streaming" => "Recebendo o vídeo…",
        "starting" => "Abrindo a câmera do celular…",
        st => cam_state(st).1,
    }
}

/// Números sobre a prévia (fps, atraso, p95, imagem, taxa, perdas).
pub fn preview_overlay(m: &VideoMeter) -> Vec<Stat> {
    let st = |label: &str, value: String, cls: &str| Stat { label: s(label), value: s(value), unit: s(""), cls: s(cls) };
    let lat = m.latency_ms;
    let drops = m.dropped + m.gaps;
    vec![
        st("FPS", if m.active { fmt0(m.fps) } else { "—".into() }, if m.fps >= 24.0 { "good" } else if m.fps >= 15.0 { "warn" } else { "bad" }),
        st("ATRASO", lat.map(|l| format!("{} ms", fmt0(l))).unwrap_or("—".into()), match lat {
            None => "",
            Some(l) if l < 80.0 => "good",
            Some(l) if l < 150.0 => "warn",
            _ => "bad",
        }),
        st("P95", m.latency_p95_ms.map(|l| format!("{} ms", fmt0(l))).unwrap_or("—".into()), ""),
        st("IMAGEM", if m.width > 0 { format!("{}×{}", m.width, m.height) } else { "—".into() }, ""),
        st("TAXA", if m.kbps > 0.0 { format!("{:.1} Mb/s", m.kbps / 1000.0) } else { "—".into() }, ""),
        st("PERDAS", drops.to_string(), if drops > 0 { "warn" } else { "" }),
    ]
}

pub fn av_sync_hint(sn: &Snapshot, m: Option<&VideoMeter>) -> String {
    let v = &sn.video;
    match m {
        Some(m) if v.av_sync && v.mode == "both" && m.av_delay_ms > 0.0 => format!("Bezra Cam atrasada {} ms para casar com o microfone.", fmt0(m.av_delay_ms)),
        _ if v.av_sync && v.mode != "both" => "Vale no modo Áudio + Câmera.".into(),
        _ => "Atrasa a Bezra Cam para a boca casar com a voz do microfone.".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{ConnView, FoundView, OutputView as EngOut, SavedView, UpdateView};

    fn snap() -> Snapshot {
        crate::demo::snapshot(&crate::demo::Demo::default())
    }

    #[test]
    fn names_and_labels() {
        assert_eq!(short_name("CABLE Input (VB-Audio Virtual Cable)"), "CABLE Input");
        assert_eq!(short_name("Speakers (Realtek(R) Audio)"), "Realtek(R) Audio");
        assert_eq!(pretty_shortcut("CommandOrControl+Shift+M", "windows"), "Ctrl + Shift + M");
        assert_eq!(pretty_shortcut("CommandOrControl+Shift+M", "macos"), "⌘ + Shift + M");
        assert_eq!(gain_label(3.0), "+3 dB");
        assert_eq!(gain_label(-1.5), "-1.5 dB");
        assert_eq!(gain_label(0.0), "0 dB");
        assert_eq!(md_escape("a*b_[c]"), "a\\*b\\_\\[c\\]");
    }

    #[test]
    fn hero_texts() {
        let mut sn = snap();
        let h = hero(&sn);
        assert_eq!(h.pill, "Ao vivo");
        assert_eq!(h.title, "Galaxy S24 do Davi");
        let parts: Vec<String> = h.sub.iter().map(|p| p.text.to_string()).collect();
        assert_eq!(parts, ["Wi-Fi", "192.168.0.14", "48 kHz · 16 bits", "82%", "anti-perda ativo"]);
        sn.muted = true;
        let h = hero(&sn);
        assert_eq!(h.pill, "Silenciado");
        assert!(h.hero_muted);
        sn.conn = ConnView { status: "idle".into(), ..Default::default() };
        let h = hero(&sn);
        assert_eq!(h.title, "Nenhum celular conectado");
        assert!(!h.show_disconnect);
        assert_eq!(h.viz_text, "O áudio do celular aparece aqui ao vivo.");
    }

    #[test]
    fn device_lists() {
        let mut sn = snap();
        sn.discovered = vec![
            FoundView { id: "a1".into(), name: "A".into(), address: "1.2.3.4".into(), busy: false, saved: true },
            FoundView { id: "b2".into(), name: "B".into(), address: "1.2.3.5".into(), busy: true, saved: false },
        ];
        let d = discovered(&sn);
        assert_eq!(d[0].label, "Conectado");
        assert!(!d[0].enabled && d[0].current);
        assert_eq!(d[1].tag, "• em uso");
        assert!(d[1].tag_warn && !d[1].enabled);
        sn.saved = vec![SavedView { id: "a1".into(), name: "A".into(), last_address: Some("1.2.3.4".into()), usb: true }];
        assert_eq!(saved(&sn)[0].meta, "1.2.3.4 · USB");
    }

    #[test]
    fn output_callouts() {
        let mut sn = snap();
        assert!(output(&sn).cable.is_none(), "cabo em uso: sem aviso");
        assert_eq!(output(&sn).badge, "✓ CABLE Input · 48 kHz");
        sn.virtual_cable = None;
        sn.output_device = None;
        sn.output = None;
        let o = output(&sn);
        assert_eq!(o.cable.unwrap().kind, CableAction::InstallWindows);
        assert_eq!(o.badge, "Pausado");
        sn.platform = "linux".into();
        let o = output(&sn);
        assert_eq!(o.cable.unwrap().kind, CableAction::CreateLinux);
        assert_eq!(o.options[1].value, LINUX_VIRTUAL);
        sn.output = Some(EngOut { name: "x".into(), sample_rate: 44_100, channels: 2, buffer_frames: None });
        sn.output_error = Some("falhou".into());
        assert_eq!(output(&sn).cable.unwrap().kind, CableAction::Retry);
        assert_eq!(output(&sn).badge, "x · 44.1 kHz");
    }

    #[test]
    fn update_states() {
        let mut sn = snap();
        assert!(!update(&sn).show);
        sn.update = Some(UpdateView { state: "downloading".into(), version: "1.4.0".into(), notes: String::new(), progress: 0.62, message: None, in_app: true });
        let u = update(&sn);
        assert!(u.show && u.progress_show && !u.overlay);
        assert_eq!((u.pct.as_str(), u.ver.as_str(), u.action), ("62%", "v1.4.0", ""));
        sn.update.as_mut().unwrap().state = "ready".into();
        assert_eq!(update(&sn).action, "Atualizar agora");
        sn.update.as_mut().unwrap().state = "installing".into();
        let u = update(&sn);
        assert!(!u.show && u.overlay);
        assert_eq!(u.overlay_ver, "Versão 1.4.0");
        sn.update.as_mut().unwrap().state = "checking".into();
        assert_eq!(update(&sn).ver, "");
    }

    #[test]
    fn stats_and_levels() {
        let m = crate::demo::meter(1.0, true);
        let st = stats(true, Some(&m));
        assert_eq!(st.len(), 6);
        assert!(st[0].value.starts_with('≈'));
        assert_eq!(st[0].cls, "good");
        assert!(stats(false, Some(&m)).iter().all(|s| s.value == "—"));
        let mut l = Levels::default();
        for _ in 0..30 {
            l.push(&m);
        }
        assert!(l.vu > 0.3 && l.peak >= l.vu * 0.9 && l.hist[HIST - 1] > 0.0);
        let silent = crate::demo::meter(0.0, false);
        for _ in 0..200 {
            l.push(&silent);
        }
        assert_eq!((l.vu, l.lvl), (0.0, 0.0), "volta a zero (nada a redesenhar)");
        assert!(l.hist.iter().all(|v| *v == 0.0));
    }

    #[test]
    fn camera_view() {
        let mut sn = snap();
        sn.video.mode = "both".into();
        sn.video.state = "permission".into();
        sn.video.message = Some("Falta a permissão".into());
        let c = camera(&sn);
        assert_eq!(c.callout.as_ref().unwrap().1, "Permita a câmera no celular");
        assert_eq!(c.badge, "Sem permissão no celular");
        sn.video.kbps = 2500;
        assert_eq!(camera(&sn).quality.last().unwrap().label, "2,5 Mb/s");
        sn.video.mode = "audio".into();
        assert_eq!(camera(&sn).badge, "Só áudio");
        assert!(camera(&sn).callout.is_none());
    }
}
