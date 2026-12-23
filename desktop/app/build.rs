//! Compila a interface (ui/*.slint) e, no Windows, põe ícone, versão e manifesto no .exe.

fn main() {
    // estilo dos widgets padrão não é usado (os controles são próprios); "fluent" é o mais leve
    let config = slint_build::CompilerConfiguration::new().with_style("fluent".into());
    slint_build::compile_with_config("ui/app.slint", config).expect("interface Slint");
    println!("cargo:rerun-if-changed=fonts");
    println!("cargo:rerun-if-changed=icons/icon.ico");

    let target_windows = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows");
    let host_windows = std::env::var("HOST").is_ok_and(|h| h.contains("windows"));
    // o compilador de recursos (rc.exe) só existe num Windows; fora dele (cargo check cruzado) pula
    if target_windows && host_windows {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("icons/icon.ico")
            .set("ProductName", "Bezra Mic")
            .set("FileDescription", "Bezra Mic")
            .set("CompanyName", "Bezratech")
            .set("LegalCopyright", "© 2026 Bezratech")
            .set_manifest(MANIFEST);
        res.compile().expect("recursos do Windows");
    }
}

/// DPI por monitor, controles comuns v6 (caixas de diálogo do sistema) e UTF-8.
const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity type="win32" name="br.com.bezratech.mic" version="1.0.0.0"/>
  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
    </dependentAssembly>
  </dependency>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
      <activeCodePage xmlns="http://schemas.microsoft.com/SMI/2019/WindowsSettings">UTF-8</activeCodePage>
    </windowsSettings>
  </application>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
    </application>
  </compatibility>
</assembly>
"#;
