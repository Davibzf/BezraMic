//! Negociação da versão do transporte e política contra rebaixamento.
//!
//! O protocolo v1 autentica os dois lados pelo PIN, mas a mídia trafega **em claro**. O transporte
//! protegido (v2, cifrado e autenticado por biblioteca estabelecida) está especificado em
//! `docs/TRANSPORTE-CIFRADO.md` e ainda não foi implementado; este módulo já fixa as regras de
//! negociação para que, quando ele existir, nenhum lado caia para texto claro sem que o usuário veja:
//!
//! * O HELLO continua com `versão = 1` no fio (PCs e celulares antigos exigem exatamente 1). Um celular
//!   com transporte protegido anuncia `CAP_SECURE` em `HELLO.flags`; um celular configurado para só
//!   aceitar o modo protegido anuncia também `REQUIRE_SECURE`. Lados antigos ignoram esses bits.
//! * Se os dois lados suportam o v2, usa-se o v2 — nunca o v1.
//! * Com a política [`SecurityPolicy::ProtectedLan`], o PC **recusa** pela rede (Wi-Fi, ancoragem) um
//!   celular sem `CAP_SECURE` em vez de seguir em claro. O cabo USB (ADB em `127.0.0.1` com transporte
//!   TCP) continua liberado: a mídia não sai do cabo.
//! * Um celular que exige o modo protegido é recusado por um PC que não o suporta (mensagem clara).
//!
//! Limite: o HELLO não é autenticado, então um atacante na rede pode apagar `CAP_SECURE`. Por isso a
//! defesa é a política no PC (e, no v2, a transcrição do handshake entra na derivação das chaves).

use std::net::SocketAddr;

use crate::protocol::{hello_flags, Transport, PROTO_VERSION};

/// Versão do transporte protegido (cifrado), negociada por `CAP_SECURE`. Não vai no campo `versão`
/// do HELLO, que continua 1 por compatibilidade.
pub const PROTO_VERSION_SECURE: u16 = 2;

/// Este build implementa o transporte protegido? Enquanto `false`, o PC nunca escolhe o v2 e a
/// política [`SecurityPolicy::ProtectedLan`] recusa toda conexão pela rede (o cabo USB segue).
pub const LOCAL_SECURE_SUPPORTED: bool = false;

/// Política do PC para conexões pela rede.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SecurityPolicy {
    /// Comportamento até a 1.3.2: aceita o v1 (mídia em claro) na rede, com aviso na interface.
    #[default]
    Compatible,
    /// Pela rede, só o transporte protegido; recusa sessão v1 em vez de rebaixar. USB liberado.
    ProtectedLan,
}

/// Transporte combinado com o celular.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Negotiated {
    /// v1: autenticado por PIN, mídia em claro.
    PlainV1,
    /// v2: cifrado e autenticado (ver `docs/TRANSPORTE-CIFRADO.md`).
    SecureV2,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NegotiationError {
    #[error("versão de protocolo incompatível ({0}): atualize o app do celular e o do PC")]
    UnsupportedVersion(u16),
    #[error(
        "conexão recusada: o modo protegido está ligado e este celular só oferece conexão sem criptografia pela rede. \
         Atualize o app do celular, use o cabo USB ou desligue o modo protegido"
    )]
    InsecureRefused,
    #[error("este celular exige conexão protegida (cifrada), que esta versão do PC não oferece: atualize o Bezra Mic do PC")]
    PeerRequiresSecure,
}

/// Conexão pelo cabo: ADB encaminha `127.0.0.1` até o app, sempre com transporte TCP. A ancoragem USB
/// é uma rede comum e conta como rede.
pub fn is_cable(peer: &SocketAddr, transport: Transport) -> bool {
    peer.ip().is_loopback() && transport == Transport::Tcp
}

/// Decide o transporte a partir do HELLO do celular. Nunca devolve [`Negotiated::PlainV1`] quando os
/// dois lados suportam o v2, nem quando a política exige proteção pela rede.
pub fn negotiate(
    policy: SecurityPolicy,
    hello_version: u16,
    hello_flags: u16,
    peer: &SocketAddr,
    transport: Transport,
    local_secure: bool,
) -> Result<Negotiated, NegotiationError> {
    if hello_version != PROTO_VERSION {
        return Err(NegotiationError::UnsupportedVersion(hello_version));
    }
    if local_secure && hello_flags & hello_flags::CAP_SECURE != 0 {
        return Ok(Negotiated::SecureV2);
    }
    if hello_flags & hello_flags::REQUIRE_SECURE != 0 {
        return Err(NegotiationError::PeerRequiresSecure);
    }
    if policy == SecurityPolicy::ProtectedLan && !is_cable(peer, transport) {
        return Err(NegotiationError::InsecureRefused);
    }
    Ok(Negotiated::PlainV1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hello_flags::{CAP_SECURE, CAP_VIDEO, REQUIRE_SECURE};

    fn lan() -> SocketAddr {
        "192.168.0.10:48650".parse().unwrap()
    }
    fn usb() -> SocketAddr {
        "127.0.0.1:48650".parse().unwrap()
    }

    #[test]
    fn compatible_keeps_old_phones_working() {
        for t in [Transport::Udp, Transport::Tcp] {
            assert_eq!(negotiate(SecurityPolicy::Compatible, 1, 0, &lan(), t, false), Ok(Negotiated::PlainV1));
            assert_eq!(negotiate(SecurityPolicy::Compatible, 1, CAP_VIDEO, &lan(), t, true), Ok(Negotiated::PlainV1));
        }
        assert_eq!(negotiate(SecurityPolicy::Compatible, 1, 0, &usb(), Transport::Tcp, false), Ok(Negotiated::PlainV1));
    }

    #[test]
    fn protected_refuses_plain_session_on_network_without_fallback() {
        for t in [Transport::Udp, Transport::Tcp] {
            assert_eq!(negotiate(SecurityPolicy::ProtectedLan, 1, 0, &lan(), t, false), Err(NegotiationError::InsecureRefused));
            assert_eq!(negotiate(SecurityPolicy::ProtectedLan, 1, CAP_VIDEO, &lan(), t, true), Err(NegotiationError::InsecureRefused));
        }
        // celular anuncia v2 mas este PC não tem: continua recusado (não rebaixa)
        assert_eq!(negotiate(SecurityPolicy::ProtectedLan, 1, CAP_SECURE, &lan(), Transport::Udp, false), Err(NegotiationError::InsecureRefused));
        // UDP em loopback não é o cabo (o USB usa TCP pelo ADB)
        assert_eq!(negotiate(SecurityPolicy::ProtectedLan, 1, 0, &usb(), Transport::Udp, false), Err(NegotiationError::InsecureRefused));
    }

    #[test]
    fn protected_does_not_block_usb_cable() {
        assert_eq!(negotiate(SecurityPolicy::ProtectedLan, 1, 0, &usb(), Transport::Tcp, false), Ok(Negotiated::PlainV1));
        let v6: SocketAddr = "[::1]:48650".parse().unwrap();
        assert_eq!(negotiate(SecurityPolicy::ProtectedLan, 1, 0, &v6, Transport::Tcp, false), Ok(Negotiated::PlainV1));
    }

    #[test]
    fn secure_wins_whenever_both_sides_support_it() {
        for p in [SecurityPolicy::Compatible, SecurityPolicy::ProtectedLan] {
            for (addr, t) in [(lan(), Transport::Udp), (usb(), Transport::Tcp)] {
                assert_eq!(negotiate(p, 1, CAP_SECURE, &addr, t, true), Ok(Negotiated::SecureV2));
                assert_eq!(negotiate(p, 1, CAP_SECURE | REQUIRE_SECURE, &addr, t, true), Ok(Negotiated::SecureV2));
            }
        }
    }

    #[test]
    fn phone_that_requires_secure_is_never_served_in_clear() {
        for p in [SecurityPolicy::Compatible, SecurityPolicy::ProtectedLan] {
            for (addr, t) in [(lan(), Transport::Udp), (usb(), Transport::Tcp)] {
                assert_eq!(negotiate(p, 1, CAP_SECURE | REQUIRE_SECURE, &addr, t, false), Err(NegotiationError::PeerRequiresSecure));
            }
        }
    }

    #[test]
    fn incompatible_versions_are_refused() {
        for v in [0u16, 2, 3, u16::MAX] {
            assert_eq!(negotiate(SecurityPolicy::Compatible, v, 0, &lan(), Transport::Udp, true), Err(NegotiationError::UnsupportedVersion(v)));
        }
    }

    #[test]
    fn this_build_has_no_secure_transport_yet() {
        // trava: ligar isto exige o transporte de docs/TRANSPORTE-CIFRADO.md implementado nos dois lados
        const { assert!(!LOCAL_SECURE_SUPPORTED) };
        assert_eq!(PROTO_VERSION_SECURE, PROTO_VERSION + 1);
    }
}
