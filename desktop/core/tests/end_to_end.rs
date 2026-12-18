//! Testes ponta a ponta: sessão real (TCP + UDP em loopback) contra o celular simulado.

use std::sync::atomic::Ordering::Relaxed;
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bezra_mic_core::playout::{LatencyProfile, Playout, StreamFormat};
use bezra_mic_core::protocol::{hello_flags, FailReason, Transport};
use bezra_mic_core::security::SecurityPolicy;
use bezra_mic_core::session::{ConnectParams, Session, SessionEvent};
use bezra_mic_core::sim::{FakePhone, SimConfig};

fn playout() -> Arc<Playout> {
    Arc::new(Playout::new(StreamFormat { sample_rate: 48000, frame_samples: 480 }, LatencyProfile::Balanced))
}

/// Simula o callback da placa de som por `secs` segundos a 48 kHz em blocos de 10 ms.
fn drive(p: &Playout, secs: f64) -> Vec<f32> {
    let mut all = Vec::new();
    let mut out = vec![0f32; 480];
    let start = Instant::now();
    let mut rendered = 0.0;
    while rendered < secs {
        let due = start.elapsed().as_secs_f64();
        if rendered < due {
            p.render(&mut out, 1, 48000);
            all.extend_from_slice(&out);
            rendered += 0.01;
        } else {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    all
}

fn wait_connected(rx: &mpsc::Receiver<SessionEvent>) -> SessionEvent {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let ev = rx.recv_timeout(deadline - Instant::now()).expect("sem evento");
        if !matches!(ev, SessionEvent::Connecting) {
            return ev;
        }
    }
}

fn run_transport(transport: Transport, loss: f32) {
    let phone = FakePhone::start(SimConfig { loss, ..Default::default() }).unwrap();
    let p = playout();
    let (tx, rx) = mpsc::channel();
    let s = Session::start(
        ConnectParams { addr: phone.addr, pin: "123 456".into(), transport, client_name: "teste".into(), security: Default::default() },
        p.clone(),
        tx,
    );
    match wait_connected(&rx) {
        SessionEvent::Connected(info) => {
            assert_eq!(info.sample_rate, 48000);
            assert_eq!(info.device_name, "Celular simulado");
        }
        other => panic!("esperava conexão, veio {other:?}"),
    }
    let audio = drive(&p, 2.0);
    let tail = &audio[audio.len() / 2..];
    let rms = (tail.iter().map(|v| v * v).sum::<f32>() / tail.len() as f32).sqrt();
    let received = p.stats.received.load(Relaxed);
    let concealed = p.stats.concealed.load(Relaxed);
    let underruns = p.stats.underruns.load(Relaxed);
    eprintln!("{transport:?} perda={loss}: recebidos={received} ocultados={concealed} underruns={underruns} rms={rms:.3} rtt={}us",
        s.net.rtt_us.load(Relaxed));
    assert!(received > 150, "poucos quadros: {received}");
    assert!(rms > 0.15, "deveria tocar o tom (rms {rms})");
    if loss == 0.0 {
        assert_eq!(concealed, 0);
    } else {
        // com redundância, a maioria das perdas isoladas é recuperada
        let expected_losses = received as f32 * loss;
        assert!((concealed as f32) < expected_losses * 0.5 + 2.0, "ocultados {concealed} vs perdas≈{expected_losses}");
    }
    s.stop();
}

#[test]
fn udp_session_streams_audio() {
    run_transport(Transport::Udp, 0.0);
}

#[test]
fn tcp_session_streams_audio() {
    run_transport(Transport::Tcp, 0.0);
}

#[test]
fn udp_with_5_percent_loss_is_recovered_by_redundancy() {
    run_transport(Transport::Udp, 0.05);
}

#[test]
fn wrong_pin_is_rejected() {
    let phone = FakePhone::start(SimConfig::default()).unwrap();
    let (tx, rx) = mpsc::channel();
    let _s = Session::start(
        ConnectParams { addr: phone.addr, pin: "000000".into(), transport: Transport::Udp, client_name: "x".into(), security: Default::default() },
        playout(),
        tx,
    );
    match wait_connected(&rx) {
        SessionEvent::AuthFailed { reason, .. } => assert_eq!(reason, FailReason::BadPin),
        other => panic!("esperava falha de PIN, veio {other:?}"),
    }
    assert_eq!(phone.auth_failures.load(Relaxed), 1);
}

#[test]
fn mute_round_trip() {
    let phone = FakePhone::start(SimConfig::default()).unwrap();
    let (tx, rx) = mpsc::channel();
    let s = Session::start(
        ConnectParams { addr: phone.addr, pin: "123456".into(), transport: Transport::Tcp, client_name: "x".into(), security: Default::default() },
        playout(),
        tx,
    );
    assert!(matches!(wait_connected(&rx), SessionEvent::Connected(_)));
    s.set_mute(true);
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match rx.recv_timeout(deadline - Instant::now()).expect("sem estado") {
            SessionEvent::PhoneState(st) if st.muted => break,
            _ => {}
        }
    }
}

/// O celular avisa que o microfone falhou: a sessão termina como "fatal" (o app não deve
/// ficar reconectando em laço).
#[test]
fn mic_error_is_fatal() {
    let phone = FakePhone::start(SimConfig { mic_error_after: Some(Duration::from_millis(400)), ..SimConfig::default() }).unwrap();
    let (tx, rx) = mpsc::channel();
    let _s = Session::start(
        ConnectParams { addr: phone.addr, pin: "123456".into(), transport: Transport::Udp, client_name: "x".into(), security: Default::default() },
        playout(),
        tx,
    );
    assert!(matches!(wait_connected(&rx), SessionEvent::Connected(_)));
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let SessionEvent::Disconnected { fatal, by_user, reason } = rx.recv_timeout(deadline - Instant::now()).expect("sem desconexão") {
            assert!(fatal, "esperava fatal: {reason}");
            assert!(!by_user);
            assert!(reason.contains("microfone"), "{reason}");
            break;
        }
    }
}

// ---------------------------------------------------------------- versão e modo protegido

fn connect(phone: &FakePhone, transport: Transport, security: SecurityPolicy) -> (Session, Arc<Playout>, mpsc::Receiver<SessionEvent>) {
    let p = playout();
    let (tx, rx) = mpsc::channel();
    let s = Session::start(
        ConnectParams { addr: phone.addr, pin: "123456".into(), transport, client_name: "x".into(), security },
        p.clone(),
        tx,
    );
    (s, p, rx)
}

/// Espera a recusa fatal (sem reconexão automática) e devolve o motivo.
fn expect_fatal_refusal(rx: &mpsc::Receiver<SessionEvent>) -> String {
    match wait_connected(rx) {
        SessionEvent::Disconnected { fatal, by_user, reason } => {
            assert!(fatal, "a recusa não pode virar reconexão automática: {reason}");
            assert!(!by_user);
            reason
        }
        other => panic!("esperava recusa, veio {other:?}"),
    }
}

/// Modo protegido pela rede contra um celular só v1: recusa antes de provar o PIN e nenhum
/// áudio em claro chega ao PC (loopback de desenvolvimento, transporte UDP = caminho do Wi-Fi).
#[test]
fn protected_mode_refuses_plain_phone_without_media() {
    let phone = FakePhone::start(SimConfig::default()).unwrap();
    let (_s, p, rx) = connect(&phone, Transport::Udp, SecurityPolicy::ProtectedLan);
    let reason = expect_fatal_refusal(&rx);
    assert!(reason.contains("modo protegido"), "{reason}");
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(p.stats.received.load(Relaxed), 0, "nenhum quadro de áudio pode chegar");
    assert_eq!(phone.frames_sent.load(Relaxed), 0, "o celular não pode ter transmitido");
    assert_eq!(phone.counters.video_channels.load(Relaxed), 0);
    assert_eq!(phone.auth_failures.load(Relaxed), 0, "a recusa vem antes do AUTH (não gasta tentativa de PIN)");
}

/// Um celular que anuncia o v2 sem este PC ter o v2 também é recusado: nunca rebaixa.
#[test]
fn protected_mode_does_not_downgrade_secure_capable_phone() {
    let phone = FakePhone::start(SimConfig { extra_hello_flags: hello_flags::CAP_SECURE, ..SimConfig::default() }).unwrap();
    let (_s, p, rx) = connect(&phone, Transport::Udp, SecurityPolicy::ProtectedLan);
    expect_fatal_refusal(&rx);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(p.stats.received.load(Relaxed), 0);
}

/// O modo protegido não bloqueia o cabo USB (ADB: TCP em 127.0.0.1).
#[test]
fn protected_mode_still_allows_usb_cable() {
    let phone = FakePhone::start(SimConfig::default()).unwrap();
    let (s, p, rx) = connect(&phone, Transport::Tcp, SecurityPolicy::ProtectedLan);
    assert!(matches!(wait_connected(&rx), SessionEvent::Connected(_)));
    drive(&p, 0.6);
    assert!(p.stats.received.load(Relaxed) > 10);
    s.stop();
}

/// Depois de uma recusa, o mesmo celular reconecta normalmente no modo compatível (USB/LAN confiável).
#[test]
fn reconnect_after_refusal_in_compatible_mode() {
    let phone = FakePhone::start(SimConfig::default()).unwrap();
    let (s1, _p1, rx1) = connect(&phone, Transport::Udp, SecurityPolicy::ProtectedLan);
    expect_fatal_refusal(&rx1);
    s1.stop();
    for _ in 0..2 {
        let (s, p, rx) = connect(&phone, Transport::Udp, SecurityPolicy::Compatible);
        assert!(matches!(wait_connected(&rx), SessionEvent::Connected(_)));
        drive(&p, 0.6);
        assert!(p.stats.received.load(Relaxed) > 10);
        s.stop();
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Celular configurado para só aceitar o modo protegido: um PC sem v2 recusa com mensagem clara.
#[test]
fn phone_requiring_secure_is_refused_by_plain_pc() {
    let flags = hello_flags::CAP_SECURE | hello_flags::REQUIRE_SECURE;
    let phone = FakePhone::start(SimConfig { extra_hello_flags: flags, ..SimConfig::default() }).unwrap();
    for t in [Transport::Udp, Transport::Tcp] {
        let (_s, p, rx) = connect(&phone, t, SecurityPolicy::Compatible);
        let reason = expect_fatal_refusal(&rx);
        assert!(reason.contains("exige conexão protegida"), "{reason}");
        assert_eq!(p.stats.received.load(Relaxed), 0);
    }
}

/// Versão de protocolo incompatível no HELLO: falha de versão, sem sessão.
#[test]
fn incompatible_protocol_version_is_refused() {
    let phone = FakePhone::start(SimConfig { hello_version: 2, ..SimConfig::default() }).unwrap();
    let (_s, _p, rx) = connect(&phone, Transport::Udp, SecurityPolicy::Compatible);
    match wait_connected(&rx) {
        SessionEvent::AuthFailed { reason, .. } => assert_eq!(reason, FailReason::Version),
        other => panic!("esperava falha de versão, veio {other:?}"),
    }
}
