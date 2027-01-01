//! Finds backup servers in the own network: a PC asks all others at once, and every server says what it is called and where it listens.
//!
//! Anybody can say that he is a server, so nothing depends on it. Whoever is found still has to know the code, or has the certificate that this PC knows already.
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

use furl_backup::is_a_name;

const QUESTION: &[u8; 16] = b"Furl Backup? (1)";
const ANSWER: &[u8; 16] = b"Furl Backup: (1)";
/// An answer is never longer than the question. Otherwise somebody could ask in the name of another PC, and have servers send that one more than he sends himself.
const SIZE: usize = 256;
/// Whoever answers more often than that has something else in mind.
const MOST: usize = 50;

/// Answers whoever asks, for as long as `is_over` says no. `name`: of this PC, `port`: where the server listens.
pub fn answer(door: &UdpSocket, name: &str, port: u16, is_over: impl Fn() -> bool) -> io::Result<()> {
    let said = [ANSWER, &port.to_le_bytes()[..], name.as_bytes()].concat();
    door.set_read_timeout(Some(Duration::from_secs(1)))?;
    let mut question = [0; SIZE + 1];
    while !is_over() {
        match door.recv_from(&mut question) {
            Ok((SIZE, from)) if question.starts_with(QUESTION) && said.len() <= SIZE => _ = door.send_to(&said, from),
            Ok(_) => {}
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {}
            // somebody has gone away before he got his answer, or sent too much; and if it is something worse, not all the time
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    }
    Ok(())
}
/// All that answer within this time: names, and addresses for `Command::Connect`.
pub fn servers(wait: Duration) -> Vec<(String, String)> {
    let all = SocketAddrV4::new(Ipv4Addr::BROADCAST, crate::network::PORT);
    ask(&own_addresses(), all, wait)
}
/// Windows only sends to one network what goes to everybody, and that may be the one of a virtual PC. So each address of this PC asks for itself.
fn own_addresses() -> Vec<Ipv4Addr> {
    let name = std::env::var("COMPUTERNAME").unwrap_or_default();
    let all = (name.as_str(), 0).to_socket_addrs().into_iter().flatten();
    let mut all: Vec<Ipv4Addr> = all.filter_map(|x| if let IpAddr::V4(x) = x.ip() { Some(x) } else { None }).collect();
    if all.is_empty() {
        all.push(Ipv4Addr::UNSPECIFIED);
    }
    all
}
fn ask(own: &[Ipv4Addr], to: SocketAddrV4, wait: Duration) -> Vec<(String, String)> {
    let mut question = [0; SIZE];
    question[..QUESTION.len()].copy_from_slice(QUESTION);
    let begin = |own: &Ipv4Addr| {
        let socket = UdpSocket::bind((*own, 0)).ok()?;
        socket.set_broadcast(true).ok()?;
        socket.set_nonblocking(true).ok()?;
        socket.send_to(&question, to).ok()?;
        Some(socket)
    };
    let sockets: Vec<UdpSocket> = own.iter().filter_map(begin).collect();
    let (until, mut found) = (Instant::now() + wait, Vec::new());
    let mut said = [0; SIZE];
    while Instant::now() < until && found.len() < MOST {
        for socket in &sockets {
            while let Ok((size, from)) = socket.recv_from(&mut said) {
                found.extend(understand(&said[..size], from).filter(|x| !found.contains(x) && found.len() < MOST));
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    found.sort();
    found
}
fn understand(said: &[u8], from: SocketAddr) -> Option<(String, String)> {
    let (port, name) = said.strip_prefix(ANSWER)?.split_first_chunk()?;
    let (port, name) = (u16::from_le_bytes(*port), std::str::from_utf8(name).ok()?);
    (port != 0 && is_a_name(name)).then(|| (name.into(), SocketAddr::new(from.ip(), port).to_string()))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;

    #[test]
    fn asked_and_answered() {
        let (door, is_over) = (UdpSocket::bind("127.0.0.1:0").unwrap(), AtomicBool::new(false));
        let SocketAddr::V4(to) = door.local_addr().unwrap() else { panic!() };
        std::thread::scope(|scope| {
            scope.spawn(|| answer(&door, "Büro", 4711, || is_over.load(Ordering::Relaxed)).unwrap());
            // what is no question gets no answer, and is in nobody's way
            let other = UdpSocket::bind("127.0.0.1:0").unwrap();
            other.set_read_timeout(Some(Duration::from_millis(200))).unwrap();
            for said in [&b""[..], QUESTION, &[7; SIZE], &[7; 4000]] {
                other.send_to(said, to).unwrap();
            }
            assert!(other.recv_from(&mut [0; 10]).is_err());
            let found = ask(&[Ipv4Addr::LOCALHOST, Ipv4Addr::LOCALHOST], to, Duration::from_millis(500));
            assert_eq!(found, [("Büro".to_string(), "127.0.0.1:4711".to_string())]);
            is_over.store(true, Ordering::Relaxed);
        });
    }
    /// Names come from anybody, and people read them.
    #[test]
    fn what_others_say() {
        let from = "10.0.0.7:9".parse().unwrap();
        let said = |port: u16, name: &[u8]| [ANSWER, &port.to_le_bytes()[..], name].concat();
        assert_eq!(understand(&said(9, b"PC"), from), Some(("PC".into(), "10.0.0.7:9".into())));
        for wrong in [said(0, b"PC"), said(9, b""), said(9, b"a\nb"), said(9, b"..\\x"), said(9, b"\xff"), vec![]] {
            assert_eq!(understand(&wrong, from), None, "{wrong:?}");
        }
        assert_eq!(understand(&ANSWER[..], from), None);
    }
}
