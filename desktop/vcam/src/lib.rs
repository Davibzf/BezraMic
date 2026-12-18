//! Bezra Cam: a câmera virtual do Bezra Mic.
//!
//! O app recebe o vídeo do celular, decodifica e entrega cada quadro aqui. A câmera aparece para
//! Discord, Zoom, Teams, OBS, Google Meet (Chrome/Edge) etc. com o nome **"Bezra Cam"**.
//!
//! - **Windows**: filtro DirectShow (DLL baseada no softcam, em `desktop/vcam/softcam`) carregado em
//!   tempo de execução. A DLL precisa estar registrada (`regsvr32`, feito pelo instalador; ver
//!   [`registration`]).
//! - **Linux**: dispositivo v4l2loopback (`modprobe v4l2loopback exclusive_caps=1 card_label="Bezra Cam"`).
//! - Outros sistemas: [`Error::Unsupported`].
//!
//! A saída tem tamanho fixo (por padrão [`OUTPUT_WIDTH`]×[`OUTPUT_HEIGHT`]): quadros de qualquer
//! tamanho/orientação são redimensionados com tarjas pretas, então trocar a câmera ou a resolução
//! do celular nunca quebra o app que está assistindo.
//!
//! ```no_run
//! use bezra_mic_vcam::{Frame, VirtualCamera, OUTPUT_HEIGHT, OUTPUT_WIDTH};
//! # fn main() -> bezra_mic_vcam::Result<()> {
//! # let dll = std::path::Path::new("bezra-cam-x64.dll");
//! # let (y, u, v) = (vec![0u8; 640 * 480], vec![128u8; 320 * 240], vec![128u8; 320 * 240]);
//! let mut cam = VirtualCamera::start(dll, OUTPUT_WIDTH, OUTPUT_HEIGHT, 0.0)?;
//! cam.send(&Frame::I420 {
//!     y: &y, u: &u, v: &v, y_stride: 640, u_stride: 320, v_stride: 320,
//!     width: 640, height: 480, matrix: Default::default(),
//! })?;
//! # Ok(()) }
//! ```

mod convert;

#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(windows)]
mod windows;

pub use convert::{bgr24_to_yuyv, fit, i420_to_yuyv, to_bgr24, Compositor, Fit, Frame, Scaler, YuvMatrix};

use std::path::Path;

/// Nome com que a câmera aparece nos apps.
pub const FRIENDLY_NAME: &str = "Bezra Cam";
/// CLSID do filtro DirectShow (próprio, não colide com outras câmeras baseadas no softcam).
pub const CLSID: &str = "{4D4E7DB2-F31B-466F-AE5A-D6B930FB4128}";
/// Largura de saída padrão (a mesma que a DLL anuncia quando é aberta antes do envio começar).
pub const OUTPUT_WIDTH: u32 = 1280;
/// Altura de saída padrão.
pub const OUTPUT_HEIGHT: u32 = 720;
/// Nome da DLL de 64 bits instalada com o app (em `resources/vcam/`).
pub const DLL_X64: &str = "bezra-cam-x64.dll";
/// Nome da DLL de 32 bits (para apps de 32 bits; só precisa ser registrada).
pub const DLL_X86: &str = "bezra-cam-x86.dll";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("câmera virtual não suportada neste sistema: {0}")]
    Unsupported(String),
    #[error("não foi possível carregar a DLL da câmera ({path}): {msg}")]
    DllLoad { path: String, msg: String },
    #[error("a câmera virtual não está registrada no Windows (reinstale o Bezra Mic ou ative-a nas configurações)")]
    NotRegistered,
    #[error("não foi possível criar a câmera virtual: {0}")]
    CreateFailed(String),
    #[error("nenhum dispositivo v4l2loopback encontrado: {0}")]
    NoLoopbackDevice(String),
    #[error("quadro inválido: {0}")]
    InvalidFrame(String),
    #[error("registro da câmera cancelado ou recusado: {0}")]
    RegistrationFailed(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

/// Valida e arredonda o tamanho de saída: positivo, múltiplo de 4 (exigência do softcam).
fn check_size(width: u32, height: u32) -> Result<(usize, usize)> {
    if width < 16 || height < 16 || width > 4096 || height > 4096 || !width.is_multiple_of(4) || !height.is_multiple_of(4) {
        return Err(Error::CreateFailed(format!("tamanho {width}×{height} inválido (use múltiplos de 4, até 4096)")));
    }
    Ok((width as usize, height as usize))
}

#[cfg(windows)]
type Backend = windows::SoftcamBackend;
#[cfg(target_os = "linux")]
type Backend = linux::LoopbackBackend;
#[cfg(not(any(windows, target_os = "linux")))]
type Backend = Unsupported;

/// Backend de sistemas sem câmera virtual (ex.: macOS): sempre [`Error::Unsupported`].
#[cfg(not(any(windows, target_os = "linux")))]
struct Unsupported;

#[cfg(not(any(windows, target_os = "linux")))]
impl Unsupported {
    fn start(_: &Path, _: usize, _: usize, _: f32) -> Result<Self> {
        Err(Error::Unsupported(std::env::consts::OS.to_string()))
    }
    fn send_bgr24(&mut self, _: &[u8]) -> Result<()> {
        Ok(())
    }
    fn send_direct(&mut self, _: &Frame<'_>) -> Result<bool> {
        Ok(false)
    }
    fn is_connected(&self) -> bool {
        false
    }
}

/// Uma câmera virtual ativa. Enquanto existir, os apps veem a imagem enviada; ao ser destruída,
/// a câmera mostra a última imagem escurecida (Windows) ou para de produzir quadros (Linux).
pub struct VirtualCamera {
    backend: Backend,
    width: usize,
    height: usize,
    mirror: bool,
    compositor: Compositor,
    canvas: Vec<u8>,
}

impl std::fmt::Debug for VirtualCamera {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VirtualCamera").field("width", &self.width).field("height", &self.height).finish()
    }
}

impl VirtualCamera {
    /// Cria a câmera com saída fixa `width×height` (múltiplos de 4; normalmente
    /// [`OUTPUT_WIDTH`]×[`OUTPUT_HEIGHT`]).
    ///
    /// - Windows: `backend` é o caminho da DLL `bezra-cam-x64.dll` (a mesma registrada no sistema).
    ///   `fps` > 0 faz a DLL espaçar os quadros nesse ritmo (pode dormir dentro de [`send`](Self::send));
    ///   `0.0` entrega cada quadro na hora (recomendado para vídeo ao vivo; anuncia 30 fps).
    /// - Linux: `backend` é o dispositivo (`/dev/videoN`) ou um caminho vazio para procurar o
    ///   primeiro v4l2loopback. `fps` é só informativo.
    pub fn start(backend: &Path, width: u32, height: u32, fps: f32) -> Result<Self> {
        let (w, h) = check_size(width, height)?;
        let backend = Backend::start(backend, w, h, fps)?;
        Ok(Self { backend, width: w, height: h, mirror: false, compositor: Compositor::new(), canvas: vec![0; w * h * 3] })
    }

    /// Tamanho fixo de saída.
    pub fn size(&self) -> (u32, u32) {
        (self.width as u32, self.height as u32)
    }

    /// Espelha a imagem horizontalmente (útil para a câmera frontal).
    pub fn set_mirror(&mut self, mirror: bool) {
        self.mirror = mirror;
    }

    /// Envia um quadro de qualquer tamanho/formato (redimensionado para a saída fixa).
    pub fn send(&mut self, frame: &Frame<'_>) -> Result<()> {
        // mesmo tamanho e sem espelho: o backend pode converter direto para o formato dele
        // (Linux: I420 → YUYV numa passada), sem a tela BGR24 intermediária
        let same = frame.width() as usize == self.width && frame.height() as usize == self.height;
        if same && !self.mirror && self.backend.send_direct(frame)? {
            return Ok(());
        }
        self.compositor.render(frame, &mut self.canvas, self.width, self.height, self.mirror)?;
        self.push_canvas()
    }

    /// Atalho para BGR24 (`stride` bytes por linha).
    pub fn send_bgr24(&mut self, data: &[u8], width: u32, height: u32, stride: usize) -> Result<()> {
        self.send(&Frame::Bgr24 { data, width, height, stride })
    }

    /// Atalho para RGBA (`stride` bytes por linha).
    pub fn send_rgba(&mut self, data: &[u8], width: u32, height: u32, stride: usize) -> Result<()> {
        self.send(&Frame::Rgba { data, width, height, stride })
    }

    /// Algum app está usando a câmera agora? (No Linux não há como saber: sempre `true`.)
    pub fn is_connected(&self) -> bool {
        self.backend.is_connected()
    }

    fn push_canvas(&mut self) -> Result<()> {
        self.backend.send_bgr24(&self.canvas)
    }
}

/// Registro da DLL no Windows. O instalador já registra; isto é o plano B do app.
///
/// Dois escopos:
/// - [`Scope::Machine`] (HKLM, `regsvr32` como administrador, com UAC): vale para todos os apps e
///   usuários, inclusive apps rodando como administrador;
/// - [`Scope::User`] (HKCU, `regsvr32 /n /i:user`, sem UAC): vale para os apps comuns do usuário
///   atual (o Windows ignora registros COM por usuário em processos elevados).
pub mod registration {
    use super::*;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Scope {
        Machine,
        User,
    }

    /// DLL de 64 bits registrada para a Bezra Cam no escopo pedido, se houver.
    pub fn registered_dll_in(scope: Scope) -> Option<std::path::PathBuf> {
        #[cfg(windows)]
        return crate::windows::registered_dll(scope);
        #[cfg(not(windows))]
        {
            let _ = scope;
            None
        }
    }

    /// DLL registrada (primeiro a do computador, depois a do usuário).
    pub fn registered_dll() -> Option<std::path::PathBuf> {
        registered_dll_in(Scope::Machine).or_else(|| registered_dll_in(Scope::User))
    }

    /// Algum registro (computador ou usuário) aponta para `dll`, e o arquivo existe?
    pub fn is_registered_at(dll: &Path) -> bool {
        let want = dll.to_string_lossy();
        [Scope::Machine, Scope::User].into_iter().filter_map(registered_dll_in).any(|p| {
            p.to_string_lossy().eq_ignore_ascii_case(&want) && p.exists()
        })
    }

    /// Registra (ou remove, com `unregister`) no escopo do computador, como administrador: o
    /// Windows mostra a confirmação do UAC. Bloqueia até terminar. `dll_x86` é opcional.
    pub fn register_elevated(dll_x64: &Path, dll_x86: Option<&Path>, unregister: bool) -> Result<()> {
        #[cfg(windows)]
        return crate::windows::register_elevated(dll_x64, dll_x86, unregister);
        #[cfg(not(windows))]
        {
            let _ = (dll_x64, dll_x86, unregister);
            Err(Error::Unsupported("registro de DLL só existe no Windows".into()))
        }
    }

    /// Registra (ou remove) só para o usuário atual, sem pedir permissão de administrador.
    pub fn register_user(dll_x64: &Path, dll_x86: Option<&Path>, unregister: bool) -> Result<()> {
        #[cfg(windows)]
        return crate::windows::register_user(dll_x64, dll_x86, unregister);
        #[cfg(not(windows))]
        {
            let _ = (dll_x64, dll_x86, unregister);
            Err(Error::Unsupported("registro de DLL só existe no Windows".into()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_rules() {
        assert!(check_size(1280, 720).is_ok());
        assert!(check_size(1920, 1080).is_ok());
        assert!(check_size(1281, 720).is_err());
        assert!(check_size(0, 0).is_err());
        assert!(check_size(8192, 720).is_err());
    }

    #[cfg(not(any(windows, target_os = "linux")))]
    #[test]
    fn unsupported_elsewhere() {
        assert!(matches!(VirtualCamera::start(Path::new(""), 1280, 720, 30.0), Err(Error::Unsupported(_))));
    }

    #[test]
    fn not_registered_off_windows() {
        if cfg!(not(windows)) {
            assert!(registration::registered_dll().is_none());
            assert!(registration::register_elevated(Path::new("x.dll"), None, false).is_err());
            assert!(registration::register_user(Path::new("x.dll"), None, false).is_err());
            assert!(!registration::is_registered_at(Path::new("x.dll")));
        }
    }
}
