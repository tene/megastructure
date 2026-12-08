//! Finding a game on the local network.
//!
//! A joining player broadcasts a tiny "anyone hosting?" packet to
//! [`DISCOVERY_PORT`] on each local network it's on (to each network's own
//! broadcast address: macOS won't send to 255.255.255.255 without being
//! told which network), and on this computer, for testing with two copies
//! of the game. A host answers with its game port,
//! and the player connects to whichever address the answer came from.
//!
//! This is the same idea as mDNS/DNS-SD, minus the service records: one
//! broadcast and one unicast reply, no extra crates, and nothing that
//! competes with the operating system's own mDNS responder for port 5353.
//! Like mDNS it stays inside one network segment; networks that isolate
//! wifi clients from each other block both, and `join ADDRESS` still works
//! there.

use super::DISCOVERY_PORT;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

const QUERY: &[u8] = b"MEGASTRUCTURE? 1";
const REPLY: &str = "MEGASTRUCTURE! 1 ";

/// Host side: answers queries on a background thread for as long as the
/// game runs.
pub fn start_responder(game_port: u16) -> io::Result<()> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, DISCOVERY_PORT))?;
    std::thread::Builder::new()
        .name("lan-discovery".into())
        .spawn(move || {
            let reply = format!("{REPLY}{game_port}");
            let mut buf = [0u8; 64];
            loop {
                match socket.recv_from(&mut buf) {
                    Ok((n, from)) if &buf[..n] == QUERY => {
                        let _ = socket.send_to(reply.as_bytes(), from);
                    }
                    Ok(_) => {}
                    Err(e) => {
                        bevy::log::warn!("LAN discovery stopped: {e}");
                        return;
                    }
                }
            }
        })?;
    Ok(())
}

/// Player side: asks every half second until a host answers, then reports
/// the host's game address once and stops.
pub fn start_search() -> io::Result<Receiver<SocketAddr>> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    socket.set_broadcast(true)?;
    socket.set_read_timeout(Some(Duration::from_millis(500)))?;
    let (tx, rx) = channel();
    std::thread::Builder::new()
        .name("lan-search".into())
        .spawn(move || {
            let mut buf = [0u8; 64];
            let mut reported = std::collections::HashSet::new();
            loop {
                // Interfaces come and go (wifi joining late), so look again
                // each round.
                for t in search_targets() {
                    if let Err(e) = socket.send_to(QUERY, t)
                        && reported.insert(t)
                    {
                        bevy::log::warn!("LAN search: can't send to {t}: {e}");
                    }
                }
                // Read answers until the timeout, then ask again.
                while let Ok((n, from)) = socket.recv_from(&mut buf) {
                    if let Some(addr) = parse_reply(&buf[..n], from) {
                        let _ = tx.send(addr);
                        return;
                    }
                }
            }
        })?;
    Ok(rx)
}

/// Where to ask: each IPv4 network's broadcast address, the all-networks
/// broadcast address, and this computer.
fn search_targets() -> Vec<SocketAddr> {
    let mut ips = vec![Ipv4Addr::LOCALHOST, Ipv4Addr::BROADCAST];
    if let Ok(ifs) = if_addrs::get_if_addrs() {
        for i in ifs {
            if let if_addrs::IfAddr::V4(v4) = i.addr
                && !v4.ip.is_loopback()
            {
                ips.push(
                    v4.broadcast
                        .unwrap_or_else(|| directed_broadcast(v4.ip, v4.netmask)),
                );
            }
        }
    }
    ips.sort();
    ips.dedup();
    ips.into_iter()
        .map(|ip| SocketAddr::from((ip, DISCOVERY_PORT)))
        .collect()
}

/// The broadcast address of the network `ip` is on.
fn directed_broadcast(ip: Ipv4Addr, mask: Ipv4Addr) -> Ipv4Addr {
    Ipv4Addr::from(u32::from(ip) | !u32::from(mask))
}

fn parse_reply(msg: &[u8], from: SocketAddr) -> Option<SocketAddr> {
    let port = std::str::from_utf8(msg)
        .ok()?
        .strip_prefix(REPLY)?
        .trim()
        .parse()
        .ok()?;
    Some(SocketAddr::new(from.ip(), port))
}

/// This computer's address on the local network, to show on the HUD.
/// Connecting a UDP socket sends nothing; it only picks a route.
pub fn local_ip() -> Option<IpAddr> {
    let s = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    s.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    Some(s.local_addr().ok()?.ip()).filter(|ip| !ip.is_unspecified())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replies_parse() {
        let from: SocketAddr = "192.168.1.20:5001".parse().unwrap();
        assert_eq!(
            parse_reply(b"MEGASTRUCTURE! 1 5000", from),
            Some("192.168.1.20:5000".parse().unwrap())
        );
        assert_eq!(parse_reply(b"something else", from), None);
        assert_eq!(parse_reply(b"MEGASTRUCTURE! 1 lots", from), None);
    }

    #[test]
    fn broadcast_addresses() {
        assert_eq!(
            directed_broadcast(
                Ipv4Addr::new(192, 168, 86, 28),
                Ipv4Addr::new(255, 255, 255, 0)
            ),
            Ipv4Addr::new(192, 168, 86, 255)
        );
        let t = search_targets();
        assert!(t.contains(&SocketAddr::from((Ipv4Addr::LOCALHOST, DISCOVERY_PORT))));
    }
}
