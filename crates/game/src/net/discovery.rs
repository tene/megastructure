//! Finding a game on the local network.
//!
//! A joining player broadcasts a tiny "anyone hosting?" packet to
//! [`DISCOVERY_PORT`] on the local network (and on this computer, for
//! testing with two copies of the game). A host answers with its game port,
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
            let targets = [
                SocketAddr::from((Ipv4Addr::BROADCAST, DISCOVERY_PORT)),
                SocketAddr::from((Ipv4Addr::LOCALHOST, DISCOVERY_PORT)),
            ];
            let mut buf = [0u8; 64];
            loop {
                for t in targets {
                    // A network without broadcast just fails this one.
                    let _ = socket.send_to(QUERY, t);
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
}
