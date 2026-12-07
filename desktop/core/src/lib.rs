//! Bezra Mic — núcleo do receptor desktop.
//!
//! * [`protocol`] — formato dos quadros (idêntico ao app Android).
//! * [`auth`] — autenticação mútua por PIN.
//! * [`session`] — cliente TCP/UDP com medição de RTT.
//! * [`playout`] — jitter buffer adaptativo, PLC e compensação de deriva.
//! * [`output`] — saídas de áudio (microfone virtual + retorno).
//! * [`discovery`] — descoberta automática na rede local.
//! * [`adb`] — transporte por cabo USB.

pub mod adb;
pub mod auth;
pub mod discovery;
pub mod dsp;
pub mod output;
pub mod playout;
pub mod protocol;
pub mod session;
pub mod sim;
