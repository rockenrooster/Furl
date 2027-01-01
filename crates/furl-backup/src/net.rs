//! Through the network: who may connect to the server and for how long, and how a PC gets there.
//!
//! Until TLS has said who somebody is, he is a stranger. There can only be so many of them at a time (`Server::enter`), and each has half a minute for all that he wants to say. The server lets a stranger say a code, and nothing else (`meet`).
use std::io::{self, ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::os::windows::io::AsRawSocket;
use std::ptr::null;
use std::sync::Arc;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use furl_engine::{Errc, Error, Result, StopToken};
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Networking::WinSock::*;
use windows_sys::Win32::System::IO::CancelIoEx;

use crate::serve::meet;
use crate::tls::{Role, Tls};
use crate::{Code, Fingerprint, Identity, Link, Server, Visit, serve};

/// So long has somebody whom nobody knows, for all that he has to say. Whoever is between a PC and the server has to find the code within this time.
const PATIENCE: Duration = Duration::from_secs(if cfg!(test) { 3 } else { 30 });
/// For an answer of the server. It has a lot to write to the disk before it says that a version counts.
const LONGEST_ANSWER: Duration = Duration::from_secs(10 * 60);
/// A PC can be silent for hours while it reads files that haven't changed. If it's gone, or the cable is, Windows notices within half a minute: it asks after 10 seconds, and then every 4 seconds, five times.
const IS_ANYBODY_THERE: [(i32, i32, i32); 4] = [
    (SOL_SOCKET, SO_KEEPALIVE, 1),
    (IPPROTO_TCP, TCP_KEEPIDLE, 10),
    (IPPROTO_TCP, TCP_KEEPINTVL, 4),
    (IPPROTO_TCP, TCP_KEEPCNT, 5),
];

/// So often somebody who waits looks whether anybody still wants that.
const LOOKS: Duration = Duration::from_millis(100);

/// A socket that gives up some time, as long as nobody knows who is at the other end.
struct Socket {
    stream: TcpStream,
    until: Option<Instant>,
    /// Whoever calls this ends the waiting for an answer.
    stop: Option<StopToken>,
}
impl Socket {
    fn new(stream: TcpStream, patience: Duration) -> io::Result<Self> {
        // one side waits for the other all the time, so nothing may lie around until there is more
        stream.set_nodelay(true)?;
        for (level, what, value) in IS_ANYBODY_THERE {
            let (socket, value) = (stream.as_raw_socket() as SOCKET, value.to_ne_bytes());
            if unsafe { setsockopt(socket, level, what, value.as_ptr(), value.len() as i32) } != 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(Self { stream, until: Some(Instant::now() + patience), stop: None })
    }
    /// Waits until there is something to read, or until nobody wants it any more. What Windows does with a socket whose time is over is written nowhere, so nothing is read from it before.
    fn listen(&self, stop: &StopToken) -> io::Result<()> {
        let until = self.until.unwrap_or_else(|| Instant::now() + LONGEST_ANSWER);
        loop {
            let left = until.saturating_duration_since(Instant::now());
            if stop.cancelled() || left.is_zero() {
                return Err(ErrorKind::TimedOut.into());
            }
            let mut it = WSAPOLLFD { fd: self.stream.as_raw_socket() as SOCKET, events: POLLRDNORM, revents: 0 };
            match unsafe { WSAPoll(&mut it, 1, left.min(LOOKS).as_millis().max(1) as i32) } {
                0 => {}
                // also if the connection is gone: whoever reads hears of it
                1.. => return Ok(()),
                _ => return Err(io::Error::last_os_error()),
            }
        }
    }
    /// It is clear now who is at the other end.
    fn trust(&mut self, longest: Option<Duration>) -> io::Result<()> {
        self.until = None;
        self.stream.set_read_timeout(longest)?;
        self.stream.set_write_timeout(longest)
    }
    fn hurry(&self) -> io::Result<()> {
        let Some(until) = self.until else { return Ok(()) };
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(ErrorKind::TimedOut.into());
        }
        self.stream.set_read_timeout(Some(left))?;
        self.stream.set_write_timeout(Some(left))
    }
}
impl Read for Socket {
    fn read(&mut self, to: &mut [u8]) -> io::Result<usize> {
        self.hurry()?;
        if let Some(stop) = &self.stop {
            self.listen(stop)?;
        }
        self.stream.read(to)
    }
}
impl Write for Socket {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.hurry()?;
        self.stream.write(data)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Lets PCs in that come to this door, each in a thread of its own, for as long as it works. Returns what is wrong with it then.
pub fn listen(door: &TcpListener, me: &Arc<Identity>, server: &Arc<Server>) -> io::Error {
    loop {
        let stream = match door.accept() {
            Ok((stream, _)) => stream,
            // somebody has gone away before it was his turn
            Err(e) if matches!(e.kind(), ErrorKind::ConnectionAborted | ErrorKind::ConnectionReset) => continue,
            Err(e) => return e,
        };
        let Ok(same) = stream.try_clone() else { continue };
        let Some(visit) = server.enter(move || hang_up(&same)) else { continue };
        let me = me.clone();
        // if there is no memory for another thread, he has to come again
        _ = std::thread::Builder::new().name("furl backup".into()).spawn(move || welcome(stream, &me, &visit));
    }
}
/// Ends a connection from outside. Whatever its thread wants to send or receive from now on fails. But if it is waiting already, Windows lets it wait, and somebody who has taken over a PC would never say anything again.
fn hang_up(stream: &TcpStream) {
    _ = stream.shutdown(Shutdown::Both);
    unsafe { CancelIoEx(stream.as_raw_socket() as HANDLE, null()) };
}
/// However it ends, there is nobody here who would have to know: the PC tells people.
fn welcome(stream: TcpStream, me: &Identity, visit: &Visit) -> io::Result<()> {
    let mut tls = Tls::new(Socket::new(stream, PATIENCE)?, me, Role::Server)?;
    let who = *tls.peer();
    match visit.server().who_is(&who) {
        // asked once more, as its owner may have taken it off the list just before the server knew whose connection this is
        Ok(Some(pc)) if visit.is_from(&who) && matches!(visit.server().who_is(&who), Ok(Some(_))) => {
            tls.socket().trust(None)?;
            serve(&mut tls, visit, &pc, &me.fingerprint())
        }
        Ok(Some(_)) => Ok(()),
        known => meet(&mut tls, visit, &who, &me.fingerprint(), known.is_ok()),
    }
}

/// For what nobody can end from outside, such as asking for an address: another thread does it, and ends by itself some time. An error if nobody wants it any more.
pub fn aside<T: Send + 'static>(stop: &StopToken, work: impl FnOnce() -> T + Send + 'static) -> io::Result<T> {
    let (say, answer) = channel();
    std::thread::Builder::new().name("furl dials".into()).spawn(move || _ = say.send(work()))?;
    loop {
        match answer.recv_timeout(LOOKS) {
            Ok(done) => return Ok(done),
            Err(RecvTimeoutError::Timeout) if !stop.cancelled() => {}
            Err(_) => return Err(ErrorKind::TimedOut.into()),
        }
    }
}
/// `Errc::NotFound` if nobody answers, and then the server has heard nothing that counts. `stop`: for somebody who may not want to wait any longer.
fn dial(to: SocketAddr, me: &Identity, patience: Duration, stop: Option<&StopToken>) -> Result<Tls<Socket>> {
    let connect = move || TcpStream::connect_timeout(&to, patience);
    let stream = stop.map_or_else(connect, |stop| aside(stop, connect)?);
    let socket = stream.and_then(|stream| Socket::new(stream, patience));
    let socket = socket.map(|socket| Socket { stop: stop.cloned(), ..socket });
    let done = socket.and_then(|socket| Tls::new(socket, me, Role::Pc));
    done.map_err(|_| match stop {
        Some(stop) if stop.cancelled() => Errc::Cancelled.into(),
        _ => Error::new(Errc::NotFound, "This PC can't reach the backup server.", ""),
    })
}
/// A connection to the server that has this certificate. If there is another one at this address, nobody says anything to it.
pub fn connect(to: SocketAddr, me: &Identity, server: &Fingerprint) -> Result<Link> {
    connect_within(to, me, server, PATIENCE, None)
}
/// The same for somebody who tries it again and again, and may want to stop at any moment, also as long as the connection is there. `patience`: for this try.
pub fn connect_soon(
    to: SocketAddr, me: &Identity, server: &Fingerprint, patience: Duration, stop: &StopToken,
) -> Result<Link> {
    connect_within(to, me, server, patience, Some(stop))
}
fn connect_within(
    to: SocketAddr, me: &Identity, server: &Fingerprint, patience: Duration, stop: Option<&StopToken>,
) -> Result<Link> {
    let mut tls = dial(to, me, patience, stop)?;
    if tls.peer() != server {
        let detail =
            "There's another backup server at this address, or somebody pretends to be yours. Nothing was sent to it.";
        return Err(Error::new(Errc::AccessDenied, detail, ""));
    }
    tls.socket().trust(Some(LONGEST_ANSWER)).map_err(|e| Error::new(Errc::Io, e.to_string(), ""))?;
    Link::new(tls)
}
/// Makes the server know this PC, with the code that it shows. `name`: what the PC is called there. Returns how this PC knows the server from now on.
pub fn pair(to: SocketAddr, me: &Identity, code: &Code, name: &str) -> Result<Fingerprint> {
    let tls = dial(to, me, PATIENCE, None)?;
    let server = *tls.peer();
    Link::new(tls)?.pair(code, name, &me.fingerprint(), &server)?;
    Ok(server)
}
/// The same to read the backups of a PC that is gone, with the code that the server shows for that. After `Errc::NotFound` nobody has heard the code. `patience`: to reach the server.
pub fn visit(to: SocketAddr, me: &Identity, code: &Code, patience: Duration, stop: &StopToken) -> Result<Fingerprint> {
    let mut tls = dial(to, me, patience, Some(stop))?;
    // the server is there, and however slow it is, a code is only said once
    tls.socket().until = Some(Instant::now() + PATIENCE);
    let server = *tls.peer();
    Link::new(tls)?.visit(code, &me.fingerprint(), &server)?;
    Ok(server)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::tls::tests::Somebody;
    use crate::{FINGERPRINT, to_text};

    /// A call of Windows takes as long as it takes, and nobody has to wait for that who has stopped.
    #[test]
    fn nobody_waits_for_windows() {
        let (stop, began) = (StopToken::new(), Instant::now());
        assert_eq!(aside(&stop, || 7).unwrap(), 7);
        std::thread::scope(|scope| {
            let waits = scope.spawn(|| aside(&stop, || std::thread::sleep(Duration::from_secs(20))).is_err());
            std::thread::sleep(Duration::from_millis(50));
            stop.stop();
            assert!(waits.join().unwrap());
        });
        assert!(began.elapsed() < Duration::from_secs(5), "{:?}", began.elapsed());
    }
    /// Whoever says nothing, or one byte now and then, is gone when his time is up. That goes for all of it together, and not for each byte.
    #[test]
    fn a_stranger_who_takes_his_time() {
        let door = TcpListener::bind("127.0.0.1:0").unwrap();
        for says_something in [false, true] {
            let mut other = TcpStream::connect(door.local_addr().unwrap()).unwrap();
            if says_something {
                other.write_all(b"x").unwrap();
            }
            let began = Instant::now();
            let mut socket = Socket::new(door.accept().unwrap().0, Duration::from_millis(400)).unwrap();
            for (level, what, expected) in IS_ANYBODY_THERE {
                let (mut value, mut size) = ([0; 4], 4);
                let one = socket.stream.as_raw_socket() as SOCKET;
                assert_eq!(unsafe { getsockopt(one, level, what, value.as_mut_ptr(), &mut size) }, 0);
                assert_eq!(value[0], expected as u8, "{what}");
            }
            let (is_over, over) = std::sync::mpsc::channel::<()>();
            let talks = std::thread::spawn(move || {
                while over.recv_timeout(Duration::from_millis(50)) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
                    if says_something && other.write_all(b"x").is_err() {
                        break;
                    }
                }
            });
            let mut all = Vec::new();
            let e = socket.read_to_end(&mut all).unwrap_err();
            assert!(matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock), "{e:?}");
            let took = began.elapsed();
            assert!(took >= Duration::from_millis(390) && took < Duration::from_secs(4), "{took:?}");
            assert_eq!(all.is_empty(), !says_something);
            // Windows can be early by less than a millisecond
            std::thread::sleep(socket.until.unwrap().saturating_duration_since(Instant::now()));
            assert!(socket.write(b"x").is_err() && socket.read(&mut [0]).is_err(), "it stays like that");
            // somebody else has all the time that there is
            socket.trust(None).unwrap();
            assert!(socket.write(b"x").is_ok() || says_something);
            drop((socket, is_over));
            talks.join().unwrap();
        }
    }

    /// A PC that the server knows can say nothing for as long as it wants, and nobody else can.
    #[test]
    fn who_has_all_the_time() {
        let root = std::env::temp_dir().join(format!("furl-silent-{}", std::process::id()));
        let [me, pc, stranger] = ["silent-server", "silent-pc", "silent-stranger"].map(Somebody::new);
        fs::create_dir_all(root.join("PC")).unwrap();
        fs::write(root.join("PC").join(FINGERPRINT), to_text(&pc.fingerprint())).unwrap();
        let door = TcpListener::bind("127.0.0.1:0").unwrap();
        let (address, own, server) = (door.local_addr().unwrap(), me.0.clone(), Server::new(&root));
        std::thread::spawn(move || panic!("the door is closed: {}", listen(&door, &own, &server)));
        let mut known = connect(address, &pc, &me.fingerprint()).unwrap();
        let mut unknown = connect(address, &stranger, &me.fingerprint()).unwrap();
        let mut silent = TcpStream::connect(address).unwrap();
        std::thread::sleep(PATIENCE + Duration::from_secs(1));
        assert!(known.list().unwrap().is_empty());
        let e = unknown.list().unwrap_err();
        assert_eq!((e.code, e.os_code), (Errc::Io, 0), "{e:?}");
        silent.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
        let r = silent.read(&mut [0; 1]);
        assert!(r.as_ref().map_or_else(|e| e.kind() == ErrorKind::ConnectionReset, |n| *n == 0), "{r:?}");
        drop(known);
        fs::remove_dir_all(root).unwrap();
    }

    /// Its owner takes a PC off the list while it is connected: from then on it gets nothing, and another one doesn't notice.
    #[test]
    fn off_the_list() {
        let root = std::env::temp_dir().join(format!("furl-off-the-list-{}", std::process::id()));
        let [me, pc, other] = ["list-server", "list-pc", "list-other"].map(Somebody::new);
        for (name, who) in [("PC", &pc), ("Other", &other)] {
            fs::create_dir_all(root.join(name)).unwrap();
            fs::write(root.join(name).join(FINGERPRINT), to_text(&who.fingerprint())).unwrap();
        }
        let door = TcpListener::bind("127.0.0.1:0").unwrap();
        let (address, own, server) = (door.local_addr().unwrap(), me.0.clone(), Server::new(&root));
        let its = server.clone();
        std::thread::spawn(move || panic!("the door is closed: {}", listen(&door, &own, &its)));
        let enter = |who: &Identity| connect(address, who, &me.fingerprint()).unwrap();
        let (mut gone, mut stays) = (enter(&pc), enter(&other));
        let far = enter(&pc).begin_new("Daily").unwrap();
        assert!(gone.list().is_ok() && stays.list().is_ok());
        server.forget(&pc.fingerprint()).unwrap();
        assert!(gone.list().is_err() && stays.list().is_ok());
        let mut some = [0; 10];
        assert!(furl_engine::MadeUp::read_at(&far, 0, &mut some).is_err(), "also what it has open already");
        assert!(enter(&pc).list().is_err());
        let all = server.pcs().unwrap();
        assert!(all.len() == 1 && all[0].fingerprint == other.fingerprint());
        assert!(root.join("PC/Daily.furl").exists() && server.backups_of(&all[0]).unwrap().is_empty());
        server.forget(&pc.fingerprint()).unwrap(); // it isn't there, and that's fine
        drop((gone, stays, far));
        fs::remove_dir_all(root).unwrap();
    }
}
