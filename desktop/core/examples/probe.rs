//! Sonda de compatibilidade: conecta a um servidor Bezra Mic real (ex.: o servidor do app
//! Android rodando na JVM) e verifica se o áudio chega íntegro.
//!
//! uso: probe <ip:porta> <pin> <udp|tcp> <segundos>   (sai com código 0 se tudo certo)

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
    let secs: f64 = a.get(4).and_then(|s| s.parse().ok()).unwrap_or(3.0);

    let p = Arc::new(Playout::new(StreamFormat { sample_rate: 48000, frame_samples: 480 }, LatencyProfile::Balanced));
    let (tx, rx) = mpsc::channel();
    let s = Session::start(ConnectParams { addr, pin, transport, client_name: "probe".into(), security: Default::default() }, p.clone(), tx);
    let deadline = Instant::now() + Duration::from_secs(5);
    let info = loop {
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(SessionEvent::Connected(i)) => break i,
            Ok(SessionEvent::Connecting) => continue,
            Ok(other) => {
                eprintln!("FALHA: {other:?}");
                std::process::exit(2);
            }
            Err(_) => {
                eprintln!("FALHA: sem resposta");
                std::process::exit(3);
            }
        }
    };
    println!("conectado: {} ({}), {} Hz, {} amostras, redundância={}", info.device_name, info.device_id, info.sample_rate, info.frame_samples, info.redundancy);

    let mut out = vec![0f32; 480];
    let mut all = Vec::new();
    let start = Instant::now();
    let mut rendered = 0.0;
    let mut muted_seen = false;
    while rendered < secs {
        while let Ok(ev) = rx.try_recv() {
            if let SessionEvent::PhoneState(st) = ev {
                println!("estado do celular: mudo={} bateria={}", st.muted, st.battery);
                muted_seen |= st.muted;
            }
        }
        if rendered < start.elapsed().as_secs_f64() {
            p.render(&mut out, 1, 48000);
            all.extend_from_slice(&out);
            rendered += 0.01;
        } else {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    let tail = &all[all.len() / 3..];
    let rms = (tail.iter().map(|v| v * v).sum::<f32>() / tail.len() as f32).sqrt();
    let st = &p.stats;
    println!(
        "recebidos={} ocultados={} atrasados={} underruns={} rms={rms:.3} rtt={:.2}ms jitter={:.2}ms",
        st.received.load(Relaxed),
        st.concealed.load(Relaxed),
        st.late.load(Relaxed),
        st.underruns.load(Relaxed),
        s.net.rtt_us.load(Relaxed) as f32 / 1000.0,
        st.jitter_us.load(Relaxed) as f32 / 1000.0
    );
    s.set_mute(true);
    std::thread::sleep(Duration::from_millis(300));
    while let Ok(ev) = rx.try_recv() {
        if let SessionEvent::PhoneState(st) = ev {
            muted_seen |= st.muted;
        }
    }
    let ok = st.received.load(Relaxed) as f64 > secs * 80.0 && rms > 0.1 && st.concealed.load(Relaxed) == 0 && muted_seen;
    println!("mudo remoto confirmado: {muted_seen}");
    s.stop();
    if ok {
        println!("OK");
    } else {
        eprintln!("FALHA na verificação");
        std::process::exit(1);
    }
}
