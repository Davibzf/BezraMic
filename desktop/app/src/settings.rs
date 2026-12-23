//! Preferências persistidas em `settings.json` na pasta de configuração do app.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct SavedDevice {
    pub id: String,
    pub name: String,
    /// PIN de pareamento (6 dígitos) — guardado localmente para reconectar sem digitar.
    pub pin: String,
    pub last_addr: Option<String>,
    pub usb_serial: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub output_device: Option<String>,
    pub monitor_device: Option<String>,
    pub monitor_enabled: bool,
    pub gain_db: f32,
    pub latency: String,
    /// Redução de ruído no PC: off | soft | normal | strong.
    pub noise: String,
    pub auto_reconnect: bool,
    pub connect_on_start: bool,
    pub start_minimized: bool,
    pub close_to_tray: bool,
    pub theme: String,
    pub mute_shortcut: String,
    pub devices: Vec<SavedDevice>,
    pub last_device: Option<String>,
    pub last_transport: Option<String>,
    /// O que transmitir: audio | camera | both (padrão: só áudio, como antes da câmera).
    pub media_mode: String,
    /// Câmera preferida por celular (id do aparelho → id da câmera informado pelo celular).
    pub camera_by_device: BTreeMap<String, String>,
    /// 480p | 720p | 1080p
    pub video_resolution: String,
    /// 30 | 60
    pub video_fps: u8,
    /// Taxa do vídeo em kb/s (0 = automática).
    pub video_kbps: u16,
    /// Espelhar a imagem: auto | on | off
    pub video_mirror: String,
    pub torch: bool,
    /// Atrasa a câmera virtual para casar com o microfone.
    pub av_sync: bool,
    /// Câmera virtual "Bezra Cam" ligada.
    pub vcam_enabled: bool,
    /// O usuário já ligou/desligou a Bezra Cam alguma vez (senão ela liga sozinha ao usar a câmera).
    pub vcam_touched: bool,
    /// Tamanho de saída da câmera virtual: 720 | 1080.
    pub vcam_height: u16,
    /// Números (fps, latência) sobre a prévia.
    pub preview_overlay: bool,
    /// Prévia da câmera visível na janela.
    pub preview_visible: bool,
    /// Versão do app na última vez que abriu (aviso "atualizado para a versão X").
    pub last_version: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            output_device: None,
            monitor_device: None,
            monitor_enabled: false,
            gain_db: 0.0,
            latency: "balanced".into(),
            noise: "normal".into(),
            auto_reconnect: true,
            connect_on_start: true,
            start_minimized: false,
            close_to_tray: true,
            theme: "dark".into(),
            mute_shortcut: "CommandOrControl+Shift+M".into(),
            devices: Vec::new(),
            last_device: None,
            last_transport: None,
            media_mode: "audio".into(),
            camera_by_device: BTreeMap::new(),
            video_resolution: "720p".into(),
            video_fps: 30,
            video_kbps: 0,
            video_mirror: "auto".into(),
            torch: false,
            av_sync: false,
            vcam_enabled: false,
            vcam_touched: false,
            vcam_height: 720,
            preview_overlay: true,
            preview_visible: true,
            last_version: None,
        }
    }
}

impl Settings {
    pub fn load(path: &PathBuf) -> Settings {
        let Ok(text) = fs::read_to_string(path) else { return Settings::default() };
        match serde_json::from_str(&text) {
            Ok(s) => s,
            Err(e) => {
                // arquivo estragado: guarda uma cópia (com os pareamentos) antes de usar o padrão,
                // senão a próxima gravação apagaria tudo sem deixar rastro
                log::warn!("settings.json ilegível ({e}); usando o padrão");
                set_aside_bad(path);
                Settings::default()
            }
        }
    }

    /// Grava de forma atômica (arquivo temporário + rename) para nunca corromper.
    ///
    /// O arquivo guarda os PINs de pareamento: fica na pasta de configuração do usuário
    /// (no Windows, `%APPDATA%`, já restrita ao usuário) e, no Linux/macOS, com permissão 0600.
    pub fn save(&self, path: &PathBuf) {
        if let Some(dir) = path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let tmp = path.with_extension("json.tmp");
        let Ok(s) = serde_json::to_string_pretty(self) else { return };
        match write_private(&tmp, s.as_bytes()).and_then(|_| fs::rename(&tmp, path)) {
            Ok(()) => {}
            Err(e) => {
                let _ = fs::remove_file(&tmp);
                log::warn!("não consegui salvar as preferências: {e}");
            }
        }
    }

    pub fn device(&self, id: &str) -> Option<&SavedDevice> {
        self.devices.iter().find(|d| d.id == id)
    }

    pub fn device_by_serial(&self, serial: &str) -> Option<&SavedDevice> {
        self.devices.iter().find(|d| d.usb_serial.as_deref() == Some(serial))
    }

    pub fn upsert_device(&mut self, d: SavedDevice) {
        if let Some(x) = self.devices.iter_mut().find(|x| x.id == d.id) {
            x.name = d.name;
            x.pin = d.pin;
            if d.last_addr.is_some() {
                x.last_addr = d.last_addr;
            }
            if d.usb_serial.is_some() {
                x.usb_serial = d.usb_serial;
            }
        } else {
            self.devices.push(d);
        }
    }
}

/// Renomeia o arquivo ilegível para `settings.json.bad-<segundos unix>`.
fn set_aside_bad(path: &Path) {
    let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let mut bad = path.as_os_str().to_owned();
    bad.push(format!(".bad-{ts}"));
    // no Windows o antivírus/indexador pode estar com o arquivo aberto por um instante
    let tries = if cfg!(windows) { 3 } else { 1 };
    for i in 0..tries {
        match fs::rename(path, &bad) {
            Ok(()) => {
                log::warn!("cópia do arquivo ilegível: {}", Path::new(&bad).display());
                return;
            }
            Err(e) if i + 1 == tries => log::warn!("não consegui guardar o settings.json ilegível: {e}"),
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(50)),
        }
    }
}

/// Cria/trunca o arquivo legível só pelo dono (Unix) e grava tudo no disco.
fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        opts.mode(0o600);
        // arquivo antigo, criado antes com outra permissão
        if let Ok(m) = fs::metadata(path) {
            if m.permissions().mode() & 0o077 != 0 {
                let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
            }
        }
    }
    let mut f = opts.open(path)?;
    f.write_all(data)?;
    f.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_and_loads_privately() {
        let dir = std::env::temp_dir().join(format!("bzmic-settings-{}", std::process::id()));
        let path = dir.join("settings.json");
        let mut s = Settings::default();
        s.upsert_device(SavedDevice { id: "a".into(), name: "Moto".into(), pin: "123456".into(), ..Default::default() });
        s.save(&path);
        assert_eq!(Settings::load(&path), s);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn keeps_unreadable_file_aside() {
        let dir = std::env::temp_dir().join(format!("bzmic-settings-bad-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        fs::write(&path, b"{ \"devices\": [ estragado").unwrap();
        assert_eq!(Settings::load(&path), Settings::default());
        assert!(!path.exists());
        let bad: Vec<_> = fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert!(bad.iter().any(|n| n.starts_with("settings.json.bad-")), "{bad:?}");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn old_settings_keep_audio_only() {
        // arquivo de uma versão sem câmera: tudo de vídeo vem do padrão (só áudio)
        let s: Settings = serde_json::from_str(r#"{"gain_db": 3.0, "latency": "ultra"}"#).unwrap();
        assert_eq!(s.media_mode, "audio");
        assert_eq!(s.video_resolution, "720p");
        assert_eq!(s.video_fps, 30);
        assert!(!s.vcam_enabled && !s.torch);
        assert_eq!(s.gain_db, 3.0);
    }
}
