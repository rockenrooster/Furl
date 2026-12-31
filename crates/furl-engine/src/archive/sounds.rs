//! Sounds in the files of a group. What the head of a WAV, AIFF, CAF or AU file says about its samples is better than any guess, and where they begin
//! and end nobody could guess at all.
use core::ops::Range;

use super::group::{FilePart, Job, RawBytes};
use super::index::{LiveMap, Remake};
use super::photos::{Photo, candidates};
use crate::base::heap::{self, Roomy};
use crate::base::pool::Priority;
use crate::base::{Res, trace};
use crate::codec::samples::{MAX_CHANNELS, Shape};

/// Samples that lie in one piece in the group, in live bytes: sounds, or the dots of pictures.
#[derive(Clone, Copy, Debug)]
pub struct Known {
    pub offset: u64,
    pub size: u64,
    shape: Shape,
}
impl Known {
    pub fn end(&self) -> u64 {
        self.offset + self.size
    }
    /// How the samples lie from a place within it on.
    pub fn shape_at(&self, offset: u64) -> Shape {
        self.shape.moved((offset - self.offset) as usize)
    }
}

/// Shorter ones are not worth a block of their own.
pub const LEAST: usize = 32 << 10;

/// Reads the header of a sound file: the sample format, where the samples are, and whether the file has as many as the header says. `b` starts with the header and ends
/// with the file.
fn of(b: &[u8]) -> Option<(Shape, Range<usize>, bool)> {
    let (shape, data, is_whole) = match b.get(..4)? {
        b"caff" => of_caf(b)?,
        b".snd" | b"dns." => of_au(b)?,
        _ => of_chunks(b)?,
    };
    let good = shape.channels >= 1 && usize::from(shape.channels) <= MAX_CHANNELS && shape.valid();
    (good && data.len() >= LEAST).then_some((shape, data, is_whole))
}
/// Whole numbers and floats as they mostly are.
fn shape(bits: u32, channels: u32, big: bool, float: bool) -> Shape {
    let (width, channels) = (bits.div_ceil(8).min(255) as u8, channels.min(255) as u8);
    Shape { width, big, negative: true, channels, float, ..Default::default() }
}
fn number_at(b: &[u8], at: usize, bytes: usize, big: bool) -> Option<u64> {
    let there = b.get(at..at.checked_add(bytes)?)?;
    let add = |v: u64, x: &u8| v << 8 | u64::from(*x);
    Some(if big { there.iter().fold(0, add) } else { there.iter().rev().fold(0, add) })
}

/// WAV, also with 64 bits for sizes (RF64, BW64 and Sony's W64), AIFF, and the samples of all instruments in a SoundFont.
fn of_chunks(b: &[u8]) -> Option<(Shape, Range<usize>, bool)> {
    // The names in W64 files are 16 bytes long, but only the first four say something, and sizes count the name and themselves.
    let is_wide = b.starts_with(b"riff\x2e\x91\xcf\x11");
    let kind = if is_wide { b.get(24..28)? } else { b.get(8..12)? };
    let big = b[0] == b'F';
    let is_one = match &b[..4] {
        b"RIFF" => matches!(kind, b"WAVE" | b"sfbk"),
        b"RF64" | b"BW64" => kind == b"WAVE",
        b"riff" => is_wide && kind == b"wave",
        b"FORM" => kind == b"AIFF" || kind == b"AIFC",
        _ => false,
    };
    if !is_one {
        return None;
    }
    let number = |at: usize, bytes: usize| number_at(b, at, bytes, big).map(|n| n as u32);
    let (mut at, head) = if is_wide { (40, 24) } else { (12, 8) };
    let (mut format, mut data) = (None, None);
    if kind == b"sfbk" {
        format = Some(shape(16, 1, false, false));
    }
    // samples may come before what tells about them
    for _ in 0..64 {
        if format.is_some() && data.is_some() {
            break;
        }
        let size = if is_wide { number_at(b, at + 16, 8, false) } else { number_at(b, at + 4, 4, big) };
        let Some(size) = size.and_then(|n| n.checked_sub(if is_wide { 24 } else { 0 })) else { break };
        let size = usize::try_from(size).unwrap_or(usize::MAX);
        let own = at + head;
        let end = own.saturating_add(size).min(b.len());
        let is_whole = size <= b.len().saturating_sub(own);
        match &b[at..at + 4] {
            b"fmt " => {
                let mut tag = number(own, 2)?;
                if tag == 0xfffe {
                    tag = number(own + 24, 2)?;
                }
                let (channels, frame, bits) = (number(own + 2, 2)?, number(own + 12, 2)?, number(own + 14, 2)?);
                format = Some(Shape { negative: bits > 8, ..shape(bits, channels, false, tag == 3) });
                if !matches!(tag, 1 | 3) || frame != channels * bits.div_ceil(8) {
                    return None;
                }
            }
            b"COMM" => {
                let (channels, bits) = (number(own, 2)?, number(own + 6, 2)?);
                let coding = if kind == b"AIFC" { b.get(own + 18..own + 22)? } else { b"NONE" };
                format = Some(shape(bits, channels, coding != b"sowt", matches!(coding, b"fl32" | b"FL32")));
                if !matches!(coding, b"NONE" | b"twos" | b"sowt" | b"fl32" | b"FL32") {
                    return None;
                }
            }
            b"LIST" if kind == b"sfbk" && b.get(own..own + 4) == Some(b"sdta") => {
                at = own + 4;
                continue;
            }
            b"smpl" if kind == b"sfbk" => data = Some((own..end, is_whole)),
            b"data" => data = Some((own..end, is_whole)),
            b"SSND" => data = Some((own.checked_add(8 + number(own, 4)? as usize)?.min(end)..end, is_whole)),
            _ => {}
        }
        let Some(next) = own.saturating_add(size).checked_next_multiple_of(if is_wide { 8 } else { 2 }) else { break };
        at = next;
    }
    let (data, is_whole) = data?;
    Some((format?, data, is_whole))
}
/// Core Audio, from a Mac. What tells about the samples comes first.
fn of_caf(b: &[u8]) -> Option<(Shape, Range<usize>, bool)> {
    let number = |at: usize| number_at(b, at, 4, true).map(|n| n as u32);
    let (mut at, mut format) = (8, None);
    for _ in 0..64 {
        let size = number_at(b, at + 4, 8, true)?;
        let own = at + 12;
        match &b[at..at + 4] {
            b"desc" => {
                let (flags, packet, frames) = (number(own + 12)?, number(own + 16)?, number(own + 20)?);
                let (channels, bits) = (number(own + 24)?, number(own + 28)?);
                let is_plain = b.get(own + 8..own + 12)? == b"lpcm" && frames == 1;
                if !is_plain || u64::from(packet) != u64::from(channels) * u64::from(bits.div_ceil(8)) {
                    return None;
                }
                format = Some(shape(bits, channels, flags & 2 == 0, flags & 1 != 0));
            }
            b"data" => {
                // Four bytes count how often somebody has edited them. All bits are set in the size of a recording that nobody has finished.
                let end = own.saturating_add(usize::try_from(size).unwrap_or(usize::MAX));
                return Some((format?, (own + 4).min(b.len())..end.min(b.len()), end <= b.len()));
            }
            _ => {}
        }
        at = own.checked_add(usize::try_from(size).ok()?)?;
    }
    None
}
/// Sun and NeXT. Audacity up to version 2 has its projects in such files, and the bytes of all numbers in the order of the PC.
fn of_au(b: &[u8]) -> Option<(Shape, Range<usize>, bool)> {
    let big = b[0] == b'.';
    let number = |at: usize| number_at(b, at, 4, big);
    let (begin, size, coding, channels) = (number(4)?, number(8)?, number(12)?, number(20)?);
    let bits = match coding {
        2 => 8,
        3 => 16,
        4 => 24,
        5 | 6 => 32,
        _ => return None,
    };
    let there = b.len() as u64;
    let end = begin + size;
    (begin >= 24).then_some((
        shape(bits, channels as u32, big, coding == 6),
        begin.min(there) as usize..end.min(there) as usize,
        end <= there,
    ))
}

/// Adds what is left of some samples when copies have been taken out of them.
fn add(shape: Shape, all: Range<u64>, least: u64, live: &LiveMap, out: &mut Vec<Known>) {
    let mut at = all.start;
    while let Some((offset, from, size)) = live.stretch_from(at).filter(|x| x.1 < all.end) {
        let size = size.min(all.end - from);
        if size >= least {
            out.add(Known { offset, size, shape: shape.moved((from - all.start) as usize) });
        }
        at = from + size;
    }
}
/// Pictures with less share pieces with others.
pub const LEAST_DOTS: u64 = 8 << 10;
/// The dots of all pictures whose lines have been undone, unless they are small.
pub fn dots(remakes: &[Remake], live: &LiveMap) -> Vec<Known> {
    let mut out = Vec::new();
    let mut last = 0;
    for p in remakes.iter().filter_map(|x| x.picture).filter(|p| p.lines.shape().valid()) {
        if core::mem::replace(&mut last, p.at) != p.at {
            add(p.lines.shape(), p.at + p.lines.count as u64..p.end(), LEAST_DOTS, live, &mut out);
        }
    }
    out
}

/// What looks like a sound within a picture is none.
pub fn leave_to_pictures(sounds: &mut Vec<Known>, pictures: &[Known]) {
    sounds.retain(|s| {
        pictures.get(pictures.partition_point(|p| p.end() <= s.offset)).is_none_or(|p| p.offset >= s.end())
    });
}

/// Whoever records without knowing how long it is going to take writes a head that says for ever. Such a sound ends where the first photo begins: that has a lane of its own, and
/// nothing can be in two of them.
pub fn end_at_photos(sounds: &mut Vec<Known>, photos: &[Photo], live: &LiveMap) {
    for s in sounds.iter_mut() {
        let next = photos.partition_point(|x| live.live_at(x.at) + x.size <= s.offset);
        if let Some(x) = photos.get(next) {
            s.size = s.size.min(live.live_at(x.at).saturating_sub(s.offset));
        }
    }
    sounds.retain(|s| s.size >= LEAST as u64);
}

/// All sounds in the files of a group. The bytes of the group stay for as long as this takes. `members`: where the files begin and end that others
/// have inside. `everywhere`: not only at the beginning of all these.
pub fn find(
    raw: RawBytes, files: &[FilePart], members: &[Range<u64>], live: &LiveMap, everywhere: bool, job: &Job,
) -> Res<Vec<Known>> {
    let _span = trace::span("(find sounds)");
    // everybody who calls this holds the owner of the group
    let file = |f: &FilePart| unsafe { raw.part(f.offset as usize, f.size as usize) };
    let mut places: Vec<(usize, usize)> = Vec::new();
    for (i, f) in files.iter().enumerate().filter(|(_, f)| f.size >= LEAST as u64) {
        places.add((i, 0));
        let first = members.partition_point(|m| m.start < f.offset);
        let own = members[first..].iter().take_while(|m| m.end <= f.offset + f.size);
        places.add_each(own.map(|m| (i, (m.start - f.offset) as usize)));
    }
    if everywhere {
        const SLICE: usize = 1 << 20;
        let slices = |(i, f): (usize, &FilePart)| {
            let size = f.size as usize;
            (0..if size < LEAST { 0 } else { size }).step_by(SLICE).map(move |at| (i, at..(at + SLICE).min(size)))
        };
        let slices: Vec<(usize, Range<usize>)> = heap::gather(files.iter().enumerate().flat_map(slices));
        let mut found: Vec<Vec<usize>> = heap::gather(slices.iter().map(|_| Vec::new()));
        job.pool.each_of(&mut found, Priority::Urgent, |t, found| {
            job.check()?;
            let _span = trace::span("find sounds");
            let (i, part) = &slices[t];
            candidates(file(&files[*i]), part.clone(), [b"RIFF", b"RF64", b"FORM"], found);
            Ok(())
        })?;
        for ((i, _), found) in slices.iter().zip(found) {
            places.add_each(found.into_iter().map(|at| (*i, at)));
        }
        places.sort_unstable();
        places.dedup();
    }
    let mut out: Vec<Known> = Vec::new();
    let mut done = 0;
    for (i, at) in places {
        let Some((shape, data, is_whole)) = of(&file(&files[i])[at..]) else { continue };
        // Programs that record sound contain a header with an unlimited length. Without this check the rest of the program would be packed as sound, at 3x the size.
        let begins = files[i].offset + at as u64;
        if !is_whole && at != 0 && members.binary_search_by_key(&begins, |m| m.start).is_err() {
            continue;
        }
        let raw = files[i].offset + (at + data.start) as u64;
        let end = files[i].offset + (at + data.end) as u64;
        // what a sound has inside is no sound
        if raw < done {
            continue;
        }
        done = end;
        add(shape, raw..end, LEAST as u64, live, &mut out);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use core::sync::atomic::AtomicU64;

    use super::super::index::Repeat;
    use super::super::tar;
    use super::*;
    use crate::base::pool::Pool;

    fn chunk(name: &[u8; 4], own: &[u8], big: bool) -> Vec<u8> {
        let size = own.len() as u32;
        let size = if big { size.to_be_bytes() } else { size.to_le_bytes() };
        let mut out = [&name[..], &size, own].concat();
        out.resize(out.len().next_multiple_of(2), 0);
        out
    }
    fn wav(tag: u16, channels: u16, bits: u16, more: &[u8], data: usize) -> Vec<u8> {
        let frame = channels * bits.div_ceil(8);
        let head = [tag, channels, 0xac44, 0, 0, 0, frame, bits].map(u16::to_le_bytes).concat();
        let own =
            [b"WAVE".to_vec(), chunk(b"fmt ", &[&head, more].concat(), false), chunk(b"data", &vec![7; data], false)];
        chunk(b"RIFF", &own.concat(), false)
    }
    #[test]
    fn what_a_picture_has_inside() {
        let some = |places: &[(u64, u64)]| -> Vec<Known> {
            places.iter().map(|&(offset, size)| Known { offset, size, shape: Shape::default() }).collect()
        };
        let mut sounds = some(&[(0, 100), (100, 50), (150, 50), (250, 50), (380, 30), (500, 9)]);
        leave_to_pictures(&mut sounds, &some(&[(100, 100), (200, 50), (400, 100)]));
        assert_eq!(sounds.iter().map(|x| x.offset).collect::<Vec<_>>(), [0, 250, 500]);
        leave_to_pictures(&mut sounds, &[]);
        assert_eq!(sounds.len(), 3);
    }
    #[test]
    fn heads() {
        let (shape, data, _) = of(&wav(1, 2, 16, b"", 40_000)).unwrap();
        assert_eq!((shape.width, shape.channels, shape.big, shape.negative, data), (2, 2, false, true, 44..40_044));
        let (shape, data, _) = of(&wav(0xfffe, 1, 32, &[22, 0, 32, 0, 0, 0, 0, 0, 3, 0], 40_001)).unwrap();
        assert_eq!((shape.width, shape.float, data), (4, true, 54..40_055));
        let (shape, ..) = of(&wav(1, 1, 8, b"", 40_000)).unwrap();
        assert_eq!((shape.width, shape.negative), (1, false));
        // cut off, short, packed, too many channels, a frame that does not fit
        assert_eq!(of(&wav(1, 2, 24, b"", 40_000)[..35_000]).unwrap().1, 44..35_000);
        for b in [
            wav(1, 2, 16, b"", 16_000),
            wav(2, 2, 4, b"", 40_000),
            wav(1, 9, 16, b"", 40_000),
            wav(3, 1, 64, b"", 40_000),
        ] {
            assert!(of(&b).is_none());
        }
        let whole = wav(1, 2, 16, b"", 40_000);
        for n in 0..60 {
            assert!(of(&whole[..n]).is_none(), "{n}");
        }
        // samples before the head, big numbers first
        let comm = [&[0, 2, 0, 0, 0, 9, 0, 24][..], &[0; 10], b"NONE"].concat();
        let ssnd = [&[0, 0, 0, 4, 0, 0, 0, 0][..], &[1; 35_004]].concat();
        let own = [b"AIFC".to_vec(), chunk(b"SSND", &ssnd, true), chunk(b"COMM", &comm, true)].concat();
        let (shape, data, is_whole) = of(&chunk(b"FORM", &own, true)).unwrap();
        assert!(is_whole);
        assert_eq!((shape.width, shape.channels, shape.big, shape.negative, data), (3, 2, true, true, 32..35_032));
    }

    #[test]
    fn heads_of_other_kinds() {
        let sound = vec![7; 40_000];
        let caf = |flags: u32, frame: u32, channels: u32, bits: u32, size: i64| {
            let numbers = [flags, frame, 1, channels, bits].map(u32::to_be_bytes).concat();
            let desc = [&32i64.to_be_bytes()[..], &44_100f64.to_be_bytes(), b"lpcm", &numbers].concat();
            let info = [&b"info"[..], &3i64.to_be_bytes(), b"abc"].concat();
            [b"caff\0\x01\0\0desc", &desc[..], &info, b"data", &size.to_be_bytes(), &[0; 4], &sound].concat()
        };
        let looks = |b: &[u8]| {
            let (s, data, is_whole) = of(b)?;
            assert_eq!(data.end, b.len(), "{s:?}");
            Some((s.width, s.channels, s.big, s.negative, s.float, data.len(), is_whole))
        };
        let whole = caf(2, 4, 2, 16, 40_004);
        assert_eq!(looks(&whole), Some((2, 2, false, true, false, 40_000, true)));
        assert_eq!(looks(&caf(0, 3, 1, 24, 40_004)), Some((3, 1, true, true, false, 40_000, true)));
        // nobody has finished this one
        assert_eq!(looks(&caf(3, 4, 1, 32, -1)), Some((4, 1, false, true, true, 40_000, false)));
        // 24 bits in four bytes, and packed ones
        assert!(of(&caf(2, 8, 2, 24, 40_004)).is_none());
        let mut packed = whole.clone();
        packed[28..32].copy_from_slice(b"aac ");
        assert!(of(&packed).is_none());

        let au = |big: bool, coding: u32, channels: u32, size: u32| {
            let number = |n: u32| if big { n.to_be_bytes() } else { n.to_le_bytes() };
            let head = [30, size, coding, 44_100, channels].map(number).concat();
            [&number(0x2e73_6e64)[..], &head, &[0; 6], &sound].concat()
        };
        assert_eq!(looks(&au(true, 3, 2, 40_000)), Some((2, 2, true, true, false, 40_000, true)));
        assert_eq!(looks(&au(true, 2, 1, u32::MAX)), Some((1, 1, true, true, false, 40_000, false)));
        assert_eq!(looks(&au(false, 6, 1, 40_000)), Some((4, 1, false, true, true, 40_000, true)));
        assert!(of(&au(true, 1, 1, 40_000)).is_none() && of(&au(true, 3, 300, 40_000)).is_none());

        let name = |name: &[u8; 4], rest: u8| [&name[..], &[rest; 12]].concat();
        let wide = |head: &[u8]| {
            let size = |n: u64| (n + 24).to_le_bytes();
            let format = [&name(b"fmt ", 1)[..], &size(18), head, &[0; 2 + 6]].concat(); // up to a multiple of eight
            let riff = [&b"riff\x2e\x91\xcf\x11\xa5\xd6\x28\xdb\x04\xc1\0\0"[..], &size(0), &name(b"wave", 2)].concat();
            [riff, format, name(b"data", 1), size(40_000).to_vec(), sound.clone()].concat()
        };
        let head = [3u16, 2, 0xac44, 0, 0, 0, 8, 32].map(u16::to_le_bytes).concat();
        let w64 = wide(&head);
        assert_eq!(looks(&w64), Some((4, 2, false, true, true, 40_000, true)));

        let list = |kind: &[u8; 4], own: &[u8]| chunk(b"LIST", &[&kind[..], own].concat(), false);
        let samples = list(b"sdta", &chunk(b"smpl", &sound, false));
        let bank = [b"sfbk".to_vec(), list(b"INFO", &chunk(b"ifil", &[2, 0, 1, 0], false)), samples].concat();
        let bank = chunk(b"RIFF", &bank, false);
        assert_eq!(looks(&bank), Some((2, 1, false, true, false, 40_000, true)));
        // the same name stands for something else in a WAV file
        let mut wav = bank.clone();
        wav[8..12].copy_from_slice(b"WAVE");
        assert!(of(&wav).is_none());

        for b in [whole, au(false, 5, 2, 40_000), w64, bank] {
            for n in 0..200 {
                assert!(of(&b[..n]).is_none(), "{n}");
            }
        }
    }

    /// Headers with an unlimited length are fine at the start of a recording, but not in the middle of a program.
    #[test]
    fn unlimited_lengths() {
        let sound = |claimed: u32| {
            let mut all = wav(1, 2, 16, b"", 40_000);
            all[40..44].copy_from_slice(&claimed.to_le_bytes());
            all
        };
        for (claimed, is_endless) in [(u32::MAX, true), (0x7fff_ffff, true), (40_001, true), (40_000, false)] {
            let whole = sound(claimed);
            // a WAV file, one inside a TAR file, and one in the middle of other data
            let files = [whole.clone(), tar::member("a.wav", b'0', &whole), [&[9; 5000][..], &whole].concat()];
            for (i, mut all) in files.into_iter().enumerate() {
                let size = all.len() as u64;
                let members = tar::large_members(&all, LEAST).into_iter();
                let members: Vec<_> = members.map(|m| m.start as u64..m.end as u64).collect();
                all.resize(all.len() + crate::base::SLACK, 0);
                let files = [FilePart { offset: 0, size, file_offset: 0 }];
                let raw = RawBytes::new(all.as_ptr(), size as usize);
                let (pool, stop, done) = (Pool::new(2).unwrap(), Default::default(), AtomicU64::new(0));
                let job = Job { pool: &pool, stop: &stop, bytes_done: &done };
                let found = find(raw, &files, &members, &LiveMap::new(&[], size), true, &job).unwrap();
                assert_eq!(found.len(), usize::from(i != 2 || !is_endless), "{claimed}, {i}: {found:?}");
            }
        }
    }

    #[test]
    fn inside_of_others() {
        let member = |name: &str, own: Vec<u8>| tar::member(name, b'0', &own);
        let stereo = wav(1, 2, 24, b"", 120_000);
        let tar = [
            member("a.wav", stereo.clone()),
            member("b", vec![1; 70_000]),
            member("c.wav", wav(1, 1, 16, b"", 80_000)),
        ];
        let mut all = [tar.concat(), b"RIFF and nothing".to_vec(), wav(1, 1, 8, b"", 50_000)].concat();
        let size = all.len() as u64;
        all.resize(all.len() + crate::base::SLACK, 0);
        let files = [FilePart { offset: 0, size, file_offset: 0 }];
        let members = tar::large_members(&all[..size as usize], LEAST).into_iter();
        let members: Vec<_> = members.map(|m| m.start as u64..m.end as u64).collect();
        let raw = RawBytes::new(all.as_ptr(), size as usize);
        let pool = Pool::new(3).unwrap();
        let (stop, done) = (Default::default(), AtomicU64::new(0));
        let job = Job { pool: &pool, stop: &stop, bytes_done: &done };
        // what has been taken out: a piece of the first sound that is not made of whole samples
        let copies = [Repeat { to: 512 + 44 + 40_001, from: 0, size: 20_000 }];
        for everywhere in [false, true] {
            for (copies, sizes) in [(&[][..], [120_000, 0]), (&copies[..], [40_001, 59_999])] {
                let live = LiveMap::new(copies, size);
                let found = find(raw, &files, &members, &live, everywhere, &job).unwrap();
                let count = 2 + usize::from(sizes[1] != 0) + usize::from(everywhere);
                assert_eq!(found.len(), count, "{found:?}");
                assert_eq!((found[0].offset, found[0].size, found[0].shape.skip), (556, sizes[0], 0));
                assert_eq!(found[0].shape_at(556 + 7).skip, 5);
                if sizes[1] != 0 {
                    // 60,001 bytes further on are 10,000 whole frames and one byte
                    assert_eq!((found[1].offset, found[1].size, found[1].shape.skip), (556 + 40_001, sizes[1], 5));
                }
            }
        }
    }
}
