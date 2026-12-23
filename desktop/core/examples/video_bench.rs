//! Medição de desempenho do caminho de vídeo do PC (rode em release):
//! cargo run --release -p bezra-mic-core --example video_bench -- [quadros]
//!
//! Codifica um fluxo sintético (câmera do simulador) em 720p30 e 1080p30 e mede, por quadro:
//! decodificação OpenH264, decodificação + cópia para o `VideoFrame` (com e sem rotação de 90° +
//! espelho) e as conversões RGBA / BGRA / NV12 / YUY2.

use std::sync::Arc;
use std::time::Instant;

use bezra_mic_core::protocol::VideoConfig;
use bezra_mic_core::sim::{extract_sps_pps, SyntheticCamera};
use bezra_mic_core::video::{DecodeOutcome, H264Decoder, VideoOptions};
use bezra_mic_core::yuv::{copy_plane, ColorSpace, Rotation, VideoFrame};

fn stats(mut v: Vec<f64>) -> String {
    v.sort_by(f64::total_cmp);
    let avg = v.iter().sum::<f64>() / v.len() as f64;
    format!("média {avg:6.2} ms  p95 {:6.2} ms  máx {:6.2} ms", v[(v.len() as f64 * 0.95) as usize], v[v.len() - 1])
}

fn decode_run(aus: &[(bool, Vec<u8>)], cfg: &Arc<VideoConfig>, want: bool) -> (Vec<f64>, Option<Arc<VideoFrame>>) {
    let mut d = H264Decoder::new(VideoOptions::default());
    d.configure(cfg.clone());
    let mut times = Vec::with_capacity(aus.len());
    let mut last = None;
    for (i, (key, au)) in aus.iter().enumerate() {
        let mut out = None;
        let t = Instant::now();
        let r = d.push(i as u32, *key, au, want, &mut out);
        times.push(t.elapsed().as_secs_f64() * 1000.0);
        assert_eq!(r, DecodeOutcome::Decoded, "quadro {i}");
        if let Some(f) = out {
            if let Some(old) = last.replace(f) {
                d.recycle(old);
            }
        }
    }
    (times, last)
}

/// Só a cópia do plano Y com rotação (sem o decodificador, que varia muito de um quadro a outro).
fn copy_only(w: usize, h: usize) {
    let src: Vec<u8> = (0..w * h).map(|i| (i * 7 + i / w) as u8).collect();
    let mut dst = vec![0u8; w * h];
    for (rot, mirror, name) in [(Rotation::R0, false, "0°"), (Rotation::R90, false, "90°"), (Rotation::R270, true, "270° + espelho")] {
        let (dw, _) = if rot.swaps() { (h, w) } else { (w, h) };
        let mut t = Vec::new();
        for _ in 0..200 {
            let a = Instant::now();
            copy_plane(&src, w, w, h, &mut dst, dw, rot, mirror);
            t.push(a.elapsed().as_secs_f64() * 1000.0);
            std::hint::black_box(&dst);
        }
        println!("  cópia do plano Y, {name:<15} {}", stats(t));
    }
}

fn main() {
    let n: usize = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(300);
    copy_only(1280, 720);
    for (w, h) in [(1280usize, 720usize), (1920, 1080)] {
        let mut cam = SyntheticCamera::new(w, h, 30, None).expect("codificador");
        let mut aus = Vec::with_capacity(n);
        let mut enc_ms = Vec::with_capacity(n);
        let mut bytes = 0usize;
        for i in 0..n {
            let mut au = Vec::new();
            let t = Instant::now();
            let key = cam.next_frame(i as u64 * 33_333, &mut au).unwrap();
            enc_ms.push(t.elapsed().as_secs_f64() * 1000.0);
            bytes += au.len();
            aus.push((key, au));
        }
        let cfg = Arc::new(VideoConfig { codec: 1, width: w as u16, height: h as u16, rotation: 0, mirror: false, fps: 30, sps_pps: extract_sps_pps(&aus[0].1) });
        let rot = Arc::new(VideoConfig { rotation: 90, mirror: true, ..(*cfg).clone() });
        println!("== {w}x{h} @30, {n} quadros, {:.0} kb/s", bytes as f64 * 8.0 / (n as f64 / 30.0) / 1000.0);
        println!("  codificar (simulador)         {}", stats(enc_ms));
        let (t, _) = decode_run(&aus, &cfg, false);
        println!("  decodificar                   {}", stats(t));
        let (t, f) = decode_run(&aus, &cfg, true);
        println!("  decodificar + cópia I420      {}", stats(t));
        let (t, _) = decode_run(&aus, &rot, true);
        println!("  decodificar + rot 90 + espelho {}", stats(t));
        let f = f.unwrap();
        let cs = ColorSpace::default();
        let mut buf = vec![0u8; f.rgba_len()];
        let mut bench = |name: &str, run: &mut dyn FnMut(&mut [u8])| {
            let mut v = Vec::new();
            for _ in 0..100 {
                let t = Instant::now();
                run(&mut buf);
                v.push(t.elapsed().as_secs_f64() * 1000.0);
            }
            println!("  {name:<29} {}", stats(v));
        };
        bench("I420 → RGBA", &mut |b| f.write_rgba(b, 0, cs));
        bench("I420 → BGRA", &mut |b| f.write_bgra(b, 0, cs));
        bench("I420 → RGB24", &mut |b| f.write_rgb24(b, 0, cs));
        bench("I420 → NV12", &mut |b| f.write_nv12_packed(&mut b[..f.yuv420_len()]));
        bench("I420 → YUY2", &mut |b| f.write_yuy2(b, 0));
    }
}
