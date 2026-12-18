//! Sonda de vídeo (`examples/video_probe.rs` e testes de integração): conecta, lista as
//! câmeras, liga o vídeo, mede por alguns segundos e devolve as estatísticas em JSON.

use std::fmt::Write as _;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

use crate::playout::{LatencyProfile, Playout, StreamFormat};
use crate::protocol::{CameraInfo, Transport, VideoState};
use crate::session::{ConnectParams, MediaOptions, MediaSelection, Session, SessionEvent};
use crate::video::{MediaEvent, VideoOptions, VideoStatsSnapshot, VideoStreamInfo};

#[derive(Debug, Clone)]
pub struct ProbeArgs {
    pub addr: SocketAddr,
    pub pin: String,
    pub transport: Transport,
    pub secs: f64,
    pub camera: Option<String>,
    pub size: Option<(u16, u16)>,
    pub fps: Option<u8>,
    pub decode: bool,
    pub audio: bool,
    /// `None` = IP do controle : 48652.
    pub video_addr: Option<SocketAddr>,
}

impl ProbeArgs {
    pub fn new(addr: SocketAddr, pin: &str, transport: Transport, secs: f64) -> Self {
        Self { addr, pin: pin.into(), transport, secs, camera: None, size: None, fps: None, decode: true, audio: true, video_addr: None }
    }

    /// `<ip:porta> <pin> <udp|tcp> <segundos> [--camera ID] [--size LxA] [--fps N] [--no-decode]
    /// [--audio off] [--video-port P]`
    pub fn parse(args: &[String]) -> Result<Self, String> {
        let addr: SocketAddr = args.first().ok_or("faltou ip:porta")?.parse().map_err(|_| "endereço inválido")?;
        let pin = args.get(1).ok_or("faltou o PIN")?;
        let transport = match args.get(2).map(|s| s.as_str()) {
            Some("tcp") => Transport::Tcp,
            Some("udp") => Transport::Udp,
            _ => return Err("transporte deve ser udp ou tcp".into()),
        };
        let secs: f64 = args.get(3).ok_or("faltou a duração")?.parse().map_err(|_| "duração inválida")?;
        let mut a = Self::new(addr, pin, transport, secs);
        let mut it = args[4..].iter();
        while let Some(o) = it.next() {
            let mut val = || it.next().cloned().ok_or(format!("{o} precisa de um valor"));
            match o.as_str() {
                "--camera" => a.camera = Some(val()?),
                "--size" => {
                    let v = val()?;
                    let (w, h) = v.split_once(['x', 'X']).ok_or("tamanho deve ser LxA")?;
                    a.size = Some((w.parse().map_err(|_| "largura inválida")?, h.parse().map_err(|_| "altura inválida")?));
                }
                "--fps" => a.fps = Some(val()?.parse().map_err(|_| "fps inválido")?),
                "--no-decode" => a.decode = false,
                "--audio" => a.audio = val()? != "off",
                "--video-port" => {
                    let p: u16 = val()?.parse().map_err(|_| "porta inválida")?;
                    a.video_addr = Some(SocketAddr::new(addr.ip(), p));
                }
                other => return Err(format!("opção desconhecida: {other}")),
            }
        }
        Ok(a)
    }
}

#[derive(Debug, Clone, Default)]
pub struct ProbeReport {
    pub ok: bool,
    pub failure: Option<String>,
    pub cap_video: bool,
    pub cameras: Vec<CameraInfo>,
    pub camera_id: String,
    pub streaming_fps: u8,
    pub config: Option<VideoStreamInfo>,
    pub stats: VideoStatsSnapshot,
    /// Quadros contados na janela de medição (entregues decodificados, ou recebidos com
    /// `--no-decode`).
    pub frames: u64,
    pub expected_frames: u64,
    pub measured_secs: f64,
    pub audio_frames: u64,
    pub clock_offset_us: Option<i64>,
}

fn opt(v: Option<f32>) -> String {
    v.map(|x| format!("{x:.2}")).unwrap_or_else(|| "null".into())
}

fn esc(s: &str) -> String {
    s.chars()
        .flat_map(|c| match c {
            '"' => vec!['\\', '"'],
            '\\' => vec!['\\', '\\'],
            c if c.is_control() => vec![],
            c => vec![c],
        })
        .collect()
}

impl ProbeReport {
    pub fn to_json(&self) -> String {
        let s = &self.stats;
        let mut j = String::from("{");
        let _ = write!(
            j,
            "\"ok\":{},\"failure\":{},\"cap_video\":{},\"camera\":\"{}\",\"cameras\":{},",
            self.ok,
            self.failure.as_ref().map(|f| format!("\"{}\"", esc(f))).unwrap_or_else(|| "null".into()),
            self.cap_video,
            esc(&self.camera_id),
            self.cameras.len()
        );
        let _ = write!(
            j,
            "\"width\":{},\"height\":{},\"rotation\":{},\"fps_requested\":{},",
            s.width,
            s.height,
            self.config.map(|c| c.rotation).unwrap_or(0),
            self.streaming_fps
        );
        let _ = write!(
            j,
            "\"secs\":{:.2},\"frames\":{},\"expected_frames\":{},\"fps\":{:.2},\"fps_in\":{:.1},\"fps_out\":{:.1},",
            self.measured_secs,
            self.frames,
            self.expected_frames,
            if self.measured_secs > 0.0 { self.frames as f64 / self.measured_secs } else { 0.0 },
            s.fps_in,
            s.fps_out
        );
        let _ = write!(
            j,
            "\"decode_ms_avg\":{:.2},\"decode_ms_p95\":{:.2},\"latency_ms_median\":{},\"latency_ms_p95\":{},",
            s.decode_ms_avg,
            s.decode_ms_p95,
            opt(s.latency_ms_median),
            opt(s.latency_ms_p95)
        );
        let _ = write!(
            j,
            "\"received\":{},\"decoded\":{},\"delivered\":{},\"dropped\":{},\"seq_gaps\":{},\"decode_errors\":{},\"keyframe_requests\":{},\"configs\":{},\"reconnects\":{},\"kbps\":{:.0},\"audio_frames\":{},\"clock_offset_us\":{}",
            s.frames_received,
            s.frames_decoded,
            s.frames_delivered,
            s.frames_dropped,
            s.seq_gaps,
            s.decode_errors,
            s.keyframe_requests,
            s.configs,
            s.reconnects,
            s.kbps,
            self.audio_frames,
            self.clock_offset_us.map(|o| o.to_string()).unwrap_or_else(|| "null".into())
        );
        j.push('}');
        j
    }
}

/// Executa a sonda. Mensagens de progresso vão para `log` (stderr no exemplo).
pub fn run_video_probe(a: &ProbeArgs, log: &mut dyn FnMut(&str)) -> ProbeReport {
    let mut rep = ProbeReport::default();
    let fail = |mut rep: ProbeReport, why: &str| {
        rep.failure = Some(why.into());
        rep.ok = false;
        rep
    };
    let playout = Arc::new(Playout::new(StreamFormat { sample_rate: 48000, frame_samples: 480 }, LatencyProfile::Balanced));
    // a sonda é rodada à mão: em loopback (USB) quem a roda já fez o `adb forward` do vídeo,
    // então o túnel conta como confirmado (a sessão recusaria o padrão em loopback)
    let video_addr = a.video_addr.or_else(|| a.addr.ip().is_loopback().then(|| SocketAddr::new(a.addr.ip(), crate::protocol::VIDEO_PORT)));
    let (tx, rx) = mpsc::channel();
    let (mtx, mrx) = mpsc::channel();
    let s = Session::start_with_media(
        ConnectParams { addr: a.addr, pin: a.pin.clone(), transport: a.transport, client_name: "video_probe".into() },
        playout.clone(),
        tx,
        MediaOptions { events: Some(mtx), video_addr, video: VideoOptions { decode: a.decode, ..Default::default() }, ..Default::default() },
    );
    // "placa de som" de mentira: consome o áudio em tempo real
    let audio_stop = Arc::new(AtomicBool::new(false));
    let audio_thread = {
        let (p, st) = (playout.clone(), audio_stop.clone());
        thread::spawn(move || {
            let mut out = vec![0f32; 480];
            let t0 = Instant::now();
            let mut rendered = 0.0;
            while !st.load(Relaxed) {
                if rendered < t0.elapsed().as_secs_f64() {
                    p.render(&mut out, 1, 48000);
                    rendered += 0.01;
                } else {
                    thread::sleep(Duration::from_millis(2));
                }
            }
        })
    };
    let finish = |rep: ProbeReport, s: Session| {
        audio_stop.store(true, Relaxed);
        let _ = audio_thread.join();
        s.stop();
        rep
    };

    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(SessionEvent::Connected(i)) => {
                log(&format!("conectado: {} ({})", i.device_name, i.device_id));
                break;
            }
            Ok(SessionEvent::Connecting) => {}
            Ok(other) => return finish(fail(rep, &format!("{other:?}")), s),
            Err(_) => return finish(fail(rep, "sem resposta do celular"), s),
        }
    }
    let wait_media = |pred: &mut dyn FnMut(&MediaEvent) -> bool, secs: u64| -> bool {
        let dl = Instant::now() + Duration::from_secs(secs);
        while let Ok(e) = mrx.recv_timeout(dl.saturating_duration_since(Instant::now())) {
            if pred(&e) {
                return true;
            }
        }
        false
    };
    let mut cap = None;
    wait_media(
        &mut |e| match e {
            MediaEvent::Capabilities { cap_video } => {
                cap = Some(*cap_video);
                true
            }
            _ => false,
        },
        3,
    );
    rep.cap_video = cap == Some(true);
    if !rep.cap_video {
        return finish(fail(rep, "o celular não anuncia CAP_VIDEO (app antigo?)"), s);
    }
    let mut caps = None;
    wait_media(
        &mut |e| match e {
            MediaEvent::MediaCaps(c) => {
                caps = Some(c.clone());
                true
            }
            _ => false,
        },
        10,
    );
    let Some(caps) = caps else { return finish(fail(rep, "o celular não respondeu ao MEDIA_QUERY"), s) };
    log(&format!("câmeras (permissão {}, disponível {}):", caps.permission, caps.available));
    for c in &caps.cameras {
        let sizes: Vec<String> = c.sizes.iter().map(|z| format!("{}x{}@{}", z.width, z.height, z.max_fps)).collect();
        log(&format!(
            "  [{}] {:?} \"{}\"{} — {}",
            crate::protocol::sanitize_text(&c.id),
            c.facing,
            c.label,
            if c.torch { " (lanterna)" } else { "" },
            sizes.join(" ")
        ));
    }
    rep.cameras = caps.cameras.clone();
    let cam_id = a.camera.clone().or_else(|| caps.cameras.first().map(|c| c.id.clone())).unwrap_or_default();
    rep.camera_id = cam_id.clone();
    let (w, h) = a.size.unwrap_or((1280, 720));
    let sel = MediaSelection { audio: a.audio, video: true, camera_id: cam_id, width: w, height: h, fps: a.fps.unwrap_or(30), kbps: 0, torch: false };
    if let Err(e) = s.set_media(sel) {
        return finish(fail(rep, &e.to_string()), s);
    }
    let mut status = None;
    wait_media(
        &mut |e| match e {
            MediaEvent::VideoStatus(v) if v.state != VideoState::Starting => {
                status = Some(v.clone());
                true
            }
            _ => false,
        },
        25,
    );
    let Some(status) = status else { return finish(fail(rep, "sem VIDEO_STATUS"), s) };
    log(&format!("câmera: {:?} {}x{} @ {} fps {}", status.state, status.width, status.height, status.fps, status.message));
    if status.state != VideoState::Streaming {
        return finish(fail(rep, &format!("câmera não transmitindo: {:?} {}", status.state, status.message)), s);
    }
    rep.streaming_fps = status.fps;

    // espera o primeiro quadro (decodificado ou recebido) e mede a partir dele
    let hub = s.video();
    let count = |st: &VideoStatsSnapshot| if a.decode { st.frames_delivered } else { st.frames_received };
    let dl = Instant::now() + Duration::from_secs(15);
    while count(&hub.stats.snapshot()) == 0 && Instant::now() < dl {
        thread::sleep(Duration::from_millis(5));
    }
    let first = hub.stats.snapshot();
    if count(&first) == 0 {
        return finish(fail(rep, "nenhum quadro de vídeo chegou"), s);
    }
    let t0 = Instant::now();
    let audio0 = playout.stats.received.load(Relaxed);
    while t0.elapsed().as_secs_f64() < a.secs {
        while let Ok(e) = mrx.try_recv() {
            match e {
                MediaEvent::VideoConfig(c) => log(&format!("config: {}x{} (codificado {}x{}, rot {}, espelho {})", c.width, c.height, c.coded_width, c.coded_height, c.rotation, c.mirror)),
                MediaEvent::VideoChannel { connected, message } => log(&format!("canal de vídeo: {} {message}", if connected { "conectado" } else { "caiu" })),
                MediaEvent::VideoError(m) => log(&format!("erro: {m}")),
                _ => {}
            }
        }
        thread::sleep(Duration::from_millis(20));
    }
    rep.measured_secs = t0.elapsed().as_secs_f64();
    rep.stats = hub.stats.snapshot();
    rep.frames = count(&rep.stats) - count(&first);
    rep.audio_frames = playout.stats.received.load(Relaxed) - audio0;
    rep.config = hub.stream_info();
    rep.clock_offset_us = s.clock().map(|c| c.offset_us);
    rep.expected_frames = (rep.measured_secs * status.fps as f64).floor() as u64;
    rep.ok = if a.decode {
        rep.frames as f64 >= 0.8 * rep.expected_frames as f64
    } else {
        rep.stats.configs >= 1 && rep.frames >= 1
    };
    if !rep.ok {
        rep.failure = Some(format!("quadros {} de {} esperados", rep.frames, rep.expected_frames));
    }
    finish(rep, s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_args() {
        let v: Vec<String> =
            "127.0.0.1:48650 123456 tcp 3 --camera 1 --size 640x480 --fps 15 --no-decode --audio off".split(' ').map(String::from).collect();
        let a = ProbeArgs::parse(&v).unwrap();
        assert_eq!(a.transport, Transport::Tcp);
        assert_eq!(a.camera.as_deref(), Some("1"));
        assert_eq!(a.size, Some((640, 480)));
        assert_eq!(a.fps, Some(15));
        assert!(!a.decode && !a.audio);
        assert!(ProbeArgs::parse(&v[..2]).is_err());
        let mut bad = v.clone();
        bad.push("--wat".into());
        assert!(ProbeArgs::parse(&bad).is_err());
    }

    #[test]
    fn json_escapes() {
        let r = ProbeReport { failure: Some("a\"b\n".into()), ..Default::default() };
        let j = r.to_json();
        assert!(j.contains("\"failure\":\"a\\\"b\""), "{j}");
        assert!(j.starts_with('{') && j.ends_with('}'));
    }
}
