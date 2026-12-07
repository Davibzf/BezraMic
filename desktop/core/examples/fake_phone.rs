//! Celular simulado para testar o app desktop sem um celular por perto.
//!
//! uso: cargo run -p bezra-mic-core --example fake_phone -- [pin] [perda 0..1] [nome] [--no-video] [--rotation 90]
//! Responde à descoberta na rede, aceita conexões com o PIN e transmite um tom de 440 Hz. Com
//! câmera (padrão), serve o canal de vídeo na porta 48652 com uma câmera sintética em H.264
//! (padrão em movimento + instante de captura na imagem), respeitando o MEDIA_SET.

use bezra_mic_core::protocol::{TCP_PORT, VIDEO_PORT};
use bezra_mic_core::sim::{FakePhone, SimConfig};
use std::sync::atomic::Ordering::Relaxed;

fn main() {
    let all: Vec<String> = std::env::args().skip(1).collect();
    let video = !all.iter().any(|a| a == "--no-video");
    let rotation = all.iter().position(|a| a == "--rotation").and_then(|i| all.get(i + 1)).and_then(|s| s.parse().ok()).unwrap_or(0);
    let a: Vec<&String> = all.iter().take_while(|s| !s.starts_with("--")).collect();
    let cfg = SimConfig {
        pin: a.first().map(|s| s.to_string()).unwrap_or_else(|| "123456".into()),
        loss: a.get(1).and_then(|s| s.parse().ok()).unwrap_or(0.0),
        name: a.get(2).map(|s| s.to_string()).unwrap_or_else(|| "Celular simulado".into()),
        port: TCP_PORT,
        video_port: VIDEO_PORT,
        discovery: true,
        video,
        rotation,
        ..Default::default()
    };
    println!(
        "celular simulado \"{}\" na porta {TCP_PORT}, PIN {}, perda {:.0}%, câmera {}",
        cfg.name,
        cfg.pin,
        cfg.loss * 100.0,
        if video { format!("na porta {VIDEO_PORT} (rotação {rotation})") } else { "desligada (app antigo)".into() }
    );
    let phone = FakePhone::start(cfg).expect("porta ocupada?");
    loop {
        std::thread::sleep(std::time::Duration::from_secs(5));
        let c = &phone.counters;
        println!(
            "áudio: {} quadros · vídeo: {} quadros ({} chave), {} canais, {} pedidos de quadro-chave",
            phone.frames_sent.load(Relaxed),
            c.video_frames_sent.load(Relaxed),
            c.video_keyframes_sent.load(Relaxed),
            c.video_channels.load(Relaxed),
            c.keyframe_requests.load(Relaxed)
        );
    }
}
