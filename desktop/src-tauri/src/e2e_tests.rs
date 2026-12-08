//! Ponta a ponta: o motor do app (sem janela) contra o celular simulado com câmera sintética.
//! Troca de modo (áudio → áudio+câmera → só câmera → áudio), troca de câmera e de resolução,
//! quadros no hub com latência plausível, mensagens da prévia (H.264 e JPEG) e câmera virtual.

use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bezra_mic_core::sim::{FakePhone, SimConfig};
use parking_lot::Mutex;
use tauri::ipc::{Channel, InvokeResponseBody};

use crate::engine::{Engine, Snapshot};
use crate::preview::{HEADER, MSG_CONFIG, MSG_H264, MSG_JPEG};

fn wait(what: &str, secs: u64, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(secs);
    while !f() {
        assert!(Instant::now() < end, "tempo esgotado esperando: {what}");
        std::thread::sleep(Duration::from_millis(40));
    }
}

fn wait_snap(e: &Engine, what: &str, secs: u64, mut f: impl FnMut(&Snapshot) -> bool) -> Snapshot {
    let mut last = None;
    wait(what, secs, || {
        let s = e.snapshot();
        let ok = f(&s);
        last = Some(s);
        ok
    });
    last.unwrap()
}

/// Mensagens recebidas pela "interface": (tipo, bytes).
type Msgs = Arc<Mutex<Vec<(u8, Vec<u8>)>>>;

fn channel(msgs: &Msgs) -> Channel<InvokeResponseBody> {
    let m = msgs.clone();
    Channel::new(move |b| {
        if let InvokeResponseBody::Raw(v) = b {
            m.lock().push((v[0], v));
        }
        Ok(())
    })
}

fn delivered(e: &Engine) -> u64 {
    e.hub().stats.snapshot().frames_delivered
}

#[test]
fn engine_camera_end_to_end() {
    let _ = env_logger::builder().is_test(true).try_init();
    let phone = FakePhone::start(SimConfig::default()).unwrap();
    let dir = std::env::temp_dir().join(format!("bzmic-e2e-{}", std::process::id()));
    let e = Engine::new_headless(dir.clone());
    // o app real usa a porta fixa 48652 no IP do controle; aqui o simulador usa uma livre
    *e.video_port.lock() = Some(phone.video_addr.port());
    e.connect_wifi(&format!("127.0.0.1:{}", phone.addr.port()), Some("123456".into()), None).unwrap();

    // 1) só áudio (padrão): conecta, o celular anuncia câmera, nenhum vídeo
    let s = wait_snap(&e, "conectar", 8, |s| s.conn.status == "connected" && s.video.cap_video == Some(true));
    assert_eq!(s.video.mode, "audio");
    assert_eq!(s.video.state, "off");
    let audio0 = phone.frames_sent.load(Relaxed);
    std::thread::sleep(Duration::from_millis(400));
    assert!(phone.frames_sent.load(Relaxed) > audio0 + 20, "áudio correndo");
    assert_eq!(delivered(&e), 0);

    // prévia H.264 já ligada antes do vídeo: recebe config + quadro-chave quando o vídeo começar
    let h264: Msgs = Default::default();
    e.start_preview(channel(&h264), "h264", 640, 20).unwrap();

    // 2) áudio + câmera
    e.set_media_mode("both").unwrap();
    let s = wait_snap(&e, "vídeo transmitindo", 10, |s| s.video.state == "streaming" && s.video.cameras.len() == 2);
    wait("30 quadros", 10, || delivered(&e) >= 30);
    assert_eq!(s.video.camera_id.as_deref(), Some("0"), "traseira por padrão");
    let st = e.hub().stats.snapshot();
    assert_eq!((st.width, st.height), (1280, 720), "720p pedido");
    let lat = st.latency_ms_median.expect("latência medida");
    eprintln!("áudio+câmera 720p: {:.1} fps, latência mediana {lat:.1} ms, p95 {:.1} ms, {:.0} kb/s", st.fps_out, st.latency_ms_p95.unwrap_or(0.0), st.kbps);
    assert!((0.0..250.0).contains(&lat), "latência {lat} ms");
    let a = phone.frames_sent.load(Relaxed);
    std::thread::sleep(Duration::from_millis(300));
    assert!(phone.frames_sent.load(Relaxed) > a + 10, "áudio continua junto com o vídeo");

    // a prévia recebeu config (avcC) e um quadro-chave AVCC
    wait("mensagens da prévia", 5, || h264.lock().iter().filter(|m| m.0 == MSG_H264).count() >= 10);
    {
        let m = h264.lock();
        let first = &m[0];
        assert_eq!(first.0, MSG_CONFIG, "config primeiro");
        assert_eq!(first.1[HEADER], 1, "avcC versão 1");
        let key = m.iter().find(|x| x.0 == MSG_H264).unwrap();
        assert_eq!(key.1[1] & 1, 1, "primeiro quadro é chave");
        let n = u32::from_be_bytes(key.1[HEADER..HEADER + 4].try_into().unwrap()) as usize;
        assert!(n > 0 && HEADER + 4 + n <= key.1.len(), "AVCC com tamanho válido");
    }

    // 3) só câmera
    e.set_media_mode("camera").unwrap();
    let before = delivered(&e);
    wait("quadros só câmera", 6, || delivered(&e) >= before + 20);
    assert_eq!(e.snapshot().video.state, "streaming");

    // 4) troca de câmera (frontal, espelhada pelo celular) e de resolução
    e.set_camera("1").unwrap();
    let s = wait_snap(&e, "frontal", 8, |s| s.video.stream.as_ref().is_some_and(|i| i.mirror) && s.video.camera_id.as_deref() == Some("1"));
    assert!(!s.video.torch_available, "frontal sem lanterna");
    e.set_video_format("480p", 30, 0).unwrap();
    wait("640×480", 8, || {
        let st = e.hub().stats.snapshot();
        (st.width, st.height) == (640, 480)
    });
    let st = e.hub().stats.snapshot();
    eprintln!("só câmera frontal 480p: {:.1} fps, latência mediana {:.1} ms", st.fps_out, st.latency_ms_median.unwrap_or(-1.0));
    // preferência lembrada para este celular
    assert_eq!(e.settings().camera_by_device.values().next().map(String::as_str), Some("1"));

    // 5) prévia JPEG (reserva) e câmera virtual (sem v4l2loopback aqui: tenta e explica)
    let jpeg: Msgs = Default::default();
    e.start_preview(channel(&jpeg), "jpeg", 640, 15).unwrap();
    wait("JPEG", 5, || jpeg.lock().len() >= 3);
    {
        let m = jpeg.lock();
        assert!(m.iter().all(|x| x.0 == MSG_JPEG));
        let w = u16::from_le_bytes([m[0].1[4], m[0].1[5]]);
        assert_eq!(w, 640);
        assert_eq!(&m[0].1[HEADER..HEADER + 2], &[0xFF, 0xD8]);
        assert_eq!(m[0].1[1] & 1, 1, "frontal: espelho do celular informado");
    }
    let n_jpeg = jpeg.lock().len();
    e.stop_preview();
    std::thread::sleep(Duration::from_millis(300));
    assert!(jpeg.lock().len() <= n_jpeg + 1, "prévia parada não manda mais nada");

    e.set_vcam(true, None).unwrap();
    wait_snap(&e, "estado da câmera virtual", 5, |s| s.video.vcam.state.running || s.video.vcam.state.error.is_some());
    e.set_vcam(false, None).unwrap();
    assert!(!e.snapshot().video.vcam.state.running);

    // ninguém vendo (sem prévia, sem câmera virtual): a decodificação pausa e poupa CPU;
    // ao abrir a prévia de novo, volta a partir de um quadro-chave
    wait("decodificação em pausa", 3, || !e.hub().decode_enabled());
    std::thread::sleep(Duration::from_millis(200));
    let d0 = delivered(&e);
    std::thread::sleep(Duration::from_millis(600));
    assert!(delivered(&e) <= d0 + 1, "sem decodificar com ninguém vendo");
    let jpeg2: Msgs = Default::default();
    e.start_preview(channel(&jpeg2), "jpeg", 640, 15).unwrap();
    wait("decodificação de volta", 6, || delivered(&e) >= d0 + 10);
    e.stop_preview();

    // 6) de volta a só áudio: vídeo desligado, áudio segue
    e.set_media_mode("audio").unwrap();
    let s = wait_snap(&e, "vídeo desligado", 5, |s| s.video.state == "off");
    assert_eq!(s.conn.status, "connected");
    std::thread::sleep(Duration::from_millis(300));
    let d = delivered(&e);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(delivered(&e), d, "nenhum quadro com a câmera desligada");
    let a = phone.frames_sent.load(Relaxed);
    std::thread::sleep(Duration::from_millis(300));
    assert!(phone.frames_sent.load(Relaxed) > a + 10, "áudio continua");

    // entradas inválidas
    assert!(e.set_media_mode("video").is_err());
    assert!(e.set_video_format("4k", 30, 0).is_err());
    assert!(e.set_video_format("720p", 24, 0).is_err());
    assert!(e.set_camera("não-existe").is_err());
    assert!(e.set_mirror("talvez").is_err());

    e.disconnect();
    e.shutdown();
    let _ = std::fs::remove_dir_all(dir);
}

/// Celular com app antigo: modo câmera salvo continua só com áudio e explica o porquê.
#[test]
fn old_phone_keeps_audio() {
    let phone = FakePhone::start(SimConfig { video: false, ..Default::default() }).unwrap();
    let dir = std::env::temp_dir().join(format!("bzmic-e2e-old-{}", std::process::id()));
    let e = Engine::new_headless(dir.clone());
    let _ = e.set_media_mode("both"); // sem sessão: só guarda
    e.connect_wifi(&format!("127.0.0.1:{}", phone.addr.port()), Some("123456".into()), None).unwrap();
    let s = wait_snap(&e, "conectar", 8, |s| s.conn.status == "connected" && s.video.cap_video == Some(false));
    assert_eq!(s.video.state, "unsupported");
    assert!(s.video.message.unwrap().contains("Atualize"));
    let err = e.set_media_mode("camera").unwrap_err();
    assert!(err.contains("Atualize"), "{err}");
    let a = phone.frames_sent.load(Relaxed);
    std::thread::sleep(Duration::from_millis(400));
    assert!(phone.frames_sent.load(Relaxed) > a + 20, "áudio continua");
    e.shutdown();
    let _ = std::fs::remove_dir_all(dir);
}

/// Grava as mensagens da prévia H.264 (para testar o WebCodecs da interface no Chromium):
/// `BZMIC_DUMP=/caminho.bin BZMIC_ROTATION=90 cargo test -p bezra-mic dump_h264 -- --ignored`.
/// Formato: `[u32 LE tamanho][mensagem]...`.
#[test]
#[ignore]
fn dump_h264_preview() {
    let path = std::env::var("BZMIC_DUMP").expect("BZMIC_DUMP");
    let rotation = std::env::var("BZMIC_ROTATION").ok().and_then(|r| r.parse().ok()).unwrap_or(0);
    let phone = FakePhone::start(SimConfig { rotation, ..Default::default() }).unwrap();
    let dir = std::env::temp_dir().join(format!("bzmic-dump-{}", std::process::id()));
    let e = Engine::new_headless(dir.clone());
    *e.video_port.lock() = Some(phone.video_addr.port());
    e.set_media_mode("camera").unwrap();
    e.connect_wifi(&format!("127.0.0.1:{}", phone.addr.port()), Some("123456".into()), None).unwrap();
    let msgs: Msgs = Default::default();
    e.start_preview(channel(&msgs), "h264", 640, 20).unwrap();
    wait("90 quadros", 15, || msgs.lock().iter().filter(|m| m.0 == MSG_H264).count() >= 90);
    let mut out = Vec::new();
    for (_, m) in msgs.lock().iter() {
        out.extend_from_slice(&(m.len() as u32).to_le_bytes());
        out.extend_from_slice(m);
    }
    std::fs::write(&path, out).unwrap();
    e.shutdown();
    let _ = std::fs::remove_dir_all(dir);
}
