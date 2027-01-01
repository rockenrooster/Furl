//! What a processor has to have. For x86-64 all of Furl is built twice: for processors with AVX2 and BMI2, and for those without, which only need SSE4.2 and POPCNT (`.cargo/no-avx2.toml`,
//! `simd/own/sse.rs`). Where something is missing a program would end at some instruction with nothing but a number for an error, or worse: count zeros wrongly, because LZCNT runs as BSR there. So the
//! programs look before any other code of theirs runs, and that is written in the instructions that every x86-64 processor has.
//!
//! Without AVX2 the usual programs hand over to the other build, in the same process: nobody notices anything but the time. On Windows that is a library, on Linux another program that takes the place
//! of this one. It lies beside the program and is taken from nowhere else. `Furl.sfx`, which lies among downloads and has nothing beside it, is built for all processors.
//!
//! On ARM64 it is the instructions for CRC-32C that the very first processors did not have.
pub use super::system::look_at_processor;

/// Who looks: the other build has all three programs inside. `ALONE` hands over to nobody.
pub const ALONE: u32 = 0;
pub const TOOL: u32 = 1;
pub const APP: u32 = 2;
/// Furl Backup, on Windows alone.
pub const BACKUP: u32 = 3;

/// Whether this build does without AVX2 ...
pub const WITHOUT_AVX2: bool = cfg!(all(target_arch = "x86_64", not(target_feature = "avx2")));
/// ... and what that one is called beside the programs.
pub const NO_AVX2: &str = if cfg!(windows) { "FurlNoAVX2.dll" } else { "furl-no-avx2" };

/// What that build needs. Leaf 1, ecx: SSE3, SSSE3, CMPXCHG16B, SSE4.1, SSE4.2, POPCNT. It may also use LAHF and SAHF, which every CPU with these has.
#[cfg(target_arch = "x86_64")]
pub const LEAST: u32 = 1 | 1 << 9 | 1 << 13 | 1 << 19 | 1 << 20 | 1 << 23;
/// What this build needs. Leaf 1, ecx: FMA, MOVBE, OSXSAVE, AVX, F16C. With OSXSAVE the system saves more than the first registers, and XGETBV tells what.
#[cfg(target_arch = "x86_64")]
pub const FACTS_1: u32 = if WITHOUT_AVX2 { LEAST } else { 1 << 12 | 1 << 22 | 1 << 27 | 1 << 28 | 1 << 29 };
/// Leaf 7, ebx: BMI1, AVX2, BMI2.
#[cfg(target_arch = "x86_64")]
pub const FACTS_7: u32 = if WITHOUT_AVX2 { 0 } else { 1 << 3 | 1 << 5 | 1 << 8 };
/// Leaf 0x80000001, ecx: LZCNT.
#[cfg(target_arch = "x86_64")]
pub const FACTS_8: u32 = if WITHOUT_AVX2 { 0 } else { 1 << 5 };
/// What has to be saved whenever another program gets the processor: both halves of the wide registers. The processor knows that as well. The system is not asked for anything: before version 2004
/// Windows 10 says of every processor that it has no AVX2.
#[cfg(target_arch = "x86_64")]
pub const SAVED: u32 = if WITHOUT_AVX2 { 0 } else { 1 << 1 | 1 << 2 };
/// The last leaf that has to be there.
#[cfg(target_arch = "x86_64")]
pub const LEAVES: u32 = if WITHOUT_AVX2 { 1 } else { 7 };

/// In a console, if the processor is good for neither of them. The end of the line is that of the system.
pub const TOO_OLD: &str = if cfg!(target_arch = "aarch64") {
    "furl: this program needs a processor with instructions for CRC-32 (ARMv8.1, and most with ARMv8.0)\n"
} else if cfg!(windows) {
    "furl: this program needs a CPU with SSE4.2 and POPCNT (Intel since 2009, AMD since 2011)\r\n"
} else {
    "furl: this program needs a CPU with SSE4.2 and POPCNT (Intel since 2009, AMD since 2011)\n"
};
/// If it is good for the other one, and that is missing.
pub const MISSING: &str = if cfg!(windows) {
    "furl: this CPU has no AVX2, so furl.exe needs FurlNoAVX2.dll in the same folder, from the same version. You can download both here: https://github.com/rockenrooster/Furl/releases\r\n"
} else {
    "furl: this CPU has no AVX2, so furl has to start furl-no-avx2 from the same folder, but couldn't. Check that the file is there and that /proc is mounted. Download: https://github.com/rockenrooster/Furl/releases\n"
};

/// For the programs, with `ALONE`, `TOOL`, `APP` or `BACKUP`.
#[macro_export]
macro_rules! checks_processor {
    ($who:expr) => {
        $crate::before_everything!(LOOK_AT_PROCESSOR, $crate::base::processor::look_at_processor::<{ $who }>);
    };
}

#[cfg(test)]
mod tests {
    #[test]
    fn this_one_is_good_enough() {
        assert_eq!(unsafe { super::look_at_processor::<{ super::ALONE }>() }, 0);
    }
}
