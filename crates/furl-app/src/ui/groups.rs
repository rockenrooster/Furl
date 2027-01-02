//! What a field for a code does with every key: "K7QF-2MXR". Capitals come by themselves, and so does the dash, which belongs to nobody: whoever types it anyway changes nothing, and whoever deletes across it deletes the letter behind it. No window in here.
use super::text_field::State;

const DASH: u16 = b'-' as u16;

/// How a code looks, and what can be in it. All of it is ASCII.
#[derive(Clone, Copy)]
pub struct Groups {
    /// So many letters stand together, and so many there are.
    pub of: usize,
    pub most: usize,
    /// A letter as it stands in a code. None if no code has it.
    pub letter: fn(char) -> Option<char>,
    /// The code in a text that somebody has pasted, whatever stands around it.
    pub find: fn(&str) -> Option<String>,
}
impl Groups {
    fn letters(text: &[u16]) -> Vec<u16> {
        text.iter().copied().filter(|x| *x != DASH).collect()
    }
    /// How many letters stand before this place.
    fn before(text: &[u16], at: usize) -> usize {
        text[..at].iter().filter(|x| **x != DASH).count()
    }
    fn with_dashes(&self, letters: &[u16]) -> Vec<u16> {
        let mut text = Vec::new();
        for (i, x) in letters.iter().enumerate() {
            text.push(*x);
            if (i + 1).is_multiple_of(self.of) && i + 1 < self.most {
                text.push(DASH);
            }
        }
        text
    }
    /// The place behind so many letters. `after`: behind the dash, if one stands there.
    fn place(&self, letters: usize, after: bool) -> usize {
        let dashes = if after { letters / self.of } else { letters.saturating_sub(1) / self.of };
        letters + dashes.min(self.most.div_ceil(self.of) - 1)
    }
    fn state(&self, letters: &[u16], caret: usize, after: bool) -> State {
        let (text, caret) = (self.with_dashes(letters), self.place(caret, after));
        State { text, caret, anchor: caret }
    }
    /// What is there if somebody types or pastes this, and the first letter in it that no code has. What has no room is left out.
    pub(super) fn put(&self, s: &State, with: &str) -> (State, Option<char>) {
        let (from, to) = (Self::before(&s.text, s.low()), Self::before(&s.text, s.high()));
        let mut letters = Self::letters(&s.text);
        let room = self.most.saturating_sub(letters.len() - (to - from));
        let typed = with.chars().filter_map(self.letter).filter_map(|c| u16::try_from(u32::from(c)).ok());
        let new: Vec<u16> = typed.take(room).collect();
        let strange = with.chars().find(|c| c.is_alphanumeric() && (self.letter)(*c).is_none());
        // a dash, or something that isn't taken, deletes nothing
        if new.is_empty() {
            let caret = if from == to { self.place(to, true).max(s.caret) } else { s.caret };
            let anchor = if from == to { caret } else { s.anchor };
            return (State { text: s.text.clone(), caret, anchor }, strange);
        }
        let caret = from + new.len();
        letters.splice(from..to, new);
        (self.state(&letters, caret, true), strange)
    }
    /// The same for the clipboard. `Err`: there is no code in it, and nothing changes.
    pub(super) fn paste(&self, s: &State, text: &str) -> Result<(State, Option<char>), ()> {
        if let Some(code) = (self.find)(text) {
            let letters = Self::letters(&code.encode_utf16().collect::<Vec<_>>());
            return Ok((self.state(&letters, letters.len(), true), None));
        }
        // part of one is fine as well, but not any other text
        let count = text.chars().filter(|c| c.is_alphanumeric()).count();
        if count == 0 || count > self.most { Err(()) } else { Ok(self.put(s, text)) }
    }
    /// What is left if somebody deletes the selection, or everything between the caret and there.
    pub(super) fn erase(&self, s: &State, to: usize) -> State {
        let (low, high) = if s.has_selection() { (s.low(), s.high()) } else { (s.caret.min(to), s.caret.max(to)) };
        let backwards = !s.has_selection() && to < s.caret;
        let (mut from, mut until) = (Self::before(&s.text, low), Self::before(&s.text, high));
        let mut letters = Self::letters(&s.text);
        // only the dash lies in between, and that is none of his
        if from == until && low != high && !s.has_selection() {
            if backwards { from = from.saturating_sub(1) } else { until = (until + 1).min(letters.len()) }
        }
        letters.drain(from..until);
        // whoever deletes forwards stays where he is, on either side of the dash
        let after = backwards || low == self.place(from, true);
        self.state(&letters, from, after)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn letter(c: char) -> Option<char> {
        let c = c.to_ascii_uppercase();
        (c.is_ascii_alphanumeric() && !"IO01".contains(c)).then_some(c)
    }
    const CODE: Groups =
        Groups { of: 4, most: 8, letter, find: |text| text.contains("whole").then(|| "K7QF-2MXR".into()) };
    /// "K7|QF-" has the caret behind the 7, and "K[7Q]F-" a selection with the caret at its end.
    fn of(text: &str) -> State {
        let at = |c: char| text.chars().filter(|x| !"|[]".contains(*x) || *x == c).position(|x| x == c);
        let plain: String = text.chars().filter(|c| !"|[]".contains(*c)).collect();
        let (anchor, caret) = match (at('['), at(']')) {
            (Some(a), Some(b)) => (a, b),
            _ => (at('|').unwrap(), at('|').unwrap()),
        };
        State { text: plain.encode_utf16().collect(), caret, anchor }
    }
    fn shown(s: &State) -> String {
        let mut text = String::from_utf16(&s.text).unwrap();
        if s.has_selection() {
            text.insert(s.high(), ']');
            text.insert(s.low(), '[');
        } else {
            text.insert(s.caret, '|');
        }
        text
    }
    fn typed(from: &str, text: &str) -> String {
        let mut s = of(from);
        text.chars().for_each(|c| s = CODE.put(&s, c.encode_utf8(&mut [0; 4])).0);
        shown(&s)
    }
    /// One after the other, as the keys do it.
    fn back(from: &str, times: usize) -> String {
        let mut s = of(from);
        (0..times).for_each(|_| s = CODE.erase(&s, s.caret.saturating_sub(1)));
        shown(&s)
    }
    fn delete(from: &str, times: usize) -> String {
        let mut s = of(from);
        (0..times).for_each(|_| s = CODE.erase(&s, (s.caret + 1).min(s.text.len())));
        shown(&s)
    }

    #[test]
    fn typing() {
        assert_eq!(typed("|", "k7q"), "K7Q|");
        assert_eq!(typed("|", "k7qf"), "K7QF-|", "the dash comes by itself");
        for all in ["k7qf2mxr", "K7QF-2MXR", "k7qf--2mxr", " k7 qf 2mxr "] {
            assert_eq!(typed("|", all), "K7QF-2MXR|", "{all}");
        }
        assert_eq!(typed("K7QF-2MXR|", "ABC"), "K7QF-2MXR|", "no more than a code has");
        assert_eq!(typed("K7|QF-2MXR", "A"), "K7|QF-2MXR", "and nothing falls out at the end");
        assert_eq!(typed("K7QF|-2M", "-"), "K7QF-|2M", "whoever types the dash goes past it");
        assert_eq!(typed("K7|", "-"), "K7|");
        // in the middle everything moves on, and the caret stays behind what was typed
        assert_eq!(typed("K7|QF-2M", "a"), "K7A|Q-F2M");
        assert_eq!(typed("K7QF|-2M", "a"), "K7QF-A|2M");
        assert_eq!(typed("K7Q|F-2M", "a"), "K7QA-|F2M");
        assert_eq!(typed("K[7Q]F-2MXR", "a"), "KA|F2-MXR");
        assert_eq!(typed("K7[QF-2M]XR", "ab"), "K7AB-|XR");
        // what no code has changes nothing, and somebody hears of it
        for (text, strange) in [("0", Some('0')), ("i", Some('i')), ("-", None), ("/", None), ("a1", Some('1'))] {
            assert_eq!(CODE.put(&of("K|"), text).1, strange, "{text}");
        }
        assert_eq!(shown(&CODE.put(&of("K[7Q]F-2"), "0").0), "K[7Q]F-2");
    }
    #[test]
    fn deleting() {
        let all: Vec<String> = (0..10).map(|n| back("K7QF-2MXR|", n)).collect();
        let right = ["K7QF-2MXR|", "K7QF-2MX|", "K7QF-2M|", "K7QF-2|", "K7QF-|", "K7Q|", "K7|", "K|", "|", "|"];
        assert_eq!(all, right, "one letter each time, and the dash stops nobody");
        assert_eq!(typed(&back("K7QF-|", 1), "f2"), "K7QF-2|");
        assert_eq!(back("K7QF-2M|XR", 1), "K7QF-2|XR");
        assert_eq!(back("K7QF-|2MXR", 1), "K7Q|2-MXR", "what is behind it moves up");
        assert_eq!(back("K7QF|-2MXR", 1), "K7Q|2-MXR");
        assert_eq!(delete("|K7QF-2MXR", 2), "|QF2M-XR");
        assert_eq!(delete("K7QF|-2MXR", 1), "K7QF|-MXR");
        assert_eq!(delete("K7QF-|2MXR", 3), "K7QF-|R");
        assert_eq!(delete("K7QF-2MXR|", 1), "K7QF-2MXR|");
        for (selected, left) in [
            ("[K7QF-2MXR]", "|"),
            ("K7Q[F-2]MXR", "K7Q|M-XR"),
            ("K7QF-[2M]XR", "K7QF-|XR"),
            ("K7QF[-]2MXR", "K7QF|-2MXR"),
        ] {
            assert_eq!(shown(&CODE.erase(&of(selected), 0)), left, "{selected}");
        }
    }
    #[test]
    fn pasting() {
        let paste = |from: &str, text: &str| CODE.paste(&of(from), text).map(|x| (shown(&x.0), x.1));
        assert_eq!(paste("AB|", "a whole line"), Ok(("K7QF-2MXR|".into(), None)), "in place of all that was there");
        assert_eq!(paste("K7|", " qf-2m "), Ok(("K7QF-2M|".into(), None)));
        assert_eq!(paste("|", "k7q0"), Ok(("K7Q|".into(), Some('0'))));
        for other in ["", " - ", "This is something else"] {
            assert_eq!(paste("K7|", other), Err(()), "{other}");
        }
    }
}
