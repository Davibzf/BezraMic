//! Conexão por cabo USB via ADB (`adb forward`): o PC abre a porta local 48650 e o ADB a
//! encaminha, pelo cabo, para o servidor do app no celular. Latência de cabo, imune a Wi-Fi.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdbDevice {
    pub serial: String,
    /// `device`, `unauthorized`, `offline`, …
    pub state: String,
    pub model: String,
}

#[derive(Debug, Clone)]
pub struct Adb {
    exe: PathBuf,
}

#[cfg(windows)]
const ADB_EXE: &str = "adb.exe";
#[cfg(not(windows))]
const ADB_EXE: &str = "adb";

impl Adb {
    /// Procura o ADB: `BEZRA_ADB`, depois a pasta de recursos do app, depois o PATH,
    /// depois locais comuns do Android SDK.
    pub fn locate(resource_dir: Option<&Path>) -> Option<Adb> {
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Ok(p) = std::env::var("BEZRA_ADB") {
            candidates.push(p.into());
        }
        if let Some(r) = resource_dir {
            candidates.push(r.join("resources").join("adb").join(ADB_EXE));
            candidates.push(r.join("adb").join(ADB_EXE));
        }
        if let Some(path) = std::env::var_os("PATH") {
            for d in std::env::split_paths(&path) {
                candidates.push(d.join(ADB_EXE));
            }
        }
        for var in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
            if let Ok(h) = std::env::var(var) {
                candidates.push(Path::new(&h).join("platform-tools").join(ADB_EXE));
            }
        }
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            candidates.push(Path::new(&local).join("Android").join("Sdk").join("platform-tools").join(ADB_EXE));
        }
        candidates.into_iter().find(|p| p.is_file()).map(|exe| Adb { exe })
    }

    pub fn path(&self) -> &Path {
        &self.exe
    }

    fn cmd(&self) -> Command {
        let mut c = Command::new(&self.exe);
        c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW: sem janela de console piscando
        }
        c
    }

    pub fn devices(&self) -> Result<Vec<AdbDevice>, String> {
        let out = self.cmd().args(["devices", "-l"]).output().map_err(|e| format!("Não foi possível executar o ADB: {e}"))?;
        Ok(parse_devices(&String::from_utf8_lossy(&out.stdout)))
    }

    /// `adb -s SERIAL forward tcp:LOCAL tcp:REMOTE`
    pub fn forward(&self, serial: &str, local: u16, remote: u16) -> Result<(), String> {
        let out = self
            .cmd()
            .args(["-s", serial, "forward", &format!("tcp:{local}"), &format!("tcp:{remote}")])
            .output()
            .map_err(|e| format!("Falha ao executar o ADB: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
        }
    }

    pub fn remove_forward(&self, serial: &str, local: u16) {
        let _ = self.cmd().args(["-s", serial, "forward", "--remove", &format!("tcp:{local}")]).output();
    }

    pub fn kill_server(&self) {
        let _ = self.cmd().arg("kill-server").output();
    }
}

pub fn parse_devices(s: &str) -> Vec<AdbDevice> {
    s.lines()
        .skip_while(|l| !l.starts_with("List of devices"))
        .skip(1)
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            let serial = it.next()?.to_string();
            let state = it.next()?.to_string();
            let model = it
                .find_map(|kv| kv.strip_prefix("model:"))
                .map(|m| m.replace('_', " "))
                .unwrap_or_else(|| serial.clone());
            Some(AdbDevice { serial, state, model })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_device_list() {
        let out = "* daemon started successfully\nList of devices attached\n\
                   R5CT1234ABC            device usb:1-1 product:dm3q model:SM_S918B device:dm3q transport_id:1\n\
                   emulator-5554          unauthorized transport_id:2\n\n";
        let d = parse_devices(out);
        assert_eq!(d.len(), 2);
        assert_eq!(d[0].model, "SM S918B");
        assert_eq!(d[0].state, "device");
        assert_eq!(d[1].state, "unauthorized");
        assert_eq!(d[1].model, "emulator-5554");
    }
}
