//! Conexão por cabo USB via ADB (`adb forward`): o PC abre a porta local 48650 (e 48652 para o
//! vídeo) e o ADB as encaminha, pelo cabo, para o servidor do app no celular. Latência de cabo,
//! imune a Wi-Fi.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// Prazo para comandos do ADB: com o servidor travado ou um aparelho em estado estranho o
/// `adb` pode ficar parado indefinidamente, e quem chama (a interface) não pode travar junto.
const ADB_TIMEOUT: Duration = Duration::from_secs(15);
/// Teto da saída guardada de um comando (a do adb é pequena; o resto é descartado).
const OUTPUT_MAX: usize = 1 << 20;
/// Depois que o processo termina, quanto esperar pelo resto da saída.
const OUTPUT_GRACE: Duration = Duration::from_millis(500);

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
    /// O servidor do adb já foi iniciado por [`Adb::ensure_server`] (compartilhado entre clones).
    server_started: Arc<AtomicBool>,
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
            // entradas relativas ("." ou vazias) resolveriam contra a pasta atual: um `adb.exe`
            // plantado ali seria executado (binary planting). Só caminhos absolutos.
            for d in std::env::split_paths(&path).filter(|d| d.is_absolute()) {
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
        candidates.into_iter().find(|p| p.is_file()).map(Adb::with_exe)
    }

    fn with_exe(exe: PathBuf) -> Adb {
        Adb { exe, server_started: Arc::new(AtomicBool::new(false)) }
    }

    /// Garante o servidor do adb rodando **antes** dos comandos com saída em pipe: se um
    /// `adb devices` iniciasse o servidor, o daemon herdaria o pipe e o fim do arquivo nunca
    /// chegaria (a saída se perdia: "Celular não encontrado no cabo"). Aqui o `start-server`
    /// roda com saídas nulas — nada para herdar. Feito uma vez (até o `kill-server`).
    fn ensure_server(&self) {
        if self.server_started.load(Relaxed) {
            return;
        }
        let mut c = Command::new(&self.exe);
        c.arg("start-server").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            c.creation_flags(0x0800_0000);
        }
        match run(&mut c, ADB_TIMEOUT) {
            Ok(o) if o.status.success() => self.server_started.store(true, Relaxed),
            Ok(o) => log::warn!("adb: start-server terminou com {}", o.status),
            Err(e) => log::warn!("adb: start-server falhou: {e}"),
        }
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
        self.ensure_server();
        let out = run(self.cmd().args(["devices", "-l"]), ADB_TIMEOUT).map_err(|e| format!("Não foi possível executar o ADB: {e}"))?;
        Ok(parse_devices(&String::from_utf8_lossy(&out.stdout)))
    }

    /// `adb -s SERIAL forward tcp:LOCAL tcp:REMOTE`
    pub fn forward(&self, serial: &str, local: u16, remote: u16) -> Result<(), String> {
        if !valid_serial(serial) {
            return Err("Número de série do aparelho inválido".into());
        }
        self.ensure_server();
        let out = run(
            self.cmd().args(["-s", serial, "forward", &format!("tcp:{local}"), &format!("tcp:{remote}")]),
            ADB_TIMEOUT,
        )
        .map_err(|e| format!("Falha ao executar o ADB: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
        }
    }

    /// Túneis da sessão inteira: controle/áudio (48650) e vídeo (48652). Se só o do vídeo
    /// falhar, devolve `Ok(false)` — o áudio funciona e a câmera fica indisponível pelo cabo.
    pub fn forward_media(&self, serial: &str) -> Result<bool, String> {
        use crate::protocol::{TCP_PORT, VIDEO_PORT};
        self.forward(serial, TCP_PORT, TCP_PORT)?;
        match self.forward(serial, VIDEO_PORT, VIDEO_PORT) {
            Ok(()) => Ok(true),
            Err(e) => {
                log::warn!("adb: túnel de vídeo falhou: {e}");
                Ok(false)
            }
        }
    }

    /// Remove os túneis criados por [`Adb::forward_media`].
    pub fn remove_media_forwards(&self, serial: &str) {
        use crate::protocol::{TCP_PORT, VIDEO_PORT};
        self.remove_forward(serial, TCP_PORT);
        self.remove_forward(serial, VIDEO_PORT);
    }

    pub fn remove_forward(&self, serial: &str, local: u16) {
        if valid_serial(serial) {
            self.ensure_server();
            let _ = run(self.cmd().args(["-s", serial, "forward", "--remove", &format!("tcp:{local}")]), ADB_TIMEOUT);
        }
    }

    pub fn kill_server(&self) {
        let _ = run(self.cmd().arg("kill-server"), ADB_TIMEOUT);
        self.server_started.store(false, Relaxed);
    }
}

/// Número de série aceitável para passar ao `adb -s`. Não há shell envolvido (sem injeção
/// de comandos), mas o valor vem do aparelho/configuração: recusa vazio, muito longo,
/// começando com `-` (seria lido como opção) e caracteres fora do que o ADB usa
/// (`R5CT1234ABC`, `emulator-5554`, `192.168.0.5:5555`, `adb-XYZ._adb-tls-connect._tcp`).
pub fn valid_serial(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && !s.starts_with('-')
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':' | b'[' | b']' | b'%' | b'@'))
}

/// Executa com prazo: lê stdout/stderr em threads (evita travar com o pipe cheio) e mata o
/// processo se passar do tempo.
fn run(cmd: &mut Command, timeout: Duration) -> std::io::Result<Output> {
    let mut child = cmd.spawn()?;
    let out_t = Drain::start(child.stdout.take());
    let err_t = Drain::start(child.stderr.take());
    let status = wait_deadline(&mut child, timeout)?;
    // se um processo filho do adb (o servidor iniciado agora) herdou o pipe, o fim do arquivo
    // nunca chega: espera só um pouco e fica com o que já chegou em vez de perder tudo
    let until = Instant::now() + OUTPUT_GRACE;
    let stdout = out_t.finish(until);
    let stderr = err_t.finish(until);
    match status {
        Some(status) => Ok(Output { status, stdout, stderr }),
        None => Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "o ADB não respondeu a tempo")),
    }
}

/// Leitura incremental de um pipe em thread própria: o que chega vai para um buffer
/// compartilhado (até [`OUTPUT_MAX`]), então a saída está disponível mesmo sem fim de arquivo.
struct Drain {
    buf: Arc<Mutex<Vec<u8>>>,
    done: mpsc::Receiver<()>,
}

impl Drain {
    fn start<R: Read + Send + 'static>(src: Option<R>) -> Drain {
        let buf = Arc::new(Mutex::new(Vec::new()));
        let (tx, done) = mpsc::channel();
        let b2 = buf.clone();
        thread::spawn(move || {
            if let Some(mut r) = src {
                let mut chunk = [0u8; 4096];
                loop {
                    match r.read(&mut chunk) {
                        Ok(0) => break,
                        Ok(n) => {
                            let mut b = b2.lock().unwrap_or_else(|e| e.into_inner());
                            let room = OUTPUT_MAX.saturating_sub(b.len());
                            b.extend_from_slice(&chunk[..n.min(room)]);
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                        Err(_) => break,
                    }
                }
            }
            let _ = tx.send(());
        });
        Drain { buf, done }
    }

    /// Espera o fim do arquivo até `until` e devolve o que chegou (completo ou não).
    fn finish(self, until: Instant) -> Vec<u8> {
        let _ = self.done.recv_timeout(until.saturating_duration_since(Instant::now()));
        std::mem::take(&mut *self.buf.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

fn wait_deadline(child: &mut Child, timeout: Duration) -> std::io::Result<Option<std::process::ExitStatus>> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(st) = child.try_wait()? {
            return Ok(Some(st));
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(None);
        }
        thread::sleep(Duration::from_millis(20));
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

    #[test]
    fn serial_validation() {
        for ok in ["R5CT1234ABC", "emulator-5554", "192.168.0.5:5555", "adb-R5CT-abc._adb-tls-connect._tcp", "[fe80::1%wlan0]:5555"] {
            assert!(valid_serial(ok), "{ok}");
        }
        for bad in ["", "-H", "--remove-all", "a b", "x;rm -rf /", "a\nb", "$(id)", "a\"b"] {
            assert!(!valid_serial(bad), "{bad:?}");
        }
        assert!(!valid_serial(&"a".repeat(129)));
    }

    /// O ADB recebe exatamente `-s SERIAL forward tcp:P tcp:P` para as duas portas (a mesma
    /// validação de série vale para o túnel de vídeo).
    #[cfg(unix)]
    #[test]
    fn forward_media_uses_both_ports() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("bzmic-adb-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("log");
        let _ = std::fs::remove_file(&log);
        let exe = dir.join("adb");
        std::fs::write(&exe, format!("#!/bin/sh\necho \"$@\" >> '{}'\n", log.display())).unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        let adb = Adb::with_exe(exe);
        // outra thread de teste pode fazer fork enquanto o script ainda está aberto para escrita
        // (ETXTBSY, "Text file busy"): só no teste, então tenta de novo
        let mut first = adb.forward_media("R5CT1234ABC");
        for _ in 0..50 {
            if !matches!(&first, Err(e) if e.contains("Text file busy")) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
            first = adb.forward_media("R5CT1234ABC");
        }
        assert_eq!(first, Ok(true));
        adb.remove_media_forwards("R5CT1234ABC");
        assert!(adb.forward_media("-H").is_err());
        let got = std::fs::read_to_string(&log).unwrap();
        // o `start-server` roda uma vez por processo: depende da ordem dos testes, então fica fora da comparação
        assert!(got.lines().filter(|l| *l == "start-server").count() <= 1);
        assert_eq!(
            got.lines().filter(|l| *l != "start-server").collect::<Vec<_>>(),
            [
                "-s R5CT1234ABC forward tcp:48650 tcp:48650",
                "-s R5CT1234ABC forward tcp:48652 tcp:48652",
                "-s R5CT1234ABC forward --remove tcp:48650",
                "-s R5CT1234ABC forward --remove tcp:48652",
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_ignores_noise() {
        assert!(parse_devices("").is_empty());
        assert!(parse_devices("List of devices attached\n\n   \n").is_empty());
        assert!(parse_devices("garbage\nmore garbage device").is_empty());
        let d = parse_devices("List of devices attached\nonlyserial\n");
        assert!(d.is_empty(), "linha sem estado não vira aparelho");
    }

    #[cfg(unix)]
    #[test]
    fn run_times_out() {
        let t0 = Instant::now();
        let r = run(Command::new("sleep").arg("5").stdout(Stdio::piped()).stderr(Stdio::piped()), Duration::from_millis(200));
        assert!(r.is_err());
        assert!(t0.elapsed() < Duration::from_secs(2));
        let ok = run(Command::new("echo").arg("oi").stdout(Stdio::piped()).stderr(Stdio::piped()), Duration::from_secs(5)).unwrap();
        assert_eq!(String::from_utf8_lossy(&ok.stdout).trim(), "oi");
    }

    /// Um processo em segundo plano (como o daemon do adb) herda o pipe e o mantém aberto:
    /// a saída que já chegou não pode se perder nem a chamada travar até o prazo.
    #[cfg(unix)]
    #[test]
    fn output_survives_inherited_pipe() {
        let t0 = Instant::now();
        let out = run(
            Command::new("sh").args(["-c", "echo x; sleep 30 &"]).stdout(Stdio::piped()).stderr(Stdio::piped()),
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "x");
        assert!(t0.elapsed() < Duration::from_secs(3), "{:?}", t0.elapsed());
    }
}
