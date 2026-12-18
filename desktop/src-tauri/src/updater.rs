//! Atualização automática pelo próprio app: consulta a última versão publicada no GitHub,
//! baixa o instalador em segundo plano e, com um clique, instala por cima e reabre o app.
//!
//! Segurança: só baixa por HTTPS dos endereços do GitHub (inclusive em cada redirecionamento),
//! exige o SHA-256 informado pela API do GitHub, confere tamanho e hash ao baixar e confere o
//! hash de novo logo antes de executar, com o arquivo travado contra escrita (Windows).
//! Se o app foi compilado com `BEZRA_AUTHENTICODE_PUBLISHER` (CN do certificado de assinatura de
//! código), exige também assinatura Authenticode válida desse editor antes de executar.

use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Deserialize;
use sha2::{Digest, Sha256};

pub const REPO: &str = "Davibzf/BezraMic";
pub const RELEASES_PAGE: &str = "https://github.com/Davibzf/BezraMic/releases/latest";
const WINDOWS_ASSET: &str = "BezraMic-Windows-Setup.exe";
/// Limite de sanidade para o instalador (o real tem poucas dezenas de MB).
const MAX_ASSET_SIZE: u64 = 512 * 1024 * 1024;
const MAX_REDIRECTS: usize = 5;

/// Editor (CN) exigido na assinatura Authenticode do instalador, definido na compilação pelo CI
/// quando há certificado de assinatura de código. `None` (ou vazio) = sem exigência (até 1.3.2).
#[cfg_attr(not(windows), allow(dead_code))]
fn expected_publisher() -> Option<&'static str> {
    option_env!("BEZRA_AUTHENTICODE_PUBLISHER").map(str::trim).filter(|s| !s.is_empty())
}

/// Confere o relatório `"<Status>|<Subject>"` de `Get-AuthenticodeSignature`: status `Valid` e
/// o componente `CN=` do assinante exatamente igual ao editor esperado.
#[cfg_attr(not(windows), allow(dead_code))]
fn check_signature_report(report: &str, publisher: &str) -> Result<(), String> {
    let line = report.lines().map(str::trim).rfind(|l| !l.is_empty()).unwrap_or("");
    let (status, subject) = line.split_once('|').unwrap_or((line, ""));
    if status.trim() != "Valid" {
        return Err(format!("o instalador não tem assinatura digital válida ({}). Por segurança, não executei.", status.trim()));
    }
    let cn = subject.split(',').map(str::trim).find_map(|p| p.strip_prefix("CN=")).map(|c| c.trim_matches('"'));
    if cn != Some(publisher) {
        return Err("o instalador foi assinado por outro editor. Por segurança, não executei.".into());
    }
    Ok(())
}

/// Assinatura Authenticode pelo próprio Windows (WinVerifyTrust via `Get-AuthenticodeSignature`).
#[cfg(windows)]
fn verify_publisher(path: &Path, publisher: &str) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    // o caminho entra por variável de ambiente, nunca interpolado no script
    let script = "$s = Get-AuthenticodeSignature -LiteralPath $env:BZ_INSTALLER; \"$($s.Status)|$($s.SignerCertificate.Subject)\"";
    let out = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", script])
        .env("BZ_INSTALLER", path)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("não consegui conferir a assinatura do instalador: {e}"))?;
    check_signature_report(&String::from_utf8_lossy(&out.stdout), publisher)
}

/// Trava de tempo: deixa passar uma vez e recusa novas tentativas por `intervalo`.
///
/// Proteção contra cliques em rajada (ou qualquer laço na interface) abrindo o navegador
/// ou o instalador várias vezes: na 1.1.0 um único clique virava milhares de chamadas e
/// abria milhares de abas. Agora, por mais chamadas que cheguem, só a primeira age.
pub struct Gate {
    last: Mutex<Option<Instant>>,
    interval: Duration,
}

impl Gate {
    pub const fn new(interval: Duration) -> Self {
        Self { last: Mutex::new(None), interval }
    }

    /// `true` só se a última passagem foi há mais de `intervalo` (ou nunca houve).
    pub fn try_pass(&self) -> bool {
        self.try_pass_at(Instant::now())
    }

    fn try_pass_at(&self, now: Instant) -> bool {
        let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        match *last {
            Some(t) if now.saturating_duration_since(t) < self.interval => false,
            _ => {
                *last = Some(now);
                true
            }
        }
    }
}

/// Qualquer abertura de navegador pelo app passa por aqui: no máximo uma a cada 10 s.
pub static BROWSER_GATE: Gate = Gate::new(Duration::from_secs(10));
/// O botão de atualizar age no máximo uma vez a cada 3 s.
pub static UPDATE_CLICK_GATE: Gate = Gate::new(Duration::from_secs(3));

/// Abre `url` no navegador respeitando a trava: chamadas repetidas são ignoradas em silêncio.
pub fn open_in_browser(app: &tauri::AppHandle, url: &str) -> Result<(), String> {
    if !BROWSER_GATE.try_pass() {
        log::warn!("abertura de navegador ignorada (repetida em menos de 10 s): {url}");
        return Ok(());
    }
    use tauri_plugin_opener::OpenerExt;
    app.opener().open_url(url, None::<&str>).map_err(|e| e.to_string())
}

#[derive(Debug, Clone)]
pub struct Release {
    pub version: String,
    pub notes: String,
    pub asset: Option<Asset>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Asset {
    pub name: String,
    pub size: u64,
    pub browser_download_url: String,
    /// "sha256:<hex>" (o GitHub informa em versões recentes)
    #[serde(default)]
    pub digest: Option<String>,
}

impl Asset {
    /// SHA-256 esperado (64 dígitos hexadecimais, minúsculos), se o GitHub informou um válido.
    pub fn sha256(&self) -> Option<String> {
        let d = self.digest.as_deref()?.strip_prefix("sha256:")?;
        (d.len() == 64 && d.bytes().all(|b| b.is_ascii_hexdigit())).then(|| d.to_ascii_lowercase())
    }

    /// Só instala pelo app se der para verificar o arquivo; senão o app abre a página de download.
    pub fn installable(&self) -> bool {
        self.name == WINDOWS_ASSET && self.size > 0 && self.size <= MAX_ASSET_SIZE && self.sha256().is_some() && allowed_host(&self.browser_download_url)
    }
}

#[derive(Deserialize)]
struct ApiRelease {
    tag_name: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<Asset>,
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(30))
        .user_agent(concat!("BezraMic/", env!("CARGO_PKG_VERSION")))
        // respeita proxy configurado no sistema (HTTPS_PROXY), comum em empresas
        .try_proxy_from_env(true)
        // redirecionamentos são seguidos à mão, conferindo o endereço de cada salto
        .redirects(0)
        .build()
}

/// Compara versões "1.2.3" (aceita "v" na frente). `true` se `remote` for mais nova.
pub fn is_newer(remote: &str, current: &str) -> bool {
    fn parse(v: &str) -> Vec<u64> {
        v.trim().trim_start_matches(['v', 'V']).split(['.', '-', '+']).take(3).map(|p| p.parse().unwrap_or(0)).collect()
    }
    let (mut r, mut c) = (parse(remote), parse(current));
    r.resize(3, 0);
    c.resize(3, 0);
    r > c
}

/// Consulta a última versão. `Ok(None)` = já está na mais nova.
pub fn check() -> Result<Option<Release>, String> {
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let rel: ApiRelease = agent()
        .get(&url)
        .set("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| format!("sem acesso ao GitHub: {e}"))?
        .into_json()
        .map_err(|e| format!("resposta inválida do GitHub: {e}"))?;
    if rel.draft || rel.prerelease || !is_newer(&rel.tag_name, env!("CARGO_PKG_VERSION")) {
        return Ok(None);
    }
    // sem SHA-256 do GitHub não dá para conferir o arquivo: oferece só a página de download
    let asset = rel.assets.into_iter().find(|a| a.name == WINDOWS_ASSET).filter(Asset::installable);
    let notes = rel.body.unwrap_or_default();
    Ok(Some(Release { version: rel.tag_name.trim_start_matches('v').to_string(), notes: notes.chars().take(600).collect(), asset }))
}

/// Só HTTPS para `github.com` ou `*.githubusercontent.com`. A autoridade termina no primeiro
/// `/`, `?` ou `#`; credenciais (`@`), barras invertidas e portas fora do padrão são recusadas.
fn allowed_host(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else { return false };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.contains(['@', '\\']) {
        return false;
    }
    let host = match authority.split_once(':') {
        Some((h, "443")) => h,
        Some(_) => return false,
        None => authority,
    }
    .to_ascii_lowercase();
    let label_ok = |l: &str| !l.is_empty() && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    host.split('.').all(label_ok) && (host == "github.com" || host.ends_with(".githubusercontent.com"))
}

/// Segue os redirecionamentos do GitHub (ex.: para `release-assets.githubusercontent.com`)
/// conferindo, a cada salto, se o destino continua sendo um endereço permitido.
fn get_following_redirects(url: &str) -> Result<ureq::Response, String> {
    let agent = agent();
    let mut url = url.to_string();
    for _ in 0..=MAX_REDIRECTS {
        if !allowed_host(&url) {
            return Err("download redirecionado para um endereço inesperado".into());
        }
        let resp = agent.get(&url).timeout(Duration::from_secs(600)).call().map_err(|e| format!("falha no download: {e}"))?;
        if !(300..400).contains(&resp.status()) {
            return Ok(resp);
        }
        // o GitHub sempre responde com endereço absoluto; qualquer outra coisa é recusada
        url = resp.header("Location").ok_or("redirecionamento sem destino")?.trim().to_string();
    }
    Err("redirecionamentos demais no download".into())
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// SHA-256 (hex) de tudo o que ainda resta para ler em `r`.
fn sha256_of(mut r: impl Read) -> std::io::Result<String> {
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = r.read(&mut buf)?;
        if n == 0 {
            return Ok(to_hex(&hasher.finalize()));
        }
        hasher.update(&buf[..n]);
    }
}

/// Baixa o instalador para `dir` (pasta só do app, recriada a cada download), informando o
/// progresso (0 a 1). Devolve o caminho e o SHA-256 conferido.
pub fn download(asset: &Asset, dir: &Path, progress: impl Fn(f32)) -> Result<(PathBuf, String), String> {
    let expected = asset.sha256().ok_or("o GitHub não informou o SHA-256 do instalador")?;
    if !asset.installable() {
        return Err("endereço de download inesperado".into());
    }
    // começa do zero: apaga instaladores antigos e restos de downloads interrompidos
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let dest = dir.join(WINDOWS_ASSET);
    let tmp = dir.join(format!("{WINDOWS_ASSET}.part"));
    let resp = get_following_redirects(&asset.browser_download_url)?;
    let mut reader = resp.into_reader();
    let mut file = File::create(&tmp).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut got = 0u64;
    let mut last = -1i32;
    let res: Result<(), String> = (|| {
        loop {
            let n = reader.read(&mut buf).map_err(|e| format!("falha no download: {e}"))?;
            if n == 0 {
                break;
            }
            got += n as u64;
            if got > asset.size {
                return Err("o arquivo baixado é maior que o esperado".into());
            }
            file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
            hasher.update(&buf[..n]);
            let pct = (got as f32 / asset.size.max(1) as f32 * 100.0) as i32;
            if pct != last {
                last = pct;
                progress((pct as f32 / 100.0).min(1.0));
            }
        }
        file.flush().map_err(|e| e.to_string())?;
        if got != asset.size {
            return Err(format!("download incompleto ({got} de {} bytes)", asset.size));
        }
        if to_hex(&hasher.finalize()) != expected {
            return Err("o arquivo baixado não confere (SHA-256 diferente)".into());
        }
        Ok(())
    })();
    drop(file);
    if let Err(e) = res {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    let _ = std::fs::remove_file(&dest);
    std::fs::rename(&tmp, &dest).map_err(|e| e.to_string())?;
    Ok((dest, expected))
}

/// Abre o instalador impedindo que outro processo o altere ou substitua enquanto o handle
/// estiver aberto (no Windows, compartilhamento só de leitura) e confere o SHA-256 de novo:
/// o arquivo pode ter ficado horas na pasta entre o download e o clique em "Atualizar".
fn open_verified(path: &Path, sha256: &str) -> Result<File, String> {
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 0x0000_0001;
        opts.share_mode(FILE_SHARE_READ);
    }
    let file = opts.open(path).map_err(|e| format!("não consegui abrir o instalador: {e}"))?;
    let got = sha256_of(&file).map_err(|e| format!("não consegui ler o instalador: {e}"))?;
    if !got.eq_ignore_ascii_case(sha256) {
        return Err("o instalador foi alterado depois do download. Por segurança, não executei.".into());
    }
    Ok(file)
}

/// Executa o instalador em modo passivo (só a barra de progresso), por cima da versão atual,
/// e reabre o app ao terminar. Quem chama deve fechar o app logo em seguida.
#[cfg(windows)]
pub fn launch_installer(path: &Path, sha256: &str) -> Result<(), String> {
    // o handle fica aberto até o processo começar: ninguém troca o arquivo entre a
    // conferência e a execução
    let _lock = open_verified(path, sha256)?;
    if let Some(publisher) = expected_publisher() {
        verify_publisher(path, publisher)?;
    }
    std::process::Command::new(path)
        .args(["/P", "/R", "/UPDATE"])
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("não consegui abrir o instalador: {e}"))
}

#[cfg(not(windows))]
pub fn launch_installer(path: &Path, sha256: &str) -> Result<(), String> {
    open_verified(path, sha256)?;
    Err("atualização automática disponível só no Windows".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gate_lets_only_one_through_a_burst() {
        let g = Gate::new(Duration::from_secs(10));
        let t0 = Instant::now();
        assert!(g.try_pass_at(t0));
        // rajada de 10 mil chamadas no mesmo instante (o caso da 1.1.0): nenhuma passa
        let passed = (0..10_000).filter(|i| g.try_pass_at(t0 + Duration::from_micros(*i))).count();
        assert_eq!(passed, 0);
        assert!(!g.try_pass_at(t0 + Duration::from_millis(9_999)));
        assert!(g.try_pass_at(t0 + Duration::from_secs(10)));
        assert!(!g.try_pass_at(t0 + Duration::from_secs(11)));
    }

    #[test]
    fn gate_survives_threads() {
        let g = std::sync::Arc::new(Gate::new(Duration::from_secs(60)));
        let hs: Vec<_> = (0..16)
            .map(|_| {
                let g = g.clone();
                std::thread::spawn(move || (0..500).filter(|_| g.try_pass()).count())
            })
            .collect();
        let total: usize = hs.into_iter().map(|h| h.join().unwrap()).sum();
        assert_eq!(total, 1);
    }

    #[test]
    fn version_compare() {
        assert!(is_newer("v1.0.4", "1.0.3"));
        assert!(is_newer("1.1.0", "1.0.9"));
        assert!(is_newer("v2.0", "1.9.9"));
        assert!(!is_newer("v1.0.3", "1.0.3"));
        assert!(!is_newer("v1.0.2", "1.0.3"));
        assert!(!is_newer("lixo", "1.0.0"));
    }

    #[test]
    fn only_github_hosts() {
        assert!(allowed_host("https://github.com/Davibzf/BezraMic/releases/download/v1/x.exe"));
        assert!(allowed_host("https://objects.githubusercontent.com/abc"));
        assert!(allowed_host("https://release-assets.githubusercontent.com/abc"));
        assert!(!allowed_host("http://github.com/x"));
        assert!(!allowed_host("https://github.com.evil.com/x"));
        assert!(!allowed_host("https://evilgithubusercontent.com/x"));
        assert!(!allowed_host("https://user@evil.com/x"));
        assert!(!allowed_host("https://github.com@evil.com/x"));
        assert!(!allowed_host("https://evil.com#.githubusercontent.com"));
        assert!(!allowed_host("https://evil.com?.githubusercontent.com"));
        assert!(!allowed_host("https://evil.com\\.githubusercontent.com/x"));
        assert!(!allowed_host("https://github.com:8443/x"));
        assert!(!allowed_host("/relative/path"));
        assert!(allowed_host("https://GitHub.com:443/x"));
    }

    fn asset(digest: Option<&str>) -> Asset {
        Asset {
            name: WINDOWS_ASSET.into(),
            size: 10,
            browser_download_url: "https://github.com/Davibzf/BezraMic/releases/download/v1/BezraMic-Windows-Setup.exe".into(),
            digest: digest.map(String::from),
        }
    }

    #[test]
    fn requires_valid_digest() {
        let hex = "AB".repeat(32);
        assert_eq!(asset(Some(&format!("sha256:{hex}"))).sha256(), Some("ab".repeat(32)));
        assert!(asset(Some(&format!("sha256:{hex}"))).installable());
        assert!(!asset(None).installable());
        assert!(!asset(Some("sha256:1234")).installable());
        assert!(!asset(Some(&format!("sha512:{hex}"))).installable());
        assert!(!asset(Some(&format!("sha256:{}", "zz".repeat(32)))).installable());
        let mut a = asset(Some(&format!("sha256:{hex}")));
        a.browser_download_url = "https://evil.com/x.exe".into();
        assert!(!a.installable());
    }

    #[test]
    fn authenticode_report_requires_valid_and_exact_publisher() {
        let ok = "Valid|CN=Bezratech Ltda, O=Bezratech Ltda, L=Cidade, C=BR";
        assert!(check_signature_report(ok, "Bezratech Ltda").is_ok());
        assert!(check_signature_report(&format!("aviso qualquer\r\n{ok}\r\n"), "Bezratech Ltda").is_ok());
        assert!(check_signature_report("NotSigned|", "Bezratech Ltda").is_err());
        assert!(check_signature_report("HashMismatch|CN=Bezratech Ltda", "Bezratech Ltda").is_err());
        assert!(check_signature_report("UnknownError|CN=Bezratech Ltda", "Bezratech Ltda").is_err());
        // outro editor, prefixo/sufixo parecido ou nome só em O=
        assert!(check_signature_report("Valid|CN=Outra Empresa, O=Bezratech Ltda", "Bezratech Ltda").is_err());
        assert!(check_signature_report("Valid|CN=Bezratech Ltda Falsa", "Bezratech Ltda").is_err());
        assert!(check_signature_report("Valid|CN=Bezratech", "Bezratech Ltda").is_err());
        assert!(check_signature_report("", "Bezratech Ltda").is_err());
    }

    #[test]
    fn reverifies_before_running() {
        let dir = std::env::temp_dir().join(format!("bzmic-verify-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("x.exe");
        std::fs::write(&p, b"abc").unwrap();
        let good = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert!(open_verified(&p, good).is_ok());
        std::fs::write(&p, b"abd").unwrap();
        assert!(open_verified(&p, good).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// Teste com a rede de verdade (rodar com `cargo test -- --ignored`): baixa o instalador
/// publicado e confere tamanho/SHA-256 pelo mesmo caminho do app.
#[cfg(test)]
mod live {
    #[test]
    #[ignore]
    fn download_latest_installer() {
        let url = format!("https://api.github.com/repos/{}/releases/latest", super::REPO);
        let rel: serde_json::Value = super::agent().get(&url).call().unwrap().into_json().unwrap();
        let a = rel["assets"].as_array().unwrap().iter().find(|a| a["name"] == super::WINDOWS_ASSET).unwrap();
        let asset: super::Asset = serde_json::from_value(a.clone()).unwrap();
        println!("digest: {:?}", asset.digest);
        let dir = std::env::temp_dir().join("bzmic-upd-test");
        let (p, _) = super::download(&asset, &dir, |_| {}).unwrap();
        assert_eq!(std::fs::metadata(&p).unwrap().len(), asset.size);
        let _ = std::fs::remove_dir_all(dir);
    }
}
