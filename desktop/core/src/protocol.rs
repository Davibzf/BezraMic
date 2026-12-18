//! Protocolo Bezra Mic v1 (espelhado byte a byte em `android/.../net/Protocol.kt`).
//!
//! Todos os inteiros são little-endian. Especificação completa em `docs/PROTOCOL.md`.
//!
//! * Controle: TCP, quadros `[u32 len][u8 tipo][payload]` (len = 1 + payload).
//! * Áudio: UDP (Wi-Fi) `[u32 sessão][corpo de áudio]` ou TCP tipo `AUDIO` (USB / fallback).
//! * Descoberta: UDP broadcast na porta [`DISCOVERY_PORT`].

use std::io::{self, Read, Write};

pub const PROTO_VERSION: u16 = 1;
pub const TCP_PORT: u16 = 48650;
pub const DISCOVERY_PORT: u16 = 48651;
pub const MAX_FRAME: usize = 64 * 1024;
/// Canal de vídeo (TCP, celular escuta) — desde 1.3.0.
pub const VIDEO_PORT: u16 = 48652;
/// Maior quadro aceito no canal de vídeo (`len` do enquadramento).
pub const MAX_VIDEO_FRAME: usize = 4 * 1024 * 1024;
/// Início do canal de vídeo: `"BZV1" ‖ u32 sessão ‖ [32] mac_v`.
pub const VIDEO_MAGIC: &[u8; 4] = b"BZV1";
pub const VIDEO_HELLO_LEN: usize = 4 + 4 + MAC_LEN;
/// Limites do MEDIA_CAPS (o celular nunca manda mais que isso; acima é recusado).
pub const MAX_CAMERAS: usize = 16;
pub const MAX_SIZES: usize = 12;
/// Maior lado aceito em `VIDEO_CONFIG`/`MEDIA_SET` (o OpenH264 vai até 3840×2160).
pub const MAX_VIDEO_DIM: u16 = 4096;

pub const NONCE_LEN: usize = 16;
pub const MAC_LEN: usize = 32;
pub const DEVICE_ID_LEN: usize = 8;

pub const DISCOVER_QUERY: &[u8; 4] = b"BZD?";
pub const DISCOVER_REPLY: &[u8; 4] = b"BZD!";
pub const PUNCH_MAGIC: &[u8; 4] = b"BZP1";

pub mod msg {
    pub const HELLO: u8 = 0x01;
    pub const AUTH: u8 = 0x02;
    pub const AUTH_OK: u8 = 0x03;
    pub const AUTH_FAIL: u8 = 0x04;
    pub const AUDIO: u8 = 0x10;
    pub const PING: u8 = 0x20;
    pub const PONG: u8 = 0x21;
    pub const STATE: u8 = 0x30;
    pub const SET_MUTE: u8 = 0x31;
    /// Aviso do celular para o PC: `u8 nível (0 ok/limpa, 1 atenção, 2 erro)`, `str8 texto`.
    pub const NOTICE: u8 = 0x32;
    pub const BYE: u8 = 0x3F;
    // ---- câmera / webcam (desde 1.3.0); só enviados a um celular com `CAP_VIDEO`
    /// PC → cel: vazio, pede `MEDIA_CAPS`.
    pub const MEDIA_QUERY: u8 = 0x40;
    /// cel → PC: câmeras e tamanhos disponíveis.
    pub const MEDIA_CAPS: u8 = 0x41;
    /// PC → cel: o que transmitir (áudio, vídeo, câmera, tamanho, fps, bitrate, lanterna).
    pub const MEDIA_SET: u8 = 0x42;
    /// cel → PC: estado da câmera (resposta a todo `MEDIA_SET` e a cada mudança).
    pub const VIDEO_STATUS: u8 = 0x43;
    /// PC → cel: vazio, pede um quadro-chave.
    pub const KEYFRAME: u8 = 0x44;
    /// PC → cel: `u64 t_pc` (µs).
    pub const CLOCK: u8 = 0x45;
    /// cel → PC: `u64 t_pc` (eco), `u64 t_cel` (µs, relógio dos `ts_captura`).
    pub const CLOCK_REPLY: u8 = 0x46;
}

/// Tipos de quadro do canal de vídeo (TCP 48652; só o celular escreve).
pub mod vmsg {
    pub const VIDEO_CONFIG: u8 = 0x50;
    pub const VIDEO_FRAME: u8 = 0x51;
}

/// Bits de `HELLO.flags`.
pub mod hello_flags {
    /// O celular tem câmera e entende as mensagens de mídia (desde 1.3.0).
    pub const CAP_VIDEO: u16 = 1 << 0;
    /// O celular implementa o transporte protegido v2 (cifrado; ver `security` e
    /// `docs/TRANSPORTE-CIFRADO.md`). Reservado: nenhum app publicado anuncia ainda.
    pub const CAP_SECURE: u16 = 1 << 1;
    /// O celular só aceita o transporte protegido: um PC sem v2 deve recusar, nunca seguir em claro.
    pub const REQUIRE_SECURE: u16 = 1 << 2;
}

/// Bits do `flags` da resposta de descoberta.
pub mod discovery_flags {
    pub const BUSY: u8 = 1 << 0;
    pub const CAP_VIDEO: u8 = 1 << 1;
}

/// Bits de `MEDIA_SET.mídia`.
pub mod media_bits {
    pub const AUDIO: u8 = 1 << 0;
    pub const VIDEO: u8 = 1 << 1;
}

/// Codec em `VIDEO_CONFIG`.
pub const VIDEO_CODEC_H264: u8 = 1;

/// Motivo no BYE enviado pelo celular.
pub mod bye {
    pub const NORMAL: u8 = 0;
    /// O usuário parou a transmissão no celular.
    pub const STOPPED: u8 = 1;
    /// O celular não conseguiu abrir o microfone.
    pub const MIC_ERROR: u8 = 2;
}

pub mod audio_flags {
    /// Quadro principal é silêncio (sem payload).
    pub const SILENT: u8 = 1 << 0;
    /// Pacote carrega também o quadro anterior (redundância contra perda no Wi-Fi).
    pub const HAS_PREV: u8 = 1 << 1;
    /// Quadro anterior redundante é silêncio (sem payload).
    pub const PREV_SILENT: u8 = 1 << 2;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Transport {
    Udp = 0,
    Tcp = 1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Codec {
    Pcm16 = 0,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailReason {
    BadPin,
    LockedOut,
    Busy,
    Version,
    Unknown(u8),
}

impl FailReason {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::BadPin,
            2 => Self::LockedOut,
            3 => Self::Busy,
            4 => Self::Version,
            x => Self::Unknown(x),
        }
    }
    pub fn to_u8(self) -> u8 {
        match self {
            Self::BadPin => 1,
            Self::LockedOut => 2,
            Self::Busy => 3,
            Self::Version => 4,
            Self::Unknown(x) => x,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hello {
    pub version: u16,
    pub flags: u16,
    pub device_id: [u8; DEVICE_ID_LEN],
    pub nonce: [u8; NONCE_LEN],
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Auth {
    pub version: u16,
    pub nonce: [u8; NONCE_LEN],
    pub mac: [u8; MAC_LEN],
    pub transport: Transport,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthOk {
    pub mac: [u8; MAC_LEN],
    pub session_id: u32,
    pub sample_rate: u32,
    pub channels: u8,
    pub frame_samples: u16,
    pub codec: Codec,
    pub flags: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PhoneState {
    pub muted: bool,
    /// 0–100, ou 255 quando desconhecido.
    pub battery: u8,
    pub source: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    Hello(Hello),
    Auth(Auth),
    AuthOk(AuthOk),
    AuthFail { reason: FailReason, retry_after_ms: u32 },
    Audio(Vec<u8>),
    Ping(u64),
    Pong(u64),
    State(PhoneState),
    SetMute(bool),
    Notice { level: u8, text: String },
    Bye(u8),
    MediaQuery,
    MediaCaps(MediaCaps),
    MediaSet(MediaSet),
    VideoStatus(VideoStatus),
    Keyframe,
    Clock(u64),
    ClockReply { t_pc: u64, t_cel: u64 },
    Unknown(u8),
}

// ---------------------------------------------------------------- mídia (câmera)

/// Lado da câmera no celular.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CameraFacing {
    Front,
    Back,
    External,
    Unknown(u8),
}

impl CameraFacing {
    pub fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::Front,
            1 => Self::Back,
            2 => Self::External,
            x => Self::Unknown(x),
        }
    }
    pub fn to_u8(self) -> u8 {
        match self {
            Self::Front => 0,
            Self::Back => 1,
            Self::External => 2,
            Self::Unknown(x) => x,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CameraSize {
    pub width: u16,
    pub height: u16,
    pub max_fps: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CameraInfo {
    /// Identificador opaco do celular — devolvido como veio no `MEDIA_SET` (não exibir sem
    /// passar por [`sanitize_text`]).
    pub id: String,
    pub facing: CameraFacing,
    /// Rótulo para exibir (já limpo por [`sanitize_text`] na decodificação).
    pub label: String,
    pub torch: bool,
    pub sizes: Vec<CameraSize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MediaCaps {
    /// bit0: permissão de câmera concedida.
    pub permission: bool,
    /// bit1: vídeo disponível agora.
    pub available: bool,
    pub cameras: Vec<CameraInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaSet {
    pub audio: bool,
    pub video: bool,
    pub camera_id: String,
    pub width: u16,
    pub height: u16,
    pub fps: u8,
    /// 0 = automático.
    pub kbps: u16,
    pub torch: bool,
}

/// Estado da câmera em `VIDEO_STATUS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoState {
    Off,
    Starting,
    Streaming,
    Error,
    Unknown(u8),
}

impl VideoState {
    pub fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::Off,
            1 => Self::Starting,
            2 => Self::Streaming,
            3 => Self::Error,
            x => Self::Unknown(x),
        }
    }
    pub fn to_u8(self) -> u8 {
        match self {
            Self::Off => 0,
            Self::Starting => 1,
            Self::Streaming => 2,
            Self::Error => 3,
            Self::Unknown(x) => x,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoStatus {
    pub state: VideoState,
    pub camera_id: String,
    pub width: u16,
    pub height: u16,
    pub fps: u8,
    /// Já limpo por [`sanitize_text`].
    pub message: String,
}

#[derive(Debug, thiserror::Error)]
pub enum ProtoError {
    #[error("E/S: {0}")]
    Io(#[from] io::Error),
    #[error("quadro malformado")]
    Malformed,
    #[error("quadro grande demais ({0} bytes)")]
    TooLarge(usize),
}

// ---------------------------------------------------------------- codificação

struct W(Vec<u8>);
impl W {
    fn new(kind: u8) -> Self {
        let mut v = Vec::with_capacity(64);
        v.extend_from_slice(&[0, 0, 0, 0, kind]);
        W(v)
    }
    fn u8(&mut self, x: u8) -> &mut Self {
        self.0.push(x);
        self
    }
    fn u16(&mut self, x: u16) -> &mut Self {
        self.0.extend_from_slice(&x.to_le_bytes());
        self
    }
    fn u32(&mut self, x: u32) -> &mut Self {
        self.0.extend_from_slice(&x.to_le_bytes());
        self
    }
    fn u64(&mut self, x: u64) -> &mut Self {
        self.0.extend_from_slice(&x.to_le_bytes());
        self
    }
    fn bytes(&mut self, b: &[u8]) -> &mut Self {
        self.0.extend_from_slice(b);
        self
    }
    fn str8(&mut self, s: &str) -> &mut Self {
        let b = truncate_utf8(s, 255);
        self.u8(b.len() as u8).bytes(b)
    }
    fn finish(mut self) -> Vec<u8> {
        let len = (self.0.len() - 4) as u32;
        self.0[..4].copy_from_slice(&len.to_le_bytes());
        self.0
    }
}

fn truncate_utf8(s: &str, max: usize) -> &[u8] {
    if s.len() <= max {
        return s.as_bytes();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s.as_bytes()[..end]
}

impl Message {
    /// Serializa o quadro completo (incluindo o prefixo de tamanho).
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Message::Hello(h) => {
                let mut w = W::new(msg::HELLO);
                w.u16(h.version).u16(h.flags).bytes(&h.device_id).bytes(&h.nonce).str8(&h.name);
                w.finish()
            }
            Message::Auth(a) => {
                let mut w = W::new(msg::AUTH);
                w.u16(a.version).bytes(&a.nonce).bytes(&a.mac).u8(a.transport as u8).str8(&a.name);
                w.finish()
            }
            Message::AuthOk(o) => {
                let mut w = W::new(msg::AUTH_OK);
                w.bytes(&o.mac)
                    .u32(o.session_id)
                    .u32(o.sample_rate)
                    .u8(o.channels)
                    .u16(o.frame_samples)
                    .u8(o.codec as u8)
                    .u8(o.flags);
                w.finish()
            }
            Message::AuthFail { reason, retry_after_ms } => {
                let mut w = W::new(msg::AUTH_FAIL);
                w.u8(reason.to_u8()).u32(*retry_after_ms);
                w.finish()
            }
            Message::Audio(body) => {
                let mut w = W::new(msg::AUDIO);
                w.bytes(body);
                w.finish()
            }
            Message::Ping(t) => {
                let mut w = W::new(msg::PING);
                w.u64(*t);
                w.finish()
            }
            Message::Pong(t) => {
                let mut w = W::new(msg::PONG);
                w.u64(*t);
                w.finish()
            }
            Message::State(s) => {
                let mut w = W::new(msg::STATE);
                w.u8(s.muted as u8).u8(s.battery).u8(s.source);
                w.finish()
            }
            Message::SetMute(m) => {
                let mut w = W::new(msg::SET_MUTE);
                w.u8(*m as u8);
                w.finish()
            }
            Message::Notice { level, text } => {
                let mut w = W::new(msg::NOTICE);
                w.u8(*level).str8(text);
                w.finish()
            }
            Message::Bye(r) => {
                let mut w = W::new(msg::BYE);
                w.u8(*r);
                w.finish()
            }
            Message::MediaQuery => W::new(msg::MEDIA_QUERY).finish(),
            Message::MediaCaps(c) => {
                let mut w = W::new(msg::MEDIA_CAPS);
                w.u8(c.permission as u8 | (c.available as u8) << 1);
                let cams = &c.cameras[..c.cameras.len().min(MAX_CAMERAS)];
                w.u8(cams.len() as u8);
                for cam in cams {
                    w.str8(&cam.id).u8(cam.facing.to_u8()).str8(&cam.label).u8(cam.torch as u8);
                    let sizes = &cam.sizes[..cam.sizes.len().min(MAX_SIZES)];
                    w.u8(sizes.len() as u8);
                    for sz in sizes {
                        w.u16(sz.width).u16(sz.height).u8(sz.max_fps);
                    }
                }
                w.finish()
            }
            Message::MediaSet(m) => {
                let mut w = W::new(msg::MEDIA_SET);
                let media = if m.audio { media_bits::AUDIO } else { 0 } | if m.video { media_bits::VIDEO } else { 0 };
                w.u8(media).str8(&m.camera_id).u16(m.width).u16(m.height).u8(m.fps).u16(m.kbps).u8(m.torch as u8);
                w.finish()
            }
            Message::VideoStatus(v) => {
                let mut w = W::new(msg::VIDEO_STATUS);
                w.u8(v.state.to_u8()).str8(&v.camera_id).u16(v.width).u16(v.height).u8(v.fps).str8(&v.message);
                w.finish()
            }
            Message::Keyframe => W::new(msg::KEYFRAME).finish(),
            Message::Clock(t) => {
                let mut w = W::new(msg::CLOCK);
                w.u64(*t);
                w.finish()
            }
            Message::ClockReply { t_pc, t_cel } => {
                let mut w = W::new(msg::CLOCK_REPLY);
                w.u64(*t_pc).u64(*t_cel);
                w.finish()
            }
            Message::Unknown(k) => W::new(*k).finish(),
        }
    }

    /// Decodifica `[u8 tipo][payload]` (sem o prefixo de tamanho).
    pub fn decode(frame: &[u8]) -> Result<Message, ProtoError> {
        let (&kind, p) = frame.split_first().ok_or(ProtoError::Malformed)?;
        let mut r = R(p);
        let m = match kind {
            msg::HELLO => Message::Hello(Hello {
                version: r.u16()?,
                flags: r.u16()?,
                device_id: r.arr()?,
                nonce: r.arr()?,
                name: r.str8()?,
            }),
            msg::AUTH => Message::Auth(Auth {
                version: r.u16()?,
                nonce: r.arr()?,
                mac: r.arr()?,
                transport: if r.u8()? == 1 { Transport::Tcp } else { Transport::Udp },
                name: r.str8()?,
            }),
            msg::AUTH_OK => Message::AuthOk(AuthOk {
                mac: r.arr()?,
                session_id: r.u32()?,
                sample_rate: r.u32()?,
                channels: r.u8()?,
                frame_samples: r.u16()?,
                codec: match r.u8()? {
                    0 => Codec::Pcm16,
                    _ => return Err(ProtoError::Malformed),
                },
                flags: r.u8()?,
            }),
            msg::AUTH_FAIL => Message::AuthFail {
                reason: FailReason::from_u8(r.u8()?),
                retry_after_ms: r.u32()?,
            },
            msg::AUDIO => Message::Audio(p.to_vec()),
            msg::PING => Message::Ping(r.u64()?),
            msg::PONG => Message::Pong(r.u64()?),
            msg::STATE => Message::State(PhoneState {
                muted: r.u8()? != 0,
                battery: r.u8()?,
                source: r.u8()?,
            }),
            msg::SET_MUTE => Message::SetMute(r.u8()? != 0),
            msg::NOTICE => Message::Notice { level: r.u8()?, text: r.str8()? },
            msg::BYE => Message::Bye(r.u8().unwrap_or(0)),
            msg::MEDIA_QUERY => Message::MediaQuery,
            msg::MEDIA_CAPS => Message::MediaCaps(decode_media_caps(&mut r)?),
            msg::MEDIA_SET => {
                let media = r.u8()?;
                Message::MediaSet(MediaSet {
                    audio: media & media_bits::AUDIO != 0,
                    video: media & media_bits::VIDEO != 0,
                    camera_id: r.str8()?,
                    width: r.u16()?,
                    height: r.u16()?,
                    fps: r.u8()?,
                    kbps: r.u16()?,
                    torch: r.u8()? & 1 != 0,
                })
            }
            msg::VIDEO_STATUS => Message::VideoStatus(VideoStatus {
                state: VideoState::from_u8(r.u8()?),
                camera_id: r.str8()?,
                width: r.u16()?,
                height: r.u16()?,
                fps: r.u8()?,
                message: sanitize_text(&r.str8()?),
            }),
            msg::KEYFRAME => Message::Keyframe,
            msg::CLOCK => Message::Clock(r.u64()?),
            msg::CLOCK_REPLY => Message::ClockReply { t_pc: r.u64()?, t_cel: r.u64()? },
            k => Message::Unknown(k),
        };
        Ok(m)
    }
}

/// `MEDIA_CAPS` com limites estritos: mais de [`MAX_CAMERAS`] câmeras ou [`MAX_SIZES`]
/// tamanhos por câmera é quadro malformado (nada é alocado além do que o quadro de 64 KiB cabe).
fn decode_media_caps(r: &mut R<'_>) -> Result<MediaCaps, ProtoError> {
    let flags = r.u8()?;
    let n = usize::from(r.u8()?);
    if n > MAX_CAMERAS {
        return Err(ProtoError::Malformed);
    }
    let mut cameras = Vec::with_capacity(n);
    for _ in 0..n {
        let id = r.str8()?;
        let facing = CameraFacing::from_u8(r.u8()?);
        let label = sanitize_text(&r.str8()?);
        let torch = r.u8()? & 1 != 0;
        let ns = usize::from(r.u8()?);
        if ns > MAX_SIZES {
            return Err(ProtoError::Malformed);
        }
        let mut sizes = Vec::with_capacity(ns);
        for _ in 0..ns {
            sizes.push(CameraSize { width: r.u16()?, height: r.u16()?, max_fps: r.u8()? });
        }
        cameras.push(CameraInfo { id, facing, label, torch, sizes });
    }
    Ok(MediaCaps { permission: flags & 1 != 0, available: flags & 2 != 0, cameras })
}

/// Leitor de campos com verificação de limites: nunca entra em pânico com entrada
/// truncada ou maliciosa — devolve [`ProtoError::Malformed`].
pub struct R<'a>(pub &'a [u8]);
impl<'a> R<'a> {
    pub fn take(&mut self, n: usize) -> Result<&'a [u8], ProtoError> {
        let (a, b) = self.0.split_at_checked(n).ok_or(ProtoError::Malformed)?;
        self.0 = b;
        Ok(a)
    }
    pub fn u8(&mut self) -> Result<u8, ProtoError> {
        Ok(u8::from_le_bytes(self.arr()?))
    }
    pub fn u16(&mut self) -> Result<u16, ProtoError> {
        Ok(u16::from_le_bytes(self.arr()?))
    }
    pub fn u32(&mut self) -> Result<u32, ProtoError> {
        Ok(u32::from_le_bytes(self.arr()?))
    }
    pub fn u64(&mut self) -> Result<u64, ProtoError> {
        Ok(u64::from_le_bytes(self.arr()?))
    }
    pub fn arr<const N: usize>(&mut self) -> Result<[u8; N], ProtoError> {
        let (a, b) = self.0.split_first_chunk::<N>().ok_or(ProtoError::Malformed)?;
        self.0 = b;
        Ok(*a)
    }
    pub fn str8(&mut self) -> Result<String, ProtoError> {
        let n = usize::from(self.u8()?);
        Ok(String::from_utf8_lossy(self.take(n)?).into_owned())
    }
    pub fn rest(&self) -> &'a [u8] {
        self.0
    }
}

/// Limpa texto vindo da rede antes de exibir ou registrar em log: remove caracteres de
/// controle (quebras de linha forjadas no log, sequências de terminal) e marcas de
/// direção bidirecional (U+202A–U+202E, U+2066–U+2069), que permitem disfarçar nomes
/// ("Celular do Davi" lido de trás para frente).
pub fn sanitize_text(s: &str) -> String {
    s.chars()
        .filter(|&c| !c.is_control() && !matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}'))
        .collect::<String>()
        .trim()
        .to_string()
}

/// Lê um quadro TCP completo para `buf` (reaproveitado entre chamadas, sem alocação
/// no caminho quente) e devolve a fatia `[tipo][payload]`.
pub fn read_frame<'b, Rd: Read>(rd: &mut Rd, buf: &'b mut Vec<u8>) -> Result<&'b [u8], ProtoError> {
    read_frame_max(rd, buf, MAX_FRAME)
}

/// Como [`read_frame`], com limite de tamanho próprio (canal de vídeo: [`MAX_VIDEO_FRAME`]).
pub fn read_frame_max<'b, Rd: Read>(rd: &mut Rd, buf: &'b mut Vec<u8>, max: usize) -> Result<&'b [u8], ProtoError> {
    let mut len = [0u8; 4];
    rd.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    if len == 0 {
        return Err(ProtoError::Malformed);
    }
    if len > max {
        return Err(ProtoError::TooLarge(len));
    }
    buf.resize(len, 0);
    rd.read_exact(&mut buf[..len])?;
    Ok(&buf[..len])
}

/// Leitor de quadros que tolera tempo esgotado no meio de um quadro.
///
/// `read_frame` usa `read_exact`: se o tempo de leitura expira com metade do quadro lido, os
/// bytes já recebidos se perdem e o fluxo fica dessincronizado. Este leitor guarda o que já
/// chegou e continua de onde parou na próxima chamada.
pub struct FrameReader {
    buf: Vec<u8>,
    have: usize,
    want: usize,
    done: bool,
    max: usize,
}

impl Default for FrameReader {
    fn default() -> Self {
        Self::new()
    }
}

impl FrameReader {
    pub fn new() -> Self {
        Self::with_max(MAX_FRAME)
    }

    /// Leitor com limite de quadro próprio (canal de vídeo: [`MAX_VIDEO_FRAME`]). O buffer
    /// cresce até o maior quadro visto e é reaproveitado — sem alocação por quadro.
    pub fn with_max(max: usize) -> Self {
        FrameReader { buf: vec![0; 4096], have: 0, want: 4, done: false, max }
    }

    /// `Ok(Some(quadro))` com um quadro completo (`[tipo][payload]`), `Ok(None)` se o tempo
    /// de leitura expirou antes de completar um quadro.
    pub fn poll<Rd: Read>(&mut self, rd: &mut Rd) -> Result<Option<&[u8]>, ProtoError> {
        if self.done {
            self.done = false;
            self.have = 0;
            self.want = 4;
        }
        loop {
            if self.have == self.want {
                if self.want == 4 {
                    let mut hdr = [0u8; 4];
                    hdr.copy_from_slice(&self.buf[..4]);
                    let len = u32::from_le_bytes(hdr) as usize;
                    if len == 0 {
                        return Err(ProtoError::Malformed);
                    }
                    if len > self.max {
                        return Err(ProtoError::TooLarge(len));
                    }
                    self.want = 4 + len;
                    if self.buf.len() < self.want {
                        self.buf.resize(self.want, 0);
                    }
                    continue;
                }
                self.done = true;
                return Ok(Some(&self.buf[4..self.want]));
            }
            match rd.read(&mut self.buf[self.have..self.want]) {
                Ok(0) => return Err(ProtoError::Io(io::Error::from(io::ErrorKind::UnexpectedEof))),
                Ok(n) => self.have += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => return Ok(None),
                Err(e) => return Err(ProtoError::Io(e)),
            }
        }
    }
}

pub fn write_msg<Wr: Write>(wr: &mut Wr, m: &Message) -> io::Result<()> {
    wr.write_all(&m.encode())
}

// ---------------------------------------------------------------- áudio

/// Visão de um pacote de áudio decodificado (sem cópia).
#[derive(Debug, Clone, Copy)]
pub struct AudioPacket<'a> {
    pub seq: u32,
    /// `None` = silêncio.
    pub primary: Option<&'a [u8]>,
    /// Quadro `seq - 1` redundante, se presente. `Some(None)` = silêncio.
    pub prev: Option<Option<&'a [u8]>>,
}

pub fn parse_audio(body: &[u8], frame_bytes: usize) -> Result<AudioPacket<'_>, ProtoError> {
    let mut r = R(body);
    let seq = r.u32()?;
    let flags = r.u8()?;
    let primary = if flags & audio_flags::SILENT != 0 { None } else { Some(r.take(frame_bytes)?) };
    let prev = if flags & audio_flags::HAS_PREV != 0 {
        if flags & audio_flags::PREV_SILENT != 0 {
            Some(None)
        } else {
            Some(Some(r.take(frame_bytes)?))
        }
    } else {
        None
    };
    Ok(AudioPacket { seq, primary, prev })
}

/// Monta o corpo de um pacote de áudio (usado pelo simulador e pelos testes).
pub fn build_audio(out: &mut Vec<u8>, seq: u32, primary: Option<&[u8]>, prev: Option<Option<&[u8]>>) {
    let mut flags = 0u8;
    if primary.is_none() {
        flags |= audio_flags::SILENT;
    }
    if let Some(p) = prev {
        flags |= audio_flags::HAS_PREV;
        if p.is_none() {
            flags |= audio_flags::PREV_SILENT;
        }
    }
    out.extend_from_slice(&seq.to_le_bytes());
    out.push(flags);
    if let Some(p) = primary {
        out.extend_from_slice(p);
    }
    if let Some(Some(p)) = prev {
        out.extend_from_slice(p);
    }
}

// ---------------------------------------------------------------- descoberta

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveryReply {
    pub version: u16,
    pub tcp_port: u16,
    pub busy: bool,
    /// Celular com câmera (bit1 de `flags`, desde 1.3.0).
    pub cap_video: bool,
    pub device_id: [u8; DEVICE_ID_LEN],
    pub name: String,
}

pub fn discovery_query() -> [u8; 6] {
    let mut q = [0u8; 6];
    q[..4].copy_from_slice(DISCOVER_QUERY);
    q[4..].copy_from_slice(&PROTO_VERSION.to_le_bytes());
    q
}

pub fn parse_discovery_reply(b: &[u8]) -> Option<DiscoveryReply> {
    if b.len() < 4 || &b[..4] != DISCOVER_REPLY {
        return None;
    }
    let mut r = R(&b[4..]);
    let version = r.u16().ok()?;
    let tcp_port = r.u16().ok()?;
    let flags = r.u8().ok()?;
    Some(DiscoveryReply {
        version,
        tcp_port,
        busy: flags & discovery_flags::BUSY != 0,
        cap_video: flags & discovery_flags::CAP_VIDEO != 0,
        device_id: r.arr().ok()?,
        name: r.str8().ok()?,
    })
}

pub fn build_discovery_reply(d: &DiscoveryReply) -> Vec<u8> {
    let mut v = DISCOVER_REPLY.to_vec();
    v.extend_from_slice(&d.version.to_le_bytes());
    v.extend_from_slice(&d.tcp_port.to_le_bytes());
    v.push(if d.busy { discovery_flags::BUSY } else { 0 } | if d.cap_video { discovery_flags::CAP_VIDEO } else { 0 });
    v.extend_from_slice(&d.device_id);
    let n = truncate_utf8(&d.name, 255);
    v.push(n.len() as u8);
    v.extend_from_slice(n);
    v
}

pub fn punch_packet(session_id: u32) -> [u8; 8] {
    let mut p = [0u8; 8];
    p[..4].copy_from_slice(PUNCH_MAGIC);
    p[4..].copy_from_slice(&session_id.to_le_bytes());
    p
}

pub fn device_id_hex(id: &[u8; DEVICE_ID_LEN]) -> String {
    id.iter().map(|b| format!("{b:02x}")).collect()
}

// ---------------------------------------------------------------- canal de vídeo

/// Primeiros 40 bytes do canal de vídeo: `"BZV1" ‖ u32 sessão ‖ [32] mac_v`.
pub fn video_hello(session_id: u32, mac_v: &[u8; MAC_LEN]) -> [u8; VIDEO_HELLO_LEN] {
    let mut h = [0u8; VIDEO_HELLO_LEN];
    h[..4].copy_from_slice(VIDEO_MAGIC);
    h[4..8].copy_from_slice(&session_id.to_le_bytes());
    h[8..].copy_from_slice(mac_v);
    h
}

/// Lado do celular (simulador/testes): `(sessão, mac_v)` ou `None` se não for um BZV1.
pub fn parse_video_hello(b: &[u8]) -> Option<(u32, [u8; MAC_LEN])> {
    let (magic, rest) = b.split_first_chunk::<4>()?;
    if magic != VIDEO_MAGIC || rest.len() != 4 + MAC_LEN {
        return None;
    }
    let mut r = R(rest);
    Some((r.u32().ok()?, r.arr().ok()?))
}

/// `VIDEO_CONFIG`: parâmetros do codificador. Reenviado sempre que o codificador reinicia.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoConfig {
    /// [`VIDEO_CODEC_H264`] = H.264 Annex B (único definido).
    pub codec: u8,
    /// Como sai do codificador (antes da rotação).
    pub width: u16,
    pub height: u16,
    /// 0/90/180/270 — graus no sentido horário para exibir em pé.
    pub rotation: u16,
    /// Espelhar na exibição (câmera frontal).
    pub mirror: bool,
    pub fps: u8,
    /// SPS + PPS em Annex B.
    pub sps_pps: Vec<u8>,
}

/// `VIDEO_FRAME` decodificado sem cópia (a unidade de acesso aponta para o buffer de leitura).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoFramePacket<'a> {
    pub seq: u32,
    /// µs no relógio do celular (o mesmo do `CLOCK_REPLY`).
    pub capture_ts_us: u64,
    pub keyframe: bool,
    /// Unidade de acesso H.264 em Annex B.
    pub au: &'a [u8],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VideoMsg<'a> {
    Config(VideoConfig),
    Frame(VideoFramePacket<'a>),
    /// Tipo desconhecido (versão futura): ignorado.
    Unknown(u8),
}

/// Decodifica `[u8 tipo][payload]` do canal de vídeo com validação estrita: rotação fora de
/// 0/90/180/270, dimensões zeradas ou acima de [`MAX_VIDEO_DIM`] e quadros sem dados são
/// recusados como [`ProtoError::Malformed`].
pub fn parse_video_msg(frame: &[u8]) -> Result<VideoMsg<'_>, ProtoError> {
    let (&kind, p) = frame.split_first().ok_or(ProtoError::Malformed)?;
    if p.len() > MAX_VIDEO_FRAME {
        return Err(ProtoError::TooLarge(p.len()));
    }
    let mut r = R(p);
    match kind {
        vmsg::VIDEO_CONFIG => {
            let codec = r.u8()?;
            let width = r.u16()?;
            let height = r.u16()?;
            let rotation = r.u16()?;
            let flags = r.u8()?;
            let fps = r.u8()?;
            if !(1..=MAX_VIDEO_DIM).contains(&width) || !(1..=MAX_VIDEO_DIM).contains(&height) || !matches!(rotation, 0 | 90 | 180 | 270) {
                return Err(ProtoError::Malformed);
            }
            Ok(VideoMsg::Config(VideoConfig { codec, width, height, rotation, mirror: flags & 1 != 0, fps, sps_pps: r.rest().to_vec() }))
        }
        vmsg::VIDEO_FRAME => {
            let seq = r.u32()?;
            let capture_ts_us = r.u64()?;
            let flags = r.u8()?;
            let au = r.rest();
            if au.is_empty() {
                return Err(ProtoError::Malformed);
            }
            Ok(VideoMsg::Frame(VideoFramePacket { seq, capture_ts_us, keyframe: flags & 1 != 0, au }))
        }
        k => Ok(VideoMsg::Unknown(k)),
    }
}

/// Monta um `VIDEO_CONFIG` completo (com prefixo de tamanho) — simulador e testes.
pub fn build_video_config(c: &VideoConfig) -> Vec<u8> {
    let mut w = W::new(vmsg::VIDEO_CONFIG);
    w.u8(c.codec).u16(c.width).u16(c.height).u16(c.rotation).u8(c.mirror as u8).u8(c.fps).bytes(&c.sps_pps);
    w.finish()
}

/// Monta um `VIDEO_FRAME` completo em `out` (reaproveitado) — simulador e testes.
pub fn build_video_frame(out: &mut Vec<u8>, seq: u32, capture_ts_us: u64, keyframe: bool, au: &[u8]) {
    out.clear();
    let len = (1 + 4 + 8 + 1 + au.len()) as u32;
    out.extend_from_slice(&len.to_le_bytes());
    out.push(vmsg::VIDEO_FRAME);
    out.extend_from_slice(&seq.to_le_bytes());
    out.extend_from_slice(&capture_ts_us.to_le_bytes());
    out.push(keyframe as u8);
    out.extend_from_slice(au);
}

#[cfg(test)]
mod frame_reader_tests {
    use super::*;
    use std::collections::VecDeque;

    /// Entrega os bytes em pedaços e devolve "tempo esgotado" entre eles.
    struct Choppy(VecDeque<Option<Vec<u8>>>);
    impl Read for Choppy {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            match self.0.pop_front() {
                None => Err(io::Error::from(io::ErrorKind::UnexpectedEof)),
                Some(None) => Err(io::Error::from(io::ErrorKind::TimedOut)),
                Some(Some(mut v)) => {
                    let n = v.len().min(out.len());
                    out[..n].copy_from_slice(&v[..n]);
                    if n < v.len() {
                        self.0.push_front(Some(v.split_off(n)));
                    }
                    Ok(n)
                }
            }
        }
    }

    #[test]
    fn survives_timeouts_mid_frame() {
        let a = Message::Pong(0x1122334455667788).encode();
        let b = Message::State(PhoneState { muted: true, battery: 50, source: 1 }).encode();
        let mut all = a.clone();
        all.extend_from_slice(&b);
        // corta em pedaços de 3 bytes com "tempo esgotado" entre cada um
        let mut q = VecDeque::new();
        for c in all.chunks(3) {
            q.push_back(Some(c.to_vec()));
            q.push_back(None);
        }
        let mut rd = Choppy(q);
        let mut fr = FrameReader::new();
        let mut got = Vec::new();
        while got.len() < 2 {
            if let Some(f) = fr.poll(&mut rd).unwrap() {
                got.push(Message::decode(f).unwrap());
            }
        }
        assert_eq!(got[0], Message::Pong(0x1122334455667788));
        assert_eq!(got[1], Message::State(PhoneState { muted: true, battery: 50, source: 1 }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip(m: Message) {
        let enc = m.encode();
        let len = u32::from_le_bytes(enc[..4].try_into().unwrap()) as usize;
        assert_eq!(len, enc.len() - 4);
        let mut cur = io::Cursor::new(enc);
        let mut buf = Vec::new();
        let f = read_frame(&mut cur, &mut buf).unwrap();
        assert_eq!(Message::decode(f).unwrap(), m);
    }

    #[test]
    fn messages_roundtrip() {
        roundtrip(Message::Hello(Hello {
            version: 1,
            flags: 3,
            device_id: [1, 2, 3, 4, 5, 6, 7, 8],
            nonce: [9; 16],
            name: "Galaxy S24 do Davi — ção".into(),
        }));
        roundtrip(Message::Auth(Auth {
            version: 1,
            nonce: [7; 16],
            mac: [0xAB; 32],
            transport: Transport::Tcp,
            name: "PC".into(),
        }));
        roundtrip(Message::AuthOk(AuthOk {
            mac: [1; 32],
            session_id: 0xDEADBEEF,
            sample_rate: 48000,
            channels: 1,
            frame_samples: 480,
            codec: Codec::Pcm16,
            flags: 1,
        }));
        roundtrip(Message::AuthFail { reason: FailReason::LockedOut, retry_after_ms: 30_000 });
        roundtrip(Message::Audio(vec![1, 2, 3]));
        roundtrip(Message::Ping(123456789));
        roundtrip(Message::Pong(u64::MAX));
        roundtrip(Message::State(PhoneState { muted: true, battery: 87, source: 2 }));
        roundtrip(Message::Notice { level: 2, text: "Microfone: permissão negada".into() });
        roundtrip(Message::SetMute(true));
        roundtrip(Message::Bye(2));
        roundtrip(Message::MediaQuery);
        roundtrip(Message::MediaCaps(sample_caps()));
        roundtrip(Message::MediaCaps(MediaCaps::default()));
        roundtrip(Message::MediaSet(MediaSet {
            audio: true,
            video: true,
            camera_id: "0".into(),
            width: 1280,
            height: 720,
            fps: 30,
            kbps: 0,
            torch: true,
        }));
        roundtrip(Message::VideoStatus(VideoStatus {
            state: VideoState::Streaming,
            camera_id: "1".into(),
            width: 1920,
            height: 1080,
            fps: 30,
            message: "ok".into(),
        }));
        roundtrip(Message::Keyframe);
        roundtrip(Message::Clock(0x0102030405060708));
        roundtrip(Message::ClockReply { t_pc: 1, t_cel: u64::MAX });
    }

    pub(super) fn sample_caps() -> MediaCaps {
        MediaCaps {
            permission: true,
            available: true,
            cameras: vec![
                CameraInfo {
                    id: "0".into(),
                    facing: CameraFacing::Back,
                    label: "Traseira · grande-angular".into(),
                    torch: true,
                    sizes: vec![CameraSize { width: 1920, height: 1080, max_fps: 30 }, CameraSize { width: 1280, height: 720, max_fps: 60 }],
                },
                CameraInfo { id: "1".into(), facing: CameraFacing::Front, label: "Frontal".into(), torch: false, sizes: vec![] },
            ],
        }
    }

    /// Bytes fixados do contrato (docs/PROTOCOL.md): se mudar, o PC deixa de conversar com o celular.
    #[test]
    fn media_wire_format_is_fixed() {
        let set = Message::MediaSet(MediaSet {
            audio: false,
            video: true,
            camera_id: "1".into(),
            width: 1280,
            height: 720,
            fps: 30,
            kbps: 2500,
            torch: false,
        })
        .encode();
        assert_eq!(set, [12, 0, 0, 0, 0x42, 0b10, 1, b'1', 0x00, 0x05, 0xD0, 0x02, 30, 0xC4, 0x09, 0]);
        assert_eq!(Message::Clock(1).encode(), [9, 0, 0, 0, 0x45, 1, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(Message::Keyframe.encode(), [1, 0, 0, 0, 0x44]);
        assert_eq!(Message::MediaQuery.encode(), [1, 0, 0, 0, 0x40]);
        let caps = Message::MediaCaps(MediaCaps {
            permission: true,
            available: false,
            cameras: vec![CameraInfo {
                id: "0".into(),
                facing: CameraFacing::Back,
                label: "T".into(),
                torch: true,
                sizes: vec![CameraSize { width: 640, height: 480, max_fps: 30 }],
            }],
        })
        .encode();
        assert_eq!(caps, [15, 0, 0, 0, 0x41, 0b01, 1, 1, b'0', 1, 1, b'T', 1, 1, 0x80, 0x02, 0xE0, 0x01, 30]);
    }

    #[test]
    fn media_caps_limits_and_sanitizing() {
        // 17 câmeras: recusado
        let mut b = vec![msg::MEDIA_CAPS, 3, 17];
        assert!(Message::decode(&b).is_err());
        // 13 tamanhos: recusado
        b = vec![msg::MEDIA_CAPS, 3, 1, 1, b'0', 0, 0, 0, 13];
        b.extend(std::iter::repeat_n(0u8, 13 * 5));
        assert!(Message::decode(&b).is_err());
        // 12 tamanhos: aceito
        b = vec![msg::MEDIA_CAPS, 3, 1, 1, b'0', 0, 0, 0, 12];
        b.extend(std::iter::repeat_n(1u8, 12 * 5));
        assert!(matches!(Message::decode(&b), Ok(Message::MediaCaps(c)) if c.cameras[0].sizes.len() == 12));
        // rótulo e mensagem com controle/bidi são limpos
        let mut c = sample_caps();
        c.cameras[0].label = "Tra\nseira\u{202E}".into();
        let enc = Message::MediaCaps(c).encode();
        let Message::MediaCaps(d) = Message::decode(&enc[4..]).unwrap() else { panic!() };
        assert_eq!(d.cameras[0].label, "Traseira");
        let st = Message::VideoStatus(VideoStatus {
            state: VideoState::Error,
            camera_id: "0".into(),
            width: 0,
            height: 0,
            fps: 0,
            message: "\x1b[31mfalhou\n".into(),
        })
        .encode();
        let Message::VideoStatus(v) = Message::decode(&st[4..]).unwrap() else { panic!() };
        assert_eq!(v.message, "[31mfalhou");
    }

    #[test]
    fn video_channel_roundtrip() {
        let h = video_hello(0xA1B2C3D4, &[7; 32]);
        assert_eq!(&h[..8], &[b'B', b'Z', b'V', b'1', 0xD4, 0xC3, 0xB2, 0xA1]);
        assert_eq!(parse_video_hello(&h), Some((0xA1B2C3D4, [7; 32])));
        assert_eq!(parse_video_hello(&h[..39]), None);
        let mut bad = h;
        bad[0] = b'X';
        assert_eq!(parse_video_hello(&bad), None);

        let cfg = VideoConfig { codec: 1, width: 1280, height: 720, rotation: 90, mirror: true, fps: 30, sps_pps: vec![0, 0, 0, 1, 0x67, 1, 2] };
        let enc = build_video_config(&cfg);
        let mut cur = io::Cursor::new(enc);
        let mut buf = Vec::new();
        let f = read_frame_max(&mut cur, &mut buf, MAX_VIDEO_FRAME).unwrap();
        assert_eq!(parse_video_msg(f).unwrap(), VideoMsg::Config(cfg));

        let mut out = Vec::new();
        build_video_frame(&mut out, 9, 123_456_789, true, &[0, 0, 0, 1, 0x65, 9]);
        let mut cur = io::Cursor::new(out);
        let f = read_frame_max(&mut cur, &mut buf, MAX_VIDEO_FRAME).unwrap();
        assert_eq!(
            parse_video_msg(f).unwrap(),
            VideoMsg::Frame(VideoFramePacket { seq: 9, capture_ts_us: 123_456_789, keyframe: true, au: &[0, 0, 0, 1, 0x65, 9] })
        );
        assert_eq!(parse_video_msg(&[0x5F, 1, 2]).unwrap(), VideoMsg::Unknown(0x5F));
    }

    #[test]
    fn video_config_validation() {
        let base = VideoConfig { codec: 1, width: 640, height: 480, rotation: 0, mirror: false, fps: 30, sps_pps: vec![] };
        for (w, h, rot) in [(0, 480, 0), (640, 0, 0), (4097, 480, 0), (640, 480, 45), (640, 480, 360)] {
            let c = VideoConfig { width: w, height: h, rotation: rot, ..base.clone() };
            assert!(parse_video_msg(&build_video_config(&c)[4..]).is_err(), "{w}x{h} rot {rot}");
        }
        // quadro sem unidade de acesso
        let mut out = Vec::new();
        build_video_frame(&mut out, 1, 1, false, &[]);
        assert!(parse_video_msg(&out[4..]).is_err());
    }

    #[test]
    fn video_frame_limit() {
        let mut cur = io::Cursor::new((MAX_VIDEO_FRAME as u32 + 1).to_le_bytes().to_vec());
        assert!(matches!(read_frame_max(&mut cur, &mut Vec::new(), MAX_VIDEO_FRAME), Err(ProtoError::TooLarge(_))));
        let mut fr = FrameReader::with_max(MAX_VIDEO_FRAME);
        let mut cur = io::Cursor::new((MAX_VIDEO_FRAME as u32 + 1).to_le_bytes().to_vec());
        assert!(matches!(fr.poll(&mut cur), Err(ProtoError::TooLarge(_))));
        // exatamente no limite: aceito pelo enquadramento
        let mut fr = FrameReader::with_max(MAX_VIDEO_FRAME);
        let mut b = (MAX_VIDEO_FRAME as u32).to_le_bytes().to_vec();
        b.push(vmsg::VIDEO_FRAME);
        b.resize(4 + MAX_VIDEO_FRAME, 0xAA);
        let mut cur = io::Cursor::new(b);
        let f = fr.poll(&mut cur).unwrap().unwrap();
        assert_eq!(f.len(), MAX_VIDEO_FRAME);
        assert!(parse_video_msg(f).is_ok());
        // o controle continua limitado a 64 KiB
        let mut fr = FrameReader::new();
        let mut cur = io::Cursor::new((MAX_FRAME as u32 + 1).to_le_bytes().to_vec());
        assert!(matches!(fr.poll(&mut cur), Err(ProtoError::TooLarge(_))));
    }

    #[test]
    fn audio_packet_variants() {
        let a = vec![1u8; 960];
        let b = vec![2u8; 960];
        let mut v = Vec::new();
        build_audio(&mut v, 42, Some(&a), Some(Some(&b)));
        let p = parse_audio(&v, 960).unwrap();
        assert_eq!(p.seq, 42);
        assert_eq!(p.primary.unwrap()[0], 1);
        assert_eq!(p.prev.unwrap().unwrap()[0], 2);

        v.clear();
        build_audio(&mut v, 7, None, Some(None));
        assert_eq!(v.len(), 5);
        let p = parse_audio(&v, 960).unwrap();
        assert!(p.primary.is_none());
        assert_eq!(p.prev, Some(None));

        assert!(parse_audio(&[0, 0, 0, 0, 0, 1, 2], 960).is_err());
    }

    #[test]
    fn discovery_roundtrip() {
        let d = DiscoveryReply { version: 1, tcp_port: 48650, busy: true, cap_video: true, device_id: [3; 8], name: "Pixel".into() };
        assert_eq!(parse_discovery_reply(&build_discovery_reply(&d)).unwrap(), d);
        assert!(parse_discovery_reply(b"nope").is_none());
    }

    #[test]
    fn rejects_huge_frames() {
        let mut cur = io::Cursor::new((MAX_FRAME as u32 + 1).to_le_bytes().to_vec());
        assert!(matches!(read_frame(&mut cur, &mut Vec::new()), Err(ProtoError::TooLarge(_))));
    }
}

/// Testes "tipo fuzz": entrada aleatória, truncada e com bits trocados nunca pode causar
/// pânico, alocação desproporcional ou laço infinito nos decodificadores.
#[cfg(test)]
mod fuzz_tests {
    use super::*;
    use rand::{rngs::StdRng, Rng, SeedableRng};

    fn samples() -> Vec<Vec<u8>> {
        let mut v = vec![
            Message::Hello(Hello { version: 1, flags: 0, device_id: [1; 8], nonce: [2; 16], name: "Pixel ção".into() }).encode(),
            Message::Auth(Auth { version: 1, nonce: [3; 16], mac: [4; 32], transport: Transport::Udp, name: "PC".into() }).encode(),
            Message::AuthOk(AuthOk { mac: [5; 32], session_id: 9, sample_rate: 48000, channels: 1, frame_samples: 480, codec: Codec::Pcm16, flags: 1 })
                .encode(),
            Message::AuthFail { reason: FailReason::BadPin, retry_after_ms: 1 }.encode(),
            Message::Ping(1).encode(),
            Message::Pong(2).encode(),
            Message::State(PhoneState { muted: false, battery: 1, source: 0 }).encode(),
            Message::Notice { level: 1, text: "oi".into() }.encode(),
            Message::Bye(1).encode(),
            Message::MediaQuery.encode(),
            Message::MediaCaps(super::tests::sample_caps()).encode(),
            Message::MediaSet(MediaSet { audio: true, video: false, camera_id: "0".into(), width: 640, height: 480, fps: 30, kbps: 0, torch: false }).encode(),
            Message::VideoStatus(VideoStatus { state: VideoState::Starting, camera_id: "0".into(), width: 1, height: 2, fps: 3, message: "x".into() })
                .encode(),
            Message::Keyframe.encode(),
            Message::Clock(5).encode(),
            Message::ClockReply { t_pc: 5, t_cel: 6 }.encode(),
            build_video_config(&VideoConfig { codec: 1, width: 640, height: 480, rotation: 270, mirror: true, fps: 30, sps_pps: vec![0, 0, 1, 0x67] }),
        ];
        let mut vf = Vec::new();
        build_video_frame(&mut vf, 1, 2, true, &[0, 0, 0, 1, 0x65, 1, 2, 3]);
        v.push(vf);
        let mut a = Vec::new();
        build_audio(&mut a, 3, Some(&[7u8; 960]), Some(Some(&[8u8; 960])));
        v.push(Message::Audio(a).encode());
        v
    }

    #[test]
    fn decode_never_panics_on_truncation_or_bitflips() {
        let mut rng = StdRng::seed_from_u64(0xB3A);
        for enc in samples() {
            let body = &enc[4..];
            // todas as truncagens
            for n in 0..=body.len() {
                let _ = Message::decode(&body[..n]);
                let _ = parse_video_msg(&body[..n]);
            }
            // trocas de bits aleatórias
            for _ in 0..500 {
                let mut b = body.to_vec();
                let i = rng.gen_range(0..b.len());
                b[i] ^= 1 << rng.gen_range(0..8);
                let _ = Message::decode(&b);
                let _ = parse_video_msg(&b);
            }
        }
    }

    #[test]
    fn decoders_survive_random_garbage() {
        let mut rng = StdRng::seed_from_u64(42);
        for _ in 0..20_000 {
            let n = rng.gen_range(0..300);
            let b: Vec<u8> = (0..n).map(|_| rng.gen()).collect();
            let _ = Message::decode(&b);
            let _ = parse_audio(&b, 960);
            let _ = parse_audio(&b, 0);
            let _ = parse_discovery_reply(&b);
            let mut d = DISCOVER_REPLY.to_vec();
            d.extend_from_slice(&b);
            let _ = parse_discovery_reply(&d);
            let _ = parse_video_msg(&b);
            let _ = parse_video_hello(&b);
            for k in [msg::MEDIA_CAPS, msg::MEDIA_SET, msg::VIDEO_STATUS, msg::CLOCK_REPLY, vmsg::VIDEO_CONFIG, vmsg::VIDEO_FRAME] {
                let mut t = vec![k];
                t.extend_from_slice(&b);
                let _ = Message::decode(&t);
                let _ = parse_video_msg(&t);
            }
            // str8 com tamanho maior que o restante
            let mut r = R(&b);
            let _ = r.str8();
        }
    }

    #[test]
    fn audio_truncations_are_rejected() {
        let mut v = Vec::new();
        build_audio(&mut v, 1, Some(&[1u8; 960]), Some(Some(&[2u8; 960])));
        for n in 0..v.len() {
            assert!(parse_audio(&v[..n], 960).is_err(), "aceitou pacote truncado em {n}");
        }
        assert!(parse_audio(&v, 960).is_ok());
    }

    #[test]
    fn frame_reader_rejects_bad_lengths_and_default_is_usable() {
        // `Default` não pode montar um leitor quebrado (antes: fatia [4..0] → pânico)
        let mut fr = FrameReader::default();
        let mut cur = io::Cursor::new(Message::Ping(5).encode());
        assert_eq!(Message::decode(fr.poll(&mut cur).unwrap().unwrap()).unwrap(), Message::Ping(5));

        let mut fr = FrameReader::new();
        let mut cur = io::Cursor::new(0u32.to_le_bytes().to_vec());
        assert!(matches!(fr.poll(&mut cur), Err(ProtoError::Malformed)));

        let mut fr = FrameReader::new();
        let mut cur = io::Cursor::new(u32::MAX.to_le_bytes().to_vec());
        assert!(matches!(fr.poll(&mut cur), Err(ProtoError::TooLarge(_))));

        let mut cur = io::Cursor::new(0u32.to_le_bytes().to_vec());
        assert!(matches!(read_frame(&mut cur, &mut Vec::new()), Err(ProtoError::Malformed)));
    }

    #[test]
    fn frame_reader_random_streams() {
        let mut rng = StdRng::seed_from_u64(7);
        for _ in 0..2000 {
            let n = rng.gen_range(0..64);
            let mut b: Vec<u8> = (0..n).map(|_| rng.gen()).collect();
            // às vezes um cabeçalho plausível seguido de lixo curto
            if rng.gen_bool(0.5) {
                let len: u32 = rng.gen_range(1..40);
                b.splice(0..0, len.to_le_bytes());
            }
            let mut cur = io::Cursor::new(b);
            let mut fr = FrameReader::new();
            for _ in 0..8 {
                match fr.poll(&mut cur) {
                    Ok(Some(f)) => {
                        let _ = Message::decode(f);
                    }
                    Ok(None) => unreachable!("Cursor não expira"),
                    Err(_) => break,
                }
            }
        }
    }

    #[test]
    fn sanitize_strips_controls_and_bidi() {
        assert_eq!(sanitize_text("Pixel\n[INFO] falso\x1b[31m"), "Pixel[INFO] falso[31m");
        assert_eq!(sanitize_text("abc\u{202E}fdp.exe"), "abcfdp.exe");
        assert_eq!(sanitize_text("  Galaxy ção  "), "Galaxy ção");
    }
}
