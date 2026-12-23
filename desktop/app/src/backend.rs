//! O que a interface pede ao "lado de dentro": o motor de verdade ([`Engine`]) ou a
//! demonstração com dados fictícios ([`crate::demo`], para revisar o visual e tirar capturas).

use std::sync::Arc;

use crate::engine::{Engine, Snapshot};
use crate::preview::{FrameSink, PreviewSize};

pub trait Backend: Send + Sync + 'static {
    fn snapshot(&self) -> Snapshot;
    fn connect_wifi(&self, address: &str, pin: Option<String>, device_id: Option<String>) -> Result<(), String>;
    fn connect_usb(&self, serial: &str, pin: Option<String>) -> Result<(), String>;
    fn disconnect(&self);
    fn forget_device(&self, id: &str);
    fn refresh_usb(&self);
    fn set_output(&self, name: Option<String>);
    fn set_monitor(&self, enabled: bool, name: Option<String>);
    fn set_gain(&self, db: f32, persist: bool);
    fn set_noise(&self, mode: String);
    fn set_latency(&self, profile: String);
    fn set_pref(&self, key: &str, value: &serde_json::Value) -> Result<(), String>;
    fn toggle_mute(&self);
    fn install_update(self: Arc<Self>) -> Result<(), String>;
    fn install_windows_virtual_mic(&self) -> Result<String, String>;
    fn create_linux_virtual_mic(&self) -> Result<(), String>;
    fn set_media_mode(&self, mode: &str) -> Result<(), String>;
    fn set_camera(&self, id: &str) -> Result<(), String>;
    fn set_video_format(&self, resolution: &str, fps: u8, kbps: u16) -> Result<(), String>;
    fn set_mirror(&self, mode: &str) -> Result<(), String>;
    fn set_torch(&self, on: bool) -> Result<(), String>;
    fn set_av_sync(&self, on: bool) -> Result<(), String>;
    fn refresh_cameras(&self) -> Result<(), String>;
    fn set_vcam(&self, enabled: bool, height: Option<u16>) -> Result<(), String>;
    fn install_vcam(&self) -> Result<String, String>;
    fn start_preview(&self, sink: FrameSink, size: Arc<PreviewSize>, max_fps: u32) -> Result<(), String>;
    fn stop_preview(&self);
    fn set_window_visible(&self, visible: bool);
    fn set_shortcut_ok(&self, ok: bool);
    fn take_updated_version(&self) -> Option<String>;
    fn shutdown(&self);
}

impl Backend for Engine {
    fn snapshot(&self) -> Snapshot {
        Engine::snapshot(self)
    }
    fn connect_wifi(&self, address: &str, pin: Option<String>, device_id: Option<String>) -> Result<(), String> {
        Engine::connect_wifi(self, address, pin, device_id)
    }
    fn connect_usb(&self, serial: &str, pin: Option<String>) -> Result<(), String> {
        Engine::connect_usb(self, serial, pin)
    }
    fn disconnect(&self) {
        Engine::disconnect(self)
    }
    fn forget_device(&self, id: &str) {
        Engine::forget_device(self, id)
    }
    fn refresh_usb(&self) {
        // o resultado chega pelo estado emitido
        let _ = Engine::refresh_usb(self);
    }
    fn set_output(&self, name: Option<String>) {
        Engine::set_output(self, name)
    }
    fn set_monitor(&self, enabled: bool, name: Option<String>) {
        Engine::set_monitor(self, enabled, name)
    }
    fn set_gain(&self, db: f32, persist: bool) {
        Engine::set_gain(self, db, persist)
    }
    fn set_noise(&self, mode: String) {
        Engine::set_noise(self, mode)
    }
    fn set_latency(&self, profile: String) {
        Engine::set_latency(self, profile)
    }
    fn set_pref(&self, key: &str, value: &serde_json::Value) -> Result<(), String> {
        Engine::set_pref(self, key, value)
    }
    fn toggle_mute(&self) {
        Engine::toggle_mute(self)
    }
    fn install_update(self: Arc<Self>) -> Result<(), String> {
        Engine::install_update(&self)
    }
    fn install_windows_virtual_mic(&self) -> Result<String, String> {
        Engine::install_windows_virtual_mic(self).map(str::to_string)
    }
    fn create_linux_virtual_mic(&self) -> Result<(), String> {
        Engine::create_linux_virtual_mic(self)
    }
    fn set_media_mode(&self, mode: &str) -> Result<(), String> {
        Engine::set_media_mode(self, mode)
    }
    fn set_camera(&self, id: &str) -> Result<(), String> {
        Engine::set_camera(self, id)
    }
    fn set_video_format(&self, resolution: &str, fps: u8, kbps: u16) -> Result<(), String> {
        Engine::set_video_format(self, resolution, fps, kbps)
    }
    fn set_mirror(&self, mode: &str) -> Result<(), String> {
        Engine::set_mirror(self, mode)
    }
    fn set_torch(&self, on: bool) -> Result<(), String> {
        Engine::set_torch(self, on)
    }
    fn set_av_sync(&self, on: bool) -> Result<(), String> {
        Engine::set_av_sync(self, on)
    }
    fn refresh_cameras(&self) -> Result<(), String> {
        Engine::refresh_cameras(self)
    }
    fn set_vcam(&self, enabled: bool, height: Option<u16>) -> Result<(), String> {
        Engine::set_vcam(self, enabled, height)
    }
    fn install_vcam(&self) -> Result<String, String> {
        Engine::install_vcam(self)
    }
    fn start_preview(&self, sink: FrameSink, size: Arc<PreviewSize>, max_fps: u32) -> Result<(), String> {
        Engine::start_preview(self, sink, size, max_fps)
    }
    fn stop_preview(&self) {
        Engine::stop_preview(self)
    }
    fn set_window_visible(&self, visible: bool) {
        Engine::set_window_visible(self, visible)
    }
    fn set_shortcut_ok(&self, ok: bool) {
        Engine::set_shortcut_ok(self, ok)
    }
    fn take_updated_version(&self) -> Option<String> {
        Engine::take_updated_version(self)
    }
    fn shutdown(&self) {
        Engine::shutdown(self)
    }
}
