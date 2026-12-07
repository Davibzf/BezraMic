//! Relógio do PC e estimativa do deslocamento para o relógio do celular (`CLOCK`/`CLOCK_REPLY`).
//!
//! O celular carimba cada quadro de vídeo com o instante de captura no relógio dele. Para saber
//! a latência ponta a ponta (captura → quadro decodificado no PC) é preciso converter esse
//! carimbo para o relógio do PC:
//!
//! ```text
//! desloc = t_cel − (t_envio + RTT/2)        (amostra de menor RTT da janela)
//! captura_no_pc = ts_captura − desloc
//! ```
//!
//! A amostra de menor RTT é a que menos sofreu fila na rede, então a hipótese "ida = volta"
//! erra menos nela. A janela é curta (16 amostras ≈ 30 s) para acompanhar a deriva dos relógios.

use std::collections::VecDeque;
use std::sync::OnceLock;
use std::time::Instant;

use parking_lot::Mutex;

static EPOCH: OnceLock<Instant> = OnceLock::new();

/// Microssegundos num relógio monotônico do processo (o `t_pc` do `CLOCK` e todos os carimbos
/// de vídeo do lado do PC usam este relógio).
pub fn now_us() -> u64 {
    let e = EPOCH.get_or_init(Instant::now);
    u64::try_from(e.elapsed().as_micros()).unwrap_or(u64::MAX)
}

/// Converte um `Instant` para o mesmo relógio de [`now_us`].
pub fn instant_us(t: Instant) -> u64 {
    let e = *EPOCH.get_or_init(Instant::now);
    u64::try_from(t.saturating_duration_since(e).as_micros()).unwrap_or(u64::MAX)
}

const WINDOW: usize = 16;
/// Respostas com RTT acima disso não dizem nada útil sobre o relógio.
const MAX_RTT_US: u64 = 2_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClockEstimate {
    /// `relógio_do_celular − relógio_do_pc`, em µs.
    pub offset_us: i64,
    /// RTT da amostra usada.
    pub rtt_us: u32,
    /// Amostras na janela.
    pub samples: u32,
}

impl ClockEstimate {
    /// Converte um carimbo do celular (µs) para o relógio do PC ([`now_us`]).
    pub fn phone_to_pc_us(&self, phone_us: u64) -> u64 {
        (phone_us as i128 - self.offset_us as i128).clamp(0, u64::MAX as i128) as u64
    }
}

#[derive(Debug, Clone, Copy)]
struct Sample {
    rtt_us: u64,
    offset_us: i64,
}

/// Estimador do deslocamento de relógio (thread-safe; atualizado pela thread de controle e
/// lido pela de vídeo).
#[derive(Default)]
pub struct ClockSync {
    window: Mutex<VecDeque<Sample>>,
    best: Mutex<Option<ClockEstimate>>,
}

impl ClockSync {
    pub fn new() -> Self {
        Self::default()
    }

    /// Esquece tudo (nova sessão: o relógio do celular pode ter outra origem).
    pub fn reset(&self) {
        self.window.lock().clear();
        *self.best.lock() = None;
    }

    /// Registra uma resposta: `t_send` e `t_recv` no relógio do PC, `t_phone` no do celular.
    /// Devolve `false` se a amostra foi descartada.
    pub fn add_sample(&self, t_send_us: u64, t_phone_us: u64, t_recv_us: u64) -> bool {
        if t_recv_us < t_send_us {
            return false;
        }
        let rtt = t_recv_us - t_send_us;
        if rtt > MAX_RTT_US {
            return false;
        }
        let offset = t_phone_us as i128 - (t_send_us as i128 + (rtt / 2) as i128);
        let Ok(offset_us) = i64::try_from(offset) else { return false };
        let mut w = self.window.lock();
        if w.len() == WINDOW {
            w.pop_front();
        }
        w.push_back(Sample { rtt_us: rtt, offset_us });
        let s = w.iter().min_by_key(|s| s.rtt_us).copied().expect("janela não vazia");
        *self.best.lock() = Some(ClockEstimate { offset_us: s.offset_us, rtt_us: s.rtt_us as u32, samples: w.len() as u32 });
        true
    }

    pub fn estimate(&self) -> Option<ClockEstimate> {
        *self.best.lock()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_min_rtt_sample() {
        let c = ClockSync::new();
        assert!(c.estimate().is_none());
        // celular adiantado 1 s; ida 1 ms, volta 9 ms (fila): offset errado em 4 ms
        assert!(c.add_sample(10_000, 10_000 + 1_000 + 1_000_000, 20_000));
        let e = c.estimate().unwrap();
        assert_eq!(e.rtt_us, 10_000);
        assert_eq!(e.offset_us, 1_000_000 - 4_000);
        // amostra limpa (1 ms + 1 ms): passa a valer
        assert!(c.add_sample(100_000, 100_000 + 1_000 + 1_000_000, 102_000));
        let e = c.estimate().unwrap();
        assert_eq!(e.rtt_us, 2_000);
        assert_eq!(e.offset_us, 1_000_000);
        assert_eq!(e.samples, 2);
        assert_eq!(e.phone_to_pc_us(5_000_000), 4_000_000);
        // amostras absurdas são ignoradas
        assert!(!c.add_sample(10, 0, 5));
        assert!(!c.add_sample(0, 0, MAX_RTT_US + 1));
        // a janela desliza: a amostra boa sai depois de WINDOW amostras novas
        for i in 0..WINDOW as u64 {
            let t = 1_000_000 + i * 1000;
            c.add_sample(t, t + 3_000 + 2_000_000, t + 6_000);
        }
        let e = c.estimate().unwrap();
        assert_eq!(e.offset_us, 2_000_000);
        assert_eq!(e.samples, WINDOW as u32);
        c.reset();
        assert!(c.estimate().is_none());
    }

    #[test]
    fn monotonic_now() {
        let a = now_us();
        let b = now_us();
        assert!(b >= a);
        assert!(instant_us(Instant::now()) >= a);
    }
}
