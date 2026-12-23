//! Descoberta automática de celulares na rede local.
//!
//! O PC envia uma consulta em broadcast (para 255.255.255.255 e para o broadcast de cada
//! interface); cada celular com o app ativo responde em unicast. Como a resposta volta
//! para a porta de origem da consulta, o firewall do Windows trata como tráfego de
//! resposta e não exige regra de entrada.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use crate::protocol::{device_id_hex, discovery_query, parse_discovery_reply, sanitize_text, DiscoveryReply, DISCOVERY_PORT};

const QUERY_EVERY: Duration = Duration::from_millis(1500);
const EXPIRE_AFTER: Duration = Duration::from_secs(6);
/// Limite de aparelhos na lista: respostas forjadas com ids aleatórios não podem fazer a
/// tabela crescer sem fim.
const MAX_DEVICES: usize = 64;

#[derive(Debug, Clone)]
pub struct FoundDevice {
    pub id: String,
    pub name: String,
    pub addr: SocketAddr,
    pub busy: bool,
    /// O app do celular tem câmera (1.3.0+): dá para usar como webcam.
    pub cap_video: bool,
    pub last_seen: Instant,
}

pub struct Discovery {
    stop: Arc<AtomicBool>,
    found: Arc<Mutex<HashMap<String, FoundDevice>>>,
    handle: Option<JoinHandle<()>>,
    /// Para acordar a thread na hora de parar (ela dorme até a próxima consulta).
    waker: Option<(UdpSocket, SocketAddr)>,
}

impl Discovery {
    pub fn start() -> std::io::Result<Discovery> {
        let sock = UdpSocket::bind(("0.0.0.0", 0))?;
        sock.set_broadcast(true)?;
        sock.set_read_timeout(Some(QUERY_EVERY))?;
        // a thread dorme no `recv_from` até a próxima consulta (não acorda a cada 200 ms só para
        // olhar o pedido de parada): para parar, um datagrama vazio para a própria porta
        let waker = sock.local_addr().ok().and_then(|a| Some((sock.try_clone().ok()?, SocketAddr::new(Ipv4Addr::LOCALHOST.into(), a.port()))));
        let stop = Arc::new(AtomicBool::new(false));
        let found: Arc<Mutex<HashMap<String, FoundDevice>>> = Default::default();
        let (s2, f2) = (stop.clone(), found.clone());
        let handle = thread::Builder::new().name("bzmic-discovery".into()).spawn(move || run(sock, &s2, &f2))?;
        Ok(Discovery { stop, found, handle: Some(handle), waker })
    }

    pub fn list(&self) -> Vec<FoundDevice> {
        let mut m = self.found.lock();
        m.retain(|_, d| d.last_seen.elapsed() < EXPIRE_AFTER);
        let mut v: Vec<_> = m.values().cloned().collect();
        v.sort_by(|a, b| a.name.cmp(&b.name).then(a.addr.cmp(&b.addr)));
        v
    }
}

impl Drop for Discovery {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some((s, to)) = &self.waker {
            // sem isso a parada ainda acontece, só demora até a próxima consulta (≤ 1,5 s)
            let _ = s.send_to(&[], to);
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn broadcast_targets() -> Vec<SocketAddr> {
    let mut v = vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::BROADCAST), DISCOVERY_PORT)];
    if let Ok(ifs) = if_addrs::get_if_addrs() {
        for i in ifs {
            if i.is_loopback() {
                continue;
            }
            if let if_addrs::IfAddr::V4(a) = i.addr {
                if let Some(b) = a.broadcast {
                    let t = SocketAddr::new(IpAddr::V4(b), DISCOVERY_PORT);
                    if !v.contains(&t) {
                        v.push(t);
                    }
                }
            }
        }
    }
    v
}

fn run(sock: UdpSocket, stop: &AtomicBool, found: &Mutex<HashMap<String, FoundDevice>>) {
    let q = discovery_query();
    let mut last: Option<Instant> = None;
    let mut targets = Vec::new();
    let mut buf = [0u8; 512];
    let mut rounds = 0u32;
    while !stop.load(Relaxed) {
        if last.is_none_or(|t| t.elapsed() >= QUERY_EVERY) {
            last = Some(Instant::now());
            if rounds.is_multiple_of(10) {
                targets = broadcast_targets(); // interfaces mudam (Wi-Fi trocou, ancoragem USB)
            }
            rounds = rounds.wrapping_add(1);
            for t in &targets {
                let _ = sock.send_to(&q, t);
            }
        }
        // espera respostas até a hora da próxima consulta (o `Drop` acorda antes, se preciso)
        let left = last.map_or(QUERY_EVERY, |t| QUERY_EVERY.saturating_sub(t.elapsed()));
        let _ = sock.set_read_timeout(Some(left.max(Duration::from_millis(10))));
        if let Ok((n, from)) = sock.recv_from(&mut buf) {
            if let Some(r) = parse_discovery_reply(&buf[..n]) {
                record(&mut found.lock(), from, r, Instant::now());
            }
        }
    }
}

/// Registra uma resposta de descoberta.
///
/// A descoberta não é autenticada: qualquer um na rede pode responder em nome de um `device_id`
/// conhecido para atrair o PC (e o PIN salvo) para outro endereço. Para dificultar isso, um
/// aparelho já visto continua no endereço original enquanto estiver respondendo; um endereço
/// novo só assume quando o antigo some ([`EXPIRE_AFTER`]) — o caso normal de troca de IP.
fn record(map: &mut HashMap<String, FoundDevice>, from: SocketAddr, r: DiscoveryReply, now: Instant) {
    // o app responde pela própria porta de descoberta; porta TCP 0 é inválida
    if from.port() != DISCOVERY_PORT || r.tcp_port == 0 {
        return;
    }
    let id = device_id_hex(&r.device_id);
    let addr = SocketAddr::new(from.ip(), r.tcp_port);
    let name = sanitize_text(&r.name);
    if let Some(d) = map.get_mut(&id) {
        let alive = now.saturating_duration_since(d.last_seen) < EXPIRE_AFTER;
        if alive && d.addr != addr {
            log::warn!("descoberta: {id} respondeu de {addr}, mas já está ativo em {}; ignorando", d.addr);
            return;
        }
        *d = FoundDevice { id, name, addr, busy: r.busy, cap_video: r.cap_video, last_seen: now };
        return;
    }
    if map.len() >= MAX_DEVICES {
        map.retain(|_, d| now.saturating_duration_since(d.last_seen) < EXPIRE_AFTER);
        if map.len() >= MAX_DEVICES {
            return;
        }
    }
    map.insert(id.clone(), FoundDevice { id, name, addr, busy: r.busy, cap_video: r.cap_video, last_seen: now });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(id: u8, port: u16, name: &str) -> DiscoveryReply {
        DiscoveryReply { version: 1, tcp_port: port, busy: false, cap_video: false, device_id: [id; 8], name: name.into() }
    }

    fn from(ip: &str) -> SocketAddr {
        SocketAddr::new(ip.parse().unwrap(), DISCOVERY_PORT)
    }

    #[test]
    fn live_device_cannot_be_hijacked_but_ip_change_works() {
        let mut m = HashMap::new();
        let t0 = Instant::now();
        record(&mut m, from("192.168.0.10"), reply(1, 48650, "Pixel"), t0);
        // impostor com o mesmo id enquanto o aparelho real está ativo
        record(&mut m, from("192.168.0.66"), reply(1, 48650, "Pixel"), t0 + Duration::from_secs(1));
        assert_eq!(m[&device_id_hex(&[1; 8])].addr, "192.168.0.10:48650".parse().unwrap());
        // aparelho real some; novo IP assume depois que o antigo expira
        record(&mut m, from("192.168.0.20"), reply(1, 48650, "Pixel"), t0 + EXPIRE_AFTER + Duration::from_secs(1));
        assert_eq!(m[&device_id_hex(&[1; 8])].addr, "192.168.0.20:48650".parse().unwrap());
    }

    #[test]
    fn rejects_bad_source_port_zero_tcp_and_floods() {
        let mut m = HashMap::new();
        let t0 = Instant::now();
        record(&mut m, SocketAddr::new("10.0.0.1".parse().unwrap(), 9999), reply(1, 48650, "x"), t0);
        record(&mut m, from("10.0.0.1"), reply(2, 0, "x"), t0);
        assert!(m.is_empty());
        for i in 0..=255u8 {
            let mut r = reply(0, 48650, "spam");
            r.device_id[0] = i;
            r.device_id[1] = i.wrapping_mul(7);
            record(&mut m, from("10.0.0.2"), r, t0);
        }
        assert_eq!(m.len(), MAX_DEVICES);
    }

    /// A thread dorme até a próxima consulta (1,5 s), mas parar é imediato (o `Drop` a acorda).
    #[test]
    fn stops_promptly() {
        let Ok(d) = Discovery::start() else { return }; // sem rede no ambiente de teste
        thread::sleep(Duration::from_millis(50));
        let t = Instant::now();
        drop(d);
        assert!(t.elapsed() < Duration::from_millis(1000), "parar levou {:?}", t.elapsed());
    }

    #[test]
    fn names_are_sanitized() {
        let mut m = HashMap::new();
        record(&mut m, from("10.0.0.3"), reply(3, 48650, "Pixel\n\u{202E}evil"), Instant::now());
        assert_eq!(m[&device_id_hex(&[3; 8])].name, "Pixelevil");
    }
}
