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

use crate::protocol::{device_id_hex, discovery_query, parse_discovery_reply, DISCOVERY_PORT};

const QUERY_EVERY: Duration = Duration::from_millis(1500);
const EXPIRE_AFTER: Duration = Duration::from_secs(6);

#[derive(Debug, Clone)]
pub struct FoundDevice {
    pub id: String,
    pub name: String,
    pub addr: SocketAddr,
    pub busy: bool,
    pub last_seen: Instant,
}

pub struct Discovery {
    stop: Arc<AtomicBool>,
    found: Arc<Mutex<HashMap<String, FoundDevice>>>,
    handle: Option<JoinHandle<()>>,
}

impl Discovery {
    pub fn start() -> std::io::Result<Discovery> {
        let sock = UdpSocket::bind(("0.0.0.0", 0))?;
        sock.set_broadcast(true)?;
        sock.set_read_timeout(Some(Duration::from_millis(200)))?;
        let stop = Arc::new(AtomicBool::new(false));
        let found: Arc<Mutex<HashMap<String, FoundDevice>>> = Default::default();
        let (s2, f2) = (stop.clone(), found.clone());
        let handle = thread::Builder::new().name("bzmic-discovery".into()).spawn(move || run(sock, &s2, &f2))?;
        Ok(Discovery { stop, found, handle: Some(handle) })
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
    let mut last = Instant::now() - QUERY_EVERY;
    let mut targets = Vec::new();
    let mut buf = [0u8; 512];
    let mut rounds = 0u32;
    while !stop.load(Relaxed) {
        if last.elapsed() >= QUERY_EVERY {
            last = Instant::now();
            if rounds.is_multiple_of(10) {
                targets = broadcast_targets(); // interfaces mudam (Wi-Fi trocou, ancoragem USB)
            }
            rounds = rounds.wrapping_add(1);
            for t in &targets {
                let _ = sock.send_to(&q, t);
            }
        }
        if let Ok((n, from)) = sock.recv_from(&mut buf) {
            if let Some(r) = parse_discovery_reply(&buf[..n]) {
                let id = device_id_hex(&r.device_id);
                let addr = SocketAddr::new(from.ip(), r.tcp_port);
                found.lock().insert(
                    id.clone(),
                    FoundDevice { id, name: r.name, addr, busy: r.busy, last_seen: Instant::now() },
                );
            }
        }
    }
}
