//! Photographs in the files of a group: JPEG pictures, whether they are files of their own or lie in others. They are left out of everything
//! that other data goes through, and coded by models that know what they are made of (`codec/jpeg`).
use core::arch::x86_64::*;
use std::sync::Arc;

use super::group::{FilePart, Job, RawBytes, Repeats};
use super::index::Repeat;
use super::repeats::keep_in_step;
use crate::base::heap::{self, Roomy};
use crate::base::pool::Priority;
use crate::base::{Res, load, trace};
use crate::codec::jpeg::scans::Scans;
use crate::codec::jpeg::{self, Part, head::Head};

/// Some rows of a picture that can be coded by themselves.
#[derive(Clone)]
pub struct Photo {
    /// Its bytes in the group.
    pub at: u64,
    pub size: u64,
    pub head: Arc<Head>,
    pub part: Part,
    /// If it comes in several.
    pub scans: Option<Arc<Scans>>,
}
impl Photo {
    pub fn end(&self) -> u64 {
        self.at + self.size
    }
}

/// Less than this is not worth the trouble.
const LEAST: usize = 1024;
const LEAST_COPY: u64 = 64;
/// Parts and blocks have about so many bytes: less if there is little to do, so that many threads can take part. Each begins with models
/// that know nothing: with 256 KB instead of all of a picture they get 1.3 % larger, with 600 KB 0.5 %.
const LEAST_PART: u64 = 256 << 10;
const MOST_PART: u64 = 1 << 20;
pub fn size_of_parts(photos: u64) -> u64 {
    (photos / 32).clamp(LEAST_PART, MOST_PART)
}

/// Where something may begin in a part of a file: every place that has one of these marks, of two bytes or more.
pub fn candidates<const N: usize>(file: &[u8], part: core::ops::Range<usize>, marks: [&[u8]; N], out: &mut Vec<usize>) {
    let is_one = |i: usize| marks.iter().any(|m| file[i..].starts_with(m));
    let mut at = part.start;
    unsafe {
        let same = |x: __m256i, c: u8| _mm256_cmpeq_epi8(x, _mm256_set1_epi8(c as i8));
        while at + 33 <= part.end {
            let p = file.as_ptr().add(at);
            let (first, second) = (load(p), load(p.add(1)));
            let mut any = _mm256_setzero_si256();
            for m in &marks {
                any = _mm256_or_si256(any, _mm256_and_si256(same(first, m[0]), same(second, m[1])));
            }
            let mut m = _mm256_movemask_epi8(any) as u32;
            while m != 0 {
                let i = at + m.trailing_zeros() as usize;
                if is_one(i) {
                    out.add(i);
                }
                m &= m - 1;
            }
            at += 32;
        }
    }
    for i in at..part.end {
        if is_one(i) {
            out.add(i);
        }
    }
}

/// All pictures in the files of a group that can be made again, cut into parts, in order. The bytes of the group stay for as long as this
/// takes.
pub fn find(raw: RawBytes, files: &[FilePart], job: &Job) -> Res<Vec<Photo>> {
    let _span = trace::span("(find photos)");
    // everybody who calls this holds the owner of the group
    let file = |i: usize| unsafe { raw.part(files[i].offset as usize, files[i].size as usize) };
    const SLICE: usize = 1 << 20;
    let mut slices: Vec<Vec<(usize, core::ops::Range<usize>)>> = Vec::new();
    let mut bytes = usize::MAX;
    for (i, f) in files.iter().enumerate().filter(|(_, f)| f.size > LEAST as u64) {
        for at in (0..f.size as usize).step_by(SLICE) {
            if bytes >= SLICE {
                slices.add(Vec::new());
                bytes = 0;
            }
            let part = at..(at + SLICE).min(f.size as usize);
            bytes += part.len();
            slices.last_mut().unwrap().add((i, part));
        }
    }
    let mut places: Vec<Vec<(usize, usize)>> = heap::gather(slices.iter().map(|_| Vec::new()));
    job.pool.each_of(&mut places, Priority::Urgent, |t, places| {
        job.check()?;
        let _span = trace::span("find photos");
        let mut found = Vec::new();
        for (i, part) in &slices[t] {
            found.clear();
            candidates(file(*i), part.clone(), [&[0xff, 0xd8, 0xff]], &mut found);
            places.add_each(found.iter().map(|at| (*i, *at)));
        }
        Ok(())
    })?;
    let mut places: Vec<(usize, usize, Option<jpeg::Photo>)> =
        heap::gather(places.into_iter().flatten().map(|(i, at)| (i, at, None)));
    if places.is_empty() {
        return Ok(Vec::new());
    }
    // how they are cut depends on how much there is, which nobody knows yet: no more than the files that they lie in
    let mut most = 0;
    let mut last = usize::MAX;
    for x in &places {
        if x.0 != last {
            most += files[x.0].size - x.1 as u64;
            last = x.0;
        }
    }
    let size = size_of_parts(most) as usize;
    job.pool.each_of(&mut places, Priority::Urgent, |_, (i, at, photo)| {
        job.check()?;
        let _span = trace::span("read photos");
        *photo = unsafe { jpeg::find(&file(*i)[*at..], size) };
        Ok(())
    })?;
    let mut out: Vec<Photo> = Vec::new();
    for (i, at, photo) in places {
        let Some(photo) = photo else { continue };
        let (head, scans) = (Arc::new(photo.head), photo.scans.map(Arc::new));
        let begin = files[i].offset + at as u64;
        let mut photo_parts = photo.parts;
        // What comes behind it in the same file moves up to what is before it, and has to stay in step with that: numbers of two, four or eight
        // bytes are found by their place.
        if let (Some(first), Some((bytes, part))) = (photo_parts.first().map(|x| x.0.start), photo_parts.last_mut()) {
            let left = file(i).len() - at - bytes.end;
            let over = (bytes.end - first).wrapping_neg() % 16;
            if left > over {
                (bytes.end, part.more) = (bytes.end + over, over as u8);
            }
        }
        out.add_each(photo_parts.into_iter().map(|(bytes, part)| Photo {
            at: begin + bytes.start as u64,
            size: bytes.len() as u64,
            head: head.clone(),
            part,
            scans: scans.clone(),
        }));
    }
    // small ones in the head of a larger one are pictures as well, but nothing can be in two of them
    out.sort_by_key(|x| x.at);
    let mut end = 0;
    out.retain(|x| {
        let apart = x.at >= end && (LEAST as u64..=jpeg::MAX_BLOCK as u64).contains(&x.size);
        end = if apart { x.end() } else { end };
        apart
    });
    Ok(out)
}

/// Leaves the photos to copies that have much in common with something before them, like another version of the same picture: copies save more there
/// than models do. Also those copies are taken that were left to other lanes, because what they come from may be a photo, which no lane sees.
pub fn leave_to_copies(raw: RawBytes, photos: &mut Vec<Photo>, found: &mut Repeats, files: &[FilePart]) {
    let mut more: Vec<Repeat> = Vec::new();
    let Repeats { taken, left } = &*found;
    photos.retain(|x| {
        // the parts of copies that lie in [a, b), if they have so many bytes there
        let within = |list: &'_ [Repeat], a: u64, b: u64, least: u64| -> Vec<Repeat> {
            let first = list.partition_point(|c| c.end() <= a);
            let mut out: Vec<Repeat> = Vec::new();
            let mut at = a;
            for c in list[first..].iter().take_while(|c| c.to < b) {
                let (to, end) = (c.to.max(at), c.end().min(b));
                if end >= to + least {
                    out.add(Repeat { to, from: c.from + (to - c.to) as i64, size: end - to });
                    at = end;
                }
            }
            out
        };
        // Even one that only reaches a few bytes into the photo: nothing else may be copied to there.
        let own = within(taken, x.at, x.end(), 1);
        if own.first().is_some_and(|c| c.size == x.size) {
            return true; // it is a copy as a whole
        }
        let begin = more.len();
        let mut at = x.at;
        for next in own.iter().map(|c| (c.to, c.end())).chain([(x.end(), x.end())]) {
            more.add_each(within(left, at, next.0, LEAST_COPY));
            at = next.1;
        }
        let new = &more[begin..];
        let copied: u64 = own.iter().chain(new).map(|c| c.size).sum();
        let count = (own.len() + new.len()) as u64;
        // models leave about 80 percent of a photo, and others next to nothing less than what no copy fills
        let stays = (x.size - copied) * 97 + count * 1200 >= x.size * 80;
        if stays {
            more.truncate(begin);
        }
        stays
    });
    if !more.is_empty() {
        // Elsewhere they are only counted. Better no archive than one with a copy of something else.
        more.iter().for_each(|c| unsafe { raw.check(c) });
        found.taken.add_all(&more);
        found.taken.sort_unstable_by_key(|c| c.to);
        keep_in_step(&mut found.taken, files);
    }
}

/// Copies may take a part as a whole, but nothing of it: it could not be coded then. Both lists are sorted.
pub fn keep_whole(copies: &mut Vec<Repeat>, photos: &[Photo]) {
    let mut out: Vec<Repeat> = heap::list(copies.len());
    let mut first = 0;
    for c in &*copies {
        while photos.get(first).is_some_and(|x| x.end() <= c.to) {
            first += 1;
        }
        let mut rest = *c;
        for x in photos[first..].iter().take_while(|x| x.at < c.end()) {
            if x.at >= c.to && x.end() <= c.end() {
                continue;
            }
            // what lies before it, and what is left behind it
            let before = x.at.saturating_sub(rest.to);
            if before != 0 {
                out.add(Repeat { size: before, ..rest });
            }
            let skip = (x.end() - rest.to).min(rest.size);
            rest = Repeat { to: rest.to + skip, from: rest.from + skip as i64, size: rest.size - skip };
        }
        if rest.size != 0 {
            out.add(rest);
        }
    }
    // crumbs cost more than they save
    out.retain(|c| c.size >= LEAST_COPY);
    *copies = out;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_begin_anywhere() {
        let mut file = vec![0u8; 200];
        for at in [0, 31, 63, 100, 197] {
            file[at..at + 3].copy_from_slice(&[0xff, 0xd8, 0xff]);
        }
        file[150..152].copy_from_slice(&[0xff, 0xd8]);
        for step in [200, 64, 33, 7, 1] {
            let mut found = Vec::new();
            for at in (0..file.len()).step_by(step) {
                candidates(&file, at..file.len().min(at + step), [&[0xff, 0xd8, 0xff]], &mut found);
            }
            assert_eq!(found, [0, 31, 63, 100, 197], "in steps of {step}");
        }
    }
    #[test]
    fn copies_or_models() {
        let photo = |at, size| Photo { at, size, head: Default::default(), part: Default::default(), scans: None };
        let copy = |(to, size): (u64, u64)| Repeat { to, from: to as i64 - 50_000, size };
        let bytes: Vec<u8> = (0..100_000u32).map(|i| ((i % 50_000).wrapping_mul(0x9E37_79B1) >> 24) as u8).collect();
        let raw = RawBytes::new(bytes.as_ptr(), bytes.len());
        // which photos stay, and all copies afterwards
        let after = |taken: &[(u64, u64)], left: &[(u64, u64)]| {
            let mut photos = vec![photo(60_000, 10_000), photo(70_000, 10_000)];
            let list = |x: &[(u64, u64)]| x.iter().copied().map(copy).collect::<Vec<_>>();
            let mut found = Repeats { taken: list(taken), left: list(left) };
            leave_to_copies(raw, &mut photos, &mut found, &[]);
            assert!(found.taken.iter().all(|c| c.from == c.to as i64 - 50_000));
            let copies: Vec<_> = found.taken.iter().map(|c| (c.to, c.size)).collect();
            (photos.iter().map(|x| x.at).collect::<Vec<_>>(), copies)
        };
        // a little, and much; from beyond both ends of the photo
        assert_eq!(after(&[], &[(61_000, 1000)]), (vec![60_000, 70_000], vec![]));
        assert_eq!(after(&[], &[(61_000, 6000)]), (vec![70_000], vec![(61_000, 6000)]));
        assert_eq!(after(&[], &[(55_000, 40_000)]), (vec![], vec![(60_000, 10_000), (70_000, 10_000)]));
        // what is taken already stays as it is, and only what is between is new
        assert_eq!(after(&[(61_000, 4000)], &[]), (vec![70_000], vec![(61_000, 4000)]));
        assert_eq!(
            after(&[(62_000, 1000), (64_000, 1000)], &[(60_000, 9000)]),
            (vec![70_000], vec![(60_000, 2000), (62_000, 1000), (63_000, 1000), (64_000, 1000), (65_000, 4000)])
        );
        // as a whole
        assert_eq!(after(&[(59_000, 11_500)], &[]), (vec![60_000, 70_000], vec![(59_000, 11_500)]));
        // one that is taken already reaches a few bytes into the photo, at either end: nothing is copied to there twice
        assert_eq!(
            after(&[(59_000, 1012), (69_992, 1000)], &[(60_000, 10_000)]),
            (vec![70_000], vec![(59_000, 1012), (60_012, 9980), (69_992, 1000)])
        );
        // what follows stays in step
        assert_eq!(after(&[], &[(61_001, 6003)]), (vec![70_000], vec![(61_001, 6000)]));
    }
    #[test]
    #[should_panic(expected = "is no copy")]
    fn no_copies_of_something_else() {
        let bytes: Vec<u8> = (0..20_000u32).map(|i| (i.wrapping_mul(0x9E37_79B1) >> 24) as u8).collect();
        let mut photos =
            vec![Photo { at: 10_000, size: 5000, head: Default::default(), part: Default::default(), scans: None }];
        let mut found = Repeats { taken: Vec::new(), left: vec![Repeat { to: 10_000, from: 1000, size: 5000 }] };
        leave_to_copies(RawBytes::new(bytes.as_ptr(), bytes.len()), &mut photos, &mut found, &[]);
    }
    #[test]
    fn photos_stay_whole() {
        let photo = |at, size| Photo { at, size, head: Default::default(), part: Default::default(), scans: None };
        let photos = [photo(1000, 500), photo(1500, 500), photo(3000, 1000)];
        let after = |all: &[(u64, u64)]| {
            let mut all: Vec<_> = all.iter().map(|&(to, size)| Repeat { to, from: to as i64 - 700, size }).collect();
            keep_whole(&mut all, &photos);
            assert!(all.iter().all(|c| c.from == c.to as i64 - 700));
            all.iter().map(|c| (c.to, c.size)).collect::<Vec<_>>()
        };
        assert_eq!(after(&[(100, 900), (2000, 1000), (4000, 100)]), [(100, 900), (2000, 1000), (4000, 100)]);
        assert_eq!(after(&[(900, 700)]), [(900, 600)]); // the first one goes, the second one stays
        assert_eq!(after(&[(1000, 1000), (3000, 1000)]), [(1000, 1000), (3000, 1000)]);
        assert_eq!(after(&[(1100, 100), (1300, 2000), (3900, 300)]), [(1500, 1500), (4000, 200)]);
        assert_eq!(after(&[(2500, 1000), (3500, 1000)]), [(2500, 500), (4000, 500)]);
    }
}
