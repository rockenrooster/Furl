//! Archives that unpack themselves: a program with an archive behind it.
//!
//! What Windows loads of a program ends with its last section. Furl puts there:
//!
//! ```text
//!   Furl.sfx     the program, as it lies beside Furl's own
//!   settings     "FURLSET" 1A, size (4 bytes), lines of text; only if something has been set
//!   the archive  like any other: its positions count from its own beginning
//! ```
//!
//! Those of 7-Zip and WinRAR are made alike, so that theirs are found in the same way.
use std::path::{Path, PathBuf};

use super::container::SIGNATURE;
use super::index::LATEST_VERSION;
use super::io::{File, Readable};
use crate::base::heap::{self, Roomy};
use crate::base::{Fault, Res};
use crate::codec::zpaq::{TAG, is_beginning};
use crate::{Errc, Error};

/// Every copy of `Furl.sfx` has this inside. It has to understand what this version of Furl writes, so an archive that is changed gets
/// the program of this version, unless it has that already. Between two releases the number of the version stays, but the format may not.
pub const MARK: &str = concat!("Furl unpacks itself, ", env!("CARGO_PKG_VERSION"), ", format 5.");
const _: () = assert!(LATEST_VERSION == 5, "the mark has to say the same");
const MODULE: &str = "Furl.sfx";
const LARGEST_MODULE: u64 = 64 << 20;

const SETTINGS: [u8; 8] = *b"FURLSET\x1a";
/// Between the program and its archive there may be settings, and what others put there.
const MOST_BETWEEN: u64 = 1 << 20;

fn u16_at(p: &[u8], i: usize) -> usize {
    u16::from_le_bytes(p[i..i + 2].try_into().unwrap()).into()
}
fn u32_at(p: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(p[i..i + 4].try_into().unwrap())
}
fn take<const N: usize>(file: &impl Readable, at: u64) -> Res<Option<[u8; N]>> {
    let mut to = [0; N];
    Ok((file.read_at(at, &mut to)? == N).then_some(to))
}

/// Of a program for Windows: where its header is, and where the part ends that Windows loads. None for everything else.
pub fn sections(file: &impl Readable) -> Res<Option<(u64, u64)>> {
    let Some(dos) = take::<64>(file, 0)?.filter(|h| h.starts_with(b"MZ")) else { return Ok(None) };
    let header = u64::from(u32_at(&dos, 60));
    let Some(pe) = take::<24>(file, header)?.filter(|h| h.starts_with(b"PE\0\0")) else { return Ok(None) };
    let mut table = heap::filled(0u8, u16_at(&pe, 6) * 40);
    let at = header + 24 + u16_at(&pe, 20) as u64;
    if file.read_at(at, &mut table)? != table.len() {
        return Ok(None);
    }
    let end = at + table.len() as u64;
    let of = |s: &[u8]| (u64::from(u32_at(s, 16)), u64::from(u32_at(s, 20)));
    let ends = table.chunks_exact(40).map(of).filter(|(size, _)| *size != 0).map(|(size, begin)| begin + size);
    let end = ends.fold(end, u64::max);
    Ok((end <= file.size()?).then_some((header, end)))
}

/// Where an archive begins that lies behind a program.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Behind {
    pub start: u64,
    /// One of Furl's.
    pub own: bool,
    /// Where the program itself ends.
    program: u64,
}
/// Furl's, 7z, RAR and ZPAQ archives. ZIP archives are found from their end.
pub fn archive_behind(file: &impl Readable) -> Res<Option<Behind>> {
    let Some((_, program)) = sections(file)? else { return Ok(None) };
    let own = |b: &[u8]| b.starts_with(&SIGNATURE);
    let known = |b: &[u8]| {
        own(b)
            || b.starts_with(b"7z\xbc\xaf\x27\x1c")
            || b.starts_with(b"Rar!\x1a\x07")
            || (b.starts_with(&TAG) && is_beginning(b))
    };
    let mut between = heap::filled(0u8, (file.size()? - program).min(MOST_BETWEEN) as usize);
    let n = file.read_at(program, &mut between)?;
    let between = &between[..n];
    // The first file of a ZIP archive. It can have archives in it as they are, and these are not what the program unpacks.
    if between.starts_with(b"PK\x03\x04") {
        return Ok(None);
    }
    let found = (0..n).find(|&i| known(&between[i..]));
    Ok(found.map(|i| Behind { start: program + i as u64, own: own(&between[i..]), program }))
}

/// Whether there is an archive in this program that Furl can open.
pub fn unpacks_itself(path: &Path) -> bool {
    let look = || -> Res<bool> {
        let file = File::open(path)?;
        let zip = || super::other::has_zip_behind(&file);
        Ok(sections(&file)?.is_some() && (archive_behind(&file)?.is_some() || zip()))
    };
    crate::base::pool::attempt(look).unwrap_or(false)
}

/// What a program does with its archive besides unpacking it.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Settings {
    /// Path of a file in the archive that is opened when everything is unpacked. Empty: none.
    pub open: String,
}
impl Settings {
    fn pack(&self) -> Vec<u8> {
        if *self == Self::default() {
            return Vec::new();
        }
        let text = format!("open={}\n", self.open);
        let mut out = SETTINGS.to_vec();
        out.add_all(&(text.len() as u32).to_le_bytes());
        out.add_all(text.as_bytes());
        out
    }
    /// What makes no sense is as good as not there, and lines that a later version may add are passed over.
    fn unpack(bytes: &[u8]) -> Self {
        let text = || {
            let (size, rest) = bytes.strip_prefix(&SETTINGS)?.split_first_chunk::<4>()?;
            core::str::from_utf8(rest.get(..u32::from_le_bytes(*size) as usize)?).ok()
        };
        let mut s = Self::default();
        let lines = text().unwrap_or("").split_inclusive('\n').filter_map(|line| line.strip_suffix('\n'));
        for (name, value) in lines.filter_map(|line| line.split_once('=')) {
            if name == "open" {
                s.open = value.into();
            }
        }
        s
    }
}
/// Of a program that Furl has made.
pub fn settings_of(path: &Path) -> Settings {
    let read = || -> Res<Settings> {
        let file = File::open(path)?;
        let Some(b) = archive_behind(&file)?.filter(|b| b.own) else { return Ok(Settings::default()) };
        let mut bytes = heap::filled(0u8, (b.start - b.program) as usize);
        let n = file.read_at(b.program, &mut bytes)?;
        Ok(Settings::unpack(&bytes[..n]))
    };
    read().unwrap_or_default()
}

/// Another place for `Furl.sfx`, for tests.
pub static PLACE: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

/// What a new program has in front of its archive.
pub fn new_front(settings: &Settings) -> Res<Vec<u8>> {
    let place = crate::base::pool::lock(&PLACE).clone().unwrap_or_else(|| {
        let own = std::env::current_exe().unwrap_or_default();
        own.with_file_name(MODULE)
    });
    let refuse = |why: &str| Fault::from(Error::new(Errc::Unsupported, why, &place));
    let file = File::open(&place).map_err(|e| match e.code {
        Errc::NotFound => refuse(
            "Furl.sfx is missing. To create self-extracting archives, place Furl.sfx from the Windows package in the same \
             folder as Furl.",
        ),
        _ => e.into(),
    })?;
    let size = file.size()?;
    let whole = sections(&file)?.is_some_and(|(_, end)| end == size) && size <= LARGEST_MODULE;
    let mut front = heap::filled(0u8, if whole { size as usize } else { 0 });
    if !whole || file.read_at(0, &mut front)? != front.len() {
        return Err(refuse("Furl.sfx is damaged."));
    }
    if !front.windows(MARK.len()).any(|w| w == MARK.as_bytes()) {
        return Err(refuse("Furl.sfx is from a different version of Furl."));
    }
    front.add_all(&settings.pack());
    Ok(front)
}
/// What an archive that is changed has in front of it. The program of this version of Furl stays, others could not read what the archive
/// becomes. A signature of the whole file does not stay: it would be wrong.
pub fn old_front(file: &File, start: u64) -> Res<Vec<u8>> {
    let mut front = heap::filled(0u8, start as usize);
    let (header, program) = sections(file)?.unwrap_or((0, start));
    if file.read_at(0, &mut front)? != front.len() || program > start {
        return Err(Fault::Damaged);
    }
    if !front.windows(MARK.len()).any(|w| w == MARK.as_bytes()) {
        return new_front(&Settings::unpack(&front[program as usize..]));
    }
    let header = header as usize;
    let optional = header + 24;
    if front.len() >= optional + 2 {
        let directories = if u16_at(&front, optional) == 0x20b { 112 } else { 96 };
        let (checksum, signature) = (optional + 64, optional + directories + 4 * 8);
        if front.len() >= signature + 8 && u64::from(u32_at(&front, signature)) >= start {
            front[signature..signature + 8].fill(0);
            front[checksum..checksum + 4].fill(0);
        }
    }
    Ok(front)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn program(end: u32, sections: &[(u32, u32)]) -> Vec<u8> {
        let mut p = vec![0u8; end as usize];
        p[..2].copy_from_slice(b"MZ");
        p[60..64].copy_from_slice(&128u32.to_le_bytes());
        p[128..132].copy_from_slice(b"PE\0\0");
        p[134..136].copy_from_slice(&(sections.len() as u16).to_le_bytes());
        p[148..150].copy_from_slice(&240u16.to_le_bytes());
        p[152..154].copy_from_slice(&0x20bu16.to_le_bytes());
        for (i, (begin, size)) in sections.iter().enumerate() {
            let at = 128 + 24 + 240 + i * 40;
            p[at + 16..at + 20].copy_from_slice(&size.to_le_bytes());
            p[at + 20..at + 24].copy_from_slice(&begin.to_le_bytes());
        }
        p
    }
    fn with_file<R>(bytes: &[u8], f: impl FnOnce(&Path, &File) -> R) -> R {
        static COUNT: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
        let n = COUNT.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("furl-program-{}-{n}", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        let r = f(&path, &File::open(&path).unwrap());
        std::fs::remove_file(&path).unwrap();
        r
    }

    #[test]
    fn archives_are_found() {
        let plain = program(2048, &[(1024, 512), (1536, 512), (0, 0)]);
        with_file(&plain, |_, f| {
            assert_eq!(sections(f).unwrap(), Some((128, 2048)));
            assert_eq!(archive_behind(f).unwrap(), None);
        });
        // not one in the program itself, and the first of several
        let mut tricky = plain.clone();
        tricky[1100..1107].copy_from_slice(&SIGNATURE);
        with_file(&tricky, |_, f| assert_eq!(archive_behind(f).unwrap(), None));
        for (between, archive, own) in [
            (&b""[..], &SIGNATURE[..], true),
            (b";!@Install@!UTF-8!", b"7z\xbc\xaf\x27\x1c", false),
            (b"\0\0\0", b"Rar!\x1a\x07\x01\0", false),
        ] {
            let all = [&tricky[..], between, archive, &SIGNATURE].concat();
            let start = 2048 + between.len() as u64;
            with_file(&all, |_, f| assert_eq!(archive_behind(f).unwrap(), Some(Behind { start, own, program: 2048 })));
        }
        // sections that lie beyond the end, tables that do, and what is no program at all
        with_file(&program(2048, &[(1024, u32::MAX)]), |_, f| assert_eq!(sections(f).unwrap(), None));
        let mut many = plain.clone();
        many[134..136].fill(0xff);
        with_file(&many, |_, f| assert_eq!(sections(f).unwrap(), None));
        let mut far = plain.clone();
        far[60..64].fill(0xff);
        with_file(&far, |_, f| assert_eq!(sections(f).unwrap(), None));
        for n in [0, 1, 63, 64, 130, 151] {
            with_file(&plain[..n], |_, f| assert_eq!(sections(f).unwrap(), None));
        }
    }

    #[test]
    fn settings_come_back() {
        let s = Settings { open: "Ordner/ü = 1.exe".into() };
        assert_eq!((Settings::unpack(&s.pack()), Settings::default().pack().len()), (s.clone(), 0));
        let all = [&program(1024, &[(512, 512)])[..], &s.pack(), &SIGNATURE].concat();
        with_file(&all, |path, _| assert_eq!(settings_of(path), s));
        let packed = s.pack();
        for n in 0..packed.len() {
            assert_eq!(Settings::unpack(&packed[..n]), Settings::default());
        }
        let mut later = SETTINGS.to_vec();
        later.extend([20, 0, 0, 0]);
        later.extend(b"new=1\nopen=a\nopen=b?");
        assert_eq!(Settings::unpack(&later).open, "a");
    }

    #[test]
    fn a_signature_of_the_whole_file_goes() {
        let mut p = program(2048, &[(1024, 1024)]);
        p[1100..1100 + MARK.len()].copy_from_slice(MARK.as_bytes());
        let at = 152 + 112 + 32;
        for (place, stays) in [(5000u32, false), (1500, true)] {
            p[at..at + 4].copy_from_slice(&place.to_le_bytes());
            p[at + 4] = 9;
            with_file(&[&p[..], &SIGNATURE].concat(), |_, f| {
                let front = old_front(f, 2048).unwrap();
                assert_eq!((front == p, front[at..at + 8] == [0; 8]), (stays, !stays));
            });
        }
    }
}
