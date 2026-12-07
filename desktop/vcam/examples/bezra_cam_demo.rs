//! Demonstração/teste da Bezra Cam: envia barras coloridas animadas.
//!
//! ```text
//! cargo run -p bezra-mic-vcam --example bezra_cam_demo -- [--dll CAMINHO] [--seconds N]
//!     [--input LxA] [--require-connection] [--register | --register-user]
//! ```
//! - `--dll`: DLL da câmera (Windows) ou dispositivo /dev/videoN (Linux; vazio = automático).
//! - `--input`: tamanho dos quadros gerados (são redimensionados para 1280×720).
//! - `--require-connection`: sai com erro se nenhum app se conectar à câmera durante o teste.
//! - `--register`: registra a DLL para o computador (pede UAC) antes de começar.
//! - `--register-user`: registra só para o usuário atual (sem UAC).

use std::path::PathBuf;
use std::time::{Duration, Instant};

use bezra_mic_vcam::{registration, VirtualCamera, OUTPUT_HEIGHT, OUTPUT_WIDTH};

fn pattern(w: usize, h: usize, t: usize, out: &mut [u8]) {
    const BARS: [[u8; 3]; 7] =
        [[255, 255, 255], [0, 255, 255], [255, 255, 0], [0, 255, 0], [255, 0, 255], [0, 0, 255], [255, 0, 0]];
    for y in 0..h {
        for x in 0..w {
            let bar = ((x + t * 4) * 7 / w) % 7;
            let px = &mut out[(y * w + x) * 3..(y * w + x) * 3 + 3];
            px.copy_from_slice(&BARS[bar]);
            if y > h * 3 / 4 {
                // faixa inferior com degradê, para conferir o redimensionamento
                let g = (x * 255 / w) as u8;
                px.copy_from_slice(&[g, g, g]);
            }
        }
    }
}

fn main() {
    let mut dll = PathBuf::new();
    let mut seconds = 10u64;
    let (mut iw, mut ih) = (640usize, 480usize);
    let mut require = false;
    let mut register = false;
    let mut register_user = false;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--dll" => dll = args.next().map(PathBuf::from).unwrap_or_default(),
            "--seconds" => seconds = args.next().and_then(|s| s.parse().ok()).unwrap_or(seconds),
            "--input" => {
                if let Some((w, h)) = args.next().as_deref().and_then(|s| s.split_once('x')) {
                    iw = w.parse().unwrap_or(iw);
                    ih = h.parse().unwrap_or(ih);
                }
            }
            "--require-connection" => require = true,
            "--register" => register = true,
            "--register-user" => register_user = true,
            other => {
                eprintln!("argumento desconhecido: {other}");
                std::process::exit(2);
            }
        }
    }
    if register || register_user {
        let r = if register {
            registration::register_elevated(&dll, None, false)
        } else {
            registration::register_user(&dll, None, false)
        };
        if let Err(e) = r {
            eprintln!("ERRO ao registrar: {e}");
            std::process::exit(1);
        }
    }
    println!(
        "DLL registrada: computador {:?}, usuário {:?}",
        registration::registered_dll_in(registration::Scope::Machine),
        registration::registered_dll_in(registration::Scope::User)
    );

    let mut cam = match VirtualCamera::start(&dll, OUTPUT_WIDTH, OUTPUT_HEIGHT, 30.0) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("ERRO ao iniciar a câmera: {e}");
            std::process::exit(1);
        }
    };
    println!("Bezra Cam ativa ({:?}); enviando {iw}×{ih} por {seconds} s", cam.size());

    let mut buf = vec![0u8; iw * ih * 3];
    let start = Instant::now();
    let mut frames = 0usize;
    let mut was_connected = false;
    let mut connected_frames = 0usize;
    while start.elapsed() < Duration::from_secs(seconds) {
        pattern(iw, ih, frames, &mut buf);
        if let Err(e) = cam.send_bgr24(&buf, iw as u32, ih as u32, iw * 3) {
            eprintln!("ERRO ao enviar quadro: {e}");
            std::process::exit(1);
        }
        frames += 1;
        let c = cam.is_connected();
        if c {
            connected_frames += 1;
        }
        if c != was_connected {
            println!("[{:.1} s] app conectado: {c}", start.elapsed().as_secs_f32());
            was_connected = c;
        }
        // com fps > 0 a DLL já espaça os quadros; no Linux, espaça aqui
        if cfg!(not(windows)) {
            std::thread::sleep(Duration::from_millis(33));
        }
    }
    println!("{frames} quadros enviados; {connected_frames} com app conectado");
    drop(cam);
    if require && connected_frames == 0 {
        eprintln!("ERRO: nenhum app se conectou à Bezra Cam");
        std::process::exit(3);
    }
}
