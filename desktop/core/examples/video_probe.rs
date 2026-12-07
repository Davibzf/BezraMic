//! Sonda de vídeo: conecta a um celular (ou ao `fake_phone`), lista as câmeras, liga o vídeo,
//! recebe/decodifica por alguns segundos e imprime as estatísticas em JSON.
//!
//! uso: video_probe <ip:porta> <pin> <udp|tcp> <segundos> [--camera ID] [--size LxA] [--fps N]
//!                  [--no-decode] [--audio off] [--video-port P]
//!
//! Sai com 0 só se recebeu ≥ 80 % dos quadros esperados (com `--no-decode`: enquadramento
//! válido, ao menos um VIDEO_CONFIG e quadros).

use bezra_mic_core::probe::{run_video_probe, ProbeArgs};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let a = match ProbeArgs::parse(&args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("erro: {e}");
            eprintln!("uso: video_probe <ip:porta> <pin> <udp|tcp> <segundos> [--camera ID] [--size LxA] [--fps N] [--no-decode] [--audio off] [--video-port P]");
            std::process::exit(64);
        }
    };
    let rep = run_video_probe(&a, &mut |m| eprintln!("{m}"));
    println!("{}", rep.to_json());
    if !rep.ok {
        eprintln!("FALHA: {}", rep.failure.as_deref().unwrap_or("?"));
        std::process::exit(1);
    }
}
