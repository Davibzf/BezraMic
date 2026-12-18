//! Teste de estabilidade contra um celular real (ou emulador): conecta e fica N segundos
//! registrando todos os eventos. Falha se a conexão cair ou se o áudio parar de chegar.
//!
//! uso: soak <ip:porta> <pin> <udp|tcp> <segundos>

use std::sync::atomic::Ordering::Relaxed;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use bezra_mic_core::playout::{LatencyProfile, Playout, StreamFormat};
use bezra_mic_core::protocol::Transport;
use bezra_mic_core::session::{ConnectParams, Session, SessionEvent};

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let addr = a.get(1).map(|s| s.as_str()).unwrap_or("127.0.0.1:48650").parse().expect("endereço");
    let pin = a.get(2).cloned().unwrap_or_else(|| "123456".into());
    let transport = if a.get(3).map(|s| s.as_str()) == Some("tcp") { Transport::Tcp } else { Transport::Udp };
    let secs: u64 = a.get(4).and_then(|s| s.parse().ok()).unwrap_or(30);

    let p = Arc::new(Playout::new(StreamFormat { sample_rate: 48000, frame_samples: 480 }, LatencyProfile::Balanced));
    let (tx, rx) = mpsc::channel();
    let s = Session::start(ConnectParams { addr, pin, transport, client_name: "soak".into(), security: Default::default() }, p.clone(), tx);
    let t0 = Instant::now();
    let mut out = vec![0f32; 480];
    let mut rendered = 0.0f64;
    let (mut connected, mut drops) = (false, 0);
    let mut last_rx = 0u64;
    let mut stalls = 0;
    let mut next_report = 5.0;
    // alterna o mudo pelo PC a cada 10 s: no celular isso passa pela thread principal
    let (mut want_muted, mut phone_muted, mut mute_flips, mut mute_acks) = (false, false, 0, 0);
    let mut next_mute = 10.0;
    while t0.elapsed() < Duration::from_secs(secs) {
        while let Ok(ev) = rx.try_recv() {
            let t = t0.elapsed().as_secs_f32();
            match &ev {
                SessionEvent::Connected(i) => {
                    connected = true;
                    println!("[{t:6.2}s] conectado a {} ({} Hz)", i.device_name, i.sample_rate)
                }
                SessionEvent::Disconnected { .. } | SessionEvent::AuthFailed { .. } => {
                    drops += 1;
                    println!("[{t:6.2}s] QUEDA: {ev:?}")
                }
                SessionEvent::PhoneState(st) => {
                    if st.muted != phone_muted {
                        phone_muted = st.muted;
                        mute_acks += 1;
                    }
                }
                other => println!("[{t:6.2}s] {other:?}"),
            }
        }
        if rendered < t0.elapsed().as_secs_f64() {
            p.render(&mut out, 1, 48000);
            rendered += 0.01;
        } else {
            std::thread::sleep(Duration::from_millis(1));
        }
        let el = t0.elapsed().as_secs_f64();
        if connected && el >= next_mute {
            next_mute += 10.0;
            want_muted = !want_muted;
            mute_flips += 1;
            s.set_mute(want_muted);
        }
        if el >= next_report {
            next_report += 5.0;
            let r = p.stats.received.load(Relaxed);
            println!("[{el:6.2}s] quadros recebidos: {r} (+{})", r - last_rx);
            if connected && r == last_rx {
                stalls += 1;
            }
            last_rx = r;
        }
    }
    let r = p.stats.received.load(Relaxed);
    s.stop();
    println!("RESUMO: conectou={connected} quedas={drops} quadros={r} paradas={stalls} mudo={mute_acks}/{mute_flips}");
    if !connected || drops > 0 || stalls > 0 || mute_acks + 1 < mute_flips || (r as f64) < (secs as f64 - 5.0) * 50.0 {
        std::process::exit(1);
    }
    println!("OK");
}
