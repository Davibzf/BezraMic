//! Saídas de áudio (cpal / WASAPI no Windows). Os streams vivem numa thread própria
//! (alguns backends não permitem mover `cpal::Stream` entre threads) que também
//! reabre o dispositivo sozinha se ele sumir (cabo virtual reinstalado, fone removido…).

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use parking_lot::Mutex;

use crate::playout::{MonitorSink, Playout};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputInfo {
    pub name: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub buffer_frames: Option<u32>,
}

#[derive(Debug, Clone, Default)]
pub struct AudioStatus {
    pub main: Option<OutputInfo>,
    pub main_error: Option<String>,
    pub monitor: Option<OutputInfo>,
    pub monitor_error: Option<String>,
}

pub fn output_device_names() -> Vec<String> {
    let host = cpal::default_host();
    let mut v: Vec<String> = host
        .output_devices()
        .map(|it| it.filter_map(|d| d.name().ok()).collect())
        .unwrap_or_default();
    v.dedup();
    v
}

pub fn default_output_name() -> Option<String> {
    cpal::default_host().default_output_device().and_then(|d| d.name().ok())
}

enum Cmd {
    Main(Option<String>),
    Monitor(Option<String>),
    Quit,
}

pub struct AudioEngine {
    tx: Sender<Cmd>,
    pub status: Arc<Mutex<AudioStatus>>,
    handle: Option<JoinHandle<()>>,
}

impl AudioEngine {
    pub fn start(playout: Arc<Playout>) -> AudioEngine {
        let (tx, rx) = mpsc::channel::<Cmd>();
        let status: Arc<Mutex<AudioStatus>> = Default::default();
        let st = status.clone();
        let handle = thread::Builder::new()
            .name("bzmic-audio".into())
            .spawn(move || {
                let mut main: Option<(cpal::Stream, Arc<AtomicBool>, Instant)> = None;
                // (stream, falhou, taxa de entrada com que o anel foi criado)
                let mut monitor: Option<(cpal::Stream, Arc<AtomicBool>, u32)> = None;
                let mut want_main: Option<String> = None;
                let mut want_monitor: Option<String> = None;
                let mut retry_at: Option<Instant> = None;
                loop {
                    let mut reopen_main = false;
                    let mut reopen_monitor = false;
                    match rx.recv_timeout(Duration::from_millis(400)) {
                        Ok(Cmd::Main(n)) => {
                            want_main = n;
                            reopen_main = true;
                        }
                        Ok(Cmd::Monitor(n)) => {
                            want_monitor = n;
                            reopen_monitor = true;
                        }
                        Ok(Cmd::Quit) | Err(RecvTimeoutError::Disconnected) => break,
                        Err(RecvTimeoutError::Timeout) => {}
                    }
                    // falhas do stream (dispositivo removido) ou callback parado
                    if let Some((_, err, opened)) = &main {
                        let stalled = opened.elapsed() > Duration::from_secs(3) && playout.since_last_render() > Duration::from_secs(3);
                        if err.load(Relaxed) || stalled {
                            log::warn!("saída principal parou; reabrindo");
                            main = None;
                            reopen_main = true;
                        }
                    }
                    if let Some((_, err, in_rate)) = &monitor {
                        if err.load(Relaxed) {
                            monitor = None;
                            reopen_monitor = true;
                        } else if *in_rate != playout.format().sample_rate {
                            // nova conexão com outra taxa (`Playout::reset`): o retorno
                            // reamostraria da taxa velha (tom e velocidade errados)
                            log::info!("retorno: taxa de entrada mudou; reabrindo");
                            reopen_monitor = true;
                        }
                    }
                    if main.is_none() && want_main.is_some() && retry_at.is_some_and(|t| Instant::now() >= t) {
                        reopen_main = true;
                    }
                    if reopen_main {
                        main = None;
                        retry_at = None;
                        if want_main.is_none() {
                            let mut g = st.lock();
                            g.main = None;
                            g.main_error = None;
                        }
                        if let Some(name) = &want_main {
                            let p = playout.clone();
                            match open_stream(Some(name), move |out, ch, rate| p.render(out, ch, rate)) {
                                Ok((s, info, err)) => {
                                    log::info!("saída principal: {} @ {} Hz, {} canais", info.name, info.sample_rate, info.channels);
                                    let mut g = st.lock();
                                    g.main = Some(info);
                                    g.main_error = None;
                                    main = Some((s, err, Instant::now()));
                                    // o retorno depende da taxa de entrada: reabre junto
                                    reopen_monitor = want_monitor.is_some();
                                }
                                Err(e) => {
                                    log::error!("saída principal: {e}");
                                    let mut g = st.lock();
                                    g.main = None;
                                    g.main_error = Some(e);
                                    retry_at = Some(Instant::now() + Duration::from_secs(2));
                                }
                            }
                        }
                    }
                    if reopen_monitor {
                        monitor = None;
                        playout.set_monitor(None);
                        let mut g = st.lock();
                        g.monitor = None;
                        g.monitor_error = None;
                        drop(g);
                        if let Some(name) = &want_monitor {
                            let in_rate = playout.format().sample_rate;
                            let (tx, mut sink) = MonitorSink::pair(in_rate);
                            match open_stream(Some(name), move |out, ch, rate| sink.render(out, ch, rate)) {
                                Ok((s, info, err)) => {
                                    playout.set_monitor(Some(tx));
                                    st.lock().monitor = Some(info);
                                    monitor = Some((s, err, in_rate));
                                }
                                Err(e) => st.lock().monitor_error = Some(e),
                            }
                        }
                    }
                }
                playout.set_monitor(None);
                drop(monitor);
                drop(main);
            })
            .expect("thread de áudio");
        AudioEngine { tx, status, handle: Some(handle) }
    }

    /// Define a saída principal (o "cabo virtual"). `None` = pausado (sem saída).
    pub fn set_main(&self, name: Option<String>) {
        let _ = self.tx.send(Cmd::Main(name));
    }

    /// Define a saída de retorno (ouvir a si mesmo). `None` desliga.
    pub fn set_monitor(&self, name: Option<String>) {
        let _ = self.tx.send(Cmd::Monitor(name));
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        let _ = self.tx.send(Cmd::Quit);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

type Opened = (cpal::Stream, OutputInfo, Arc<AtomicBool>);

fn open_stream<F>(name: Option<&str>, render: F) -> Result<Opened, String>
where
    F: FnMut(&mut [f32], usize, u32) + Send + 'static,
{
    let host = cpal::default_host();
    let device = match name {
        Some(n) => host
            .output_devices()
            .map_err(|e| e.to_string())?
            .find(|d| d.name().map(|x| x == n).unwrap_or(false))
            .ok_or_else(|| format!("Dispositivo \"{n}\" não encontrado"))?,
        None => host.default_output_device().ok_or("Nenhuma saída de áudio disponível")?,
    };
    let dev_name = device.name().unwrap_or_else(|_| "?".into());
    let def = device.default_output_config().map_err(|e| format!("{dev_name}: {e}"))?;
    let format = def.sample_format();
    let mut cfg: cpal::StreamConfig = def.config();

    // 48 kHz nativo evita reamostragem quando o dispositivo suporta
    if cfg.sample_rate.0 != 48_000 {
        if let Ok(mut it) = device.supported_output_configs() {
            if it.any(|c| c.sample_format() == format && c.channels() == cfg.channels && (c.min_sample_rate().0..=c.max_sample_rate().0).contains(&48_000)) {
                cfg.sample_rate = cpal::SampleRate(48_000);
            }
        }
    }
    // buffer de ~5 ms quando o driver permite escolher
    let wanted = (cfg.sample_rate.0 / 200).max(64);
    let fixed = match def.buffer_size() {
        cpal::SupportedBufferSize::Range { min, max } => Some(wanted.clamp(*min, *max)),
        _ => None,
    };

    let err_flag = Arc::new(AtomicBool::new(false));
    let render = Arc::new(Mutex::new(render));
    let try_build = |buffer: cpal::BufferSize| -> Result<cpal::Stream, String> {
        let mut c = cfg.clone();
        c.buffer_size = buffer;
        let ef = err_flag.clone();
        let r = render.clone();
        match format {
            SampleFormat::F32 => build::<f32, _>(&device, &c, r, ef),
            SampleFormat::I16 => build::<i16, _>(&device, &c, r, ef),
            SampleFormat::U16 => build::<u16, _>(&device, &c, r, ef),
            SampleFormat::I32 => build::<i32, _>(&device, &c, r, ef),
            SampleFormat::F64 => build::<f64, _>(&device, &c, r, ef),
            other => Err(format!("Formato de amostra não suportado: {other:?}")),
        }
    };
    let (stream, buffer_frames) = match fixed {
        Some(n) => match try_build(cpal::BufferSize::Fixed(n)) {
            Ok(s) => (s, Some(n)),
            Err(_) => (try_build(cpal::BufferSize::Default)?, None),
        },
        None => (try_build(cpal::BufferSize::Default)?, None),
    };
    stream.play().map_err(|e| format!("{dev_name}: {e}"))?;
    Ok((
        stream,
        OutputInfo { name: dev_name, sample_rate: cfg.sample_rate.0, channels: cfg.channels, buffer_frames },
        err_flag,
    ))
}

fn build<T, F>(
    device: &cpal::Device,
    cfg: &cpal::StreamConfig,
    render: Arc<Mutex<F>>,
    err_flag: Arc<AtomicBool>,
) -> Result<cpal::Stream, String>
where
    T: SizedSample + FromSample<f32>,
    F: FnMut(&mut [f32], usize, u32) + Send + 'static,
{
    let ch = cfg.channels as usize;
    let rate = cfg.sample_rate.0;
    let mut scratch: Vec<f32> = Vec::with_capacity(16_384);
    device
        .build_output_stream(
            cfg,
            move |data: &mut [T], _| {
                if scratch.len() < data.len() {
                    scratch.resize(data.len(), 0.0);
                }
                let buf = &mut scratch[..data.len()];
                (render.lock())(buf, ch, rate);
                for (o, s) in data.iter_mut().zip(buf.iter()) {
                    *o = T::from_sample(*s);
                }
            },
            move |e| {
                log::warn!("stream de áudio: {e}");
                err_flag.store(true, Relaxed);
            },
            None,
        )
        .map_err(|e| e.to_string())
}

/// Heurística para reconhecer drivers de microfone virtual conhecidos.
pub fn is_virtual_cable(name: &str) -> bool {
    let n = name.to_lowercase();
    ["cable input", "vb-audio", "voicemeeter input", "virtual audio", "blackhole", "bezramic", "virtual cable"]
        .iter()
        .any(|k| n.contains(k))
}
