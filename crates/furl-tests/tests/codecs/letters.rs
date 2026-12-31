//! Bytes that a file has as letters: base64 and hexadecimal numbers.
use furl_engine::base::system::thread_time;
use furl_engine::codec::replay::letters::{LEAST, Run, note, read, take_out};
use furl_engine::codec::replay::play;
use furl_tests::{Content, Kind, Rng, Typist, any_mail, bytes_with_streams, opened_in, or_long, runs_of_letters};

/// Whether the same letters come of what they stand for.
#[track_caller]
fn check(file: &[u8], run: &Run, what: &str) -> Vec<u8> {
    let bytes = read(file, run);
    assert_eq!(bytes.len(), run.bytes, "{what}");
    let text = &file[run.at..run.at + run.size];
    let mut again = vec![b' '; text.len()];
    assert!(play(&note(&run.setting, &[]), &bytes, 0, &mut again) && again == text, "{what}: other letters");
    bytes
}

/// As programs write them: found where they are, with all bytes that they stand for.
#[test]
fn every_usual_form() {
    let mut c = Content::new("letters");
    let mut count = 0;
    for letters in [Typist::BASE64, Typist::SMALL, Typist::CAPITAL] {
        for (width, first) in
            [(0, 0), (60, 60), (64, 64), (72, 72), (76, 76), (76, 41), (76, 16), (80, 80), (128, 128), (1000, 1000)]
        {
            for between in ["\n", "\r\n", "\\n", "\\r\\n", "\r\n        ", "\",\n      \"", "\\n\",\n   \""] {
                for size in [LEAST, LEAST + 1, LEAST + 2, 3000 + c.rng.below(3000)] {
                    // a last line that is no longer than a word could be one
                    let size = if width == 1000 { size.max(2000) } else { size };
                    let bytes = c.make(Kind::Random, size);
                    let fills = letters.len() == 64 && count % 3 != 0;
                    count += 1;
                    let typist = Typist { letters, fills, width, first, between: between.into() };
                    let text = typist.set(&bytes);
                    let (before, behind) = (&b"data:image/png;base64,"[..], &b"\")\r\nand so on"[..]);
                    let file = [before, &text, behind].concat();
                    let what = format!("{typist:?}, {size} bytes");
                    let all = runs_of_letters(&file);
                    assert_eq!(all.len(), 1, "{what}: {all:?}");
                    assert_eq!((all[0].at, all[0].size), (before.len(), text.len()), "{what}: {:?}", all[0].setting);
                    assert!(check(&file, &all[0], &what) == bytes, "{what}: other bytes");
                }
            }
        }
    }
}
/// Text begins with digits alone now and then if it is written as numbers.
#[test]
fn numbers_that_begin_with_digits() {
    let bytes = [&[0x47; 300][..], &[0x4e; 300]].concat();
    for letters in [Typist::SMALL, Typist::CAPITAL] {
        let typist = Typist { letters, fills: false, width: 64, first: 37, between: b"\\n\",\n   \"".to_vec() };
        let text = typist.set(&bytes);
        assert!(runs_of_letters(&text).is_empty(), "two different letters are no bytes");
        let text = typist.set(&[&bytes[..], b"0123456789abcdefghijklmnopqrstuvwxyz"].concat());
        let all = runs_of_letters(&text);
        assert_eq!((all.len(), all[0].at, all[0].size), (1, 0, text.len()), "{all:?}");
    }
}
/// Zeros are "AAAA" in base64, and other bytes that are all alike are other hexadecimal digits. Letters that begin with many of them belong to what follows: all of it has to come out as the bytes that somebody has written,
/// or nobody recognises the same file beside it.
#[test]
fn base64_that_begins_like_a_number() {
    let mut c = Content::new("like a number");
    let mut for_words = 0;
    for alike in [[0; 3], [0x69, 0xa6, 0x9a], [0xd3, 0x4d, 0x34], [0x10, 0x41, 0x04]] {
        for (width, first) in [(76, 76), (76, 41), (64, 64), (70, 33), (0, 0)] {
            // digits alone may be numbers as people write them, so the lines before the first other letter do not count, and then it is good luck if these make whole bytes
            if alike[0] == 0xd3 && first % 4 != 0 {
                continue;
            }
            for times in [5, 20, 33, 199, 1000, 5000] {
                let typist = Typist { width, first, ..Typist::of_mail() };
                let bytes = [&alike.repeat(times)[..], &c.make(Kind::Program, 20_000)].concat();
                let text = typist.set(&bytes);
                let file = [b"Content-Transfer-Encoding: base64\r\n\r\n", &text[..], b"\r\n--next--\r\n"].concat();
                let what = format!("{times} times {alike:?}, lines of {width}, the first one has {first}");
                let all = runs_of_letters(&file);
                let Some(most) = all.iter().max_by_key(|x| x.size) else {
                    // One of a few thousand pieces of a program repeats itself as words do. It is a piece of this one, and AddressSanitizer puts the same code everywhere.
                    for_words += 1;
                    assert!(for_words < if cfg!(furl_sanitized) { 12 } else { 2 }, "{what}: nothing");
                    continue;
                };
                assert!(bytes.ends_with(&check(&file, most, &what)), "{what}: other bytes, from {} on", most.at);
                let few = if alike[0] == 0xd3 { 20_000 } else { bytes.len() };
                assert!(most.bytes >= few, "{what}: {} of {} bytes", most.bytes, bytes.len());
            }
        }
    }
}
/// Thousands of numbers in one line that other letters follow each time: whoever looks through the rest of the line behind each of them takes minutes for a file. Eight times as much may take eight times as long, and not 64 times.
#[test]
fn many_numbers_in_one_line() {
    let mut c = Content::new("numbers in one line");
    let mut line = Vec::new();
    while line.len() < 4 << 20 {
        let digits = 560 + c.rng.below(140);
        line.extend((0..digits).map(|_| *c.rng.pick(Typist::SMALL.as_bytes())));
        line.push(*c.rng.pick(b"ghijk"));
    }
    // of this thread alone, or it would depend on what else the PC has to do
    let time = |size: usize| {
        let one = |_| {
            let start = thread_time();
            std::hint::black_box(runs_of_letters(&line[..size]));
            thread_time() - start
        };
        (0..5).map(one).min().unwrap()
    };
    let (little, much) = (time(line.len() / 8), time(line.len()));
    assert!(much < little * 24, "{much} for eight times of what takes {little}");
}
/// Whatever stands around them and however they are cut off, nothing may get lost, and nearly all of them have to be found.
#[test]
fn any_form() {
    let mut c = Content::new("any letters");
    for i in 0..or_long(400, 20_000) {
        let typist = Typist::any(&mut c.rng);
        let kind = *c.rng.pick(&[Kind::Random, Kind::Text, Kind::Program, Kind::Table]);
        let size = LEAST + 300 + c.rng.below(30_000);
        let bytes = c.make(kind, size);
        let text = typist.set(&bytes);
        let what = format!("round {i}: {typist:?}, {size} bytes of {kind:?}");
        // from anywhere to anywhere
        let (from, to) = (c.rng.below(text.len() / 8), text.len() - c.rng.below(text.len() / 8));
        let words = c.make(Kind::Text, 200);
        let mut file = [&words, &b": "[..], &text[from..to]].concat();
        if c.rng.one_in(2) {
            file.extend_from_slice(&words);
        }
        let all = runs_of_letters(&file);
        let found: usize = all.iter().map(|r| r.size).sum();
        // text in other alphabets, zeros and the like do not look like base64 or like hexadecimal numbers
        // and of a short text, the lines at both ends that were cut off can be more than a tenth
        let lines = 2 * (typist.width + typist.between.len()) + 16;
        let enough = found * 10 > (to - from) * 9 || (typist.width != 0 && found + lines > to - from);
        assert!(kind != Kind::Random || enough, "{what}: {found} of {}", to - from);
        for r in &all {
            check(&file, r, &what);
        }
    }
}
/// What only has the same letters stays as it is.
#[test]
fn no_letters_for_bytes() {
    let mut c = Content::new("no letters");
    let mut lines = |of: &[u8], width: usize| -> Vec<u8> {
        (0..200).flat_map(|_| (0..width).map(|_| *c.rng.pick(of)).chain(*b"\n").collect::<Vec<u8>>()).collect()
    };
    let hashes = lines(Typist::SMALL.as_bytes(), 64);
    let names: Vec<u8> = hashes
        .split(|c| *c == b'\n')
        .enumerate()
        .flat_map(|(i, h)| [h, format!("  file {i}\n").as_bytes()].concat())
        .collect();
    // as in a font: names of letters, one right behind the other
    let glyphs: String =
        (0..300).map(|i| ["uni", "u1", "Alpha", "acute"][i % 4].to_string() + &format!("{:04X}", 160 + i)).collect();
    for (what, text) in [
        ("names in a row", glyphs.into_bytes()),
        ("genes", lines(b"ACGT", 60)),
        ("proteins", lines(b"ACDEFGHIKLMNPQRSTVWY", 60)),
        ("digits", lines(b"0123456789", 100)),
        ("words", lines(b"abcdefghijklmnopqrstuvwxyz", 76)),
        ("checksums of files", names),
        ("too few", Typist::of_mail().set(&vec![0x5a; LEAST - 1])),
        ("one letter", vec![b'A'; 100_000]),
        ("nothing", Vec::new()),
    ] {
        let all = runs_of_letters(&text);
        assert!(all.is_empty(), "{what}: {all:?}");
    }
    for kind in [Kind::Text, Kind::Code, Kind::Program, Kind::Random, Kind::Table, Kind::Wide] {
        let all = runs_of_letters(&c.make(kind, 300_000));
        // the machine code is that of this program, which has a list of a thousand letters with the names of what terminals can do
        let most = if kind == Kind::Program { 2000 } else { 0 };
        assert!(all.iter().map(|x| x.size).sum::<usize>() <= most, "{kind:?}: {all:?}");
    }
}

/// What is packed in there is made again as well, also if it comes in parts. Notes that make no sense do no harm.
#[test]
fn packed_things_in_letters() {
    let mut c = Content::new("packed in letters");
    for i in 0..or_long(60, 3000) {
        let count = 1 + c.rng.below(3);
        let (bytes, streams) = bytes_with_streams(&mut c, count, 60_000);
        let typist = Typist::any(&mut c.rng);
        let text = typist.set(&bytes);
        let all = runs_of_letters(&text);
        assert!(all.len() == 1 && check(&text, &all[0], "packed") == bytes, "round {i}: {typist:?}, {all:?}");
        // the last `=` can stand in a line of its own, and then these belong to nobody
        let text = &text[all[0].at..all[0].at + all[0].size];
        let (inner, contents) = opened_in(&bytes, &streams, 20_000);
        let content = [take_out(&bytes, &inner), contents].concat();
        let notes = note(&all[0].setting, &inner);
        let mut again = vec![0; text.len()];
        assert!(play(&notes, &content, 0, &mut again) && again == text, "round {i}: {typist:?}");
        // other sizes, and something that is not quite right
        assert!(!play(&notes, &content, 1, &mut again) && !play(&notes, &content[1..], 0, &mut again), "round {i}");
        assert!(!play(&notes, &content, 0, &mut vec![0; text.len() + 1]), "round {i}");
        assert!(!play(&[&notes[..], &[0]].concat(), &content, 0, &mut again), "round {i}: something is left");
        for _ in 0..20 {
            let (mut wrong, at) = (notes.clone(), c.rng.below(notes.len().min(60)));
            wrong[at] = c.rng.number() as u8;
            wrong.truncate(notes.len() - c.rng.below(3));
            _ = play(&wrong, &content, 0, &mut again);
        }
    }
}
/// Notes that somebody has written by hand: they mean the same for ever.
#[test]
fn what_notes_say() {
    let mut to = [0; 20];
    let mut says = |notes: &[u8], content: &[u8], n: usize| {
        to.fill(b'.');
        play(notes, content, 0, &mut to[..n]).then(|| String::from_utf8(to[..n].to_vec()).unwrap())
    };
    // base64 in one line, with and without `=`
    assert_eq!(says(&[254, 0, 0, 0], b"Furl", 6).as_deref(), Some("RnVybA"));
    assert_eq!(says(&[254, 4, 0, 0], b"Furl", 8).as_deref(), Some("RnVybA=="));
    // lines of four with a line feed in between, the first one has two
    assert_eq!(says(&[254, 0, 4, 2, 1, 10, 0], b"Furl!!", 10).as_deref(), Some("Rn\nVybC\nEh"));
    // hexadecimal numbers
    assert_eq!(says(&[254, 1, 0, 0], b"\x0f\xa0", 4).as_deref(), Some("0fa0"));
    assert_eq!(says(&[254, 2, 0, 0], b"\x0f\xa0", 4).as_deref(), Some("0FA0"));
    for wrong in [
        &[254, 3, 0, 0][..], // no such alphabet
        &[254, 5, 0, 0],     // nothing to fill
        &[254, 8, 0, 0],
        &[254, 0, 0, 0, 0],
        &[254, 0, 0],
        &[254, 0, 4, 0, 1, 10, 0], // an empty first line
        &[254, 0, 4, 5, 1, 10, 0],
        &[254, 0, 4, 4, 0, 0],
    ] {
        assert_eq!(says(wrong, b"Furl", 6), None, "{wrong:?}");
    }
}
/// The packers of all kinds of things, all at once.
#[test]
fn any_mail_comes_back() {
    let mut c = Content::new("mail");
    let mut rng = Rng::new("sizes of mails");
    for i in 0..or_long(60, 2000) {
        let mail = any_mail(&mut c, 1 + rng.below(100_000));
        for r in runs_of_letters(&mail) {
            check(&mail, &r, &format!("mail {i}"));
        }
    }
}

/// The end of a line as programs write it within a string, but between the lines that follow there is only its last letter. In front of the first one there is no other line then.
#[test]
fn half_an_end_of_a_line() {
    let bytes = Content::new("half an end").make(Kind::Random, 2000);
    let typist = Typist { letters: Typist::SMALL, fills: false, width: 64, first: 64, between: b"n".to_vec() };
    let file = [&b"\\n"[..], &typist.set(&bytes)].concat();
    let runs = runs_of_letters(&file);
    assert_eq!(runs.iter().map(|r| (r.at, r.bytes)).collect::<Vec<_>>(), [(2, bytes.len())]);
    assert!(check(&file, &runs[0], "half an end") == bytes);
}
