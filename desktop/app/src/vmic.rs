//! Microfone virtual no Windows: instala o VB-CABLE com um clique (script em
//! `resources/windows/install-virtual-mic.ps1`, também usado pelo instalador do app).

use std::path::Path;

/// Resultado legível para a interface.
#[cfg(windows)]
pub fn install(script: &Path) -> Result<&'static str, String> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    if !script.exists() {
        return Err("Arquivo de instalação não encontrado. Reinstale o Bezra Mic.".into());
    }
    // caminho absoluto: um "powershell.exe" na pasta do app ou no PATH não é executado no lugar
    let powershell = std::env::var_os("SystemRoot")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows"))
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    // ExecutionPolicy Bypass vale só para este processo e só para o nosso script, instalado
    // junto com o app (a política padrão do Windows bloquearia qualquer .ps1)
    let out = Command::new(powershell)
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(script)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("Não consegui iniciar o PowerShell: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout);
    let last = text.lines().rev().map(str::trim).find(|l| !l.is_empty()).unwrap_or("").to_string();
    log::info!("instalação do microfone virtual: {last}");
    interpret(&last)
}

#[cfg(not(windows))]
pub fn install(_script: &Path) -> Result<&'static str, String> {
    Err("A instalação automática é só para Windows.".into())
}

#[cfg_attr(not(windows), allow(dead_code))]
fn interpret(last: &str) -> Result<&'static str, String> {
    match last.split_whitespace().next().unwrap_or("") {
        "ALREADY" => Ok("O microfone virtual já estava instalado."),
        "INSTALLED" => Ok("Microfone virtual instalado! Nos seus apps, escolha “CABLE Output” como microfone."),
        "CANCELLED" => Err("Instalação cancelada. Para o PC reconhecer o celular como microfone, permita as janelas do Windows.".into()),
        "DOWNLOAD_FAILED" => Err("Não consegui baixar o driver. Confira a internet e tente de novo.".into()),
        "BAD_SIGNATURE" => Err("O arquivo baixado não tem a assinatura da VB-Audio. Por segurança, não instalei.".into()),
        "SETUP_NOT_FOUND" => Err("O pacote baixado veio diferente do esperado. Tente de novo mais tarde.".into()),
        "NOT_DETECTED" => Err("O driver foi instalado, mas o Windows ainda não mostrou o dispositivo. Reinicie o PC.".into()),
        _ => Err(format!("Falha ao instalar o microfone virtual: {}", last.strip_prefix("ERROR ").unwrap_or(last))),
    }
}

#[cfg(test)]
mod tests {
    use super::interpret;

    #[test]
    fn maps_script_results() {
        assert!(interpret("INSTALLED").is_ok());
        assert!(interpret("ALREADY").is_ok());
        assert!(interpret("CANCELLED").unwrap_err().contains("cancelada"));
        assert!(interpret("NOT_DETECTED 0").unwrap_err().contains("Reinicie"));
        assert!(interpret("ERROR boom").unwrap_err().contains("boom"));
    }
}
