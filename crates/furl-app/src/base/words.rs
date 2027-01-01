//! What people read, in their language. The program is written in English, and every text stands in there as it is: `t!("Close")` looks up what it is called in the language that is chosen. What is missing in a
//! translation stays English. The translations lie in `languages`, one file for each, which people can correct without knowing Rust.
use std::collections::HashMap;
use std::fmt::Display;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};

use furl_engine::{END_IS_MISSING, Errc, Error};

use crate::EXTRACTOR;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Language {
    English,
    Chinese,
}
impl Language {
    pub const ALL: [Self; 2] = [Self::English, Self::Chinese];
    /// As people who speak it call it, so that everybody finds their own.
    pub const fn name(self) -> &'static str {
        match self {
            Self::English => "English",
            Self::Chinese => "\u{7b80}\u{4f53}\u{4e2d}\u{6587}",
        }
    }
    /// For Windows, and for the settings.
    pub const fn code(self) -> &'static str {
        match self {
            Self::English => "en-US",
            Self::Chinese => "zh-CN",
        }
    }
    /// The one that this Windows speaks, or English. Traditional Chinese is another one, which nobody has translated yet.
    pub fn of_code(code: &str) -> Self {
        let code = code.to_ascii_lowercase();
        let traditional = ["hant", "-tw", "-hk", "-mo"].iter().any(|x| code.contains(x));
        if code.starts_with("zh") && !traditional { Self::Chinese } else { Self::English }
    }
}

static CHOSEN: AtomicU8 = AtomicU8::new(Language::English as u8);
/// From the next text on. What is on the screen already has to be made anew.
pub fn speak(language: Language) {
    CHOSEN.store(language as u8, Ordering::Relaxed);
}
pub fn spoken() -> Language {
    if CHOSEN.load(Ordering::Relaxed) == Language::Chinese as u8 { Language::Chinese } else { Language::English }
}

type Table = HashMap<&'static str, &'static str>;
const CHINESE: &str = include_str!("../../languages/zh-CN.txt");
/// The texts that only another program has, which is made of the same parts.
static MORE_CHINESE: OnceLock<&'static str> = OnceLock::new();
/// To be called before anything is said.
pub fn also_speaks(chinese: &'static str) {
    _ = MORE_CHINESE.set(chinese);
}

/// Two lines and an empty one: the English text and the other one.
fn read(file: &'static str) -> Table {
    let mut lines = file.lines().filter(|l| !l.starts_with('#') && !l.is_empty());
    let mut table = Table::new();
    while let (Some(english), Some(other)) = (lines.next(), lines.next()) {
        table.insert(unescaped(english), unescaped(other));
    }
    table
}
/// Hardly any text has more than one line, so hardly any is copied.
fn unescaped(line: &'static str) -> &'static str {
    if line.contains('\\') { line.replace("\\n", "\n").replace("\\\\", "\\").leak() } else { line }
}
/// None for English, which needs none.
fn table() -> Option<&'static Table> {
    static TABLE: OnceLock<Table> = OnceLock::new();
    (!EXTRACTOR && spoken() == Language::Chinese).then(|| {
        TABLE.get_or_init(|| {
            let mut table = read(CHINESE);
            table.extend(MORE_CHINESE.get().map(|more| read(more)).unwrap_or_default());
            table
        })
    })
}

/// None if it stays English.
pub fn known(english: &str) -> Option<&'static str> {
    table().and_then(|t| t.get(english)).copied()
}
pub fn of(english: &'static str) -> &'static str {
    table().and_then(|t| t.get(english)).copied().unwrap_or(english)
}
/// The same for a text that is not known before, such as one of the engine. Some of these have something filled in: a number, or the name of a file.
pub fn of_any(english: &str) -> String {
    let Some(table) = table() else { return english.into() };
    look_up(table, english)
}
fn look_up(table: &Table, english: &str) -> String {
    if let Some(other) = table.get(english) {
        return (*other).into();
    }
    // the one with the most words of its own, as "{} is damaged." would fit many
    let fits = table.iter().filter_map(|(from, to)| Some((from.len(), from, to, parts_of(english, from)?)));
    match fits.max_by_key(|x| (x.0, x.1)) {
        Some((_, _, to, parts)) => {
            let parts: Vec<String> =
                parts.iter().map(|x| if is_said(x) { look_up(table, x) } else { (*x).into() }).collect();
            fill(to, &parts.iter().map(|x| x as &dyn Display).collect::<Vec<_>>())
        }
        None => english.into(),
    }
}
/// Whether what was filled in may have a translation of its own: a sentence, or a reason such as "its file system has errors". Names stay as they are, also if a backup is called "Files and folders".
fn is_said(part: &str) -> bool {
    let words = part.split(' ').count();
    part.ends_with('.') || words > 4 || words > 1 && part.starts_with(|c: char| c.is_ascii_lowercase())
}
/// What stands where the braces are, if this is such a text.
fn parts_of<'a>(text: &'a str, pattern: &str) -> Option<Vec<&'a str>> {
    let mut words = pattern.split("{}");
    let mut rest = text.strip_prefix(words.next()?)?;
    let mut parts = Vec::new();
    let words: Vec<&str> = words.collect();
    // a sentence, or one with a reason at its end, and not "{} of {}"
    let is_sentence = [".", ": {}", ". {}"].iter().any(|end| pattern.ends_with(end));
    if words.is_empty() || !is_sentence || pattern.len() < 12 {
        return None;
    }
    for (i, word) in words.iter().enumerate() {
        let at = if i + 1 == words.len() {
            rest.len().checked_sub(word.len()).filter(|_| rest.ends_with(word))
        } else {
            rest.find(word)
        }?;
        parts.push(&rest[..at]);
        rest = &rest[at + word.len()..];
    }
    Some(parts)
}

/// Puts these where the braces are: `{}` takes the next one, `{1}` the second, because other languages have another order.
pub fn fill(text: &str, parts: &[&dyn Display]) -> String {
    use std::fmt::Write;
    let (mut out, mut rest, mut next) = (String::with_capacity(text.len() + 16), text, 0);
    while let Some(open) = rest.find('{') {
        let Some(close) = rest[open..].find('}').map(|n| open + n) else { break };
        out.push_str(&rest[..open]);
        let which = match &rest[open + 1..close] {
            "" => {
                next += 1;
                Some(next - 1)
            }
            number => number.parse().ok(),
        };
        match which.and_then(|i: usize| parts.get(i)) {
            Some(part) => _ = write!(out, "{part}"),
            None => out.push_str(&rest[open..=close]),
        }
        rest = &rest[close + 1..];
    }
    out + rest
}

/// A text for people. With more than the text, that is filled in: `t!("{} of {}", done, total)`.
#[macro_export]
macro_rules! t {
    ($text:literal) => { $crate::base::words::of($text) };
    ($text:literal, $($part:expr),+ $(,)?) => { $crate::base::words::fill($crate::base::words::of($text), &[$(&$part as &dyn std::fmt::Display),+]) };
}

/// A tooltip with the keys that do the same: "Up one folder  (Backspace)".
pub fn with_keys(english: &'static str, keys: &str) -> String {
    format!("{}  ({keys})", of(english))
}

/// What an error says, and that the end of the archive is missing if `engine::with_reason` has found that out.
pub fn of_error(e: &Error) -> String {
    let said = itself(e);
    if e.detail.ends_with(END_IS_MISSING) { format!("{said} {}", of_any(END_IS_MISSING)) } else { said }
}
fn itself(e: &Error) -> String {
    let english = e.to_string();
    if table().is_none() || e.code == Errc::Io && !e.path.as_os_str().is_empty() {
        return match english.split_once(": ") {
            // "photo.jpg: Reading or writing failed."
            Some((name, words)) if table().is_some() => format!("{name}: {}", of_any(words)),
            _ => english,
        };
    }
    of_any(&english)
}

/// All texts that stand in the sources in this folder, each once. For tests of what has no translation.
pub fn texts_in(folder: &std::path::Path) -> Vec<String> {
    fn sources(folder: &std::path::Path, all: &mut String) {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            match entry.path() {
                path if ["dev", "dev.rs", "words.rs"].iter().any(|name| path.ends_with(name)) => {}
                path if path.is_dir() => sources(&path, all),
                path if path.extension().is_some_and(|x| x == "rs") => {
                    *all += &std::fs::read_to_string(path).unwrap_or_default();
                }
                _ => {}
            }
        }
    }
    let (mut all, mut texts) = (String::new(), Vec::new());
    sources(folder, &mut all);
    for call in ["t!(", "with_keys("] {
        for (at, _) in all.match_indices(call) {
            // not `format!(`
            let own = !all[..at].ends_with(|c: char| c.is_alphanumeric());
            let text = all[at + call.len()..].trim_start().strip_prefix('"');
            let Some(text) = text.filter(|_| own) else { continue };
            let mut end = 0;
            while text.as_bytes()[end] != b'"' {
                end += if text.as_bytes()[end] == b'\\' { 2 } else { 1 };
            }
            // a line that goes on after a backslash
            let mut lines = text[..end].split("\\\n");
            let first = lines.next().unwrap_or_default().to_string();
            let text = lines.fold(first, |text, line| text + line.trim_start());
            let text = text.replace("\\\"", "\"").replace("\\\\", "\\");
            if !texts.contains(&text) {
                texts.push(text);
            }
        }
    }
    texts
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Other tests run at the same time, so this one does not change what is spoken.
    #[test]
    fn filled_in() {
        let (a, b): (&dyn Display, &dyn Display) = (&"a", &7);
        for (text, right) in [
            ("{} of {}", "a of 7"),
            ("{1} of {0}", "7 of a"),
            ("nothing", "nothing"),
            ("{2} and { and {}", "{2} and { and {}"),
            ("{}", "a"),
        ] {
            assert_eq!(fill(text, &[a, b]), right, "{text}");
        }
        assert_eq!(parts_of("\"a.furl\" is damaged.", "{} is damaged."), Some(vec!["\"a.furl\""]));
        assert_eq!(
            parts_of("There is no version 3 in this archive.", "There is no version {} in this archive."),
            Some(vec!["3"])
        );
        assert_eq!((parts_of("damaged", "{} is damaged."), parts_of("x", "{}")), (None, None));
        assert_eq!((parts_of("No: a", "No: {}"), parts_of("1 of 2 of them", "{} of {} of them")), (None, None));
        for (code, language) in [
            ("zh-CN", Language::Chinese),
            ("zh-Hans-SG", Language::Chinese),
            ("zh-TW", Language::English),
            ("zh-Hant-HK", Language::English),
            ("de-DE", Language::English),
            ("", Language::English),
        ] {
            assert_eq!(Language::of_code(code), language, "{code}");
        }
    }

    /// A reason within a sentence is translated as well, and names never are.
    #[test]
    fn sentences_within_others() {
        let table = read(
            "It can't be done now. {}\nNOT NOW: {}\n\n{} can't be read: {}\nUNREAD {}: {}\n\n{} is damaged.\nBAD {}\n\nNo room, because {}.\nNO ROOM: {}\n\nits disk is full\nFULL\n\nFiles and folders\nFILES\n",
        );
        for (english, other) in [
            ("It can't be done now. \"a\" is damaged.", "NOT NOW: BAD \"a\""),
            ("It can't be done now. Access is denied. (os error 5)", "NOT NOW: Access is denied. (os error 5)"),
            ("Files and folders can't be read: \"a b\" is damaged.", "UNREAD Files and folders: BAD \"a b\""),
            ("No room, because its disk is full.", "NO ROOM: FULL"),
            ("Files and folders", "FILES"),
            ("Something else.", "Something else."),
        ] {
            assert_eq!(look_up(&table, english), other);
        }
    }

    /// Whoever corrects a translation cannot spoil it: every text has two lines, stands there once, and has the same to fill in.
    #[test]
    fn translations() {
        let braces = |s: &str| {
            let mut all: Vec<&str> = s.split('{').skip(1).filter_map(|x| x.split_once('}')).map(|x| x.0).collect();
            all.sort_unstable();
            all.len()
        };
        let mut seen = std::collections::HashSet::new();
        for block in CHINESE.lines().filter(|l| !l.starts_with('#')).collect::<Vec<_>>().split(|l| l.is_empty()) {
            match *block {
                [] => {}
                [english, other] => {
                    assert!(seen.insert(english), "{english}: stands there twice");
                    assert_eq!(braces(english), braces(other), "{english}: other braces");
                    assert_eq!(english.ends_with("..."), other.ends_with("..."), "{english}: the dots at the end");
                }
                _ => panic!("not two lines: {block:?}"),
            }
        }
        assert!(seen.len() > 500);
    }

    /// Whoever writes a new text need not know Chinese: it stays English. `cargo test -p furl-app missing -- --nocapture` lists those.
    #[test]
    fn missing() {
        let texts = texts_in(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"));
        let missing: Vec<&String> = texts.iter().filter(|text| !read(CHINESE).contains_key(&text[..])).collect();
        println!("{} of {} texts have no translation: {missing:#?}", missing.len(), texts.len());
        assert!(texts.len() > 300 && missing.len() * 10 < texts.len(), "too much of it is English");
    }
}
