//! ZPAQ archives put together by hand: with any model and any program in them, as many versions as anybody wants, and everything that can be wrong with them.
use std::collections::HashMap;
use std::ops::Range;

use furl_engine::archive::crypto::ZpaqCipher;
use furl_engine::base::sha1::{Digest, sha1};
use furl_engine::codec::zpaq::{Head, Kind, Plan, Reader, Writer};

/// How the data of a block are packed. By default they are not.
#[derive(Clone, Default)]
pub struct How {
    pub plan: Plan,
    /// The program that makes contents of what comes out of the model, and what has to be done to contents before.
    pub program: Option<(Vec<u8>, fn(&[u8]) -> Vec<u8>)>,
    pub no_tag: bool,
    pub no_sum: bool,
}
/// One with a single segment.
pub fn block(name: &str, comment: &str, data: &[u8], how: &How) -> Vec<u8> {
    segments(&[(name, comment, data)], how)
}
/// Names, comments and contents.
pub fn segments(all: &[(&str, &str, &[u8])], how: &How) -> Vec<u8> {
    let mut w = Writer::new(&finished(&how.plan), !how.no_tag).unwrap();
    for (name, comment, data) in all {
        let head = Head { name: name.as_bytes().to_vec(), comment: comment.as_bytes().to_vec() };
        let sum = (!how.no_sum).then(|| sha1(data));
        match &how.program {
            None => w.segment(&head, None, data, sum),
            Some((program, before)) => w.segment(&head, Some(program), &before(data), sum),
        }
        .unwrap();
    }
    w.finish()
}
/// The program that finds contexts may be missing.
fn finished(plan: &Plan) -> Plan {
    let mut plan = plan.clone();
    if plan.finder.is_empty() {
        plan.finder = program("halt");
    }
    plan
}

/// What happens to a file in a version.
#[derive(Clone, Copy)]
pub enum Step<'a> {
    Put(&'a str, &'a [u8]),
    /// With a date as it is written there, and what stands with the file.
    PutWith(&'a str, &'a [u8], u64, &'a [u8]),
    Delete(&'a str),
}
/// An archive that keeps versions.
pub struct Journal {
    pub bytes: Vec<u8>,
    /// Which blocks there are, by the letters that tell what they are.
    pub blocks: Vec<(u8, Range<usize>)>,
    /// How large pieces and blocks are.
    pub piece: usize,
    pub block: usize,
    /// How data and lists of files are packed.
    pub data: How,
    pub lists: How,
    pub pieces: HashMap<Digest, u32>,
    pub next: u32,
    /// Of the next version.
    pub date: u64,
    /// Does something to the contents of a block of this kind before it gets its checksum.
    pub spoil: Option<Box<dyn FnMut(u8, &mut Vec<u8>)>>,
}
impl Default for Journal {
    fn default() -> Self {
        Self {
            bytes: Vec::new(),
            blocks: Vec::new(),
            piece: 5000,
            block: 40_000,
            data: How::default(),
            lists: How::default(),
            pieces: HashMap::new(),
            next: 1,
            date: 20_260_101_120_000,
            spoil: None,
        }
    }
}
pub const MARK: &str = "jDC\x01";
/// When files were changed if nobody says it: on 2025-01-01 at 12:00.
pub const WHEN: u64 = 20_250_101_120_000;
fn n32(n: usize) -> [u8; 4] {
    (n as u32).to_le_bytes()
}
impl Journal {
    pub fn add(&mut self, kind: u8, number: u32, data: &[u8], how: &How) -> usize {
        let name = format!("jDC{:014}{}{number:010}", self.date, char::from(kind));
        let mut data = data.to_vec();
        if let Some(spoil) = &mut self.spoil {
            spoil(kind, &mut data);
        }
        let all = block(&name, &format!("{} {MARK}", data.len()), &data, how);
        let begin = self.bytes.len();
        self.bytes.extend_from_slice(&all);
        self.blocks.push((kind, begin..self.bytes.len()));
        all.len()
    }
    /// Pieces in a block: their contents, sizes, a number that nobody needs, and how many there are.
    fn add_data(&mut self, pieces: &[&[u8]]) -> usize {
        let mut data = pieces.concat();
        pieces.iter().for_each(|p| data.extend(n32(p.len())));
        data.extend([[0; 4], n32(pieces.len())].concat());
        let how = self.data.clone();
        self.add(b'd', self.next, &data, &how)
    }
    pub fn version(&mut self, steps: &[Step]) {
        self.go_on(steps, true);
    }
    /// Somebody has stopped in the middle of it.
    pub fn unfinished(&mut self, steps: &[Step]) {
        self.go_on(steps, false);
    }
    fn go_on(&mut self, steps: &[Step], finished: bool) {
        let (first, at) = (self.next, self.bytes.len());
        let head = |all: &mut Self, size: i64| all.add(b'c', first, &size.to_le_bytes(), &How::default());
        head(self, -1);
        let data_at = self.bytes.len();
        let (mut waiting, mut size): (Vec<&[u8]>, usize) = (Vec::new(), 0);
        let mut tables: Vec<(u32, usize, Vec<u8>)> = Vec::new();
        let mut files = Vec::new();
        for step in steps {
            let (name, data, date, about) = match *step {
                Step::Put(name, data) => (name, data, WHEN, &b""[..]),
                Step::PutWith(name, data, date, about) => (name, data, date, about),
                Step::Delete(name) => (name, &b""[..], 0, &b""[..]),
            };
            files.extend(date.to_le_bytes());
            files.extend(name.as_bytes());
            files.push(0);
            if date == 0 {
                continue;
            }
            files.extend(n32(about.len()));
            files.extend(about);
            let mut numbers = Vec::new();
            for piece in data.chunks(self.piece) {
                let sum = sha1(piece);
                let there = self.pieces.get(&sum).copied();
                numbers.push(there.unwrap_or_else(|| {
                    if size + piece.len() > self.block && !waiting.is_empty() {
                        self.put(&mut waiting, &mut tables);
                        size = 0;
                    }
                    let number = self.next + waiting.len() as u32;
                    waiting.push(piece);
                    size += piece.len();
                    self.pieces.insert(sum, number);
                    number
                }));
            }
            files.extend(n32(numbers.len()));
            numbers.iter().for_each(|n| files.extend(n.to_le_bytes()));
        }
        if !waiting.is_empty() {
            self.put(&mut waiting, &mut tables);
        }
        if !finished {
            return;
        }
        let size = self.bytes.len() - data_at;
        // the head is written again when everything is there
        let rest = self.bytes.split_off(data_at);
        self.bytes.truncate(at);
        let place = self.blocks.iter().rposition(|b| b.0 == b'c').unwrap();
        head(self, size as i64);
        self.blocks.remove(place);
        let there = self.blocks.pop().unwrap();
        self.blocks.insert(place, there);
        self.bytes.extend(rest);
        for (number, packed, sums) in tables {
            let table = [&n32(packed)[..], &sums].concat();
            self.add(b'h', number, &table, &How::default());
        }
        let lists = self.lists.clone();
        self.add(b'i', 1, &files, &lists);
        self.date += 100;
    }
    fn put(&mut self, waiting: &mut Vec<&[u8]>, tables: &mut Vec<(u32, usize, Vec<u8>)>) {
        let sums = waiting.iter().flat_map(|p| [&sha1(p)[..], &n32(p.len())].concat()).collect();
        let packed = self.add_data(waiting);
        tables.push((self.next, packed, sums));
        self.next += waiting.len() as u32;
        waiting.clear();
    }
    /// The blocks of a kind.
    pub fn of(&self, kind: u8) -> Vec<Range<usize>> {
        self.blocks.iter().filter(|b| b.0 == kind).map(|b| b.1.clone()).collect()
    }
}
/// An archive with a single version.
pub fn one_version(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut j = Journal::default();
    j.version(&files.iter().map(|(name, data)| Step::Put(name, data)).collect::<Vec<_>>());
    j.bytes
}
/// One of the older kind, with a block for each file.
pub fn one_by_one(files: &[(&str, &[u8])]) -> Vec<u8> {
    files.iter().flat_map(|(name, data)| block(name, &data.len().to_string(), data, &How::default())).collect()
}
/// With the salt in front.
pub fn encrypted(archive: &[u8], password: &str) -> Vec<u8> {
    let salt: [u8; 32] = core::array::from_fn(|i| 200 - 3 * i as u8);
    let mut all = archive.to_vec();
    ZpaqCipher::new(password, &salt).unwrap().apply(32, &mut all).unwrap();
    [&salt[..], &all].concat()
}

/// A program, instruction by instruction: "c-- *c=a a+=255 d=a hash halt". A jump says how many bytes it goes on from the next instruction, as in "jt -5".
pub fn program(text: &str) -> Vec<u8> {
    const NAMES: [&str; 7] = ["a", "b", "c", "d", "*b", "*c", "*d"];
    let mut out = Vec::new();
    let mut words = text.split_whitespace();
    while let Some(word) = words.next() {
        let mut jump = |code: u8, out: &mut Vec<u8>| {
            out.push(code);
            out.push(words.next().unwrap().parse::<i8>().unwrap() as u8);
        };
        match word {
            "jt" => jump(39, &mut out),
            "jf" => jump(47, &mut out),
            "jmp" => jump(63, &mut out),
            "lj" => {
                out.push(255);
                out.extend(words.next().unwrap().parse::<u16>().unwrap().to_le_bytes());
            }
            "error" => out.push(0),
            "halt" => out.push(56),
            "out" => out.push(57),
            "hash" => out.push(59),
            "hashd" => out.push(60),
            _ if word.starts_with('r') => {
                out.extend([55, word[1..].strip_suffix("=a").unwrap().parse().unwrap()]);
            }
            _ => {
                let row = |name: &str| NAMES.iter().position(|n| *n == name).unwrap() as u8;
                let end = word.char_indices().skip(1).find(|(_, c)| !c.is_ascii_lowercase()).unwrap().0;
                let (name, rest) = word.split_at(end);
                let one = ["<>a", "++", "--", "!"].iter().position(|x| *x == rest);
                let ops = ["+=", "-=", "*=", "/=", "%=", "&=", "&~", "|=", "^=", "<<=", ">>=", "==", "<", ">"];
                if let Some(k) = one {
                    out.push(8 * row(name) + k as u8);
                } else if let Some(n) = rest.strip_prefix("=r") {
                    out.extend([8 * row(name) + 7, n.parse().unwrap()]);
                } else {
                    let (base, of) = match rest.strip_prefix('=').filter(|r| !r.starts_with('=')) {
                        Some(of) => (64 + 8 * row(name), of),
                        None => {
                            // the longest that fits
                            let k =
                                (0..14).filter(|&k| rest.starts_with(ops[k])).max_by_key(|&k| ops[k].len()).unwrap();
                            (128 + 8 * k as u8, &rest[ops[k].len()..])
                        }
                    };
                    match of.parse::<u8>() {
                        Ok(n) => out.extend([base + 7, n]),
                        Err(_) => out.push(base + row(of)),
                    }
                }
            }
        }
    }
    out.push(0);
    out
}

/// The programs in an archive whose blocks are not modelled, how large their memories are, and what they are given.
pub fn programs_in(bytes: &[u8]) -> Vec<(Vec<u8>, u8, u8, Vec<u8>)> {
    let mut all = Vec::new();
    let mut r = Reader::new(bytes);
    while r.block().unwrap() {
        let (plan, begin) = (r.plan().clone(), r.begin() as usize);
        while r.segment().unwrap().is_some() {
            r.sum().unwrap();
        }
        // "zPQ", two bytes, the head and its size, 1, a name and a comment, 0
        let head = begin + 7 + usize::from(u16::from_le_bytes([bytes[begin + 5], bytes[begin + 6]]));
        let mut at = head + 1;
        for _ in 0..2 {
            at += bytes[at..].iter().position(|&b| b == 0).unwrap() + 1;
        }
        at += 1;
        if !plan.parts.is_empty() {
            continue;
        }
        let mut data = Vec::new();
        loop {
            let n = u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
            at += 4;
            if n == 0 {
                break;
            }
            data.extend_from_slice(&bytes[at..at + n]);
            at += n;
        }
        if data[0] == 1 {
            let n = usize::from(u16::from_le_bytes([data[1], data[2]]));
            all.push((data[3..3 + n].to_vec(), plan.after_h, plan.after_m, data[3 + n..].to_vec()));
        }
    }
    all
}

/// The model that zpaq uses at -m4, for blocks of up to 1 MB: what has come after one byte to six, the last place that was like this one, and words.
pub fn some_model() -> Plan {
    let rows = |bits, of| Kind::Refined { bits, of };
    let parts = vec![
        Kind::Indirect { bits: 5 },
        rows(9, 0),
        rows(10, 1),
        rows(10, 2),
        Kind::Match { bits: 10, buffer: 14 },
        Kind::Direct { bits: 12, limit: 200 },
        Kind::Constant { says: 140 },
        Kind::Average { of: [3, 5], weight: 100 },
        Kind::Mix { bits: 8, first: 0, count: 8, rate: 24, mask: 255 },
        Kind::Pair { bits: 0, of: [8, 3], rate: 10, mask: 0 },
        Kind::Corrected { bits: 8, of: 9, start: 20, limit: 200 },
        Kind::Pair { bits: 8, of: [10, 9], rate: 24, mask: 255 },
    ];
    let finder = program(
        "c-- *c=a d=0 *d=0 d++ b=c a=0 hash *d=a b++ d++ hash *d=a b++ d++ hash *d=a b++ d++ hash *d=a \
         d++ a=*c a<<=8 *d=a d=8 *d=0 halt",
    );
    Plan { h: 4, m: 8, parts, finder, ..Default::default() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_as_text() {
        let all =
            program("a<>a *d! d=r7 r9=a a=*d *b=200 a+=*c a&~3 a>>=b a==0 a<*d a>c a^=d jt -3 lj 258 b=0 c=c halt");
        let bytes = [
            0, 51, 31, 7, 55, 9, 70, 103, 200, 133, 183, 3, 209, 223, 0, 230, 234, 195, 39, 253, 255, 2, 1, 79, 0, 82,
            56, 0,
        ];
        assert_eq!(all, bytes);
    }
}
