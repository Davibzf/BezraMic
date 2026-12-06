//! Celular simulado para testar o app desktop sem um celular por perto.
//!
//! uso: cargo run -p bezra-mic-core --example fake_phone -- [pin] [perda 0..1] [nome]
//! Responde à descoberta na rede, aceita conexões com o PIN e transmite um tom de 440 Hz.

use bezra_mic_core::protocol::TCP_PORT;
use bezra_mic_core::sim::{FakePhone, SimConfig};

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let cfg = SimConfig {
        pin: a.get(1).cloned().unwrap_or_else(|| "123456".into()),
        loss: a.get(2).and_then(|s| s.parse().ok()).unwrap_or(0.0),
        name: a.get(3).cloned().unwrap_or_else(|| "Celular simulado".into()),
        port: TCP_PORT,
        discovery: true,
        ..Default::default()
    };
    println!("celular simulado \"{}\" na porta {TCP_PORT}, PIN {}, perda {:.0}%", cfg.name, cfg.pin, cfg.loss * 100.0);
    let phone = FakePhone::start(cfg).expect("porta ocupada?");
    loop {
        std::thread::sleep(std::time::Duration::from_secs(5));
        println!("quadros enviados: {}", phone.frames_sent.load(std::sync::atomic::Ordering::Relaxed));
    }
}
