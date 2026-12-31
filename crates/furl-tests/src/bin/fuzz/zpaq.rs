//! ZPAQ: models and programs that somebody has made up, and archives with these. A program may never end, ask for anything and jump anywhere. The machine must not leave its memory, and whoever cancels must not wait.
use std::path::Path;
use std::sync::OnceLock;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use furl_engine::archive::open;
use furl_engine::base::pool::{attempt, works_for};
use furl_engine::base::sha1::sha1;
use furl_engine::base::{Buffer, Fault, Res};
use furl_engine::codec::zpaq::{Head, Kind, Known, Machine, Plan, Reader, Writer};
use furl_engine::codec::zstd;
use furl_engine::{Errc, StopToken};
use furl_tests::Rng;
use furl_tests::zpaq::{How, Journal, Step, program, programs_in, segments, some_model};

use crate::damage::{odd_number, spoil_bytes};
use crate::watch::{check, count, note};

type Bytes = Vec<u8>;

/// Archives that need memory in every way there is.
pub fn good_ones(data: &[u8]) -> [(&'static str, Bytes); 3] {
    let mut j = Journal { block: 25_000, data: How { plan: some_model(), ..Default::default() }, ..Default::default() };
    j.version(&[Step::Put("a", data), Step::Put("b", &data[1..])]);
    j.version(&[Step::Put("a", &data[2..]), Step::Delete("b")]);
    [
        ("a ZPAQ archive with models", j.bytes),
        ("one with all programs of zpaq", include_bytes!("../../../tests/others/programs.zpaq").to_vec()),
        ("one of zpaqfranz", include_bytes!("../../../tests/others/zpaqfranz.zpaq").to_vec()),
    ]
}
/// The programs of zpaq and zpaqfranz, with the sizes of their memories and something that they are given.
fn known_programs() -> &'static [(Bytes, u8, u8, Bytes)] {
    static ALL: OnceLock<Vec<(Bytes, u8, u8, Bytes)>> = OnceLock::new();
    ALL.get_or_init(|| {
        let zpaq = programs_in(include_bytes!("../../../tests/others/programs.zpaq"));
        let mut all = programs_in(include_bytes!("../../../tests/others/zpaqfranz.zpaq"));
        // only the long one is not among the others
        all.retain(|x| x.0.len() > 1000);
        [zpaq, all].concat()
    })
}
/// Does something that may never end, and cancels it after a while. It has to come back soon then.
fn cancelled_after<R>(a_while: Duration, what: impl FnOnce(&StopToken) -> R) -> R {
    let (stop, (over, is_over)) = (StopToken::new(), channel::<()>());
    std::thread::scope(|scope| {
        let stop = &stop;
        let when = scope.spawn(move || {
            _ = is_over.recv_timeout(a_while);
            stop.stop();
            Instant::now()
        });
        let r = what(stop);
        let end = Instant::now();
        drop(over);
        let late = end.saturating_duration_since(when.join().unwrap());
        check(late < Duration::from_secs(5), format!("went on for {late:?} after somebody had cancelled"));
        r
    })
}
fn for_a_while(what: impl FnOnce() -> Res) -> Res {
    for_at_most(Duration::from_millis(30), what)
}
fn for_at_most(limit: Duration, what: impl FnOnce() -> Res) -> Res {
    cancelled_after(limit, |stop| {
        attempt(|| {
            works_for(stop);
            what()
        })
    })
}
/// Megabytes that the blocks of an archive ask for, all of them together.
pub fn memory(bytes: &[u8]) -> usize {
    let (mut r, mut all) = (Reader::new(bytes), 0u64);
    loop {
        match r.block() {
            Ok(false) => return (all >> 20).min(1 << 20) as usize,
            Ok(true) => all = all.saturating_add(r.plan().memory()),
            Err(_) => continue,
        }
        while let Ok(Some(_)) = r.segment() {
            _ = r.sum();
        }
    }
}
/// Whether an archive comes to an end. A program in there may run for ever, and nobody can tell without running it.
pub fn ends(file: &Path) -> bool {
    let r = cancelled_after(Duration::from_secs(4), |stop| open(file, "", stop)?.test(None, stop));
    !r.is_err_and(|e| e.code == Errc::Cancelled)
}
fn tally(what: &str, r: &Res) {
    count(format!(
        "ZPAQ, {what}, {}",
        match r {
            Ok(()) => "ends",
            Err(Fault::Cancelled) => "never ends",
            Err(_) => "is an error",
        }
    ));
}

/// Instructions one after the other, most of which make sense. `odd`: with some that lead anywhere, and some that are none.
fn some_code(rng: &mut Rng, odd: bool) -> Bytes {
    let mut code = Bytes::new();
    for _ in 0..1 + rng.size(60) {
        let op = loop {
            let op = rng.number() as u8;
            let is_jump = matches!(op, 39 | 47 | 63 | 255);
            // 0 is an error, and so are numbers that no instruction has
            let is_none = matches!(op, 0 | 5 | 6 | 13 | 14 | 21 | 22 | 29 | 30 | 37 | 38 | 45 | 46 | 53 | 54 | 58 | 61 | 62 | 120..=127 | 240..=254);
            if op != 56 && (odd || !is_jump) && (!is_none || odd && rng.one_in(300)) {
                break op;
            }
        };
        code.push(op);
        match op {
            255 => code.extend([rng.below(80) as u8, u8::from(rng.one_in(20))]),
            39 | 47 | 63 => code.push(rng.below(40) as u8 ^ if rng.one_in(2) { 0xff } else { 0 }),
            _ if op % 8 == 7 => code.push(rng.number() as u8),
            _ => {}
        }
    }
    code.extend([56, 0]);
    code
}
/// Small tables, but all kinds of parts, and now and then a number that is wrong.
fn some_plan(rng: &mut Rng, odd: bool) -> Plan {
    let mut parts = Vec::new();
    for i in 0..1 + rng.below(8) as u8 {
        let kind = if i == 0 { rng.below(4) } else { rng.below(9) };
        let bits = rng.below(9) as u8;
        let mut any = || rng.number() as u8;
        let (a, b, c) = (any(), any(), any());
        let before = |x: u8| if i == 0 { 0 } else { x % i };
        parts.push(match kind {
            0 => Kind::Constant { says: a },
            1 => Kind::Direct { bits, limit: a },
            2 => Kind::Indirect { bits },
            3 => Kind::Match { bits, buffer: a % 12 },
            4 => Kind::Average { of: [before(a), before(b)], weight: c },
            5 => Kind::Pair { bits, of: [before(a), before(b)], rate: c, mask: a },
            6 => Kind::Mix { bits, first: before(a), count: 1 + b % (i - before(a)), rate: c, mask: b },
            7 => Kind::Refined { bits, of: before(a) },
            _ => Kind::Corrected { bits, of: before(a), start: b.min(c.saturating_mul(4)), limit: c },
        });
    }
    let is_wrong = odd && rng.one_in(3);
    let finder = some_code(rng, is_wrong);
    Plan { h: rng.below(5) as u8, m: rng.below(9) as u8, parts, finder, ..Default::default() }
}

/// One of the things that can go wrong without any file.
pub fn one(rng: &mut Rng, data: &[u8]) {
    match rng.below(5) {
        0 => made_up(rng, data),
        1 => modelled(rng, data),
        2 | 3 => shortcut(rng),
        _ => packed_with_zstandard(rng),
    }
}
/// A program and something for it to do.
fn made_up(rng: &mut Rng, data: &[u8]) {
    let code = match rng.below(4) {
        0 => (0..1 + rng.size(400)).map(|_| rng.number() as u8).collect(),
        1 => {
            // one that makes sense, but for a few bytes
            let mut code = rng.pick(known_programs()).0.clone();
            for _ in 0..1 + rng.below(3) {
                let at = rng.below(code.len());
                code[at] = if rng.one_in(2) { code[at] ^ 1 << rng.below(8) } else { rng.number() as u8 };
            }
            code
        }
        _ => some_code(rng, true),
    };
    let (h, m) = (rng.below(12) as u8, rng.below(12) as u8);
    note(format!("a program of {} bytes with memories of 2^{h} and 2^{m}: {code:?}", code.len()));
    let r = for_a_while(|| {
        let mut machine = Machine::new(&code, h, m)?;
        let mut much = 0;
        let mut sink = |some: &[u8]| {
            much += some.len();
            if much > 16 << 20 { Err(Fault::Damaged) } else { Ok(()) }
        };
        data.iter().try_for_each(|&b| machine.make(b.into(), &mut sink))?;
        machine.make(u32::MAX, &mut sink)?;
        machine.flush(&mut sink)
    });
    tally("a made-up program", &r);
}
/// What goes into a block with any model has to come out again. What has been damaged can be anything.
fn modelled(rng: &mut Rng, data: &[u8]) {
    let plan = some_plan(rng, true);
    note(format!("a model: {plan:?}"));
    let data = &data[..data.len().min(3000)];
    let mut packed = Bytes::new();
    let r = for_a_while(|| {
        let mut w = Writer::new(&plan, rng.one_in(2))?;
        w.segment(&Head { name: b"a".to_vec(), comment: Bytes::new() }, None, data, Some(sha1(data)))?;
        packed = w.finish();
        Ok(())
    });
    tally("a made-up model", &r);
    if r.is_err() {
        return;
    }
    let is_good = !rng.one_in(2);
    if !is_good {
        (0..1 + rng.below(3)).for_each(|_| spoil_bytes(&mut packed, rng));
    }
    // what the engine asks for is watched, and this belongs to us
    let (mut back, mut sum) = (Bytes::with_capacity(2 << 20), None);
    // what was packed in time can be unpacked as well, but nobody knows whether as quickly
    let limit = if is_good { Duration::from_secs(10) } else { Duration::from_millis(30) };
    let r = for_at_most(limit, || {
        let mut r = Reader::new(&packed[..]);
        if !r.block()? {
            return Err(Fault::Damaged);
        }
        // a damaged number can ask for gigabytes
        if r.plan().memory() > 64 << 20 || r.segment()?.is_none() {
            return Err(Fault::Damaged);
        }
        r.unpack(&mut |some| {
            back.extend_from_slice(some);
            if back.len() > 1 << 20 { Err(Fault::Damaged) } else { Ok(()) }
        })?;
        sum = r.sum()?;
        Ok(())
    });
    if is_good {
        check(r.is_ok(), format!("a block cannot be unpacked: {r:?}"));
        check(r.is_err() || back == data && sum == Some(sha1(data)), "a block does not give back what is in there");
    }
}
/// What is done in place of a known program does the same, whatever it is given, or says that it cannot.
fn shortcut(rng: &mut Rng) {
    let (code, h, m, input) = rng.pick(known_programs());
    let mut input = input.clone();
    (0..rng.below(4)).for_each(|_| spoil_bytes(&mut input, rng));
    let mut m = (*m).min(16);
    if m > 7 && rng.one_in(3) {
        m = 7 + rng.below(4) as u8;
    }
    // what sorts has two memories of the same size
    let fits = |h| Known::of(code, h, m).map(|known| (h, known));
    let Some((h, known)) = fits(*h).or_else(|| fits(m)) else { return count("ZPAQ, a shortcut for other sizes") };
    note(format!("{known:?}, 2^{m} bytes, {} bytes of input", input.len()));
    let mut short = Bytes::with_capacity(1 << 20);
    let mut done = false;
    // whatever the archive says about its size
    let expected = if rng.one_in(3) { None } else { Some(rng.size(20_000) as u64) };
    let r = for_a_while(|| {
        done = known.undo(&mut input.clone(), m, expected, &mut |some| {
            short.extend_from_slice(some);
            Ok(())
        })?;
        Ok(())
    });
    if !done {
        let is_cancelled = matches!(r, Err(Fault::Cancelled));
        check(short.is_empty() || is_cancelled, "something has been put out before it was given up");
        return tally("a shortcut that is not taken", &r);
    }
    let mut long = Bytes::with_capacity(1 << 20);
    let r = for_a_while(|| {
        let mut machine = Machine::new(code, h, m)?;
        let mut sink = |some: &[u8]| {
            long.extend_from_slice(some);
            Ok(())
        };
        input.iter().try_for_each(|&b| machine.make(b.into(), &mut sink))?;
        machine.make(u32::MAX, &mut sink)?;
        machine.flush(&mut sink)
    });
    tally("a program with a shortcut", &r);
    if !matches!(r, Err(Fault::Cancelled)) {
        check(r.is_ok() && long == short, "a shortcut does something else than the program");
    }
}
fn packed_with_zstandard(rng: &mut Rng) {
    note("Zstandard");
    let (_, _, m, input) = known_programs().last().unwrap();
    let mut good = Buffer::with_size(1 << m);
    let n = zstd::unpack(input, &mut good).unwrap();
    let mut input = input.clone();
    // several frames
    if rng.one_in(3) {
        input = input.repeat(2);
    }
    (0..rng.below(4)).for_each(|_| spoil_bytes(&mut input, rng));
    let mut out = Buffer::with_size(if rng.one_in(3) { rng.below(2 * n) } else { 2 * n });
    let got = zstd::unpack(&input, &mut out);
    count(format!("Zstandard, {}", if got.is_some() { "comes out" } else { "is refused" }));
}

/// Models take their time, and every file is unpacked several times.
fn most_with(how: &How) -> usize {
    if how.plan.parts.is_empty() { usize::MAX } else { 10_000 }
}
/// An archive of one kind or the other. Its programs all come to an end, and its checksums are right, but numbers, names and sizes often are not.
pub fn archive(
    rng: &mut Rng, mut name: impl FnMut(&mut Rng) -> Bytes, mut data: impl FnMut(&mut Rng) -> Bytes,
) -> Bytes {
    let how = |rng: &mut Rng| {
        let mut how = How { no_tag: rng.one_in(15), no_sum: rng.one_in(15), ..Default::default() };
        match rng.below(6) {
            0 => how.plan = some_model(),
            1 => how.plan = some_plan(rng, false),
            2 => {
                let text = *rng.pick(&[
                    "a>255 jt 1 out halt",
                    "a>255 jt 2 out out halt",
                    "halt",
                    "a>255 jt 1 halt b=a out b=0 halt",
                ]);
                how.program = Some((program(text), |d| d.to_vec()));
            }
            3 if rng.one_in(3) => {
                let known = rng.pick(known_programs());
                (how.plan.after_h, how.plan.after_m) = (known.1.min(19), known.2.min(20));
                how.program = Some((known.0.clone(), |d| d.to_vec()));
            }
            _ => {}
        }
        how
    };
    let text = |b: Bytes| String::from_utf8_lossy(&b).replace('\0', "0");
    let mut all;
    if rng.one_in(3) {
        // files one behind the other
        all = Bytes::new();
        for _ in 0..rng.below(5) {
            let how = how(rng);
            let some: Vec<(String, String, Bytes)> = (0..1 + rng.below(4))
                .map(|_| {
                    let mut data = data(rng);
                    data.truncate(most_with(&how));
                    let size = if rng.one_in(12) { odd_number(data.len() as u64, rng) } else { data.len() as u64 };
                    let more =
                        *rng.pick(&["", "", " 20240229235958", " 20240229235958 w32", " 99999999999999 u33188", " x"]);
                    let comment = if rng.one_in(8) { String::new() } else { format!("{size}{more}") };
                    (if rng.one_in(4) { String::new() } else { text(name(rng)) }, comment, data)
                })
                .collect();
            let some: Vec<(&str, &str, &[u8])> = some.iter().map(|(a, b, c)| (&a[..], &b[..], &c[..])).collect();
            all.extend(segments(&some, &how));
        }
    } else {
        let mut j = Journal { piece: 1 + rng.size(9000), block: 1 + rng.size(50_000), ..Default::default() };
        (j.data, j.lists) = (how(rng), if rng.one_in(3) { how(rng) } else { How::default() });
        if rng.one_in(3) {
            let mut own = Rng::from(rng.number());
            let one_in = 1 + own.below(12);
            j.spoil = Some(Box::new(move |_, data| {
                if !data.is_empty() && own.one_in(one_in) {
                    let n = *own.pick(&[1, 4, 4, 4, 8]);
                    let at = own.below(data.len().saturating_sub(n) + 1);
                    let end = data.len().min(at + n);
                    let mut there = [0; 8];
                    there[..end - at].copy_from_slice(&data[at..end]);
                    let odd = odd_number(u64::from_le_bytes(there), &mut own).to_le_bytes();
                    data[at..end].copy_from_slice(&odd[..end - at]);
                }
            }));
        }
        let mut names: Vec<String> = Vec::new();
        for _ in 0..rng.below(5) {
            let some: Vec<(String, Bytes, u64, Bytes)> = (0..rng.below(5))
                .map(|_| {
                    let name =
                        if rng.one_in(3) && !names.is_empty() { rng.pick(&names).clone() } else { text(name(rng)) };
                    names.push(name.clone());
                    let date = *rng.pick(&[0, 20_240_229_235_958, 20_240_229_235_959, 1, 99_999_999_999_999]);
                    let about: &[&[u8]] =
                        &[b"", b"w\x20\0\0\0", b"u\xa4\x81\0\0\0\0\0", b"u\xff\xa1", b"w", b"?????????????"];
                    let mut data = data(rng);
                    data.truncate(most_with(&j.data));
                    (name, data, date, rng.pick(about).to_vec())
                })
                .collect();
            let steps: Vec<Step> =
                some.iter().map(|(name, data, date, about)| Step::PutWith(name, data, *date, about)).collect();
            if rng.one_in(8) {
                j.unfinished(&steps)
            } else {
                j.version(&steps)
            }
            j.date += rng.below(100) as u64;
        }
        all = j.bytes;
    }
    if rng.one_in(3) {
        for _ in 0..1 + rng.below(3) {
            if !all.is_empty() {
                let at = rng.below(all.len());
                all[at] ^= 1 << rng.below(8);
            }
        }
    }
    if rng.one_in(12) {
        all.truncate(rng.below(all.len() + 1));
    }
    all
}
