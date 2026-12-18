//! Testes ponta a ponta da câmera: sessão real (controle + canal de vídeo em loopback) contra o
//! celular simulado com câmera sintética H.264.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bezra_mic_core::playout::{LatencyProfile, Playout, StreamFormat};
use bezra_mic_core::probe::{run_video_probe, ProbeArgs};
use bezra_mic_core::protocol::{video_hello, Transport, VideoState};
use bezra_mic_core::session::{ConnectParams, MediaError, MediaEvent, MediaOptions, MediaSelection, Session, SessionEvent};
use bezra_mic_core::sim::{FakePhone, SimConfig};
use bezra_mic_core::video::VideoHub;

fn playout() -> Arc<Playout> {
    Arc::new(Playout::new(StreamFormat { sample_rate: 48000, frame_samples: 480 }, LatencyProfile::Balanced))
}

struct Rig {
    phone: FakePhone,
    s: Session,
    ev: Receiver<SessionEvent>,
    media: Receiver<MediaEvent>,
    playout: Arc<Playout>,
}

fn connect(cfg: SimConfig, transport: Transport, selection: Option<MediaSelection>) -> Rig {
    let phone = FakePhone::start(cfg).unwrap();
    let playout = playout();
    let (tx, ev) = mpsc::channel();
    let (mtx, media) = mpsc::channel();
    let s = Session::start_with_media(
        ConnectParams { addr: phone.addr, pin: "123456".into(), transport, client_name: "teste".into(), security: Default::default() },
        playout.clone(),
        tx,
        MediaOptions { events: Some(mtx), video_addr: Some(phone.video_addr), selection, ..Default::default() },
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match ev.recv_timeout(deadline.saturating_duration_since(Instant::now())).expect("sem evento") {
            SessionEvent::Connecting => {}
            SessionEvent::Connected(_) => break,
            other => panic!("esperava conexão, veio {other:?}"),
        }
    }
    Rig { phone, s, ev, media, playout }
}

fn wait_media(rx: &Receiver<MediaEvent>, secs: u64, mut pred: impl FnMut(&MediaEvent) -> bool) -> MediaEvent {
    let dl = Instant::now() + Duration::from_secs(secs);
    loop {
        let e = rx.recv_timeout(dl.saturating_duration_since(Instant::now())).expect("evento de mídia não chegou");
        if pred(&e) {
            return e;
        }
    }
}

/// Espera `n` quadros decodificados novos; devolve o último.
fn wait_frames(hub: &VideoHub, n: u64, secs: u64) -> Arc<bezra_mic_core::yuv::VideoFrame> {
    let dl = Instant::now() + Duration::from_secs(secs);
    let start = hub.stats.snapshot().frames_delivered;
    let mut last = 0;
    let mut got = None;
    while hub.stats.snapshot().frames_delivered < start + n {
        assert!(Instant::now() < dl, "quadros não chegaram: {:?}", hub.stats.snapshot());
        if let Some(f) = hub.wait_newer(&mut last, Duration::from_millis(100)) {
            got = Some(f);
        }
    }
    got.or_else(|| hub.latest()).unwrap()
}

fn sel(camera: &str, w: u16, h: u16, audio: bool) -> MediaSelection {
    MediaSelection { audio, video: true, camera_id: camera.into(), width: w, height: h, fps: 30, kbps: 0, torch: false }
}

/// Áudio + vídeo pelo Wi-Fi (UDP), medido pela mesma sonda do exemplo `video_probe`.
#[test]
fn audio_and_video_probe_udp() {
    let phone = FakePhone::start(SimConfig::default()).unwrap();
    let mut a = ProbeArgs::new(phone.addr, "123456", Transport::Udp, 2.0);
    a.video_addr = Some(phone.video_addr);
    a.size = Some((640, 360));
    let rep = run_video_probe(&a, &mut |m| eprintln!("{m}"));
    eprintln!("{}", rep.to_json());
    assert!(rep.ok, "{:?}", rep.failure);
    assert!(rep.cap_video);
    assert_eq!(rep.cameras.len(), 2);
    assert_eq!((rep.stats.width, rep.stats.height), (640, 360));
    assert!(rep.audio_frames > 120, "áudio junto com o vídeo: {}", rep.audio_frames);
    assert_eq!(rep.stats.decode_errors, 0);
    // o relógio do simulador está ~7777 s adiantado: a latência só fica plausível se a
    // estimativa por CLOCK funcionou
    let lat = rep.stats.latency_ms_median.expect("latência medida");
    assert!((0.0..500.0).contains(&lat), "latência {lat} ms");
    assert!(rep.clock_offset_us.unwrap() > 7_000_000_000);
}

/// `--no-decode`: enquadramento válido, VIDEO_CONFIG e quadros, por TCP (USB).
#[test]
fn probe_without_decoding_tcp() {
    let phone = FakePhone::start(SimConfig::default()).unwrap();
    let mut a = ProbeArgs::new(phone.addr, "123456", Transport::Tcp, 1.0);
    a.video_addr = Some(phone.video_addr);
    a.size = Some((320, 240));
    a.decode = false;
    let rep = run_video_probe(&a, &mut |_| {});
    assert!(rep.ok, "{:?}", rep.failure);
    assert!(rep.stats.configs >= 1 && rep.frames >= 1);
    assert_eq!(rep.stats.frames_delivered, 0);
}

/// Só câmera: o celular manda áudio SILENT (sessão viva), o vídeo chega.
#[test]
fn video_only() {
    let r = connect(SimConfig::default(), Transport::Tcp, Some(sel("0", 320, 240, false)));
    wait_media(&r.media, 3, |e| matches!(e, MediaEvent::Capabilities { cap_video: true }));
    let st = wait_media(&r.media, 5, |e| matches!(e, MediaEvent::VideoStatus(_)));
    let MediaEvent::VideoStatus(st) = st else { unreachable!() };
    assert_eq!(st.state, VideoState::Streaming);
    let f = wait_frames(&r.s.video(), 10, 10);
    assert_eq!((f.width, f.height), (320, 240));
    // áudio continua chegando (silêncio), então a sessão não cai por ociosidade
    let mut out = vec![0f32; 480];
    let t0 = Instant::now();
    let mut peak = 0f32;
    while t0.elapsed() < Duration::from_millis(500) {
        r.playout.render(&mut out, 1, 48000);
        peak = out.iter().fold(peak, |m, v| m.max(v.abs()));
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(r.playout.stats.received.load(Relaxed) > 20);
    assert!(peak < 0.01, "áudio deveria ser silêncio, pico {peak}");
    assert_eq!(r.phone.counters.media_sets.load(Relaxed), 1);
}

/// Só áudio num celular com câmera: nenhum canal de vídeo é aberto.
#[test]
fn audio_only_opens_no_video_channel() {
    let r = connect(SimConfig::default(), Transport::Udp, Some(MediaSelection::audio_only()));
    wait_media(&r.media, 3, |e| matches!(e, MediaEvent::Capabilities { cap_video: true }));
    let st = wait_media(&r.media, 5, |e| matches!(e, MediaEvent::VideoStatus(_)));
    assert!(matches!(st, MediaEvent::VideoStatus(v) if v.state == VideoState::Off));
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(r.phone.counters.video_channels.load(Relaxed), 0);
    assert!(r.s.video().latest().is_none());
    assert!(!r.s.phone_media().video_channel_running);
    // relógio sincronizado mesmo sem vídeo (rajada inicial)
    assert!(r.s.clock().is_some());
    let c = r.phone.counters.clock_requests.load(Relaxed);
    assert!(c >= 6, "CLOCK recebidos: {c}");
}

/// Troca de câmera no meio da sessão: VIDEO_STATUS e VIDEO_CONFIG novos, quadros continuam.
#[test]
fn camera_switch_mid_session() {
    let r = connect(SimConfig::default(), Transport::Udp, Some(sel("0", 320, 240, true)));
    let hub = r.s.video();
    let f = wait_frames(&hub, 5, 10);
    assert_eq!((f.width, f.height), (320, 240));
    let caps = r.s.phone_media().caps;
    assert_eq!(caps.unwrap().cameras.len(), 2);

    r.s.set_media(sel("1", 640, 480, true)).unwrap();
    wait_media(&r.media, 5, |e| matches!(e, MediaEvent::VideoStatus(v) if v.camera_id == "1" && v.state == VideoState::Streaming));
    let cfg = wait_media(&r.media, 5, |e| matches!(e, MediaEvent::VideoConfig(c) if c.coded_width == 640));
    let MediaEvent::VideoConfig(cfg) = cfg else { unreachable!() };
    assert!(cfg.mirror, "frontal espelhada");
    let dl = Instant::now() + Duration::from_secs(5);
    loop {
        let f = wait_frames(&hub, 1, 5);
        if (f.width, f.height) == (640, 480) {
            break;
        }
        assert!(Instant::now() < dl, "resolução nova não chegou");
    }
    wait_frames(&hub, 10, 10);
    assert_eq!(hub.stats.snapshot().decode_errors, 0);
    // o canal de vídeo foi reaproveitado (troca de câmera não reconecta)
    assert_eq!(r.phone.counters.video_channels.load(Relaxed), 1);

    // desliga o vídeo: canal fechado, último quadro solto
    r.s.set_media(MediaSelection::audio_only()).unwrap();
    assert!(r.s.video().latest().is_none());
    assert!(!r.s.phone_media().video_channel_running);
}

/// O canal de vídeo cai (Wi-Fi piscou): o PC reconecta sozinho e os quadros voltam.
#[test]
fn video_channel_drop_and_reconnect() {
    let r = connect(SimConfig::default(), Transport::Udp, Some(sel("0", 320, 240, true)));
    let hub = r.s.video();
    wait_frames(&hub, 5, 10);
    r.phone.drop_video_channel();
    wait_media(&r.media, 5, |e| matches!(e, MediaEvent::VideoChannel { connected: false, .. }));
    wait_media(&r.media, 5, |e| matches!(e, MediaEvent::VideoChannel { connected: true, .. }));
    wait_frames(&hub, 10, 10);
    assert!(r.phone.counters.video_channels.load(Relaxed) >= 2);
    let st = hub.stats.snapshot();
    assert!(st.reconnects >= 1, "{st:?}");
    assert_eq!(st.decode_errors, 0);
    // e pelo lado do PC também (derrubada local)
    r.s.drop_video_channel();
    wait_media(&r.media, 5, |e| matches!(e, MediaEvent::VideoChannel { connected: true, .. }));
    wait_frames(&hub, 5, 10);
    // a sessão de controle seguiu de pé o tempo todo
    assert!(r.ev.try_iter().all(|e| !matches!(e, SessionEvent::Disconnected { .. })));
}

/// Celular antigo (sem CAP_VIDEO): tudo como antes, e nenhuma mensagem nova é enviada a ele.
#[test]
fn old_phone_without_cap_video() {
    let r = connect(SimConfig { video: false, ..Default::default() }, Transport::Udp, Some(sel("0", 640, 360, true)));
    let e = wait_media(&r.media, 3, |e| matches!(e, MediaEvent::Capabilities { .. }));
    assert!(matches!(e, MediaEvent::Capabilities { cap_video: false }));
    assert_eq!(r.s.set_media(sel("0", 640, 360, true)), Err(MediaError::Unsupported));
    assert_eq!(r.s.set_media(MediaSelection::audio_only()), Ok(()));
    assert_eq!(r.s.query_media(), Err(MediaError::Unsupported));
    assert!(!r.s.request_keyframe());
    let mut out = vec![0f32; 480];
    for _ in 0..150 {
        r.playout.render(&mut out, 1, 48000);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(r.playout.stats.received.load(Relaxed) > 80, "áudio funciona");
    assert_eq!(r.phone.counters.unexpected_msgs.load(Relaxed), 0, "PC mandou mensagem de mídia a um app antigo");
    assert!(r.s.clock().is_none());
    assert_eq!(r.s.phone_media().cap_video, Some(false));
}

/// `mac_v` errado (ou de outra sessão) é recusado: o celular fecha sem responder, e o canal
/// legítimo segue funcionando.
#[test]
fn bad_mac_v_is_rejected() {
    let r = connect(SimConfig::default(), Transport::Tcp, Some(sel("0", 320, 240, true)));
    let hub = r.s.video();
    wait_frames(&hub, 3, 10);
    for hello in [video_hello(0, &[0u8; 32]), video_hello(12345, &[0xAB; 32]), *b"GET / HTTP/1.1\r\nHost: x\r\n\r\n\0\0\0\0\0\0\0\0\0\0\0\0\0"] {
        let mut t = TcpStream::connect(r.phone.video_addr).unwrap();
        t.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        t.write_all(&hello).unwrap();
        let mut b = [0u8; 16];
        let n = t.read(&mut b).unwrap_or(0);
        assert_eq!(n, 0, "celular não deveria responder a um mac_v errado");
    }
    let dl = Instant::now() + Duration::from_secs(3);
    while r.phone.counters.video_auth_failures.load(Relaxed) < 3 {
        assert!(Instant::now() < dl, "recusas: {}", r.phone.counters.video_auth_failures.load(Relaxed));
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(r.phone.counters.video_channels.load(Relaxed), 1, "canal legítimo não foi substituído ({:?})", hub.stats.snapshot());
    wait_frames(&hub, 10, 10);
}

/// Pedido de quadro-chave chega ao celular e é atendido.
#[test]
fn keyframe_request_round_trip() {
    let r = connect(SimConfig::default(), Transport::Tcp, Some(sel("0", 320, 240, true)));
    wait_frames(&r.s.video(), 3, 10);
    std::thread::sleep(Duration::from_millis(450)); // passa o limite de frequência
    let k0 = r.phone.counters.video_keyframes_sent.load(Relaxed);
    assert!(r.s.request_keyframe());
    assert!(!r.s.request_keyframe(), "limite de frequência");
    let dl = Instant::now() + Duration::from_secs(3);
    while r.phone.counters.video_keyframes_sent.load(Relaxed) == k0 {
        assert!(Instant::now() < dl, "quadro-chave pedido não veio");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Rotação do VIDEO_CONFIG é aplicada: 320×240 com 90° sai 240×320.
#[test]
fn rotation_is_applied() {
    let r = connect(SimConfig { rotation: 90, ..Default::default() }, Transport::Udp, Some(sel("0", 320, 240, true)));
    let f = wait_frames(&r.s.video(), 3, 10);
    assert_eq!((f.width, f.height), (240, 320));
    let info = r.s.video().stream_info().unwrap();
    assert_eq!((info.width, info.height, info.rotation), (240, 320, 90));
}

/// Um único `VideoHub` sobrevive a sessões sucessivas (reconexão do app): o assinante não
/// precisa assinar de novo.
#[test]
fn hub_survives_sessions() {
    let phone = FakePhone::start(SimConfig::default()).unwrap();
    let hub = VideoHub::new();
    let n = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let n2 = n.clone();
    hub.subscribe(move |_| {
        n2.fetch_add(1, Relaxed);
    });
    for round in 0..2 {
        let (tx, ev) = mpsc::channel();
        let s = Session::start_with_media(
            ConnectParams { addr: phone.addr, pin: "123456".into(), transport: Transport::Tcp, client_name: "t".into(), security: Default::default() },
            playout(),
            tx,
            MediaOptions { video_addr: Some(phone.video_addr), selection: Some(sel("0", 320, 240, true)), hub: Some(hub.clone()), ..Default::default() },
        );
        while !matches!(ev.recv_timeout(Duration::from_secs(5)).unwrap(), SessionEvent::Connected(_)) {}
        let before = n.load(Relaxed);
        let dl = Instant::now() + Duration::from_secs(10);
        while n.load(Relaxed) < before + 5 {
            assert!(Instant::now() < dl, "rodada {round}: sem quadros");
            std::thread::sleep(Duration::from_millis(10));
        }
        s.stop();
        assert!(hub.latest().is_none(), "sessão encerrada solta o último quadro");
    }
}

/// Canal recusado (`mac_v` errado conta no bloqueio de PIN do celular): o PC não insiste em
/// laço — no máximo uma tentativa a cada 2 s.
#[test]
fn rejected_video_channel_backs_off() {
    use bezra_mic_core::clock::ClockSync;
    use bezra_mic_core::video::{KeyframeRequester, VideoChannelParams, VideoClient, VideoOptions};
    let r = connect(SimConfig::default(), Transport::Tcp, Some(MediaSelection::audio_only()));
    let c = VideoClient::start(
        VideoChannelParams { addr: r.phone.video_addr, session_id: 1, mac_v: [0x5A; 32], options: VideoOptions::default() },
        VideoHub::new(),
        Arc::new(ClockSync::new()),
        KeyframeRequester::new(|| true),
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
        None,
    )
    .unwrap();
    std::thread::sleep(Duration::from_millis(3300));
    c.stop();
    let n = r.phone.counters.video_auth_failures.load(Relaxed);
    assert!((1..=2).contains(&n), "tentativas em 3,3 s: {n}");
}
