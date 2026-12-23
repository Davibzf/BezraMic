//! Pastas do app. As de dados são **as mesmas da 1.3.x (Tauri)**: os pareamentos, os PINs e as
//! preferências dos usuários continuam onde estavam depois da atualização.
//!
//! | | Windows | Linux | macOS |
//! |---|---|---|---|
//! | configuração (`settings.json`) | `%APPDATA%\br.com.bezratech.mic` | `~/.config/br.com.bezratech.mic` | `~/Library/Application Support/br.com.bezratech.mic` |
//! | dados locais (atualizações baixadas) | `%LOCALAPPDATA%\br.com.bezratech.mic` | `~/.local/share/br.com.bezratech.mic` | `~/Library/Application Support/br.com.bezratech.mic` |
//! | logs | `%LOCALAPPDATA%\br.com.bezratech.mic\logs` | `~/.local/share/br.com.bezratech.mic/logs` | `~/.local/share/br.com.bezratech.mic/logs` |

use std::path::{Path, PathBuf};

/// Identificador do app (o mesmo `identifier` do Tauri na 1.3.x).
pub const APP_ID: &str = "br.com.bezratech.mic";

/// Igual ao `app_config_dir()` do Tauri (que usa `dirs::config_dir()`).
pub fn config_dir() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join(APP_ID))
}

/// Igual ao `app_local_data_dir()` do Tauri (que usa `dirs::data_local_dir()`).
pub fn local_data_dir() -> Option<PathBuf> {
    dirs::data_local_dir().map(|d| d.join(APP_ID))
}

/// Pasta dos logs, igual à da 1.3.x: `%LOCALAPPDATA%` (Windows), senão `$XDG_DATA_HOME`, senão
/// `~/.local/share` (Linux e macOS).
pub fn log_dir() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("XDG_DATA_HOME").map(PathBuf::from))
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local").join("share")))?;
    Some(base.join(APP_ID).join("logs"))
}

/// Pasta de recursos instalados junto com o app (`adb/`, `windows/`, `vcam/`).
///
/// * Windows: `<pasta do exe>\resources\` (o mesmo layout do instalador da 1.3.x:
///   `resources\adb`, `resources\windows`, `resources\vcam`).
/// * Linux: `<exe>/../lib/bezra-mic/resources` (pacotes .deb/AppImage com o binário em
///   `usr/bin`), depois `/usr/lib/bezra-mic/resources`, depois `<exe>/resources`.
/// * macOS: `<exe>/../Resources/resources` (dentro do `.app`).
///
/// Em desenvolvimento (`cargo run`), cai em `desktop/app/resources`.
/// Quem usa aceita tanto `<recursos>/adb` quanto `<recursos>/resources/adb`.
pub fn resource_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let exe = exe.canonicalize().unwrap_or(exe);
    let dir = exe.parent()?;
    let found = resource_candidates(dir).into_iter().find(|p| p.is_dir());
    #[cfg(debug_assertions)]
    let found = found.or_else(|| Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("resources")).filter(|p| p.is_dir()));
    found
}

/// Candidatos em ordem de preferência, a partir da pasta do executável.
pub fn resource_candidates(exe_dir: &Path) -> Vec<PathBuf> {
    if cfg!(windows) {
        vec![exe_dir.join("resources")]
    } else if cfg!(target_os = "macos") {
        vec![exe_dir.join("..").join("Resources").join("resources"), exe_dir.join("resources")]
    } else {
        vec![exe_dir.join("..").join("lib").join("bezra-mic").join("resources"), PathBuf::from("/usr/lib/bezra-mic/resources"), exe_dir.join("resources")]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_dirs_match_tauri() {
        let cfg = config_dir().unwrap();
        let local = local_data_dir().unwrap();
        assert!(cfg.ends_with(APP_ID) && local.ends_with(APP_ID));
        #[cfg(target_os = "linux")]
        {
            // mesmas regras do Tauri: XDG ou ~/.config e ~/.local/share
            let home = PathBuf::from(std::env::var_os("HOME").unwrap());
            let xdg_cfg = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or(home.join(".config"));
            let xdg_data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or(home.join(".local/share"));
            assert_eq!(cfg, xdg_cfg.join(APP_ID));
            assert_eq!(local, xdg_data.join(APP_ID));
        }
        #[cfg(windows)]
        {
            assert_eq!(cfg, PathBuf::from(std::env::var_os("APPDATA").unwrap()).join(APP_ID));
            assert_eq!(local, PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap()).join(APP_ID));
        }
        #[cfg(target_os = "macos")]
        assert!(cfg.to_string_lossy().contains("Library/Application Support"));
        assert!(log_dir().unwrap().ends_with(Path::new(APP_ID).join("logs")));
    }

    #[test]
    fn resource_layout() {
        let c = resource_candidates(Path::new("/opt/x/bin"));
        if cfg!(windows) {
            assert_eq!(c, vec![PathBuf::from("/opt/x/bin/resources")]);
        } else if cfg!(target_os = "macos") {
            assert_eq!(c[0], PathBuf::from("/opt/x/bin/../Resources/resources"));
        } else {
            assert_eq!(c[0], PathBuf::from("/opt/x/bin/../lib/bezra-mic/resources"));
            assert_eq!(c[1], PathBuf::from("/usr/lib/bezra-mic/resources"));
            assert_eq!(c[2], PathBuf::from("/opt/x/bin/resources"));
        }
        // em desenvolvimento acha desktop/app/resources
        #[cfg(debug_assertions)]
        assert!(resource_dir().is_some_and(|d| d.join("adb").is_dir() || d.join("windows").is_dir()));
    }
}
