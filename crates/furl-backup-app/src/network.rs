//! Backups on a Furl Backup Server: how this PC gets there, and the archive over there as one that the engine can add to.
use std::net::{SocketAddr, ToSocketAddrs};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use furl_backup::{About, DELETED, Far, Fingerprint, Identity, Link, PC_TOO_OLD, connect, connect_soon, from_text};
use furl_engine::{Errc, Error, Result, StopToken, mount, unmount};
use serde_json::{Value, json};

use crate::existing::look_into;
use crate::model::Existing;
use crate::run::Mark;
use crate::store::{bytes, digits};

/// Where a Furl Backup Server listens, unless somebody says otherwise.
pub const PORT: u16 = 47820;

/// So long do servers have to answer if this one has to be looked for.
const LISTEN: Duration = Duration::from_secs(3);

/// What it takes to reach a server. Nothing in here is a secret: the key itself never leaves the key store of Windows.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Way {
    /// Name or number of the PC, and the port: "192.168.1.5:47820". It can change, and another server at the same place is noticed by its certificate.
    pub address: String,
    /// The server's certificate, as in `Target::Server`.
    pub fingerprint: String,
    /// What the key of this PC is called in the key store, and the certificate for it.
    pub key: String,
    pub certificate: Vec<u8>,
}
impl Way {
    pub(crate) fn to_json(&self) -> Value {
        json!({ "address": self.address, "fingerprint": self.fingerprint, "key": self.key, "certificate": digits(&self.certificate) })
    }
    pub(crate) fn from_json(v: &Value) -> Option<Self> {
        let text = |name: &str| v[name].as_str().map(String::from);
        let certificate = bytes(&text("certificate")?)?;
        Some(Self { address: text("address")?, fingerprint: text("fingerprint")?, key: text("key")?, certificate })
    }
}

/// What the server says about itself: see `About`, and which Furl it has, like `VERSION_NUMBER`. That one is known as well if the two don't understand each other any more.
pub fn about(way: &Way) -> (Option<About>, u32) {
    match enter(way, &connect, false) {
        Ok(mut link) => (link.about().ok(), link.program),
        // so it is a newer one, whichever that is
        Err(e) if e.detail == PC_TOO_OLD => (None, u32::MAX),
        Err(_) => (None, 0),
    }
}
type Connect<'a> = &'a dyn Fn(SocketAddr, &Identity, &Fingerprint) -> Result<Link>;
/// `look_for_it`: asks the whole network if it isn't where it was.
fn enter(way: &Way, connect: Connect<'_>, look_for_it: bool) -> Result<Link> {
    let unknown = || {
        Error::new(Errc::InvalidArgument, "The settings for the backup server are damaged. Connect to it again.", "")
    };
    let server = from_text(&way.fingerprint).ok_or_else(unknown)?;
    let me = Identity::open(&way.key, &way.certificate)?;
    let nowhere = || Error::new(Errc::NotFound, "This PC can't find the backup server on the network.", "");
    // the name may not be known any more either
    let places = way.address.to_socket_addrs().map(Iterator::collect::<Vec<_>>).unwrap_or_default();
    // a name can stand for several numbers, and not all of them lead there
    let mut link = Err(nowhere());
    let mut tried = Vec::new();
    for place in places {
        tried.push(place);
        link = connect(place, &me, &server);
        // whoever answers there and is another one counts more than one who does not answer
        if link.as_ref().err().is_none_or(|e| e.code != Errc::NotFound) {
            break;
        }
    }
    // Perhaps the server has another address by now. Whoever answers has to have its certificate, so it doesn't matter who that is.
    let is_here = tried.iter().any(|x| x.ip().is_loopback());
    if look_for_it && !is_here && link.as_ref().is_err_and(|e| e.code == Errc::NotFound) {
        let found = crate::find::servers(LISTEN);
        let places = found.iter().filter_map(|x| x.1.parse().ok()).filter(|x| !tried.contains(x));
        link = places.map(|x| connect(x, &me, &server)).find(Result::is_ok).unwrap_or(link);
    }
    link
}
/// A backup on the server, to be read by somebody who waits in front of a window. `Errc::NotFound` if it can't be reached at the moment: it may help to try that again. `stop`: ends it at any moment, also as long as he reads.
pub fn to_read(way: &Way, name: &str, patience: Duration, stop: &StopToken) -> Result<Far> {
    let connect = |to, me: &Identity, server: &Fingerprint| connect_soon(to, me, server, patience, stop);
    let far = enter(way, &connect, true)?.open(name);
    far.map_err(|e| match e.code {
        // the server looks after its old versions just now
        Errc::AccessDenied => Error { code: Errc::NotFound, os_code: 0, ..e },
        // that won't change
        Errc::NotFound => Error { code: Errc::Unsupported, ..e },
        _ => e,
    })
}
/// The backups of this PC on the server that belong to none of these jobs (`Profile::owner`), or only the one of this name. After somebody has typed the code for the backups of an old PC, these are its own.
pub fn existing(
    way: &Way, own: &[u128], only: Option<&str>, stop: &StopToken,
) -> Result<Vec<(Existing, Option<Mark>)>> {
    /// A server may have to wake up first.
    const PATIENCE: Duration = Duration::from_secs(20);
    let connect = |to, me: &Identity, server: &Fingerprint| connect_soon(to, me, server, PATIENCE, stop);
    let names = enter(way, &connect, true)?.list()?;
    let mut all = Vec::new();
    for name in names.into_iter().map(|x| x.name).filter(|x| only.is_none_or(|only| only == x)) {
        let far = enter(way, &connect, false)?.open(&name)?;
        // no folder has this name
        let path =
            std::env::temp_dir().join(format!("{:032x}", crate::office::some_number())).join(format!("{name}.furl"));
        mount(&path, Arc::new(far));
        let there = Mounted(&path);
        let found = look_into(&path, Existing { file: name, ..Existing::default() }, stop);
        drop(there);
        all.extend(found.filter(|(_, mark)| mark.is_none_or(|x| !own.contains(&x.owner))));
    }
    all.sort_by_key(|x| std::cmp::Reverse(x.0.last));
    Ok(all)
}
/// An archive on the server under this path, for as long as this is there. Nobody else can add to it meanwhile.
pub struct Mounted<'a>(&'a Path);
impl Drop for Mounted<'_> {
    fn drop(&mut self) {
        unmount(self.0);
    }
}
/// `most_mb`: MB a second, or 0. `had_one`: there has been a good backup before. Then the server has to have it, or that is an error: nobody begins anew without knowing. Only if its owner has deleted it there, this PC begins a new one. The result also says whether the archive is new.
pub fn mount_to_add<'a>(
    way: &Way, name: &str, most_mb: u32, had_one: bool, path: &'a Path,
) -> Result<(Mounted<'a>, bool)> {
    let connect_to_it = || -> Result<Link> {
        let mut link = enter(way, &connect, true)?;
        link.limit(u64::from(most_mb) * 1_000_000);
        Ok(link)
    };
    let mut link = connect_to_it()?;
    // The first one can have come through although this PC has never heard so, or went off right after it.
    let is_there = had_one || link.list()?.iter().any(|x| x.name == name);
    let (far, is_new) = if is_there {
        match link.begin(name) {
            // Its owner has confirmed that over there. After a no, a connection is over.
            Err(e) if e.detail == DELETED => (connect_to_it()?.begin_new(name)?, true),
            far => (far?, false),
        }
    } else {
        (link.begin_new(name)?, true)
    };
    mount(path, Arc::new(far));
    Ok((Mounted(path), is_new))
}
