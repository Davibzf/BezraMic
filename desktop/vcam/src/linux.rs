//! Backend do Linux: dispositivo v4l2loopback.
//!
//! O módulo precisa estar carregado, de preferência assim:
//! `sudo modprobe v4l2loopback exclusive_caps=1 card_label="Bezra Cam"`
//! (`exclusive_caps=1` é necessário para o Chrome/Chromium listar a câmera).
//! Os quadros são escritos em YUYV (4:2:2), o formato mais aceito pelos apps.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

use crate::{bgr24_to_yuyv, i420_to_yuyv, Error, Frame, Result};

/// Instrução mostrada quando não há dispositivo v4l2loopback.
pub const SETUP_HINT: &str =
    "instale o v4l2loopback e carregue o módulo: sudo modprobe v4l2loopback exclusive_caps=1 card_label=\"Bezra Cam\"";

const V4L2_BUF_TYPE_VIDEO_OUTPUT: u32 = 2;
const V4L2_FIELD_NONE: u32 = 1;
const V4L2_COLORSPACE_SRGB: u32 = 8;
const V4L2_CAP_VIDEO_OUTPUT: u32 = 0x0000_0002;
const V4L2_CAP_DEVICE_CAPS: u32 = 0x8000_0000;
const V4L2_PIX_FMT_YUYV: u32 = u32::from_le_bytes(*b"YUYV");

#[repr(C)]
#[derive(Clone, Copy)]
struct V4l2Capability {
    driver: [u8; 16],
    card: [u8; 32],
    bus_info: [u8; 32],
    version: u32,
    capabilities: u32,
    device_caps: u32,
    reserved: [u32; 3],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct V4l2PixFormat {
    width: u32,
    height: u32,
    pixelformat: u32,
    field: u32,
    bytesperline: u32,
    sizeimage: u32,
    colorspace: u32,
    priv_: u32,
    flags: u32,
    ycbcr_enc: u32,
    quantization: u32,
    xfer_func: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
union V4l2FormatUnion {
    pix: V4l2PixFormat,
    raw: [u8; 200],
    // a união do kernel contém ponteiros (v4l2_window): alinhamento de ponteiro
    _align: [*const libc::c_void; 0],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct V4l2Format {
    type_: u32,
    fmt: V4l2FormatUnion,
}

const fn ioc(dir: u64, nr: u64, size: usize) -> u64 {
    (dir << 30) | ((size as u64) << 16) | ((b'V' as u64) << 8) | nr
}
const IOC_WRITE: u64 = 1;
const IOC_READ: u64 = 2;
const VIDIOC_QUERYCAP: u64 = ioc(IOC_READ, 0, std::mem::size_of::<V4l2Capability>());
const VIDIOC_S_FMT: u64 = ioc(IOC_READ | IOC_WRITE, 5, std::mem::size_of::<V4l2Format>());

fn cstr(b: &[u8]) -> String {
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..end]).into_owned()
}

/// Informações de um dispositivo /dev/video*.
#[derive(Debug, Clone)]
pub struct DeviceInfo {
    pub path: PathBuf,
    pub driver: String,
    pub card: String,
    pub can_output: bool,
}

fn query(file: &File) -> std::io::Result<V4l2Capability> {
    // SAFETY: estrutura zerada é válida; o ioctl só escreve dentro dela.
    let mut cap: V4l2Capability = unsafe { std::mem::zeroed() };
    // SAFETY: fd válido e ponteiro para estrutura do tamanho codificado no número do ioctl.
    let rc = unsafe { libc::ioctl(file.as_raw_fd(), VIDIOC_QUERYCAP as _, &mut cap) };
    if rc < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(cap)
}

fn info(path: &Path) -> std::io::Result<DeviceInfo> {
    let f = OpenOptions::new().read(true).write(true).open(path)?;
    let cap = query(&f)?;
    let caps = if cap.capabilities & V4L2_CAP_DEVICE_CAPS != 0 { cap.device_caps } else { cap.capabilities };
    Ok(DeviceInfo {
        path: path.to_path_buf(),
        driver: cstr(&cap.driver),
        card: cstr(&cap.card),
        // com exclusive_caps=1 o loopback só anuncia OUTPUT enquanto ninguém escreve
        can_output: caps & V4L2_CAP_VIDEO_OUTPUT != 0,
    })
}

fn is_loopback(d: &DeviceInfo) -> bool {
    d.driver.to_ascii_lowercase().contains("loopback")
}

/// Lista os dispositivos v4l2loopback (o rótulo "Bezra Cam" primeiro).
pub fn loopback_devices() -> Vec<DeviceInfo> {
    let mut list: Vec<DeviceInfo> = std::fs::read_dir("/dev")
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("video"))
        .filter_map(|e| info(&e.path()).ok())
        .filter(is_loopback)
        .collect();
    list.sort_by_key(|d| (!d.card.contains(crate::FRIENDLY_NAME), !d.can_output, d.path.clone()));
    list
}

/// O módulo v4l2loopback está carregado?
pub fn module_loaded() -> bool {
    Path::new("/sys/module/v4l2loopback").exists()
}

pub(crate) struct LoopbackBackend {
    file: File,
    yuyv: Vec<u8>,
    width: usize,
    height: usize,
}

impl LoopbackBackend {
    /// `device` vazio = procura o primeiro v4l2loopback.
    pub(crate) fn start(device: &Path, width: usize, height: usize, _fps: f32) -> Result<Self> {
        let device = if device.as_os_str().is_empty() { None } else { Some(device) };
        let dev = match device {
            Some(p) => {
                let d = info(p)?;
                if !is_loopback(&d) {
                    return Err(Error::NoLoopbackDevice(format!(
                        "{} é do driver \"{}\", não v4l2loopback",
                        p.display(),
                        d.driver
                    )));
                }
                d
            }
            None => loopback_devices().into_iter().next().ok_or_else(|| {
                Error::NoLoopbackDevice(if module_loaded() {
                    format!("o módulo v4l2loopback está carregado, mas nenhum /dev/video* pôde ser aberto (permissão do grupo video?); {SETUP_HINT}")
                } else {
                    format!("o módulo v4l2loopback não está carregado; {SETUP_HINT}")
                })
            })?,
        };
        let file = OpenOptions::new().write(true).open(&dev.path)?;
        let pix = V4l2PixFormat {
            width: width as u32,
            height: height as u32,
            pixelformat: V4L2_PIX_FMT_YUYV,
            field: V4L2_FIELD_NONE,
            bytesperline: (width * 2) as u32,
            sizeimage: (width * height * 2) as u32,
            colorspace: V4L2_COLORSPACE_SRGB,
            ..Default::default()
        };
        let mut fmt = V4l2Format { type_: V4L2_BUF_TYPE_VIDEO_OUTPUT, fmt: V4l2FormatUnion { raw: [0; 200] } };
        fmt.fmt.pix = pix;
        // SAFETY: fd válido; estrutura do tamanho codificado no número do ioctl.
        let rc = unsafe { libc::ioctl(file.as_raw_fd(), VIDIOC_S_FMT as _, &mut fmt) };
        if rc < 0 {
            let e = std::io::Error::last_os_error();
            return Err(Error::CreateFailed(format!(
                "{}: não aceitou YUYV {width}×{height} ({e}); feche os apps que estão usando a câmera e tente de novo",
                dev.path.display()
            )));
        }
        log::info!("Bezra Cam (v4l2loopback) em {} \"{}\": {width}×{height} YUYV", dev.path.display(), dev.card);
        Ok(Self { file, yuyv: vec![0; width * height * 2], width, height })
    }

    pub(crate) fn send_bgr24(&mut self, frame: &[u8]) -> Result<()> {
        bgr24_to_yuyv(frame, self.width, self.height, &mut self.yuyv);
        self.file.write_all(&self.yuyv)?;
        Ok(())
    }

    /// Quadro já do tamanho da saída: I420 BT.601 vai direto para YUYV. `Ok(false)` = não se
    /// aplica (use o caminho geral).
    pub(crate) fn send_direct(&mut self, frame: &Frame<'_>) -> Result<bool> {
        if frame.width() as usize != self.width || frame.height() as usize != self.height {
            return Ok(false);
        }
        if !i420_to_yuyv(frame, &mut self.yuyv)? {
            return Ok(false);
        }
        self.file.write_all(&self.yuyv)?;
        Ok(true)
    }

    pub(crate) fn is_connected(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ioctl_numbers_match_kernel() {
        assert_eq!(std::mem::size_of::<V4l2Capability>(), 104);
        assert_eq!(VIDIOC_QUERYCAP, 0x8068_5600);
        if cfg!(target_pointer_width = "64") {
            assert_eq!(std::mem::size_of::<V4l2Format>(), 208);
            assert_eq!(VIDIOC_S_FMT, 0xc0d0_5605);
        } else {
            assert_eq!(std::mem::size_of::<V4l2Format>(), 204);
            assert_eq!(VIDIOC_S_FMT, 0xc0cc_5605);
        }
    }

    #[test]
    fn missing_module_is_reported() {
        if module_loaded() {
            return;
        }
        let e = LoopbackBackend::start(Path::new(""), 1280, 720, 30.0).err().expect("sem v4l2loopback");
        assert!(e.to_string().contains("v4l2loopback"), "{e}");
    }
}
