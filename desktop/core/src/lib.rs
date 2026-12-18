//! Bezra Mic — núcleo do receptor desktop.
//!
//! * [`protocol`] — formato dos quadros (idêntico ao app Android).
//! * [`auth`] — autenticação mútua por PIN.
//! * [`session`] — cliente TCP/UDP com medição de RTT.
//! * [`playout`] — jitter buffer adaptativo, PLC e compensação de deriva.
//! * [`output`] — saídas de áudio (microfone virtual + retorno).
//! * [`discovery`] — descoberta automática na rede local.
//! * [`adb`] — transporte por cabo USB.
//! * [`video`] — canal de vídeo da câmera (H.264 → quadros), [`yuv`] — conversões de cor.
//! * [`security`] — negociação de versão do transporte e recusa de rebaixamento.
//! * [`clock`] — sincronia de relógio com o celular, [`avsync`] — números de latência A/V.

pub mod adb;
pub mod auth;
pub mod avsync;
pub mod clock;
pub mod discovery;
pub mod dsp;
pub mod output;
pub mod playout;
pub mod probe;
pub mod protocol;
pub mod security;
pub mod session;
pub mod sim;
pub mod video;
pub mod yuv;
