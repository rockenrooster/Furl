//! A connection that nobody can listen to or change, and on which each side knows for certain who the other one is: TLS, as Windows has it (SChannel).
//!
//! Both sides show a certificate, and TLS proves that the key for it is theirs. Windows does not judge these certificates: `peer()` says which one the other side has, and whoever makes a connection compares that with the one he knows. Nothing
//! may be said on it before.
//!
//! There are two versions. What comes after the handshake with TLS 1.3 may be for Windows alone, such as a new key (`advance`). With TLS 1.2 that would be another handshake, perhaps with another certificate, so that is the end.
use std::io::{self, ErrorKind, Read, Write};
use std::ops::Range;
use std::ptr::{from_mut, from_ref, null, null_mut};

use furl_engine::base::heap;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Security::Authentication::Identity::*;
use windows_sys::Win32::Security::Credentials::SecHandle;
use windows_sys::Win32::Security::Cryptography::CERT_CONTEXT;
use windows_sys::core::w;

use crate::Fingerprint;
use crate::identity::{Identity, fingerprint_of};

const TLS_1_2: u32 = SP_PROT_TLS1_2_CLIENT | SP_PROT_TLS1_2_SERVER;
const TLS_1_3: u32 = SP_PROT_TLS1_3_CLIENT | SP_PROT_TLS1_3_SERVER;
/// More than any message of TLS has. A stranger costs no more than that.
const ROOM: usize = 32 << 10;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role {
    /// Speaks first.
    Pc,
    Server,
}

struct Credentials(SecHandle);
impl Credentials {
    fn new(me: Option<&Identity>, role: Role, versions: u32, reconnects: bool) -> io::Result<Self> {
        let mut certificate = me.map_or(null_mut(), |me| me.context().cast_mut());
        let mut versions = TLS_PARAMETERS { grbitDisabledProtocols: !versions, ..Default::default() };
        let (usage, flags) = match role {
            // or Windows would refuse every certificate that nobody has signed, and could send another one of ours
            Role::Pc => (SECPKG_CRED_OUTBOUND, SCH_CRED_MANUAL_CRED_VALIDATION | SCH_CRED_NO_DEFAULT_CREDS),
            // Nobody is taken for a user of this PC because of his certificate, and every connection begins from the beginning.
            Role::Server => (SECPKG_CRED_INBOUND, SCH_CRED_NO_SYSTEM_MAPPER),
        };
        let flags = flags | if role == Role::Server && !reconnects { SCH_CRED_DISABLE_RECONNECTS } else { 0 };
        let how = SCH_CREDENTIALS {
            dwVersion: SCH_CREDENTIALS_VERSION,
            cCreds: me.is_some().into(),
            paCred: &mut certificate,
            dwFlags: flags | SCH_USE_STRONG_CRYPTO,
            cTlsParameters: 1,
            pTlsParameters: &mut versions,
            ..Default::default()
        };
        let (mut made, mut until) = (SecHandle::default(), 0);
        let how = from_ref(&how).cast();
        check(unsafe {
            AcquireCredentialsHandleW(null(), UNISP_NAME_W, usage, null(), how, None, null(), &mut made, &mut until)
        })?;
        Ok(Self(made))
    }
}
impl Drop for Credentials {
    fn drop(&mut self) {
        unsafe { FreeCredentialsHandle(&self.0) };
    }
}
/// None before the first step.
struct Context(Option<SecHandle>);
impl Drop for Context {
    fn drop(&mut self) {
        if let Some(context) = &self.0 {
            unsafe { DeleteSecurityContext(context) };
        }
    }
}

fn check(status: i32) -> io::Result<()> {
    if status == SEC_E_OK { Ok(()) } else { Err(io::Error::from_raw_os_error(status)) }
}
fn nonsense() -> io::Error {
    ErrorKind::InvalidData.into()
}
fn buffer(kind: u32, data: *mut u8, size: usize) -> SecBuffer {
    SecBuffer { cbBuffer: size as u32, BufferType: kind, pvBuffer: data.cast() }
}
const NOTHING: SecBuffer = SecBuffer { cbBuffer: 0, BufferType: SECBUFFER_EMPTY, pvBuffer: null_mut() };
fn all(buffers: &mut [SecBuffer]) -> SecBufferDesc {
    SecBufferDesc { ulVersion: SECBUFFER_VERSION, cBuffers: buffers.len() as u32, pBuffers: buffers.as_mut_ptr() }
}
/// How many bytes at the end of what it was given Windows has not looked at.
fn left_in(buffers: &[SecBuffer]) -> usize {
    buffers.iter().find(|x| x.BufferType == SECBUFFER_EXTRA).map_or(0, |x| x.cbBuffer as usize)
}

/// How far the handshake is.
enum Step {
    Done,
    GoOn,
    /// What has come so far is only a part of something.
    TooLittle,
}

/// `S`: what the bytes go through.
pub struct Tls<S> {
    socket: S,
    role: Role,
    context: Context, // goes before the credentials
    credentials: Credentials,
    /// What has come. Windows makes it readable where it lies.
    came: Vec<u8>,
    /// Which part of it nobody has looked at so far ...
    closed: Range<usize>,
    /// ... and which part of it is readable and has not been fetched.
    open: Range<usize>,
    /// Memory for what goes out.
    out: Vec<u8>,
    sizes: SecPkgContext_StreamSizes,
    version: u32,
    peer: Fingerprint,
}
// the handles are not tied to a thread
unsafe impl<S: Send> Send for Tls<S> {}
impl<S: Read + Write> Tls<S> {
    pub fn new(socket: S, me: &Identity, role: Role) -> io::Result<Self> {
        Self::with(socket, Some(me), role, TLS_1_2 | TLS_1_3, false)
    }
    /// `reconnects`: whether the server tells the PC how to come back without another handshake. Only for tests.
    fn with(socket: S, me: Option<&Identity>, role: Role, versions: u32, reconnects: bool) -> io::Result<Self> {
        let mut x = Self {
            socket,
            role,
            context: Context(None),
            credentials: Credentials::new(me, role, versions, reconnects)?,
            came: Vec::new(),
            closed: 0..0,
            open: 0..0,
            out: Vec::new(),
            sizes: Default::default(),
            version: 0,
            peer: [0; 32],
        };
        heap::prepared(|| x.came.try_reserve_exact(ROOM)).map_err(|_| ErrorKind::OutOfMemory)?;
        x.came.resize(ROOM, 0);
        let mut waits = role == Role::Server;
        loop {
            if waits && x.fill()? == 0 {
                return Err(ErrorKind::UnexpectedEof.into());
            }
            waits = match x.advance()? {
                Step::Done => break,
                Step::GoOn => x.closed.is_empty(),
                Step::TooLittle => true,
            };
        }
        x.sizes = x.ask(SECPKG_ATTR_STREAM_SIZES)?;
        x.version = x.ask::<SecPkgContext_ConnectionInfo>(SECPKG_ATTR_CONNECTION_INFO)?.dwProtocol;
        if x.version & (TLS_1_2 | TLS_1_3) == 0 {
            return Err(nonsense());
        }
        let certificate = x.ask::<PeersCertificate>(SECPKG_ATTR_REMOTE_CERT_CONTEXT)?;
        x.peer = unsafe { fingerprint_of(certificate.0) }.ok_or_else(nonsense)?;
        Ok(x)
    }
    /// Who is at the other end.
    pub fn peer(&self) -> &Fingerprint {
        &self.peer
    }
    pub fn socket(&mut self) -> &mut S {
        &mut self.socket
    }
    /// "1.2" or "1.3"
    pub fn version(&self) -> &'static str {
        if self.version & TLS_1_3 != 0 { "1.3" } else { "1.2" }
    }
    fn ask<T: Default>(&self, what: u32) -> io::Result<T> {
        let (context, mut answer) = (self.context.0.as_ref().ok_or_else(nonsense)?, T::default());
        check(unsafe { QueryContextAttributesW(context, what, from_mut(&mut answer).cast()) })?;
        Ok(answer)
    }

    /// Reads some more behind what is there. 0 if nothing else will come. What was readable has to be gone.
    fn fill(&mut self) -> io::Result<usize> {
        self.came.copy_within(self.closed.clone(), 0);
        self.closed = 0..self.closed.len();
        if self.closed.end == self.came.len() {
            return Err(nonsense()); // nothing is that long
        }
        let n = self.socket.read(&mut self.came[self.closed.end..])?;
        self.closed.end += n;
        Ok(n)
    }
    /// One step of the handshake: gives Windows what has come, and sends what it says to that.
    fn advance(&mut self) -> io::Result<Step> {
        let here = &mut self.came[self.closed.clone()];
        let mut input = [buffer(SECBUFFER_TOKEN, here.as_mut_ptr(), here.len()), NOTHING];
        let mut output = [buffer(SECBUFFER_TOKEN, null_mut(), 0)];
        let (given, mut answer) = (all(&mut input), all(&mut output));
        let before = self.context.0.as_ref().map_or(null(), from_ref);
        // the first time there is nothing that could be given
        let given = if before.is_null() && self.role == Role::Pc { null() } else { &raw const given };
        let mut context = self.context.0.unwrap_or_default();
        let (mut got, mut until) = (0, 0);
        let status = unsafe {
            match self.role {
                Role::Pc => InitializeSecurityContextW(
                    &self.credentials.0,
                    before,
                    w!("furl-backup"), // nobody looks at that
                    ISC_REQ_ALLOCATE_MEMORY
                        | ISC_REQ_CONFIDENTIALITY
                        | ISC_REQ_MANUAL_CRED_VALIDATION
                        | ISC_REQ_REPLAY_DETECT
                        | ISC_REQ_SEQUENCE_DETECT
                        | ISC_REQ_STREAM
                        | ISC_REQ_USE_SUPPLIED_CREDS,
                    0,
                    0,
                    given,
                    0,
                    &mut context,
                    &mut answer,
                    &mut got,
                    &mut until,
                ),
                Role::Server => AcceptSecurityContext(
                    &self.credentials.0,
                    before,
                    given,
                    ASC_REQ_ALLOCATE_MEMORY
                        | ASC_REQ_CONFIDENTIALITY
                        | ASC_REQ_MUTUAL_AUTH // the PC has to show a certificate
                        | ASC_REQ_REPLAY_DETECT
                        | ASC_REQ_SEQUENCE_DETECT
                        | ASC_REQ_STREAM,
                    0,
                    &mut context,
                    &mut answer,
                    &mut got,
                    &mut until,
                ),
            }
        };
        if status == SEC_E_INCOMPLETE_MESSAGE {
            return Ok(Step::TooLittle);
        }
        let is_done = status == SEC_E_OK;
        if !is_done && status != SEC_I_CONTINUE_NEEDED {
            return Err(io::Error::from_raw_os_error(status));
        }
        self.context.0 = Some(context);
        self.closed.start = self.closed.end - left_in(&input);
        if !output[0].pvBuffer.is_null() {
            let (data, size) = (output[0].pvBuffer, output[0].cbBuffer as usize);
            let sent = self.socket.write_all(unsafe { std::slice::from_raw_parts(data.cast(), size) });
            unsafe { FreeContextBuffer(data) };
            sent.and_then(|()| self.socket.flush())?;
        }
        Ok(if is_done { Step::Done } else { Step::GoOn })
    }

    /// Makes the next message readable. False if only a part of it has come.
    fn open_next(&mut self) -> io::Result<bool> {
        if self.closed.is_empty() {
            return Ok(false);
        }
        let here = &mut self.came[self.closed.clone()];
        let from = here.as_ptr() as usize;
        let mut parts = [buffer(SECBUFFER_DATA, here.as_mut_ptr(), here.len()), NOTHING, NOTHING, NOTHING];
        let context = self.context.0.as_ref().ok_or_else(nonsense)?;
        let status = unsafe { DecryptMessage(context, &all(&mut parts), 0, null_mut()) };
        let is_for_windows = status == SEC_I_RENEGOTIATE && self.version & TLS_1_3 != 0;
        match status {
            SEC_E_INCOMPLETE_MESSAGE => return Ok(false),
            _ if is_for_windows => {}
            status => check(status)?,
        }
        if let Some(data) = parts.iter().find(|x| x.BufferType == SECBUFFER_DATA && status == SEC_E_OK) {
            let start = self.closed.start + (data.pvBuffer as usize - from);
            self.open = start..start + data.cbBuffer as usize;
        }
        self.closed.start = self.closed.end - left_in(&parts);
        if is_for_windows && !matches!(self.advance()?, Step::Done) {
            return Err(nonsense());
        }
        Ok(true)
    }
}
#[repr(transparent)]
struct PeersCertificate(*const CERT_CONTEXT);
impl Default for PeersCertificate {
    fn default() -> Self {
        Self(null())
    }
}
impl<S: Read + Write> Read for Tls<S> {
    /// 0 if the connection has ended. Every message says how long it is, so whoever reads one notices if that was too early.
    fn read(&mut self, to: &mut [u8]) -> io::Result<usize> {
        while self.open.is_empty() && !to.is_empty() {
            if !self.open_next()? && self.fill()? == 0 {
                return Ok(0);
            }
        }
        let n = to.len().min(self.open.len());
        to[..n].copy_from_slice(&self.came[self.open.clone()][..n]);
        self.open.start += n;
        Ok(n)
    }
}
impl<S: Read + Write> Write for Tls<S> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let sizes = [self.sizes.cbHeader, self.sizes.cbTrailer, self.sizes.cbMaximumMessage].map(|x| x as usize);
        let [head, tail, most] = sizes;
        let context = self.context.0.as_ref().ok_or_else(nonsense)?;
        self.out.clear();
        let room = data.len() + data.len().div_ceil(most) * (head + tail);
        heap::prepared(|| self.out.try_reserve(room)).map_err(|_| ErrorKind::OutOfMemory)?;
        for part in data.chunks(most) {
            let from = self.out.len();
            self.out.resize(from + head + part.len() + tail, 0);
            let to = &mut self.out[from..];
            to[head..head + part.len()].copy_from_slice(part);
            let (front, rest) = to.split_at_mut(head);
            let (middle, end) = rest.split_at_mut(part.len());
            let mut parts = [
                buffer(SECBUFFER_STREAM_HEADER, front.as_mut_ptr(), head),
                buffer(SECBUFFER_DATA, middle.as_mut_ptr(), part.len()),
                buffer(SECBUFFER_STREAM_TRAILER, end.as_mut_ptr(), tail),
                NOTHING,
            ];
            check(unsafe { EncryptMessage(context, 0, &all(&mut parts), 0) })?;
            // the end can be shorter than it might have been
            let size: u32 = parts[..3].iter().map(|x| x.cbBuffer).sum();
            self.out.truncate(from + size as usize);
        }
        self.socket.write_all(&self.out)?;
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.socket.flush()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::net::{TcpListener, TcpStream};
    use std::ops::Deref;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;

    /// An identity for a test. Its key goes with it, also if the test fails.
    pub(crate) struct Somebody(pub Arc<Identity>, String);
    impl Somebody {
        pub fn new(name: &str) -> Self {
            let name = format!("furl-test-{}-{name}", std::process::id());
            Self(Arc::new(Identity::make(&name).unwrap()), name)
        }
    }
    impl Drop for Somebody {
        fn drop(&mut self) {
            Identity::delete(&self.1).unwrap();
        }
    }
    impl Deref for Somebody {
        type Target = Identity;
        fn deref(&self) -> &Identity {
            &self.0
        }
    }
    fn sockets() -> (TcpStream, TcpStream) {
        let door = TcpListener::bind("127.0.0.1:0").unwrap();
        let pc = TcpStream::connect(door.local_addr().unwrap()).unwrap();
        (pc, door.accept().unwrap().0)
    }
    type Ends = (io::Result<Tls<TcpStream>>, io::Result<Tls<TcpStream>>);
    fn shake_hands(pc: Option<&Identity>, server: &Identity, versions: [u32; 2]) -> Ends {
        let (here, there) = sockets();
        std::thread::scope(|scope| {
            let other = scope.spawn(|| Tls::with(there, Some(server), Role::Server, versions[1], false));
            let one = Tls::with(here, pc, Role::Pc, versions[0], false);
            // with TLS 1.3 the server can still say no after that, and hears nothing else if this side goes away
            (one, other.join().unwrap())
        })
    }

    #[test]
    fn both_versions() {
        let (pc, server) = (Somebody::new("both-pc"), Somebody::new("both-server"));
        let any = TLS_1_2 | TLS_1_3;
        // Windows 10 has no TLS 1.3
        let newest = shake_hands(Some(&pc), &server, [any, any]).0.unwrap().version();
        for (versions, expected) in [([any, any], newest), ([TLS_1_2, any], "1.2"), ([any, TLS_1_2], "1.2")] {
            let (one, other) = shake_hands(Some(&pc), &server, versions);
            let (mut one, mut other) = (one.unwrap(), other.unwrap());
            assert_eq!((one.version(), other.version()), (expected, expected));
            assert_eq!((one.peer(), other.peer()), (&server.fingerprint(), &pc.fingerprint()));
            assert_ne!(one.peer(), other.peer());
            // everything arrives as it was, however it is cut into pieces
            let data: Vec<u8> = (0..3_000_000u32).map(|i| (i.wrapping_mul(0x9e37_79b1) >> 24) as u8).collect();
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    let mut all = Vec::new();
                    let mut some = [0; 70_001];
                    while all.len() < data.len() {
                        let n = other.read(&mut some).unwrap();
                        all.extend_from_slice(&some[..n]);
                    }
                    assert!(all == data);
                    all.chunks(200_000).for_each(|part| other.write_all(part).unwrap());
                });
                let mut at = 0;
                for n in [0, 1, 2, 16_383, 16_384, 16_385, 100_000, 1 << 20].into_iter().cycle() {
                    let part = &data[at..(at + n).min(data.len())];
                    one.write_all(part).unwrap();
                    at += part.len();
                    if at == data.len() {
                        break;
                    }
                }
                let mut back = vec![0; data.len()];
                one.read_exact(&mut back).unwrap();
                assert!(back == data);
            });
            // it ends, and whoever waits for more hears that
            drop(other);
            assert!(one.read(&mut [0; 10]).map_or(true, |n| n == 0));
        }
        if newest == "1.3" {
            let (one, other) = shake_hands(Some(&pc), &server, [TLS_1_3, TLS_1_2]);
            assert!(one.is_err() && other.is_err(), "they have nothing in common");
        }
    }

    /// Whoever shows no certificate gets no further than that.
    #[test]
    fn somebody_without_a_certificate() {
        let server = Somebody::new("nobody-server");
        for versions in [TLS_1_2 | TLS_1_3, TLS_1_2] {
            let (one, other) = shake_hands(None, &server, [versions; 2]);
            assert!(other.is_err());
            // TLS 1.3 only lets the other side know afterwards
            assert!(one.is_err() || one.unwrap().read(&mut [0; 10]).map_or(true, |n| n == 0));
        }
    }

    /// With TLS 1.3 something can come after the handshake that is for Windows alone. From our server that is another key after many gigabytes, see below. Others say at once how the PC could come back, and that goes the same way.
    #[test]
    fn what_comes_after_the_handshake() {
        let (pc, server) = (Somebody::new("after-pc"), Somebody::new("after-server"));
        for versions in [TLS_1_2, TLS_1_2 | TLS_1_3] {
            let (here, there) = sockets();
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    let mut tls = Tls::with(there, Some(&server), Role::Server, versions, true).unwrap();
                    let mut some = [0; 5];
                    for _ in 0..3 {
                        tls.read_exact(&mut some).unwrap();
                        tls.write_all(&some).unwrap();
                    }
                });
                let mut tls = Tls::with(here, Some(&pc), Role::Pc, versions, false).unwrap();
                for said in [b"first", b"again", b"third"] {
                    let mut heard = [0; 5];
                    tls.write_all(said).unwrap();
                    tls.read_exact(&mut heard).unwrap_or_else(|e| panic!("TLS {}: {e}", tls.version()));
                    assert_eq!(heard, *said);
                }
            });
        }
    }

    /// A certificate is nothing secret, everybody whom a PC has ever talked to has it. Whoever shows one without having the key for it gets nowhere, on either side. And it is the other side that notices, so it doesn't matter what he does with his own.
    #[test]
    fn a_certificate_without_its_key() {
        let [pc, server, thief] = ["robbed-pc", "robbed-server", "thief"].map(Somebody::new);
        let [as_pc, as_server] = [&pc, &server].map(|robbed| Identity::open(&thief.1, robbed.certificate()).unwrap());
        assert_eq!((as_pc.fingerprint(), as_server.fingerprint()), (pc.fingerprint(), server.fingerprint()));
        let newest = shake_hands(Some(&pc), &server, [TLS_1_2 | TLS_1_3; 2]).0.unwrap().version();
        for versions in [TLS_1_2, TLS_1_3].into_iter().take(if newest == "1.3" { 2 } else { 1 }) {
            let noticed = |x: io::Result<Tls<TcpStream>>, who: &str| {
                let e = x.err().unwrap_or_else(|| panic!("{versions:#x}: the {who} takes him for somebody else"));
                assert!(
                    e.raw_os_error().is_some_and(|e| e < 0),
                    "{versions:#x}: it wasn't the {who} who noticed: {e:?}"
                );
            };
            noticed(shake_hands(Some(&as_pc), &server, [versions; 2]).1, "server");
            noticed(shake_hands(Some(&pc), &as_server, [versions; 2]).0, "PC");
            // with his own certificate he is somebody, but not one of them
            let (one, other) = shake_hands(Some(&thief), &server, [versions; 2]);
            assert!(one.is_ok() && *other.unwrap().peer() == thief.fingerprint());
        }
    }

    /// Lets this byte arrive as another one, or not at all.
    struct Meddler<'a> {
        socket: TcpStream,
        at: usize,
        is_cut: bool,
        /// It was there, and somebody has asked for it.
        has_meddled: &'a AtomicBool,
    }
    impl Read for Meddler<'_> {
        fn read(&mut self, to: &mut [u8]) -> io::Result<usize> {
            if self.at == 0 && self.is_cut {
                self.has_meddled.store(true, Ordering::Relaxed);
                return Ok(0);
            }
            let most = if self.is_cut { to.len().min(self.at) } else { to.len() };
            let n = self.socket.read(&mut to[..most])?;
            if let Some(byte) = to[..n].get_mut(self.at) {
                *byte ^= 0x10;
                self.has_meddled.store(true, Ordering::Relaxed);
            }
            self.at = if self.at < n { usize::MAX } else { self.at - n };
            Ok(n)
        }
    }
    impl Write for Meddler<'_> {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            self.socket.write(data)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    /// Nothing that somebody changes on the way arrives as if it was right, and nothing that is missing passes for all there is.
    #[test]
    fn somebody_meddles_with_it() {
        let (pc, server) = (Somebody::new("meddle-pc"), Somebody::new("meddle-server"));
        let data = vec![7u8; 40_000];
        let mut seen = [0; 2];
        for (is_cut, at) in [false, true].into_iter().flat_map(|cut| (0..64).map(move |i| (cut, i * i * 11))) {
            let ((here, there), has_meddled) = (sockets(), AtomicBool::new(false));
            let got = std::thread::scope(|scope| {
                let other = scope.spawn(|| -> io::Result<Vec<u8>> {
                    let socket = Meddler { socket: there, at, is_cut, has_meddled: &has_meddled };
                    let mut tls = Tls::new(socket, &server, Role::Server)?;
                    seen[0] += 1;
                    let mut got = vec![0; data.len()];
                    tls.read_exact(&mut got)?;
                    seen[1] += 1;
                    Ok(got)
                });
                _ = Tls::new(here, &pc, Role::Pc).and_then(|mut tls| tls.write_all(&data));
                other.join().unwrap()
            });
            // some 41,000 bytes are sent, and how many exactly depends on the Windows
            let (what, has_meddled) = (format!("byte {at}, cut: {is_cut}"), has_meddled.into_inner());
            match got {
                Ok(got) => assert!(got == data && !has_meddled, "{what}: {has_meddled}, right: {}", got == data),
                Err(e) => assert!(has_meddled, "{what}: {e}"),
            }
        }
        assert!(seen[0] > 60 && seen[0] < 120 && seen[1] > 0, "{seen:?}");
    }

    /// Whatever somebody sends who has no TLS: it ends, for both sides.
    #[test]
    fn somebody_who_talks_nonsense() {
        let me = Somebody::new("nonsense");
        let mut x = 7u32;
        let mut noise = |n: usize| -> Vec<u8> {
            (0..n)
                .map(|_| {
                    x = x.wrapping_mul(0x9e37_79b1).wrapping_add(1);
                    (x >> 24) as u8
                })
                .collect()
        };
        // a record that claims to be longer than there is room for, and some that are none
        let long = [&[22, 3, 3, 0xff, 0xff][..], &vec![1; 300_000]].concat();
        let http = b"GET / HTTP/1.1\r\nHost: x\r\n\r\n".to_vec();
        for (i, bytes) in [vec![], vec![22], http, long, noise(5), noise(500), noise(400_000)].into_iter().enumerate() {
            for role in [Role::Pc, Role::Server] {
                let (here, mut there) = sockets();
                std::thread::scope(|scope| {
                    scope.spawn(|| {
                        _ = there.write_all(&bytes);
                        _ = there.shutdown(std::net::Shutdown::Write);
                    });
                    assert!(Tls::new(here, &me, role).is_err(), "number {i}, {role:?}");
                });
            }
        }
    }

    /// The same PC after a restart: only the name of the key and the certificate are left. Nobody gets the key itself, and when it is deleted nobody can use the certificate any more.
    #[test]
    fn an_identity_that_comes_back() {
        use windows_sys::Win32::Security::Cryptography::*;
        let (one, server) = (Somebody::new("back"), Somebody::new("back-server"));
        assert!(Identity::make(&one.1).is_err(), "there is one already");
        let kept = one.certificate().to_vec();
        let again = Identity::open(&one.1, &kept).unwrap();
        assert_eq!((again.fingerprint(), again.certificate()), (one.fingerprint(), &kept[..]));
        let any = [TLS_1_2 | TLS_1_3; 2];
        assert_eq!(shake_hands(Some(&again), &server, any).1.unwrap().peer(), &one.fingerprint());
        unsafe {
            let (mut store, mut key, mut size) = (0, 0, 0);
            let name: Vec<u16> = one.1.encode_utf16().chain([0]).collect();
            assert_eq!(NCryptOpenStorageProvider(&mut store, MS_KEY_STORAGE_PROVIDER, 0), 0);
            assert_eq!(NCryptOpenKey(store, &mut key, name.as_ptr(), 0, 0), 0);
            for kind in [BCRYPT_ECCPRIVATE_BLOB, w!("PKCS8_PRIVATEKEY"), w!("OpaqueKeyBlob")] {
                let mut some = [0; 1000];
                let r = NCryptExportKey(key, 0, kind, null(), some.as_mut_ptr(), 1000, &mut size, 0);
                assert!(r < 0, "the key comes out: {r:#x}");
            }
            // nor does it help to change its mind
            let all = 3u32.to_le_bytes();
            let changed = NCryptSetProperty(key, NCRYPT_EXPORT_POLICY_PROPERTY, all.as_ptr(), 4, 0) >= 0;
            let mut some = [0; 1000];
            let kind = BCRYPT_ECCPRIVATE_BLOB;
            let r = NCryptExportKey(key, 0, kind, null(), some.as_mut_ptr(), 1000, &mut size, 0);
            assert!(r < 0, "the key comes out: {r:#x}, and somebody could allow that: {changed}");
            NCryptFreeObject(key);
            NCryptFreeObject(store);
        }
        for spoiled in [&kept[..kept.len() - 1], b"nonsense", b""] {
            assert!(Identity::open(&one.1, spoiled).is_err());
        }
        let gone = Somebody::new("gone");
        let (name, certificate) = (gone.1.clone(), gone.certificate().to_vec());
        drop(gone);
        assert!(Identity::open(&name, &certificate).is_err() && Identity::delete(&name).is_err());
    }

    /// Collects what is written until it is worth a call.
    struct Collects(TcpStream, Vec<u8>);
    impl Read for Collects {
        fn read(&mut self, to: &mut [u8]) -> io::Result<usize> {
            self.0.read(to)
        }
    }
    impl Write for Collects {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            self.1.extend_from_slice(data);
            if self.1.len() > 60_000 {
                self.flush()?
            }
            Ok(data.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            self.0.write_all(&std::mem::take(&mut self.1))
        }
    }
    /// The first backup of a large drive is a single connection. TLS 1.3 allows 24 million messages with one key, which are 390 GB, and after that there has to be another one: here are 30 million each way.
    #[test]
    #[ignore = "takes minutes"]
    fn a_connection_that_lasts() {
        let (pc, server) = (Somebody::new("lasts-pc"), Somebody::new("lasts-server"));
        for version in [TLS_1_3, TLS_1_2] {
            for from_pc in [true, false] {
                let (here, there) = sockets();
                let hello = |x: TcpStream, me: &Identity, role| {
                    let mut tls = Tls::with(Collects(x, Vec::new()), Some(me), role, version, false).unwrap();
                    tls.socket().flush().unwrap();
                    tls
                };
                let began = std::time::Instant::now();
                const COUNT: u32 = 30_000_000;
                let sends = |mut tls: Tls<Collects>| {
                    for i in 0..COUNT {
                        tls.write_all(&i.to_le_bytes()).unwrap_or_else(|e| panic!("message {i}: {e}"));
                    }
                    tls.flush().unwrap();
                    assert_eq!(tls.read(&mut [0; 9]).unwrap_or(0), 0);
                };
                let takes = |mut tls: Tls<Collects>| {
                    let mut four = [0; 4];
                    for i in 0..COUNT {
                        tls.read_exact(&mut four).unwrap_or_else(|e| panic!("message {i}: {e}"));
                        assert_eq!(u32::from_le_bytes(four), i);
                    }
                };
                std::thread::scope(|scope| {
                    scope.spawn(|| {
                        let tls = hello(there, &server, Role::Server);
                        if from_pc { takes(tls) } else { sends(tls) }
                    });
                    let tls = hello(here, &pc, Role::Pc);
                    if from_pc { sends(tls) } else { takes(tls) }
                });
                println!("{version:#x}, from the PC: {from_pc}: {:.0?}", began.elapsed());
            }
        }
    }
}
