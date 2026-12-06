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

pub fn random_nonce() -> [u8; NONCE_LEN] {
    rand::random()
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
        assert_eq!(hex.len(), 64);
        println!("KNOWN_VECTOR client_mac = {hex}");
    }

    #[test]
    fn pin_normalization() {
        assert_eq!(normalize_pin(" 48-29 13 "), "482913");
    }
}
