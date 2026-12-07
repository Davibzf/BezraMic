//! Preferências persistidas em `settings.json` na pasta de configuração do app.

use std::fs;
use std::path::PathBuf;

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
        }
    }
}

impl Settings {
    pub fn load(path: &PathBuf) -> Settings {
        fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    /// Grava de forma atômica (arquivo temporário + rename) para nunca corromper.
    pub fn save(&self, path: &PathBuf) {
        if let Some(dir) = path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let tmp = path.with_extension("json.tmp");
        if let Ok(s) = serde_json::to_string_pretty(self) {
            if fs::write(&tmp, s).is_ok() {
                let _ = fs::rename(&tmp, path);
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
