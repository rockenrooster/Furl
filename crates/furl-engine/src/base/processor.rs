//! Everything here is compiled for processors with AVX2 and BMI2. On an older one the programs would end at some instruction
//! with nothing but a number for an error, or worse: count zeros wrongly, because LZCNT runs as BSR there. So this looks
//! before any other code of theirs runs, and is written in the instructions that every x86-64 processor has.
pub use super::system::look_at_processor;

/// Leaf 1, ecx: FMA, MOVBE, AVX, F16C.
pub const FACTS_1: u32 = 1 << 12 | 1 << 22 | 1 << 28 | 1 << 29;
/// Leaf 7, ebx: BMI1, AVX2, BMI2.
pub const FACTS_7: u32 = 1 << 3 | 1 << 5 | 1 << 8;
/// Leaf 0x80000001, ecx: LZCNT.
pub const FACTS_8: u32 = 1 << 5;
/// In a console. The end of the line is that of the system.
pub const TOO_OLD: &str = if cfg!(windows) {
    "furl: this program needs a processor with AVX2 and BMI2 (Intel's since 2013, AMD's since 2015)\r\n"
} else {
    "furl: this program needs a processor with AVX2 and BMI2 (Intel's since 2013, AMD's since 2015)\n"
};

/// For the programs.
#[macro_export]
macro_rules! checks_processor {
    () => {
        $crate::before_everything!(LOOK_AT_PROCESSOR, $crate::base::processor::look_at_processor);
    };
}

#[cfg(test)]
mod tests {
    #[test]
    fn this_one_is_good_enough() {
        assert_eq!(unsafe { super::look_at_processor() }, 0);
    }
}
