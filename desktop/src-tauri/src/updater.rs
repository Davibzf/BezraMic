//! Atualização automática pelo próprio app: consulta a última versão publicada no GitHub,
//! baixa o instalador em segundo plano e, com um clique, instala por cima e reabre o app.
//!
//! Segurança: só baixa por HTTPS dos endereços do GitHub, confere o tamanho e, quando o
//! GitHub informa, o SHA-256 do arquivo antes de executar.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;
use sha2::{Digest, Sha256};

pub const REPO: &str = "Davibzf/BezraMic";
pub const RELEASES_PAGE: &str = "https://github.com/Davibzf/BezraMic/releases/latest";
const WINDOWS_ASSET: &str = "BezraMic-Windows-Setup.exe";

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
    let asset = rel.assets.into_iter().find(|a| a.name == WINDOWS_ASSET);
    let notes = rel.body.unwrap_or_default();
    Ok(Some(Release { version: rel.tag_name.trim_start_matches('v').to_string(), notes: notes.chars().take(600).collect(), asset }))
}

fn allowed_host(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else { return false };
    let host = rest.split(['/', ':']).next().unwrap_or("");
    host == "github.com" || host.ends_with(".githubusercontent.com")
}

/// Baixa o instalador para a pasta temporária, informando o progresso (0 a 1).
pub fn download(asset: &Asset, dir: &Path, progress: impl Fn(f32)) -> Result<PathBuf, String> {
    if !allowed_host(&asset.browser_download_url) {
        return Err("endereço de download inesperado".into());
    }
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let dest = dir.join(&asset.name);
    let tmp = dir.join(format!("{}.part", asset.name));
    // o GitHub redireciona para objects.githubusercontent.com; o ureq segue os redirecionamentos
    let resp = agent()
        .get(&asset.browser_download_url)
        .timeout(Duration::from_secs(600))
        .call()
        .map_err(|e| format!("falha no download: {e}"))?;
    if !allowed_host(resp.get_url()) {
        return Err("download redirecionado para um endereço inesperado".into());
    }
    let mut reader = resp.into_reader();
    let mut file = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut got = 0u64;
    let mut last = -1i32;
    loop {
        let n = reader.read(&mut buf).map_err(|e| format!("falha no download: {e}"))?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        hasher.update(&buf[..n]);
        got += n as u64;
        let pct = (got as f32 / asset.size.max(1) as f32 * 100.0) as i32;
        if pct != last {
            last = pct;
            progress((pct as f32 / 100.0).min(1.0));
        }
    }
    file.flush().map_err(|e| e.to_string())?;
    drop(file);
    if got != asset.size {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("download incompleto ({got} de {} bytes)", asset.size));
    }
    if let Some(d) = asset.digest.as_deref().and_then(|d| d.strip_prefix("sha256:")) {
        let hex: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
        if !hex.eq_ignore_ascii_case(d) {
            let _ = std::fs::remove_file(&tmp);
            return Err("o arquivo baixado não confere (SHA-256 diferente)".into());
        }
    }
    let _ = std::fs::remove_file(&dest);
    std::fs::rename(&tmp, &dest).map_err(|e| e.to_string())?;
    Ok(dest)
}

/// Executa o instalador em modo passivo (só a barra de progresso), por cima da versão atual,
/// e reabre o app ao terminar. Quem chama deve fechar o app logo em seguida.
#[cfg(windows)]
pub fn launch_installer(path: &Path) -> Result<(), String> {
    std::process::Command::new(path)
        .args(["/P", "/R", "/UPDATE"])
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("não consegui abrir o instalador: {e}"))
}

#[cfg(not(windows))]
pub fn launch_installer(_path: &Path) -> Result<(), String> {
    Err("atualização automática disponível só no Windows".into())
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let p = super::download(&asset, &dir, |_| {}).unwrap();
        assert_eq!(std::fs::metadata(&p).unwrap().len(), asset.size);
        let _ = std::fs::remove_dir_all(dir);
    }
}
