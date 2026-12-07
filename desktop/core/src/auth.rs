//! Autenticação mútua por PIN (desafio-resposta HMAC-SHA256).
//!
//! O PIN nunca trafega na rede. Cada lado prova que conhece o PIN assinando os dois
//! nonces aleatórios da sessão:
//!
//! * cliente (PC):    `HMAC(PIN, "BZMC-C" ‖ nonce_celular ‖ nonce_pc)`
//! * servidor (cel.): `HMAC(PIN, "BZMC-S" ‖ nonce_pc ‖ nonce_celular)`
//!
//! Observação honesta: um PIN de 6 dígitos impede conexões não autorizadas (o celular
//! bloqueia após tentativas erradas), mas não é criptografia forte contra quem grava o
//! handshake na mesma rede. O áudio não é cifrado — use em redes de confiança.

use hmac::{Hmac, Mac};
use sha2::Sha256;

use crate::protocol::{MAC_LEN, NONCE_LEN};

type HmacSha256 = Hmac<Sha256>;

pub const LABEL_CLIENT: &[u8] = b"BZMC-C";
pub const LABEL_SERVER: &[u8] = b"BZMC-S";
/// Canal de vídeo (desde 1.3.0).
pub const LABEL_VIDEO: &[u8] = b"BZMC-V";

fn mac(pin: &str, label: &[u8], a: &[u8; NONCE_LEN], b: &[u8; NONCE_LEN]) -> HmacSha256 {
    let mut m = HmacSha256::new_from_slice(pin.trim().as_bytes()).expect("HMAC aceita qualquer chave");
    m.update(label);
    m.update(a);
    m.update(b);
    m
}

pub fn client_mac(pin: &str, nonce_server: &[u8; NONCE_LEN], nonce_client: &[u8; NONCE_LEN]) -> [u8; MAC_LEN] {
    mac(pin, LABEL_CLIENT, nonce_server, nonce_client).finalize().into_bytes().into()
}

pub fn server_mac(pin: &str, nonce_client: &[u8; NONCE_LEN], nonce_server: &[u8; NONCE_LEN]) -> [u8; MAC_LEN] {
    mac(pin, LABEL_SERVER, nonce_client, nonce_server).finalize().into_bytes().into()
}

/// Comparação em tempo constante.
pub fn verify_server(pin: &str, nonce_client: &[u8; NONCE_LEN], nonce_server: &[u8; NONCE_LEN], got: &[u8; MAC_LEN]) -> bool {
    mac(pin, LABEL_SERVER, nonce_client, nonce_server).verify_slice(got).is_ok()
}

pub fn verify_client(pin: &str, nonce_server: &[u8; NONCE_LEN], nonce_client: &[u8; NONCE_LEN], got: &[u8; MAC_LEN]) -> bool {
    mac(pin, LABEL_CLIENT, nonce_server, nonce_client).verify_slice(got).is_ok()
}

fn video_hmac(pin: &str, nonce_server: &[u8; NONCE_LEN], nonce_client: &[u8; NONCE_LEN], session_id: u32) -> HmacSha256 {
    let mut m = mac(pin, LABEL_VIDEO, nonce_server, nonce_client);
    m.update(&session_id.to_le_bytes());
    m
}

/// Prova do canal de vídeo: `HMAC-SHA256(PIN, "BZMC-V" ‖ nonce_cel ‖ nonce_pc ‖ u32 sessão LE)`.
///
/// Amarra o canal à sessão de controle já autenticada: sem o PIN não se abre um canal de vídeo,
/// e uma prova gravada não serve para outra sessão (nonces e id de sessão mudam a cada conexão).
pub fn video_mac(pin: &str, nonce_server: &[u8; NONCE_LEN], nonce_client: &[u8; NONCE_LEN], session_id: u32) -> [u8; MAC_LEN] {
    video_hmac(pin, nonce_server, nonce_client, session_id).finalize().into_bytes().into()
}

/// Lado do celular (simulador): comparação em tempo constante.
pub fn verify_video(pin: &str, nonce_server: &[u8; NONCE_LEN], nonce_client: &[u8; NONCE_LEN], session_id: u32, got: &[u8; MAC_LEN]) -> bool {
    video_hmac(pin, nonce_server, nonce_client, session_id).verify_slice(got).is_ok()
}

/// Nonce de 128 bits do gerador do sistema operacional (CSPRNG, sem estado que possa
/// repetir entre processos ou após `fork`).
pub fn random_nonce() -> [u8; NONCE_LEN] {
    use rand::RngCore;
    let mut n = [0u8; NONCE_LEN];
    rand::rngs::OsRng.fill_bytes(&mut n);
    n
}

/// Normaliza o que o usuário digitou: só dígitos.
pub fn normalize_pin(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_digit()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mutual_auth() {
        let ns = [1u8; 16];
        let nc = [2u8; 16];
        let c = client_mac("482913", &ns, &nc);
        assert!(verify_client("482913", &ns, &nc, &c));
        assert!(!verify_client("482914", &ns, &nc, &c));
        let s = server_mac("482913", &nc, &ns);
        assert!(verify_server("482913", &nc, &ns, &s));
        // rótulos distintos: a resposta do cliente não serve como resposta do servidor
        assert_ne!(c, s);
        assert!(!verify_server("482913", &nc, &ns, &c));
    }

    /// Vetor fixo — o mesmo valor é verificado no teste do Android (ProtocolTest.kt).
    #[test]
    fn known_vector() {
        let ns: [u8; 16] = core::array::from_fn(|i| i as u8);
        let nc: [u8; 16] = core::array::from_fn(|i| 0xF0 | i as u8);
        let hex: String = client_mac("123456", &ns, &nc).iter().map(|b| format!("{b:02x}")).collect();
        // fixado: se mudar, o PC deixa de conversar com o celular
        assert_eq!(hex, "03418ebce5925342afcfdddc3b2ed71d96c15671c006e56c7c52c7a80454ed6a");
    }

    /// Vetor fixo do canal de vídeo — o mesmo valor é verificado no teste do Android.
    #[test]
    fn video_known_vector() {
        let nonce_cel = [0x11u8; 16];
        let nonce_pc = [0x22u8; 16];
        let m = video_mac("482913", &nonce_cel, &nonce_pc, 0x0102_0304);
        let hex: String = m.iter().map(|b| format!("{b:02x}")).collect();
        println!("mac_v = {hex}");
        assert_eq!(hex, "1bf7025b804c4baf9b805401303bdbd6e209d8dfdbbed24c83c19cca4903b74e");
        assert!(verify_video("482913", &nonce_cel, &nonce_pc, 0x0102_0304, &m));
        assert!(!verify_video("482913", &nonce_cel, &nonce_pc, 0x0102_0305, &m), "outra sessão");
        assert!(!verify_video("482914", &nonce_cel, &nonce_pc, 0x0102_0304, &m), "outro PIN");
        assert!(!verify_video("482913", &nonce_pc, &nonce_cel, 0x0102_0304, &m), "nonces trocados");
        // rótulo próprio: não coincide com as provas do controle
        assert_ne!(m, client_mac("482913", &nonce_cel, &nonce_pc));
    }

    #[test]
    fn nonces_are_bound_in_order() {
        // trocar os nonces de lugar (reflexão) ou reaproveitar a prova com outro nonce falha
        let ns = [1u8; 16];
        let nc = [2u8; 16];
        let c = client_mac("482913", &ns, &nc);
        assert!(!verify_client("482913", &nc, &ns, &c));
        assert!(!verify_client("482913", &ns, &[3u8; 16], &c));
        let s = server_mac("482913", &nc, &ns);
        assert!(!verify_server("482913", &ns, &nc, &s));
        let mut bad = s;
        bad[31] ^= 1;
        assert!(!verify_server("482913", &nc, &ns, &bad));
    }

    #[test]
    fn nonces_are_random() {
        let a = random_nonce();
        let b = random_nonce();
        assert_ne!(a, b);
        assert_ne!(a, [0u8; NONCE_LEN]);
    }

    #[test]
    fn pin_normalization() {
        assert_eq!(normalize_pin(" 48-29 13 "), "482913");
    }
}
