//! Reading and writing of the variable-length integers and columns that metadata is made of.
use super::heap::Roomy;

#[derive(Default)]
pub struct ByteWriter {
    out: Vec<u8>,
}
impl ByteWriter {
    pub const fn new() -> Self {
        Self { out: Vec::new() }
    }
    pub fn byte(&mut self, v: u32) {
        self.out.add(v as u8);
    }
    pub fn number(&mut self, mut v: u64) {
        while v >= 0x80 {
            self.byte(v as u32 | 0x80);
            v >>= 7;
        }
        self.byte(v as u32);
    }
    pub fn number_signed(&mut self, v: i64) {
        self.number((v as u64) << 1 ^ (v >> 63) as u64);
    }
    pub fn fixed64(&mut self, v: u64) {
        self.out.add_all(&v.to_le_bytes());
    }
    pub fn bytes(&mut self, b: &[u8]) {
        self.out.add_all(b);
    }
    pub fn sized(&mut self, b: &[u8]) {
        self.number(b.len() as u64);
        self.bytes(b);
    }
    pub fn data(&self) -> &[u8] {
        &self.out
    }
    pub fn into_data(self) -> Vec<u8> {
        self.out
    }
    pub fn len(&self) -> usize {
        self.out.len()
    }
    pub fn is_empty(&self) -> bool {
        self.out.is_empty()
    }
}

/// Never reads outside its slice. After any failure `ok()` is false and all further values are zero.
#[derive(Clone)]
pub struct ByteReader<'a> {
    rest: &'a [u8],
    ok: bool,
}
impl<'a> ByteReader<'a> {
    pub const fn new(data: &'a [u8]) -> Self {
        Self { rest: data, ok: true }
    }
    pub const fn ok(&self) -> bool {
        self.ok
    }
    pub const fn at_end(&self) -> bool {
        self.rest.is_empty()
    }
    pub const fn left(&self) -> usize {
        self.rest.len()
    }
    pub fn fail(&mut self) {
        self.ok = false;
        self.rest = &[];
    }
    pub fn byte(&mut self) -> u8 {
        match self.rest.split_first() {
            Some((b, rest)) => {
                self.rest = rest;
                *b
            }
            None => {
                self.ok = false;
                0
            }
        }
    }
    pub fn number(&mut self) -> u64 {
        let mut v = 0u64;
        for shift in (0..64).step_by(7) {
            let b = self.byte();
            if shift == 63 && b > 1 {
                self.fail();
                return 0;
            }
            v |= u64::from(b & 0x7f) << shift;
            if b & 0x80 == 0 {
                return v;
            }
        }
        self.fail();
        0
    }
    /// A number that must not exceed `most`.
    pub fn number_up_to(&mut self, most: u64) -> u64 {
        let v = self.number();
        if v > most {
            self.fail();
            return 0;
        }
        v
    }
    pub fn number_signed(&mut self) -> i64 {
        let v = self.number();
        (v >> 1) as i64 ^ -((v & 1) as i64)
    }
    pub fn fixed64(&mut self) -> u64 {
        self.bytes(8).try_into().map_or(0, u64::from_le_bytes)
    }
    pub fn bytes(&mut self, n: u64) -> &'a [u8] {
        if n > self.rest.len() as u64 {
            self.fail();
            return &[];
        }
        let (b, rest) = self.rest.split_at(n as usize);
        self.rest = rest;
        b
    }
    pub fn sized(&mut self) -> &'a [u8] {
        let n = self.number();
        self.bytes(n)
    }
    /// All that has not been read yet.
    pub const fn rest(&self) -> &'a [u8] {
        self.rest
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_come_back() {
        let mut w = ByteWriter::new();
        let signed = [0, 1, -1, 63, -64, 64, i64::MAX, i64::MIN];
        for v in [0, 1, 127, 128, 300, u64::MAX] {
            w.number(v);
        }
        for v in signed {
            w.number_signed(v);
        }
        w.fixed64(0x0123_4567_89ab_cdef);
        w.sized(b"abc");
        let data = w.into_data();
        let mut r = ByteReader::new(&data);
        for v in [0, 1, 127, 128, 300, u64::MAX] {
            assert_eq!(r.number(), v);
        }
        for v in signed {
            assert_eq!(r.number_signed(), v);
        }
        assert_eq!(r.fixed64(), 0x0123_4567_89ab_cdef);
        assert_eq!(r.sized(), b"abc");
        assert!(r.ok() && r.at_end());
        assert_eq!(r.byte(), 0);
        assert!(!r.ok());
    }

    #[test]
    fn nothing_is_read_past_the_end() {
        let mut r = ByteReader::new(&[5, 1, 2]);
        assert_eq!(r.sized(), b"");
        assert!(!r.ok() && r.at_end());
        let mut r = ByteReader::new(&[0xff; 12]);
        r.number();
        assert!(!r.ok());
        assert_eq!(ByteReader::new(&[9]).number_up_to(8), 0);
        let mut r = ByteReader::new(&[0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x02]);
        assert_eq!(r.number(), 0);
        assert!(!r.ok());
    }
}
