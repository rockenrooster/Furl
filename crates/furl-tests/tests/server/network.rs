//! The same through the network, with TLS, but never further than this PC: 127.0.0.1, and a port that is free.
use std::net::{SocketAddr, TcpListener, TcpStream};

use furl_backup::{connect, listen, pair, visit};

use super::*;

/// A server that listens until the test program ends.
fn listens(server: &Arc<Server>, who: &Somebody) -> SocketAddr {
    let door = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = door.local_addr().unwrap();
    let (server, identity) = (server.clone(), who.identity.clone());
    std::thread::spawn(move || panic!("the door is closed: {}", listen(&door, &identity, &server)));
    address
}
/// Known to the server without a code.
fn known(root: &Path, name: &str) -> (Somebody, PathBuf) {
    let (pc, folder) = (Somebody::new(name), root.join(name));
    save(folder.join(FINGERPRINT), to_text(&pc.identity.fingerprint()));
    (pc, folder)
}
/// As soon as the other thread has got that far.
fn soon(mut is_so: impl FnMut() -> bool) -> bool {
    let began = Instant::now();
    while !is_so() {
        if began.elapsed() > Duration::from_secs(20) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    true
}

/// All of it as people have it: two PCs come to know a server, save their files, and get them back.
#[test]
fn two_pcs_and_a_server() {
    let s = Scratch::new("network");
    let root = s.join("root");
    fs::create_dir_all(&root).unwrap();
    let (server, me) = (Server::new(&root), Somebody::new("server"));
    let address = listens(&server, &me);
    let mut pcs = Vec::new();
    for name in ["one", "two"] {
        let pc = Somebody::new(name);
        // nobody knows it yet
        let e = connect(address, &pc.identity, &me.identity.fingerprint()).unwrap().list().unwrap_err();
        assert!(e.code == Errc::Unsupported && e.detail.contains("doesn't know this PC"), "{e:?}");
        let code = Code::typed(&server.invite().unwrap().to_string().to_lowercase()).unwrap();
        let known = good(pair(address, &pc.identity, &code, name), "the code");
        assert_eq!(known, me.identity.fingerprint());
        assert_eq!(server.who_is(&pc.identity.fingerprint()).unwrap().unwrap().folder, root.join(name));
        pcs.push((pc, known, s.join(format!("in {name}"))));
    }
    let mut then = Vec::new();
    for round in 1..=2 {
        for (i, (pc, server, folder)) in pcs.iter().enumerate() {
            let mut c = Content::new(&format!("network {i} {round}"));
            some_files(folder, &mut c, 5, 300_000);
            save(folder.join("large.dat"), c.make(Kind::Random, 5_000_000 + 1000 * i));
            let link = good(connect(address, &pc.identity, server), "connect");
            let far = if round == 1 { link.begin_new("Files") } else { link.begin("Files") };
            let path = folder.join("on the server.furl");
            mount(&path, Arc::new(good(far, "begin")));
            let r = snapshot(&path, &inputs_in(folder), &at_level(Level::Fast), NO_PROGRESS, &never());
            unmount(&path);
            assert_eq!(good(r, "a version").version.unwrap().number, round);
            then.push((i, round, files_in(folder)));
        }
    }
    for (i, round, files) in then {
        let (pc, server, _) = &pcs[i];
        let mut link = good(connect(address, &pc.identity, server), "connect");
        let list = good(link.list(), "list");
        assert!(list.len() == 1 && list[0].name == "Files");
        assert!(link.open("files of others").is_err_and(|e| e.code == Errc::NotFound));
        let link = good(connect(address, &pc.identity, server), "connect");
        let (path, to) = (s.join("restored.furl"), s.fresh());
        mount(&path, Arc::new(good(link.open("Files"), "open")));
        let a = good(open_version(&path, "", round, &never()), "open a version");
        assert!(good(a.extract_all(&to), "restore").skipped.is_empty());
        drop(a);
        unmount(&path);
        same_files(&files_in(&to), &files, &format!("PC {i}, version {round}"));
    }
    // The app has forgotten the server, or its answer has got lost. The same PC types another code then, and all of its backups are there.
    let (pc, known, _) = &pcs[0];
    let code = server.invite().unwrap();
    let wrong = Code::typed(if code.to_string() == "AAAA-AAAA" { "BBBB-BBBB" } else { "AAAA-AAAA" }).unwrap();
    let e = pair(address, &pc.identity, &wrong, "one").unwrap_err();
    assert!(e.detail.contains("isn't the code") && server.news() == [News::WrongCode { left: 4 }], "{e:?}");
    assert_eq!(good(pair(address, &pc.identity, &code, "another name"), "the code"), *known);
    assert!(!server.is_inviting() && server.pcs().unwrap().len() == 2);
    assert_eq!(good(connect(address, &pc.identity, known), "connect").list().unwrap().len(), 1);
    // The first PC is lost. Another one reads its backups, with a code for exactly that, and nothing of the second PC.
    let lost = server.who_is(&pc.identity.fingerprint()).unwrap().unwrap();
    let stick = Somebody::new("stick");
    let its = good(visit(address, &stick.identity, &server.invite_reader(&lost).unwrap()), "the code for reading");
    assert_eq!(its, me.identity.fingerprint());
    assert_eq!(server.news(), [News::Reader { folder: root.join("one") }]);
    let connect_stick = || good(connect(address, &stick.identity, &its), "connect");
    assert_eq!(connect_stick().list().unwrap().len(), 1);
    let (path, to) = (s.join("of the lost one.furl"), s.fresh());
    mount(&path, Arc::new(good(connect_stick().open("Files"), "open")));
    let a = good(open_version(&path, "", 2, &never()), "open a version");
    assert!(good(a.extract_all(&to), "restore").skipped.is_empty());
    drop(a);
    unmount(&path);
    assert!(files_in(&to).len() > 3 && connect_stick().begin("Files").is_err_and(|e| e.detail.contains("only read")));
    // Another server at that address, or somebody who pretends: this PC says nothing to it.
    let another = Somebody::new("another");
    let elsewhere = listens(&Server::new(&s.fresh()), &another);
    let e = connect(elsewhere, &pcs[0].0.identity, &pcs[0].1).err().unwrap();
    assert!(e.code == Errc::AccessDenied && e.detail.contains("Nothing was sent to it."), "{e:?}");
    // and nobody at all
    let nobody = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let e = connect(nobody, &pcs[0].0.identity, &pcs[0].1).err().unwrap();
    assert!(e.code == Errc::NotFound && e.detail.contains("can't reach"), "{e:?}");
    // the server does not know it any more, and tells it so
    fs::remove_file(root.join("one").join(FINGERPRINT)).unwrap();
    let e = connect(address, &pcs[0].0.identity, &pcs[0].1).unwrap().list().unwrap_err();
    assert!(e.detail.contains("Connect it again with a new code."), "{e:?}");
    assert!(server.news().is_empty());
}

/// A PC that keeps its connection and says nothing, or whose cable is cut, does not keep the server from cleaning up.
#[test]
fn a_connection_that_is_ended_from_here() {
    let s = Scratch::new("ended");
    let b = base(&s, "ended", 2, &[]);
    let root = s.join("root");
    let (server, me) = (Server::new(&root), Somebody::new("ends"));
    let address = listens(&server, &me);
    let (pc, folder) = known(&root, "silent");
    let archive = folder.join("A.furl");
    save(&archive, load(&b.before));
    let link = || good(connect(address, &pc.identity, &me.identity.fingerprint()), "connect");
    let (reader, writer) = (good(link().open("A"), "read"), good(link().begin("A"), "add"));
    let size = writer.size();
    writer.write_at(size, &[7; 3_000_000]).unwrap();
    assert_eq!(fs::metadata(&archive).unwrap().len(), size + 3_000_000);
    let began = Instant::now();
    let alone = good(server.alone_with(&archive, Duration::from_millis(200)), "alone");
    assert!(began.elapsed() < Duration::from_secs(20));
    assert!(load(&archive) == load(&b.before));
    good(forget(&archive, &[1], &at_level(Level::Fast), NO_PROGRESS, &never()), "without the first");
    for r in [reader.read_at(0, &mut [0; 10]).map(|_| ()), writer.write_at(size + 3_000_000, b"x")] {
        let e = r.unwrap_err();
        assert_eq!((e.code, e.os_code, &e.detail[..]), (Errc::Io, 0, LOST));
    }
    drop(alone);
    assert!(link().begin("A").is_ok());
    // whoever goes away himself is gone for the server as well
    let far = good(link().begin("A"), "add");
    assert!(link().begin("A").is_err_and(|e| e.code == Errc::AccessDenied));
    drop(far);
    assert!(soon(|| link().begin("A").is_ok()));
}

/// Somebody has the certificate of a PC that the server knows, and even the code that it shows, but not the key. For the server he is nobody, so he gets neither the backups nor another chance to connect that PC, and it costs nobody a try.
#[test]
fn a_stolen_certificate() {
    let s = Scratch::new("stolen");
    let b = base(&s, "stolen", 1, &[]);
    let root = s.join("root");
    let (server, me) = (Server::new(&root), Somebody::new("not-fooled"));
    let address = listens(&server, &me);
    let (pc, folder) = known(&root, "robbed");
    save(folder.join("A.furl"), load(&b.before));
    let was = files_in(&root);
    let thief = Somebody::new("network-thief");
    let his = good(Identity::open(&thief.name, pc.identity.certificate()), "his key, and the certificate of the PC");
    assert_eq!(his.fingerprint(), pc.identity.fingerprint(), "it looks like that PC");
    let (own, code) = (me.identity.fingerprint(), server.invite().unwrap());
    for _ in 0..6 {
        assert!(connect(address, &his, &own).and_then(|mut link| link.list()).is_err());
        assert!(connect(address, &his, &own).and_then(|link| link.begin("A")).is_err());
        assert!(pair(address, &his, &code, "robbed").is_err());
    }
    assert!(server.is_inviting() && server.news().is_empty() && files_in(&root) == was);
    // The PC itself has lost nothing. With a certificate of his own he is another PC, and has an empty folder, whatever he calls himself.
    assert_eq!(good(connect(address, &pc.identity, &own), "connect").list().unwrap().len(), 1);
    good(pair(address, &thief.identity, &code, "robbed"), "he knows the code");
    assert_eq!(server.who_is(&thief.identity.fingerprint()).unwrap().unwrap().folder, root.join("robbed (2)"));
    assert!(good(connect(address, &thief.identity, &own), "connect").list().unwrap().is_empty());
}

/// Nobody can take so many connections that there are none left for others.
#[test]
fn more_connections_than_there_can_be() {
    let s = Scratch::new("crowd");
    let root = s.join("root");
    let (server, me) = (Server::new(&root), Somebody::new("crowded"));
    let address = listens(&server, &me);
    let (greedy, _) = known(&root, "greedy");
    let (other, _) = known(&root, "other");
    let of = |pc: &Somebody| connect(address, &pc.identity, &me.identity.fingerprint());
    // as many as one PC can have, and they stay
    let links: Vec<Link> = (0..8).map(|_| good(of(&greedy), "one of eight")).collect();
    assert!(soon(|| of(&greedy).is_err()), "the ninth");
    assert!(good(of(&other), "another PC").list().unwrap().is_empty());
    drop(links);
    assert!(soon(|| of(&greedy).is_ok()));
    // Those who never say who they are. The door is closed for the ones behind them, but for no longer than half a minute.
    let silent: Vec<TcpStream> = (0..32).map(|_| TcpStream::connect(address).unwrap()).collect();
    assert!(soon(|| {
        let mut one = TcpStream::connect(address).unwrap();
        one.set_read_timeout(Some(Duration::from_millis(200))).unwrap();
        one.read(&mut [0; 1]).is_ok_and(|n| n == 0)
    }));
    assert!(of(&other).is_err());
    drop(silent);
    assert!(soon(|| of(&other).is_ok()));
    // rubbish in front of the door
    for bytes in [&b"GET / HTTP/1.1\r\n\r\n"[..], &[0; 50_000], &[22, 3, 3, 0xff, 0xff]] {
        let mut one = TcpStream::connect(address).unwrap();
        _ = one.write_all(bytes);
        _ = one.shutdown(std::net::Shutdown::Write);
        let mut said = Vec::new();
        _ = one.read_to_end(&mut said);
        assert!(said.len() < 2000, "{} bytes", said.len());
    }
    assert!(good(of(&other), "afterwards").list().is_ok());
}

/// How much goes there and back in a second, with TLS and all, for whoever wants to know. This PC does the work of both sides.
#[test]
#[ignore = "it only measures"]
fn how_fast_it_is() {
    let s = Scratch::new("fast");
    let root = s.join("root");
    let (server, me) = (Server::new(&root), Somebody::new("fast-server"));
    let address = listens(&server, &me);
    let (pc, _) = known(&root, "fast");
    let link = good(connect(address, &pc.identity, &me.identity.fingerprint()), "connect");
    let far = good(link.begin_new("A"), "a new one");
    let mut data = Content::new("fast").make(Kind::Random, 4 << 20);
    let (begin, step) = (far.size(), data.len() as u64);
    let time = |what: &str, size: u64, count: u64, act: &mut dyn FnMut(u64)| {
        let began = Instant::now();
        (0..count).for_each(act);
        let (all, took) = ((size * count) as f64, began.elapsed().as_secs_f64());
        println!("{what}: {:.1} MB/s, {:.3} ms each", all / 1e6 / took, took * 1e3 / count as f64);
    };
    time("4 MB there", step, 500, &mut |i| far.write_at(begin + i * step, &data).unwrap());
    time("4 MB back", step, 500, &mut |i| {
        assert_eq!(far.read_at(begin + i * step, &mut data).unwrap() as u64, step);
    });
    time("50 bytes back", 50, 20_000, &mut |i| {
        assert_eq!(far.read_at(begin + i, &mut data[..50]).unwrap(), 50);
    });
}
