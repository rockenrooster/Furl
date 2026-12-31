//! A look at what lies in a TAR file. Its members stand one behind the other, each behind a header with its name and size, so to go through all
//! of them takes hardly more than to turn some pages.
use core::ops::Range;

use crate::base::bytes::ByteReader;
use crate::base::heap::Roomy;

pub const BLOCK: usize = 512;
/// Whoever has more members than this is not asked: that would take longer than anything else does.
const MOST: usize = 20_000;

/// What stands in a field, up to its end.
fn text(field: &[u8]) -> &[u8] {
    &field[..field.iter().position(|b| *b == 0).unwrap_or(field.len())]
}
/// Written in digits from 0 to 7, or if that is too short as it is, with a mark in front.
fn number(field: &[u8]) -> Option<u64> {
    if field.len() > 8 && field[0] & 0x80 != 0 {
        let (first, rest) = field.split_at(field.len() - 8);
        return (first[0] == 0x80 && first[1..].iter().all(|b| *b == 0))
            .then(|| u64::from_be_bytes(rest.try_into().unwrap()));
    }
    let digits = text(field).trim_ascii();
    let digit = |n: u64, b: &u8| (b'0'..=b'7').contains(b).then(|| n << 3 | u64::from(b - b'0'));
    digits.iter().try_fold(0, digit)
}
/// Names that do not fit into a header stand in a member of their own before it.
fn long_name(kind: u8, data: &[u8]) -> Option<&[u8]> {
    if kind == b'L' {
        return Some(text(data));
    }
    // lines with their size, a name and a value
    let mut rest = data;
    while !rest.is_empty() {
        let space = rest.iter().take(20).position(|b| *b == b' ')?;
        let size: usize = core::str::from_utf8(&rest[..space]).ok()?.parse().ok()?;
        let line = rest.get(space + 1..size)?;
        if let Some(path) = line.strip_prefix(b"path=") {
            return path.strip_suffix(b"\n");
        }
        rest = &rest[size..];
    }
    None
}

struct Member<'a> {
    kind: u8,
    /// As far as it stands in the header.
    name: &'a [u8],
    data: Range<usize>,
}
impl<'a> Member<'a> {
    /// Reads the header that is there. None if this is no TAR file, and nothing in it at the end, or if the rest of it is in another group.
    fn at(file: &'a [u8], at: usize) -> Option<Option<Self>> {
        let there = file.get(at..at.checked_add(BLOCK)?).filter(|head| head.iter().any(|b| *b != 0));
        let Some(head) = there else { return if at == 0 { None } else { Some(None) } };
        let mut r = ByteReader::new(head);
        let (name, _, size) = (text(r.bytes(100)), r.bytes(24), number(r.bytes(12))?);
        let (_, sum, kind) = (r.bytes(12), number(r.bytes(8))?, r.byte());
        let of_all: u64 = head.iter().map(|b| u64::from(*b)).sum();
        let of_sum: u64 = head[148..156].iter().map(|b| u64::from(*b)).sum();
        if of_all - of_sum + 8 * u64::from(b' ') != sum {
            return None;
        }
        let begin = at + BLOCK;
        let end = begin.checked_add(usize::try_from(size).ok()?)?;
        Some(Some(Self { kind, name, data: begin..end }))
    }
    /// Where the next one begins.
    const fn next(&self) -> Option<usize> {
        self.data.end.checked_next_multiple_of(BLOCK)
    }
}

/// Whether a file that begins like this is one. The header has a checksum.
pub fn begins(head: &[u8]) -> bool {
    matches!(Member::at(head, 0), Some(Some(_)))
}

/// How many bytes the member has that begins with this header. None if it is not one.
pub fn size_of_member(head: &[u8]) -> Option<u64> {
    Member::at(head, 0).flatten().map(|m| m.data.len() as u64)
}
/// Whether there is a member with such a name. None if this is no TAR file, or if it is not certain.
pub fn has_member(file: &[u8], is_one: impl Fn(&str) -> bool) -> Option<bool> {
    let is_named = |name: &[u8]| is_one(&String::from_utf8_lossy(name));
    let mut at = 0;
    for _ in 0..MOST {
        let Some(m) = Member::at(file, at)? else { return Some(false) };
        let is_there = match m.kind {
            b'L' | b'x' => file.get(m.data.clone()).and_then(|data| long_name(m.kind, data)).is_some_and(is_named),
            _ => !m.data.is_empty() && is_named(m.name),
        };
        if is_there {
            return Some(true);
        }
        at = m.next()?;
    }
    None
}

/// Where the data of all members lies that have so many bytes or more, as far as they are there. Nobody waits for that if most members are small.
pub fn large_members(file: &[u8], least: usize) -> Vec<Range<usize>> {
    const A_FEW: usize = 64;
    const SMALL: usize = 64 << 10;
    let (mut out, mut at, mut count) = (Vec::new(), 0, 0);
    while count < A_FEW || at / count >= SMALL {
        let Some(m) = Member::at(file, at).flatten() else { break };
        if m.data.len() >= least && m.data.start < file.len() {
            out.add(m.data.start..m.data.end.min(file.len()));
        }
        let Some(next) = m.next() else { break };
        (at, count) = (next, count + 1);
    }
    out
}

/// Makes one.
#[cfg(test)]
pub fn member(name: &str, kind: u8, data: &[u8]) -> Vec<u8> {
    let mut head = vec![0u8; BLOCK];
    head[..name.len()].copy_from_slice(name.as_bytes());
    head[124..136].copy_from_slice(format!("{:011o}\0", data.len()).as_bytes());
    head[148..156].fill(b' ');
    head[156] = kind;
    let sum: u32 = head.iter().map(|b| u32::from(*b)).sum();
    head[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    head.extend(data);
    head.resize(head.len().next_multiple_of(BLOCK), 0);
    head
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn members() {
        let look = |file: &[u8]| has_member(file, |name| name.ends_with(".zip"));
        let end = vec![0u8; 2 * BLOCK];
        let plain = [member("a.txt", b'0', b"text"), member("b/", b'5', b""), member("c", b'0', &[1; 1000])].concat();
        assert_eq!(look(&[&plain[..], &end].concat()), Some(false));
        assert_eq!(look(&[&plain[..], &member("d.zip", b'0', b"PK"), &end].concat()), Some(true));
        assert_eq!(look(&[&plain[..], &member("empty.zip", b'0', b""), &end].concat()), Some(false));
        // cut off in the middle
        assert_eq!(look(&plain[..plain.len() - 700]), Some(false));
        // long names
        let path = "x".repeat(200) + ".zip";
        let line = format!("{} path={path}\n", path.len() + 10);
        let before = b"11 atime=1\n".to_vec();
        for (kind, data) in [(b'L', [path.as_bytes(), b"\0"].concat()), (b'x', [&before[..], line.as_bytes()].concat())]
        {
            let file = [&plain[..], &member("long", kind, &data), &member("xxx", b'0', b"1"), &end].concat();
            assert_eq!(look(&file), Some(true), "{}", kind as char);
        }
        // a size that is not written in digits
        let mut large = member("e", b'0', b"");
        large[124..136].copy_from_slice(&[0x80, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0]);
        assert_eq!(number(&large[124..136]), Some(1 << 32));
        assert_eq!([number(&[0x80; 8]), number(&[0xff; 12]), number(b"0000017\0")], [None, None, Some(15)]);
        // large ones, the last of them cut off
        let some = [&plain[..], &member("f", b'0', &[2; 5000]), &member("g", b'0', &[3; 9000])].concat();
        let begin = plain.len() + BLOCK;
        assert_eq!(
            large_members(&some, 1000),
            [begin - 2 * BLOCK - 512..begin - 2 * BLOCK + 488, begin..begin + 5000, begin + 5632..begin + 14_632]
        );
        assert_eq!(large_members(&some[..begin + 7000], 5000), [begin..begin + 5000, begin + 5632..begin + 7000]);
        // many small ones before it
        let many = [member("s", b'0', &[1; 100]).repeat(100), member("f", b'0', &[2; 5000])].concat();
        assert_eq!(large_members(&many, 1000), []);
        // what is something else
        let mut damaged = plain.clone();
        damaged[BLOCK * 2 + 3] ^= 1;
        for bad in [&b""[..], b"short", &[7; 5000], &[0; 5000], &damaged] {
            assert_eq!(look(bad), None);
        }
        for n in 0..plain.len() {
            let mut bad = plain.clone();
            bad[n] ^= 0x91;
            _ = look(&bad);
            _ = look(&bad[n..]);
        }
    }
}
