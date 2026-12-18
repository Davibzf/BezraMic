//! Vídeo da câmera do celular: canal TCP 48652, decodificação H.264 e entrega dos quadros.
//!
//! Três threads por canal ativo, nenhuma com fila de verdade:
//!
//! * **rede** (`bzmic-video-net`): conecta (`TCP_NODELAY`, buffer de recepção grande), manda o
//!   `BZV1`, lê quadros com prazo e reconecta sozinha se o canal cair enquanto o vídeo estiver
//!   ligado. Entrega a unidade de acesso H.264 (sem cópia) a quem assinou o fluxo codificado.
//! * **decodificação** (`bzmic-video-dec`): OpenH264, decodifica assim que chega. Se acumular
//!   (PC lento), pula direto para o quadro-chave mais recente; sem ele, descarta e pede um.
//!   Erro de decodificação ou buraco na sequência → pede `KEYFRAME` (no máximo 1 a cada 400 ms).
//! * os **consumidores** (prévia na interface, câmera virtual) leem o último quadro de um slot
//!   sem trava ([`VideoHub::latest`]) ou recebem um callback por quadro ([`VideoHub::subscribe`]).
//!   O quadro é um `Arc<VideoFrame>`: nenhuma cópia por consumidor, e o buffer volta para o
//!   decodificador quando todos o soltam (sem alocação por quadro em regime).

use std::collections::VecDeque;
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use arc_swap::{ArcSwap, ArcSwapOption};
use parking_lot::{Condvar, Mutex};

use crate::clock::{now_us, ClockSync};
use crate::protocol::*;
use crate::yuv::{Rotation, VideoFrame};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
/// Cada tentativa de connect dura no máximo isto: entre elas o pedido de parada é checado
/// (o socket só fica visível para o `stop()` depois de conectar).
const CONNECT_SLICE: Duration = Duration::from_millis(250);
/// Teto da fila de decodificação (itens e bytes de unidades de acesso).
const QUEUE_MAX_ITEMS: usize = 256;
const QUEUE_MAX_BYTES: usize = 64 * 1024 * 1024;
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);
const POLL_EVERY: Duration = Duration::from_millis(200);
/// Sem nenhum byte por esse tempo enquanto o celular diz "transmitindo": canal morto, reconecta.
const IDLE_TIMEOUT: Duration = Duration::from_secs(4);
const RECV_BUFFER: usize = 4 * 1024 * 1024;
/// Reconexão rápida depois de um canal que funcionou (Wi-Fi piscou).
const BACKOFF_MIN: Duration = Duration::from_millis(150);
/// Canal fechado sem nenhum quadro: pode ter sido um `mac_v` recusado, que conta no bloqueio de
/// PIN do celular — nunca tenta de novo em menos de 2 s.
const BACKOFF_REJECTED: Duration = Duration::from_secs(2);
const BACKOFF_MAX: Duration = Duration::from_secs(10);
/// Intervalo mínimo entre pedidos de quadro-chave.
pub const KEYFRAME_MIN_INTERVAL: Duration = Duration::from_millis(400);
/// Quadros acumulados acima disso: o decodificador está atrasado, pula para um quadro-chave.
const MAX_BACKLOG: usize = 3;
/// Buffers de quadro reaproveitáveis guardados pelo decodificador.
const POOL_MAX: usize = 8;
/// Buffers de unidade de acesso reaproveitáveis (rede → decodificador).
const AU_POOL_MAX: usize = 8;

// ---------------------------------------------------------------- eventos

/// Resumo de `VIDEO_CONFIG` para a interface (sem o SPS/PPS).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoStreamInfo {
    pub codec: u8,
    /// Como sai do codificador.
    pub coded_width: u16,
    pub coded_height: u16,
    pub rotation: u16,
    pub mirror: bool,
    pub fps: u8,
    /// Como será exibido (depois da rotação).
    pub width: u16,
    pub height: u16,
}

impl VideoStreamInfo {
    pub fn from_config(c: &VideoConfig) -> Self {
        let swap = Rotation::from_degrees(c.rotation).swaps();
        let (width, height) = if swap { (c.height, c.width) } else { (c.width, c.height) };
        Self { codec: c.codec, coded_width: c.width, coded_height: c.height, rotation: c.rotation, mirror: c.mirror, fps: c.fps, width, height }
    }
}

/// Eventos de mídia (câmera), entregues num canal separado dos [`crate::session::SessionEvent`].
#[derive(Debug, Clone)]
pub enum MediaEvent {
    /// Logo após conectar: o celular entende vídeo? (`false` = app antigo: "atualize o app do
    /// celular para usar a câmera"; segue só com áudio.)
    Capabilities { cap_video: bool },
    /// Resposta ao `MEDIA_QUERY`: câmeras e tamanhos.
    MediaCaps(MediaCaps),
    /// Estado da câmera no celular.
    VideoStatus(VideoStatus),
    /// Novo `VIDEO_CONFIG` (troca de câmera, resolução ou rotação).
    VideoConfig(VideoStreamInfo),
    /// Canal de vídeo conectou (`connected = true`) ou caiu (vai reconectar enquanto o vídeo
    /// estiver ligado).
    VideoChannel { connected: bool, message: String },
    /// Erro do lado do PC que a interface deve mostrar (codec não suportado etc.).
    VideoError(String),
}

// ---------------------------------------------------------------- opções

/// O que fazer com o espelhamento pedido pelo celular (câmera frontal).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MirrorMode {
    /// Segue o bit do `VIDEO_CONFIG` (padrão: imagem de "espelho" na frontal).
    #[default]
    Auto,
    Always,
    Never,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoOptions {
    /// `false`: não decodifica (só valida o enquadramento e entrega o H.264 aos assinantes do
    /// fluxo codificado).
    pub decode: bool,
    pub mirror: MirrorMode,
    /// Aplicar a rotação do `VIDEO_CONFIG` (padrão `true`: quadro sai em pé).
    pub apply_rotation: bool,
}

impl Default for VideoOptions {
    fn default() -> Self {
        Self { decode: true, mirror: MirrorMode::Auto, apply_rotation: true }
    }
}

// ---------------------------------------------------------------- estatísticas

/// Fotografia das estatísticas de vídeo (para a interface e o `video_probe`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VideoStatsSnapshot {
    pub channel_connected: bool,
    pub reconnects: u64,
    pub frames_received: u64,
    pub frames_decoded: u64,
    pub frames_delivered: u64,
    /// Descartados no PC (atraso do decodificador ou espera por quadro-chave).
    pub frames_dropped: u64,
    /// Buracos na sequência (quadros que o celular não mandou ou se perderam).
    pub seq_gaps: u64,
    pub decode_errors: u64,
    pub keyframe_requests: u64,
    pub configs: u64,
    pub bytes: u64,
    pub fps_in: f32,
    pub fps_out: f32,
    pub kbps: f32,
    pub decode_ms_avg: f32,
    pub decode_ms_p95: f32,
    pub latency_ms_last: Option<f32>,
    pub latency_ms_median: Option<f32>,
    pub latency_ms_p95: Option<f32>,
    /// Resolução de exibição atual (0 antes do primeiro quadro).
    pub width: u32,
    pub height: u32,
}

const RING: usize = 128;

#[derive(Default)]
struct StatsInner {
    s: VideoStatsSnapshot,
    arrivals: VecDeque<(Instant, usize)>,
    outputs: VecDeque<Instant>,
    decode_ms: VecDeque<f32>,
    latency_ms: VecDeque<f32>,
}

fn push_ring<T>(q: &mut VecDeque<T>, v: T) {
    if q.len() == RING {
        q.pop_front();
    }
    q.push_back(v);
}

fn prune(now: Instant, arrivals: &mut VecDeque<(Instant, usize)>, outputs: &mut VecDeque<Instant>) {
    let win = Duration::from_secs(1);
    while arrivals.front().is_some_and(|(t, _)| now.duration_since(*t) > win) {
        arrivals.pop_front();
    }
    while outputs.front().is_some_and(|t| now.duration_since(*t) > win) {
        outputs.pop_front();
    }
}

fn percentile(sorted: &[f32], p: f32) -> f32 {
    let i = ((sorted.len() - 1) as f32 * p).round() as usize;
    sorted[i.min(sorted.len() - 1)]
}

/// Contadores de vídeo. Atualizados no máximo algumas dezenas de vezes por segundo, então uma
/// trava curta e sem disputa basta (o caminho do quadro em si não passa por aqui).
#[derive(Default)]
pub struct VideoStats {
    inner: Mutex<StatsInner>,
}

impl VideoStats {
    pub fn snapshot(&self) -> VideoStatsSnapshot {
        let mut g = self.inner.lock();
        let now = Instant::now();
        let StatsInner { s, arrivals, outputs, decode_ms, latency_ms } = &mut *g;
        prune(now, arrivals, outputs);
        let mut out = s.clone();
        out.fps_in = arrivals.len() as f32;
        out.fps_out = outputs.len() as f32;
        out.kbps = arrivals.iter().map(|(_, b)| *b).sum::<usize>() as f32 * 8.0 / 1000.0;
        if !decode_ms.is_empty() {
            let mut v: Vec<f32> = decode_ms.iter().copied().collect();
            out.decode_ms_avg = v.iter().sum::<f32>() / v.len() as f32;
            v.sort_by(f32::total_cmp);
            out.decode_ms_p95 = percentile(&v, 0.95);
        }
        if !latency_ms.is_empty() {
            let mut v: Vec<f32> = latency_ms.iter().copied().collect();
            v.sort_by(f32::total_cmp);
            out.latency_ms_median = Some(percentile(&v, 0.5));
            out.latency_ms_p95 = Some(percentile(&v, 0.95));
        }
        out
    }

    /// Zera tudo (novo fluxo).
    pub fn reset(&self) {
        *self.inner.lock() = StatsInner::default();
    }

    fn with(&self, f: impl FnOnce(&mut VideoStatsSnapshot)) {
        f(&mut self.inner.lock().s)
    }

    fn on_receive(&self, bytes: usize) {
        let mut g = self.inner.lock();
        g.s.frames_received += 1;
        g.s.bytes += bytes as u64;
        let now = Instant::now();
        g.arrivals.push_back((now, bytes));
        let StatsInner { arrivals, outputs, .. } = &mut *g;
        prune(now, arrivals, outputs);
    }

    /// Sem decodificação: a latência medida é captura → recebido.
    fn on_latency_only(&self, ms: f32) {
        let mut g = self.inner.lock();
        g.s.latency_ms_last = Some(ms);
        push_ring(&mut g.latency_ms, ms);
    }

    fn on_decoded(&self, ms: f32) {
        let mut g = self.inner.lock();
        g.s.frames_decoded += 1;
        push_ring(&mut g.decode_ms, ms);
    }

    fn on_delivered(&self, f: &VideoFrame) {
        let mut g = self.inner.lock();
        g.s.frames_delivered += 1;
        g.s.width = f.width;
        g.s.height = f.height;
        g.s.latency_ms_last = f.latency_ms;
        if let Some(l) = f.latency_ms {
            push_ring(&mut g.latency_ms, l);
        }
        let now = Instant::now();
        g.outputs.push_back(now);
        let StatsInner { arrivals, outputs, .. } = &mut *g;
        prune(now, arrivals, outputs);
    }
}

// ---------------------------------------------------------------- distribuição

/// Unidade de acesso H.264 recebida, entregue por referência na thread de rede (sem cópia).
#[derive(Debug, Clone, Copy)]
pub struct EncodedFrame<'a> {
    pub seq: u32,
    pub capture_ts_us: u64,
    pub keyframe: bool,
    /// Annex B.
    pub au: &'a [u8],
    /// Último `VIDEO_CONFIG` (SPS/PPS, rotação), se já chegou.
    pub config: Option<&'a VideoConfig>,
}

pub type FrameCallback = Arc<dyn Fn(&Arc<VideoFrame>) + Send + Sync>;
pub type EncodedCallback = Arc<dyn Fn(&EncodedFrame<'_>) + Send + Sync>;

/// Identificador de assinatura (para [`VideoHub::unsubscribe`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SubscriptionId(u64);

/// Ponto de encontro entre o decodificador e os consumidores. Pode (e deve) sobreviver às
/// reconexões: crie um e passe em [`crate::session::MediaOptions::hub`] a cada sessão nova, e
/// a prévia/câmera virtual não precisa assinar de novo.
#[derive(Default)]
pub struct VideoHub {
    latest: ArcSwapOption<VideoFrame>,
    counter: AtomicU64,
    subs: ArcSwap<Vec<(u64, FrameCallback)>>,
    enc_subs: ArcSwap<Vec<(u64, EncodedCallback)>>,
    next_sub: AtomicU64,
    wake: Mutex<()>,
    cv: Condvar,
    info: ArcSwapOption<VideoStreamInfo>,
    /// Decodificação em pausa (ninguém vendo: sem prévia e sem câmera virtual) — economiza CPU.
    decode_paused: AtomicBool,
    pub stats: VideoStats,
}

impl VideoHub {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Liga/desliga a decodificação sem derrubar o canal. Ao religar, o decodificador espera o
    /// próximo quadro-chave (pedido na hora), então a imagem volta em ~1 RTT.
    pub fn set_decode_enabled(&self, on: bool) {
        self.decode_paused.store(!on, Relaxed);
    }

    pub fn decode_enabled(&self) -> bool {
        !self.decode_paused.load(Relaxed)
    }

    /// Último quadro decodificado (sem trava; um `Arc` clonado).
    pub fn latest(&self) -> Option<Arc<VideoFrame>> {
        self.latest.load_full()
    }

    /// Último quadro, só se for mais novo que `last_id` (atualiza `last_id`).
    pub fn latest_if_newer(&self, last_id: &mut u64) -> Option<Arc<VideoFrame>> {
        let f = self.latest.load_full()?;
        (f.id > *last_id).then(|| {
            *last_id = f.id;
            f
        })
    }

    /// Espera um quadro mais novo que `last_id` por até `timeout`.
    pub fn wait_newer(&self, last_id: &mut u64, timeout: Duration) -> Option<Arc<VideoFrame>> {
        let deadline = Instant::now() + timeout;
        let mut g = self.wake.lock();
        loop {
            if let Some(f) = self.latest_if_newer(last_id) {
                return Some(f);
            }
            if self.cv.wait_until(&mut g, deadline).timed_out() {
                return self.latest_if_newer(last_id);
            }
        }
    }

    /// Configuração atual do fluxo (rotação, tamanho), se houver.
    pub fn stream_info(&self) -> Option<VideoStreamInfo> {
        self.info.load_full().map(|i| *i)
    }

    /// Callback por quadro decodificado, chamado na thread de decodificação: deve ser rápido
    /// (copiar para a câmera virtual, acordar a interface). Para trabalho pesado, guarde o
    /// `Arc` e processe em outra thread.
    pub fn subscribe(&self, cb: impl Fn(&Arc<VideoFrame>) + Send + Sync + 'static) -> SubscriptionId {
        let id = self.next_sub.fetch_add(1, Relaxed);
        let cb: FrameCallback = Arc::new(cb);
        self.subs.rcu(|v| {
            let mut v = Vec::clone(v);
            v.push((id, cb.clone()));
            v
        });
        SubscriptionId(id)
    }

    /// Callback por unidade de acesso H.264 recebida (thread de rede, antes de decodificar).
    pub fn subscribe_encoded(&self, cb: impl Fn(&EncodedFrame<'_>) + Send + Sync + 'static) -> SubscriptionId {
        let id = self.next_sub.fetch_add(1, Relaxed);
        let cb: EncodedCallback = Arc::new(cb);
        self.enc_subs.rcu(|v| {
            let mut v = Vec::clone(v);
            v.push((id, cb.clone()));
            v
        });
        SubscriptionId(id)
    }

    pub fn unsubscribe(&self, id: SubscriptionId) {
        self.subs.rcu(|v| v.iter().filter(|(i, _)| *i != id.0).cloned().collect::<Vec<_>>());
        self.enc_subs.rcu(|v| v.iter().filter(|(i, _)| *i != id.0).cloned().collect::<Vec<_>>());
    }

    /// Solta o último quadro (vídeo desligado / sessão encerrada).
    pub fn clear(&self) {
        self.latest.store(None);
        self.info.store(None);
    }

    fn publish(&self, mut frame: Arc<VideoFrame>) -> Arc<VideoFrame> {
        let id = self.counter.fetch_add(1, Relaxed) + 1;
        if let Some(f) = Arc::get_mut(&mut frame) {
            f.id = id;
        }
        self.stats.on_delivered(&frame);
        self.latest.store(Some(frame.clone()));
        {
            let _g = self.wake.lock();
            self.cv.notify_all();
        }
        for (_, cb) in self.subs.load().iter() {
            cb(&frame);
        }
        frame
    }

    fn has_encoded_subscribers(&self) -> bool {
        !self.enc_subs.load().is_empty()
    }

    fn deliver_encoded(&self, f: &EncodedFrame<'_>) {
        for (_, cb) in self.enc_subs.load().iter() {
            cb(f);
        }
    }
}

// ---------------------------------------------------------------- pedido de quadro-chave

/// Envia `KEYFRAME` pelo canal de controle com limite de frequência.
pub struct KeyframeRequester {
    send: Box<dyn Fn() -> bool + Send + Sync>,
    last: Mutex<Option<Instant>>,
}

impl KeyframeRequester {
    pub fn new(send: impl Fn() -> bool + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self { send: Box::new(send), last: Mutex::new(None) })
    }

    /// Pede um quadro-chave se o último pedido foi há mais de [`KEYFRAME_MIN_INTERVAL`].
    /// Devolve `true` se o pedido foi enviado.
    pub fn request(&self) -> bool {
        let mut last = self.last.lock();
        if last.is_some_and(|t| t.elapsed() < KEYFRAME_MIN_INTERVAL) {
            return false;
        }
        *last = Some(Instant::now());
        drop(last);
        (self.send)()
    }
}

// ---------------------------------------------------------------- cliente

/// Parâmetros do canal de vídeo de uma sessão autenticada.
#[derive(Debug, Clone)]
pub struct VideoChannelParams {
    /// Wi-Fi: IP do celular : [`VIDEO_PORT`]. USB: `127.0.0.1:48652` (com `adb forward`).
    pub addr: SocketAddr,
    pub session_id: u32,
    /// [`crate::auth::video_mac`].
    pub mac_v: [u8; MAC_LEN],
    pub options: VideoOptions,
}

/// Tudo que as threads de vídeo compartilham.
struct Shared {
    stop: AtomicBool,
    sock: Mutex<Option<TcpStream>>,
    hub: Arc<VideoHub>,
    clock: Arc<ClockSync>,
    keyframe: Arc<KeyframeRequester>,
    events: Option<Sender<MediaEvent>>,
    /// O celular diz que está transmitindo: vale o prazo de ociosidade.
    streaming: Arc<AtomicBool>,
    queue: Mutex<DecodeQueue>,
    queue_cv: Condvar,
    /// Este cliente chegou a marcar `channel_connected` (só então o `stop()` desmarca: um
    /// cliente parado fora da trava não apaga o estado de um cliente novo).
    connected: AtomicBool,
    au_pool: Mutex<Vec<Vec<u8>>>,
}

impl Shared {
    fn emit(&self, e: MediaEvent) {
        if let Some(tx) = &self.events {
            let _ = tx.send(e);
        }
    }
}

enum Item {
    Config(Arc<VideoConfig>),
    Frame { seq: u32, ts: u64, key: bool, au: Vec<u8> },
    /// Canal novo: a sequência recomeça a ser validada.
    Reset,
}

#[derive(Default)]
struct DecodeQueue {
    items: VecDeque<Item>,
    /// Soma dos tamanhos das unidades de acesso na fila.
    bytes: usize,
}

impl DecodeQueue {
    /// Enfileira com trava de segurança (itens e bytes): nunca acumula sem limite (o
    /// decodificador descarta o excesso, mas se ele travar de vez a memória não cresce).
    /// Só quadros são descartados (os mais antigos, devolvidos em `dropped`); configs e
    /// resets pendentes valem para os quadros seguintes — se a fila só tiver eles, fica o
    /// último de cada tipo.
    fn push(&mut self, it: Item, dropped: &mut Vec<Vec<u8>>) {
        if let Item::Frame { au, .. } = &it {
            self.bytes += au.len();
        }
        self.items.push_back(it);
        while self.items.len() > QUEUE_MAX_ITEMS || self.bytes > QUEUE_MAX_BYTES {
            match self.items.iter().position(|i| matches!(i, Item::Frame { .. })) {
                Some(i) => {
                    if let Some(Item::Frame { au, .. }) = self.items.remove(i) {
                        self.bytes -= au.len();
                        dropped.push(au);
                    }
                }
                None => {
                    self.compact_controls();
                    break;
                }
            }
        }
    }

    /// Fila só com configs/resets: mantém o último de cada tipo, na ordem original.
    fn compact_controls(&mut self) {
        let last_cfg = self.items.iter().rposition(|i| matches!(i, Item::Config(_)));
        let last_reset = self.items.iter().rposition(|i| matches!(i, Item::Reset));
        let mut idx = 0;
        self.items.retain(|_| {
            let keep = Some(idx) == last_cfg || Some(idx) == last_reset;
            idx += 1;
            keep
        });
    }

    /// Tira tudo da fila.
    fn drain_into(&mut self, out: &mut Vec<Item>) {
        out.extend(self.items.drain(..));
        self.bytes = 0;
    }
}

/// Cliente do canal de vídeo (threads de rede e de decodificação). Pare com [`VideoClient::stop`]
/// (ou soltando): fecha o socket na hora e espera as threads.
pub struct VideoClient {
    shared: Arc<Shared>,
    net: Option<JoinHandle<()>>,
    dec: Option<JoinHandle<()>>,
}

impl VideoClient {
    /// Inicia o canal. `streaming` indica que o celular está transmitindo (de `VIDEO_STATUS`);
    /// enquanto for `true`, um canal mudo por [`IDLE_TIMEOUT`] é derrubado e refeito.
    pub fn start(
        params: VideoChannelParams,
        hub: Arc<VideoHub>,
        clock: Arc<ClockSync>,
        keyframe: Arc<KeyframeRequester>,
        streaming: Arc<AtomicBool>,
        events: Option<Sender<MediaEvent>>,
    ) -> std::io::Result<VideoClient> {
        let shared = Arc::new(Shared {
            stop: AtomicBool::new(false),
            sock: Mutex::new(None),
            hub,
            clock,
            keyframe,
            events,
            streaming,
            queue: Mutex::new(DecodeQueue::default()),
            connected: AtomicBool::new(false),
            queue_cv: Condvar::new(),
            au_pool: Mutex::new(Vec::new()),
        });
        let opts = params.options;
        let s2 = shared.clone();
        let dec = thread::Builder::new().name("bzmic-video-dec".into()).spawn(move || decode_loop(&s2, opts))?;
        let s3 = shared.clone();
        let net = match thread::Builder::new().name("bzmic-video-net".into()).spawn(move || net_loop(&s3, &params)) {
            Ok(h) => h,
            Err(e) => {
                shared.stop.store(true, Relaxed);
                shared.queue_cv.notify_all();
                let _ = dec.join();
                return Err(e);
            }
        };
        Ok(VideoClient { shared, net: Some(net), dec: Some(dec) })
    }

    pub fn stop(mut self) {
        self.shutdown();
    }

    /// Derruba o canal atual (teste/diagnóstico): a thread de rede reconecta sozinha.
    pub fn drop_channel(&self) {
        if let Some(s) = self.shared.sock.lock().as_ref() {
            let _ = s.shutdown(Shutdown::Both);
        }
    }

    pub fn is_running(&self) -> bool {
        self.net.as_ref().is_some_and(|h| !h.is_finished())
    }

    fn shutdown(&mut self) {
        self.shared.stop.store(true, Relaxed);
        if let Some(s) = self.shared.sock.lock().as_ref() {
            let _ = s.shutdown(Shutdown::Both);
        }
        {
            let _g = self.shared.queue.lock();
            self.shared.queue_cv.notify_all();
        }
        if let Some(h) = self.net.take() {
            let _ = h.join();
        }
        if let Some(h) = self.dec.take() {
            let _ = h.join();
        }
        if self.shared.connected.swap(false, Relaxed) {
            self.shared.hub.stats.with(|s| s.channel_connected = false);
        }
    }
}

impl Drop for VideoClient {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn describe(e: &ProtoError) -> String {
    match e {
        ProtoError::Io(io) => match io.kind() {
            ErrorKind::ConnectionRefused => "o celular recusou o canal de vídeo".into(),
            ErrorKind::TimedOut | ErrorKind::WouldBlock => "o canal de vídeo ficou mudo".into(),
            ErrorKind::UnexpectedEof | ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted => "o celular fechou o canal de vídeo".into(),
            _ => format!("falha no canal de vídeo: {io}"),
        },
        other => format!("erro de protocolo no vídeo: {other}"),
    }
}

/// Espera interrompível pelo pedido de parada.
fn nap(stop: &AtomicBool, d: Duration) {
    let end = Instant::now() + d;
    while !stop.load(Relaxed) && Instant::now() < end {
        thread::sleep(Duration::from_millis(20).min(end.saturating_duration_since(Instant::now())));
    }
}

fn net_loop(sh: &Shared, p: &VideoChannelParams) {
    let mut backoff = Duration::ZERO;
    let mut first = true;
    while !sh.stop.load(Relaxed) {
        if !first {
            sh.hub.stats.with(|s| s.reconnects += 1);
        }
        first = false;
        let mut got_frames = false;
        let res = stream_once(sh, p, &mut got_frames);
        *sh.sock.lock() = None;
        if sh.connected.swap(false, Relaxed) {
            sh.hub.stats.with(|s| s.channel_connected = false);
        }
        if sh.stop.load(Relaxed) {
            break;
        }
        let msg = match res {
            Ok(()) => "canal de vídeo encerrado".to_string(),
            Err(e) => describe(&e),
        };
        log::info!("vídeo: {msg}; reconectando");
        sh.emit(MediaEvent::VideoChannel { connected: false, message: msg });
        backoff = next_backoff(backoff, got_frames);
        nap(&sh.stop, backoff);
    }
}

/// Espera antes de reconectar: curta se o canal anterior entregou quadros; senão ao menos
/// [`BACKOFF_REJECTED`], dobrando até [`BACKOFF_MAX`].
fn next_backoff(prev: Duration, got_frames: bool) -> Duration {
    if got_frames {
        BACKOFF_MIN
    } else {
        (prev * 2).clamp(BACKOFF_REJECTED, BACKOFF_MAX)
    }
}

/// Conecta em fatias de [`CONNECT_SLICE`] até [`CONNECT_TIMEOUT`], desistindo assim que a
/// parada for pedida: o `stop()` (que espera esta thread) nunca fica preso por 3 s.
fn connect(addr: &SocketAddr, stop: &AtomicBool) -> std::io::Result<TcpStream> {
    use socket2::{Domain, Protocol, SockAddr, Socket, Type};
    let deadline = Instant::now() + CONNECT_TIMEOUT;
    loop {
        if stop.load(Relaxed) {
            return Err(ErrorKind::Interrupted.into());
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(ErrorKind::TimedOut.into());
        }
        // socket novo a cada tentativa: depois de um connect que expirou o estado é indefinido
        let s = Socket::new(Domain::for_address(*addr), Type::STREAM, Some(Protocol::TCP))?;
        // antes do connect: a escala da janela TCP é negociada no SYN
        let _ = s.set_recv_buffer_size(RECV_BUFFER);
        s.set_tcp_nodelay(true)?;
        match s.connect_timeout(&SockAddr::from(*addr), left.min(CONNECT_SLICE)) {
            Ok(()) => return Ok(s.into()),
            Err(e) if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock | ErrorKind::Interrupted) => {}
            Err(e) => return Err(e),
        }
    }
}

/// Leitura com prazo absoluto e atenção ao pedido de parada (um celular que manda um byte por
/// vez não prende a thread).
struct Bounded<'a> {
    tcp: &'a mut TcpStream,
    until: Instant,
    stop: &'a AtomicBool,
}

impl Read for Bounded<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.stop.load(Relaxed) || Instant::now() >= self.until {
            return Err(ErrorKind::TimedOut.into());
        }
        self.tcp.read(buf)
    }
}

fn stream_once(sh: &Shared, p: &VideoChannelParams, got_frames: &mut bool) -> Result<(), ProtoError> {
    let mut tcp = match connect(&p.addr, &sh.stop) {
        Ok(t) => t,
        Err(_) if sh.stop.load(Relaxed) => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    tcp.set_read_timeout(Some(POLL_EVERY))?;
    tcp.set_write_timeout(Some(WRITE_TIMEOUT))?;
    *sh.sock.lock() = Some(tcp.try_clone()?);
    if sh.stop.load(Relaxed) {
        return Ok(());
    }
    tcp.write_all(&video_hello(p.session_id, &p.mac_v))?;
    sh.connected.store(true, Relaxed);
    sh.hub.stats.with(|s| s.channel_connected = true);
    sh.emit(MediaEvent::VideoChannel { connected: true, message: String::new() });
    push_item(sh, Item::Reset);
    // canal novo: o decodificador não tem referência garantida — pede um quadro-chave
    // (o celular manda VIDEO_CONFIG + quadro-chave; se o VIDEO_CONFIG não vier, o SPS/PPS
    // embutido no quadro-chave basta)
    sh.keyframe.request();

    let mut frames = FrameReader::with_max(MAX_VIDEO_FRAME);
    let mut last_rx = Instant::now();
    let mut config: Option<Arc<VideoConfig>> = None;
    loop {
        if sh.stop.load(Relaxed) {
            return Ok(());
        }
        if sh.streaming.load(Relaxed) && last_rx.elapsed() > IDLE_TIMEOUT {
            return Err(ProtoError::Io(ErrorKind::TimedOut.into()));
        }
        let until = Instant::now() + POLL_EVERY;
        let f = match frames.poll(&mut Bounded { tcp: &mut tcp, until, stop: &sh.stop }) {
            Ok(Some(f)) => f,
            Ok(None) => continue,
            Err(e) => return Err(e),
        };
        last_rx = Instant::now();
        match parse_video_msg(f)? {
            VideoMsg::Config(c) => {
                log::info!("vídeo: config {}x{} rot {} espelho {} {} fps codec {}", c.width, c.height, c.rotation, c.mirror, c.fps, c.codec);
                let c = Arc::new(c);
                config = Some(c.clone());
                sh.hub.stats.with(|s| s.configs += 1);
                let info = VideoStreamInfo::from_config(&c);
                sh.hub.info.store(Some(Arc::new(info)));
                sh.emit(MediaEvent::VideoConfig(info));
                if c.codec != VIDEO_CODEC_H264 {
                    sh.emit(MediaEvent::VideoError(format!("codec de vídeo {} não suportado", c.codec)));
                }
                push_item(sh, Item::Config(c));
            }
            VideoMsg::Frame(fr) => {
                *got_frames = true;
                sh.hub.stats.on_receive(f.len() + 4);
                if !p.options.decode {
                    if let Some(c) = sh.clock.estimate() {
                        sh.hub.stats.on_latency_only(now_us().saturating_sub(c.phone_to_pc_us(fr.capture_ts_us)) as f32 / 1000.0);
                    }
                }
                if sh.hub.has_encoded_subscribers() {
                    sh.hub.deliver_encoded(&EncodedFrame {
                        seq: fr.seq,
                        capture_ts_us: fr.capture_ts_us,
                        keyframe: fr.keyframe,
                        au: fr.au,
                        config: config.as_deref(),
                    });
                }
                let mut au = sh.au_pool.lock().pop().unwrap_or_default();
                au.clear();
                au.extend_from_slice(fr.au);
                push_item(sh, Item::Frame { seq: fr.seq, ts: fr.capture_ts_us, key: fr.keyframe, au });
            }
            VideoMsg::Unknown(k) => log::debug!("vídeo: tipo desconhecido 0x{k:02x} ignorado"),
        }
    }
}

fn push_item(sh: &Shared, it: Item) {
    let mut dropped = Vec::new();
    sh.queue.lock().push(it, &mut dropped);
    sh.queue_cv.notify_one();
    if !dropped.is_empty() {
        sh.hub.stats.with(|s| s.frames_dropped += dropped.len() as u64);
        for au in dropped {
            recycle_au(sh, au);
        }
    }
}

fn recycle_au(sh: &Shared, au: Vec<u8>) {
    let mut p = sh.au_pool.lock();
    if p.len() < AU_POOL_MAX {
        p.push(au);
    }
}

// ---------------------------------------------------------------- decodificação

/// Estado do decodificador: OpenH264 + validação de sequência + reaproveitamento de buffers.
pub struct H264Decoder {
    dec: Option<openh264::decoder::Decoder>,
    config: Option<Arc<VideoConfig>>,
    opts: VideoOptions,
    last_seq: Option<u32>,
    need_key: bool,
    pool: Vec<Arc<VideoFrame>>,
}

/// Resultado de [`H264Decoder::push`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecodeOutcome {
    /// Decodificou (e, se pedido, montou o quadro).
    Decoded,
    /// O decodificador precisa de mais dados (ainda sem imagem).
    NoPicture,
    /// Descartado esperando quadro-chave.
    Skipped,
    /// Buraco na sequência: descartado, pedir quadro-chave.
    Gap,
    /// Erro de decodificação: pedir quadro-chave.
    Error,
}

impl H264Decoder {
    pub fn new(opts: VideoOptions) -> Self {
        Self { dec: None, config: None, opts, last_seq: None, need_key: true, pool: Vec::new() }
    }

    fn make_decoder() -> Option<openh264::decoder::Decoder> {
        use openh264::decoder::{Decoder, DecoderConfig};
        match Decoder::with_api_config(openh264::OpenH264API::from_source(), DecoderConfig::new()) {
            Ok(d) => Some(d),
            Err(e) => {
                log::error!("vídeo: falha ao criar o decodificador H.264: {e}");
                None
            }
        }
    }

    /// Novo `VIDEO_CONFIG`: recria o decodificador e alimenta o SPS/PPS.
    pub fn configure(&mut self, c: Arc<VideoConfig>) {
        self.last_seq = None;
        self.need_key = true;
        self.dec = None;
        if c.codec == VIDEO_CODEC_H264 && self.opts.decode {
            self.dec = Self::make_decoder();
            if let (Some(d), false) = (self.dec.as_mut(), c.sps_pps.is_empty()) {
                if let Err(e) = d.decode(&c.sps_pps) {
                    log::warn!("vídeo: SPS/PPS recusado: {e}");
                }
            }
        }
        self.config = Some(c);
    }

    /// Canal novo: revalida a sequência a partir do próximo quadro-chave.
    pub fn reset_sequence(&mut self) {
        self.last_seq = None;
        self.need_key = true;
    }

    fn rotation_mirror(&self) -> (Rotation, bool) {
        let (rot, m) = self.config.as_ref().map(|c| (Rotation::from_degrees(c.rotation), c.mirror)).unwrap_or_default();
        let rot = if self.opts.apply_rotation { rot } else { Rotation::R0 };
        let mirror = match self.opts.mirror {
            MirrorMode::Auto => m,
            MirrorMode::Always => true,
            MirrorMode::Never => false,
        };
        (rot, mirror)
    }

    #[cfg(test)]
    fn acquire(&mut self) -> Arc<VideoFrame> {
        take_free(&mut self.pool)
    }

    /// Devolve um quadro ao pool (quando todos os consumidores o soltarem, é reaproveitado).
    pub fn recycle(&mut self, f: Arc<VideoFrame>) {
        if self.pool.len() < POOL_MAX {
            self.pool.push(f);
        }
    }

    /// Decodifica uma unidade de acesso. Com `want_picture`, monta o quadro de saída (rotação
    /// e espelho aplicados) em `out`; sem, só avança o estado do decodificador (quadro que
    /// será substituído por um mais novo já na fila).
    pub fn push(&mut self, seq: u32, key: bool, au: &[u8], want_picture: bool, out: &mut Option<Arc<VideoFrame>>) -> DecodeOutcome {
        if let Some(last) = self.last_seq {
            if seq != last.wrapping_add(1) && !key {
                self.last_seq = Some(seq);
                self.need_key = true;
                return DecodeOutcome::Gap;
            }
        }
        self.last_seq = Some(seq);
        if self.need_key && !key {
            return DecodeOutcome::Skipped;
        }
        if self.dec.is_none() {
            // sem VIDEO_CONFIG (ou depois de um erro): o quadro-chave traz o SPS/PPS
            if !self.opts.decode || self.config.as_ref().is_some_and(|c| c.codec != VIDEO_CODEC_H264) {
                self.need_key = false;
                return DecodeOutcome::Skipped;
            }
            self.dec = Self::make_decoder();
        }
        let (rot, mirror) = self.rotation_mirror();
        let Some(dec) = self.dec.as_mut() else { return DecodeOutcome::Error };
        match dec.decode(au) {
            Ok(Some(yuv)) => {
                self.need_key = false;
                if want_picture {
                    use openh264::formats::YUVSource;
                    let (w, h) = yuv.dimensions();
                    let strides = yuv.strides();
                    let mut frame = take_free(&mut self.pool);
                    let f = Arc::get_mut(&mut frame).expect("buffer exclusivo");
                    f.fill_from_i420((yuv.y(), yuv.u(), yuv.v()), strides, w, h, rot, mirror);
                    f.seq = seq;
                    f.keyframe = key;
                    *out = Some(frame);
                }
                DecodeOutcome::Decoded
            }
            Ok(None) => {
                self.need_key = false;
                DecodeOutcome::NoPicture
            }
            Err(e) => {
                log::debug!("vídeo: erro de decodificação no quadro {seq}: {e}");
                self.need_key = true;
                // estado interno pode estar corrompido: recria no próximo quadro-chave
                self.dec = None;
                if let Some(c) = self.config.clone() {
                    self.configure(c);
                }
                DecodeOutcome::Error
            }
        }
    }
}

/// Um buffer do pool que ninguém mais segura (ou um novo).
fn take_free(pool: &mut Vec<Arc<VideoFrame>>) -> Arc<VideoFrame> {
    match pool.iter_mut().position(|a| Arc::get_mut(a).is_some()) {
        Some(i) => pool.swap_remove(i),
        None => Arc::new(VideoFrame::default()),
    }
}

fn decode_loop(sh: &Shared, opts: VideoOptions) {
    let mut dec = H264Decoder::new(opts);
    let mut batch: Vec<Item> = Vec::with_capacity(16);
    let mut was_paused = false;
    while !sh.stop.load(Relaxed) {
        {
            let mut q = sh.queue.lock();
            if q.items.is_empty() {
                sh.queue_cv.wait_for(&mut q, Duration::from_millis(250));
            }
            q.drain_into(&mut batch);
        }
        if batch.is_empty() {
            continue;
        }
        // atraso: se há mais quadros que o limite, pula para o quadro-chave mais recente
        // (configs e resets anteriores ainda valem e são aplicados)
        let n_frames = batch.iter().filter(|i| matches!(i, Item::Frame { .. })).count();
        let mut skip_until = None;
        if n_frames > MAX_BACKLOG {
            match batch.iter().rposition(|i| matches!(i, Item::Frame { key: true, .. })) {
                Some(k) => skip_until = Some(k),
                None => {
                    // sem quadro-chave à vista: descarta tudo e pede um
                    skip_until = Some(batch.len());
                    dec.need_key = true;
                    if sh.keyframe.request() {
                        sh.hub.stats.with(|s| s.keyframe_requests += 1);
                    }
                }
            }
        }
        let last_frame = batch.iter().rposition(|i| matches!(i, Item::Frame { .. }));
        for (idx, it) in batch.drain(..).enumerate() {
            match it {
                Item::Config(c) => dec.configure(c),
                Item::Reset => dec.reset_sequence(),
                Item::Frame { seq, ts, key, au } => {
                    let paused = opts.decode && !sh.hub.decode_enabled();
                    if paused {
                        // ninguém vendo: não decodifica; ao voltar, recomeça de um quadro-chave
                        was_paused = true;
                        dec.need_key = true;
                        dec.last_seq = Some(seq);
                        recycle_au(sh, au);
                        continue;
                    }
                    if was_paused {
                        was_paused = false;
                        if !key && sh.keyframe.request() {
                            sh.hub.stats.with(|s| s.keyframe_requests += 1);
                        }
                    }
                    if skip_until.is_some_and(|k| idx < k) {
                        sh.hub.stats.with(|s| s.frames_dropped += 1);
                        // a sequência continua contando a partir do descartado
                        dec.last_seq = Some(seq);
                        recycle_au(sh, au);
                        continue;
                    }
                    let want = opts.decode && Some(idx) == last_frame;
                    let t0 = Instant::now();
                    let mut out = None;
                    let r = dec.push(seq, key, &au, want, &mut out);
                    recycle_au(sh, au);
                    match r {
                        DecodeOutcome::Decoded | DecodeOutcome::NoPicture => {
                            if opts.decode {
                                sh.hub.stats.on_decoded(t0.elapsed().as_secs_f32() * 1000.0);
                            }
                        }
                        DecodeOutcome::Skipped => {
                            if opts.decode {
                                sh.hub.stats.with(|s| s.frames_dropped += 1);
                            }
                        }
                        DecodeOutcome::Gap | DecodeOutcome::Error => {
                            sh.hub.stats.with(|s| {
                                if r == DecodeOutcome::Gap {
                                    s.seq_gaps += 1;
                                    s.frames_dropped += 1;
                                } else {
                                    s.decode_errors += 1;
                                }
                            });
                            if sh.keyframe.request() {
                                sh.hub.stats.with(|s| s.keyframe_requests += 1);
                            }
                        }
                    }
                    if let Some(mut frame) = out {
                        let f = Arc::get_mut(&mut frame).expect("buffer exclusivo");
                        let now = now_us();
                        f.capture_ts_us = ts;
                        f.ready_pc_us = now;
                        match sh.clock.estimate() {
                            Some(c) => {
                                let cap = c.phone_to_pc_us(ts);
                                f.capture_pc_us = Some(cap);
                                f.latency_ms = Some(now.saturating_sub(cap) as f32 / 1000.0);
                            }
                            None => {
                                f.capture_pc_us = None;
                                f.latency_ms = None;
                            }
                        }
                        let frame = sh.hub.publish(frame);
                        dec.recycle(frame);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg_item(w: u16) -> Item {
        Item::Config(Arc::new(VideoConfig { codec: VIDEO_CODEC_H264, width: w, height: 240, rotation: 0, mirror: false, fps: 30, sps_pps: vec![] }))
    }

    fn frame_item(seq: u32, size: usize) -> Item {
        Item::Frame { seq, ts: 0, key: false, au: vec![0; size] }
    }

    #[test]
    fn queue_overflow_drops_only_frames() {
        let mut q = DecodeQueue::default();
        let mut dropped = Vec::new();
        q.push(Item::Reset, &mut dropped);
        q.push(cfg_item(320), &mut dropped);
        for seq in 0..1000 {
            q.push(frame_item(seq, 10), &mut dropped);
        }
        assert!(q.items.len() <= QUEUE_MAX_ITEMS);
        assert_eq!(dropped.len(), 1000 + 2 - QUEUE_MAX_ITEMS);
        assert!(matches!(q.items[0], Item::Reset), "reset pendente preservado");
        assert!(matches!(&q.items[1], Item::Config(c) if c.width == 320), "config pendente preservada");
        // os quadros que ficaram são os mais novos
        assert!(matches!(q.items.back(), Some(Item::Frame { seq: 999, .. })));

        // teto por bytes
        let mut q = DecodeQueue::default();
        let mut dropped = Vec::new();
        q.push(cfg_item(640), &mut dropped);
        for seq in 0..100 {
            q.push(frame_item(seq, 1024 * 1024), &mut dropped);
        }
        assert!(q.bytes <= QUEUE_MAX_BYTES);
        assert_eq!(q.bytes, (q.items.len() - 1) * 1024 * 1024);
        assert!(matches!(q.items[0], Item::Config(_)));
        let mut out = Vec::new();
        q.drain_into(&mut out);
        assert_eq!(q.bytes, 0);

        // só configs/resets (par hostil): fica o último de cada tipo
        let mut q = DecodeQueue::default();
        for i in 0..1000u16 {
            q.push(cfg_item(i), &mut dropped);
            q.push(Item::Reset, &mut dropped);
        }
        assert!(q.items.len() <= QUEUE_MAX_ITEMS);
        assert!(q.items.iter().any(|i| matches!(i, Item::Config(c) if c.width == 999)));
    }

    #[test]
    fn connect_gives_up_quickly_on_stop() {
        // endereço não roteável: o connect ficaria pendurado até o prazo inteiro
        let addr: SocketAddr = "10.255.255.1:48652".parse().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let s2 = stop.clone();
        let t0 = Instant::now();
        let h = thread::spawn(move || connect(&addr, &s2));
        thread::sleep(Duration::from_millis(100));
        stop.store(true, Relaxed);
        let r = h.join().unwrap();
        assert!(r.is_err());
        assert!(t0.elapsed() < Duration::from_millis(1500), "{:?}", t0.elapsed());
    }

    #[test]
    fn keyframe_requests_are_rate_limited() {
        let n = Arc::new(AtomicU64::new(0));
        let n2 = n.clone();
        let k = KeyframeRequester::new(move || {
            n2.fetch_add(1, Relaxed);
            true
        });
        assert!(k.request());
        assert!(!k.request());
        assert!(!k.request());
        assert_eq!(n.load(Relaxed), 1);
        *k.last.lock() = Some(Instant::now() - KEYFRAME_MIN_INTERVAL - Duration::from_millis(1));
        assert!(k.request());
        assert_eq!(n.load(Relaxed), 2);
    }

    #[test]
    fn hub_delivers_to_many_without_copies_and_recycles() {
        let hub = VideoHub::new();
        let seen = Arc::new(AtomicU64::new(0));
        let s2 = seen.clone();
        let id = hub.subscribe(move |f| {
            assert!(f.width == 4);
            s2.fetch_add(1, Relaxed);
        });
        let mut f = VideoFrame::default();
        f.fill_from_i420((&[0; 16], &[0; 4], &[0; 4]), (4, 2, 2), 4, 4, Rotation::R0, false);
        let a = hub.publish(Arc::new(f));
        let mut last = 0;
        let b = hub.latest_if_newer(&mut last).unwrap();
        assert!(Arc::ptr_eq(&a, &b), "consumidores dividem o mesmo buffer");
        assert!(hub.latest_if_newer(&mut last).is_none());
        assert_eq!(seen.load(Relaxed), 1);
        hub.unsubscribe(id);
        // o slot ainda segura o quadro: não pode ser reaproveitado
        let mut dec = H264Decoder::new(VideoOptions::default());
        drop(b);
        dec.recycle(a);
        let busy = dec.acquire();
        assert!(!Arc::ptr_eq(&busy, &hub.latest().unwrap()));
        dec.recycle(busy);
        hub.clear();
        let reused = dec.acquire();
        assert_eq!(reused.width, 4, "buffer antigo reaproveitado depois que todos soltaram");
        assert!(hub.wait_newer(&mut last, Duration::from_millis(10)).is_none());
    }

    #[test]
    fn decoder_sequence_rules() {
        let mut d = H264Decoder::new(VideoOptions { decode: false, ..Default::default() });
        let mut out = None;
        // sem quadro-chave: descarta
        assert_eq!(d.push(1, false, &[0, 0, 0, 1, 0x41], false, &mut out), DecodeOutcome::Skipped);
        assert_eq!(d.push(2, true, &[0, 0, 0, 1, 0x65], false, &mut out), DecodeOutcome::Skipped);
        assert!(!d.need_key);
        // buraco num quadro não-chave
        assert_eq!(d.push(4, false, &[0, 0, 0, 1, 0x41], false, &mut out), DecodeOutcome::Gap);
        assert_eq!(d.push(5, false, &[0, 0, 0, 1, 0x41], false, &mut out), DecodeOutcome::Skipped);
        // buraco seguido de quadro-chave é normal (o celular descartou até o quadro-chave)
        assert_eq!(d.push(9, true, &[0, 0, 0, 1, 0x65], false, &mut out), DecodeOutcome::Skipped);
        assert!(!d.need_key);
    }

    #[test]
    fn garbage_bitstream_does_not_panic() {
        let mut d = H264Decoder::new(VideoOptions::default());
        let mut out = None;
        let mut x = 0x1234_5678u32;
        for seq in 0..50u32 {
            let mut au = vec![0, 0, 0, 1, 0x65];
            for _ in 0..200 {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                au.push(x as u8);
            }
            let _ = d.push(seq, true, &au, true, &mut out);
        }
    }

    #[test]
    fn backoff_after_rejection_is_at_least_2s() {
        assert_eq!(next_backoff(Duration::ZERO, true), BACKOFF_MIN);
        let b = next_backoff(Duration::ZERO, false);
        assert_eq!(b, BACKOFF_REJECTED);
        assert_eq!(next_backoff(b, false), Duration::from_secs(4));
        assert_eq!(next_backoff(Duration::from_secs(8), false), BACKOFF_MAX);
        assert_eq!(next_backoff(BACKOFF_MAX, true), BACKOFF_MIN);
    }

    #[test]
    fn stream_info_rotation() {
        let c = VideoConfig { codec: 1, width: 1280, height: 720, rotation: 90, mirror: false, fps: 30, sps_pps: vec![] };
        let i = VideoStreamInfo::from_config(&c);
        assert_eq!((i.width, i.height), (720, 1280));
    }
}
