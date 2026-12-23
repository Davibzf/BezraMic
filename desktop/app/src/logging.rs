//! Log em arquivo (o app não tem console no Windows): ajuda a diagnosticar quedas.
//! Fica em [`crate::paths::log_dir`], como na 1.3.x.

const LOG_MAX_BYTES: u64 = 2 * 1024 * 1024;

/// Arquivo de log com tamanho limitado: passou de `max` bytes, vira `<nome>.1` (o `.1`
/// anterior é descartado) e recomeça vazio. Conferido a cada gravação, não só ao abrir o app.
struct RotatingLog {
    path: std::path::PathBuf,
    file: Option<std::fs::File>,
    len: u64,
    max: u64,
}

impl RotatingLog {
    fn open(path: std::path::PathBuf, max: u64) -> std::io::Result<Self> {
        let file = std::fs::OpenOptions::new().create(true).append(true).open(&path)?;
        let len = file.metadata().map(|m| m.len()).unwrap_or(0);
        Ok(Self { path, file: Some(file), len, max })
    }

    fn rotate(&mut self) {
        // fecha antes de renomear (no Windows não dá para renomear um arquivo aberto)
        self.file = None;
        let mut old = self.path.clone().into_os_string();
        old.push(".1");
        let _ = std::fs::remove_file(&old);
        let renamed = std::fs::rename(&self.path, &old).is_ok();
        // sem conseguir renomear (arquivo preso por outro programa): recomeça o mesmo arquivo
        let file = std::fs::OpenOptions::new().create(true).write(true).append(renamed).truncate(!renamed).open(&self.path);
        self.file = file.ok();
        self.len = 0;
    }
}

impl std::io::Write for RotatingLog {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.len >= self.max || self.file.is_none() {
            self.rotate();
        }
        let Some(f) = self.file.as_mut() else { return Ok(buf.len()) }; // sem arquivo: descarta
        let n = f.write(buf)?;
        self.len += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.as_mut().map_or(Ok(()), |f| f.flush())
    }
}

/// Liga o log em `bezra-mic.log` (com `RUST_LOG` para mudar o nível).
pub fn init() {
    let mut b = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info,bezra_mic_core=info"));
    b.format_timestamp_millis();
    if let Some(dir) = crate::paths::log_dir() {
        if std::fs::create_dir_all(&dir).is_ok() {
            // mantém o arquivo pequeno: passou de 2 MB, guarda o anterior em .1 e recomeça
            if let Ok(f) = RotatingLog::open(dir.join("bezra-mic.log"), LOG_MAX_BYTES) {
                b.target(env_logger::Target::Pipe(Box::new(f)));
            }
        }
    }
    b.init();
    log::info!("Bezra Mic {} iniciado", env!("CARGO_PKG_VERSION"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn log_rotates_when_big() {
        let dir = std::env::temp_dir().join(format!("bzmic-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("app.log");
        let mut log = RotatingLog::open(path.clone(), 100).unwrap();
        for _ in 0..30 {
            log.write_all(b"0123456789").unwrap();
        }
        log.flush().unwrap();
        let cur = std::fs::metadata(&path).unwrap().len();
        let old = std::fs::metadata(dir.join("app.log.1")).unwrap().len();
        assert!(cur <= 100, "atual: {cur}");
        assert!((100..=110).contains(&old), "anterior: {old}");
        let _ = std::fs::remove_dir_all(dir);
    }
}
