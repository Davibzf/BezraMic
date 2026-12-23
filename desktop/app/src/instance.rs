//! Uma janela só: a segunda cópia do app avisa a primeira (que se mostra) e sai.
//!
//! Usa um socket local com nome (pipe nomeado no Windows, socket abstrato no Linux, arquivo em
//! /tmp no macOS), com o usuário no nome para não misturar sessões de pessoas diferentes.

use std::io::{Read, Write};

use interprocess::local_socket::{prelude::*, GenericNamespaced, ListenerOptions, Stream};

fn sock_name() -> String {
    let user = std::env::var("USERNAME").or_else(|_| std::env::var("USER")).unwrap_or_default();
    let user: String = user.chars().filter(|c| c.is_ascii_alphanumeric()).take(32).collect();
    format!("{}.{}.sock", crate::paths::APP_ID, user)
}

/// Tenta ser a primeira cópia. `Ok(true)`: somos a primeira e `on_show` será chamada quando
/// outra cópia for aberta. `Ok(false)`: já havia uma aberta (ela foi avisada).
pub fn claim(on_show: impl Fn() + Send + 'static) -> std::io::Result<bool> {
    let name = sock_name();
    // já existe uma? avisa e sai
    if let Ok(mut s) = Stream::connect(name.clone().to_ns_name::<GenericNamespaced>()?) {
        let _ = s.write_all(b"show\n");
        let _ = s.flush();
        return Ok(false);
    }
    let listener = match ListenerOptions::new().name(name.to_ns_name::<GenericNamespaced>()?).create_sync() {
        Ok(l) => l,
        // corrida com outra cópia abrindo junto: ela ganhou
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => return Ok(false),
        Err(e) => return Err(e),
    };
    std::thread::Builder::new().name("bzmic-instance".into()).spawn(move || {
        for conn in listener.incoming() {
            let Ok(mut c) = conn else { continue };
            let mut buf = [0u8; 16];
            // basta a mensagem curta; qualquer conexão conta como "mostre a janela"
            let _ = c.read(&mut buf);
            on_show();
        }
    })?;
    Ok(true)
}
