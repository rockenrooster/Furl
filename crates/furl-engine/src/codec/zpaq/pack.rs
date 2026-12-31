//! Writes blocks of ZPAQ archives. What goes into them has been prepared already: this knows nothing of LZ77 or of block sorts, but it can use any model that the format has.
use super::model::{Kind, Model, Plan};
use super::{Head, SIGNATURE, TAG};
use crate::base::Res;
use crate::base::heap::Roomy;
use crate::base::sha1::Digest;

/// A block, segment after segment.
pub struct Writer {
    plan: Plan,
    out: Vec<u8>,
    /// Behind the segments that are complete, the coder goes on where it was.
    model: Option<Box<Model>>,
    low: u32,
    high: u32,
    is_first: bool,
}
/// What is not coded stands in pieces of this size.
const PIECE: usize = 1 << 16;
impl Writer {
    /// `tag`: so that it can be found behind something else.
    pub fn new(plan: &Plan, tag: bool) -> Res<Self> {
        let mut out = Vec::new();
        if tag {
            out.add_all(&TAG);
        }
        out.add_all(&SIGNATURE);
        // older programs know blocks with a model
        out.add_all(&[if plan.parts.is_empty() { 2 } else { 1 }, 1]);
        let mut head = vec![plan.h, plan.m, plan.after_h, plan.after_m, plan.parts.len() as u8];
        plan.parts.iter().for_each(|part| part.write(&mut head));
        head.push(0);
        head.add_all(&plan.finder);
        out.add_all(&(head.len() as u16).to_le_bytes());
        out.add_all(&head);
        let model = if plan.parts.is_empty() { None } else { Some(Box::new(Model::new(plan)?)) };
        Ok(Self { plan: plan.clone(), out, model, low: 1, high: u32::MAX, is_first: true })
    }
    /// `after`: the program that makes contents of what is in the block, which stands in front of the first segment. None if there is nothing to be done.
    pub fn segment(&mut self, head: &Head, after: Option<&[u8]>, data: &[u8], sum: Option<Digest>) -> Res {
        self.out.push(1);
        self.out.add_all(&head.name);
        self.out.push(0);
        self.out.add_all(&head.comment);
        self.out.add_all(&[0, 0]);
        let mut front = Vec::new();
        if core::mem::take(&mut self.is_first) {
            match after {
                None => front.push(0),
                Some(code) => {
                    front.push(1);
                    front.add_all(&(code.len() as u16).to_le_bytes());
                    front.add_all(code);
                }
            }
        }
        if self.plan.parts.is_empty() {
            for piece in [&front[..], data].into_iter().flat_map(|x| x.chunks(PIECE)) {
                self.out.add_all(&(piece.len() as u32).to_be_bytes());
                self.out.add_all(piece);
            }
        } else {
            front.iter().chain(data).try_for_each(|&b| self.code(b))?;
            self.bit(true, 0);
        }
        self.out.add_all(&[0; 4]);
        match sum {
            None => self.out.push(254),
            Some(sum) => {
                self.out.push(253);
                self.out.add_all(&sum);
            }
        }
        Ok(())
    }
    pub fn finish(mut self) -> Vec<u8> {
        self.out.push(255);
        self.out
    }
    fn code(&mut self, byte: u8) -> Res {
        self.bit(false, 0);
        for k in (0..8).rev() {
            let bit = u32::from(byte >> k & 1);
            let Some(model) = &mut self.model else { return Ok(()) };
            let p = model.next;
            model.learn(bit)?;
            self.bit(bit == 1, p);
        }
        Ok(())
    }
    /// `p`: how likely a 1 was, of 65536.
    fn bit(&mut self, bit: bool, p: u32) {
        let middle = self.low + (u64::from(self.high - self.low) * u64::from(p) >> 16) as u32;
        if bit {
            self.high = middle;
        } else {
            self.low = middle + 1;
        }
        while (self.high ^ self.low) < 1 << 24 {
            self.out.push((self.high >> 24) as u8);
            self.high = self.high << 8 | 255;
            self.low = (self.low << 8).max(1);
        }
    }
}
impl Kind {
    fn write(self, out: &mut Vec<u8>) {
        match self {
            Self::Constant { says } => out.add_all(&[1, says]),
            Self::Direct { bits, limit } => out.add_all(&[2, bits, limit]),
            Self::Indirect { bits } => out.add_all(&[3, bits]),
            Self::Match { bits, buffer } => out.add_all(&[4, bits, buffer]),
            Self::Average { of: [j, k], weight } => out.add_all(&[5, j, k, weight]),
            Self::Pair { bits, of: [j, k], rate, mask } => out.add_all(&[6, bits, j, k, rate, mask]),
            Self::Mix { bits, first, count, rate, mask } => out.add_all(&[7, bits, first, count, rate, mask]),
            Self::Refined { bits, of } => out.add_all(&[8, bits, of]),
            Self::Corrected { bits, of, start, limit } => out.add_all(&[9, bits, of, start, limit]),
        }
    }
}
