//! Processors as Linux sees them.
use libc::{cpu_set_t, sched_getaffinity, sched_getcpu, sched_setaffinity};

use super::told_by;
#[cfg(target_arch = "aarch64")]
use crate::base::processor::TOO_OLD;
use crate::base::topology::CacheGroup;

/// Some logical processors, a bit for each.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Processors([u64; 16]);
impl Processors {
    const SIZE: usize = size_of::<cpu_set_t>();

    fn add(&mut self, n: usize) {
        if let Some(word) = self.0.get_mut(n / 64) {
            *word |= 1 << (n % 64);
        }
    }
    fn count(&self) -> u32 {
        self.0.iter().map(|x| x.count_ones()).sum()
    }
    fn and(&self, other: &Self) -> Self {
        Self(core::array::from_fn(|i| self.0[i] & other.0[i]))
    }
    /// The one that the calling thread is running on.
    pub fn this_one() -> Self {
        let mut p = Self::default();
        p.add(unsafe { sched_getcpu() }.max(0) as usize);
        p
    }
    /// Those that the calling thread may run on.
    fn allowed() -> Option<Self> {
        const { assert!(size_of::<Self>() == Self::SIZE) };
        let mut p = Self::default();
        (unsafe { sched_getaffinity(0, Self::SIZE, (&raw mut p).cast()) } == 0).then_some(p)
    }
    pub fn has(&self, other: &Self) -> bool {
        self.and(other).count() != 0
    }
    /// "0-3,8,10-11"
    fn from_list(list: &str) -> Self {
        let mut p = Self::default();
        for part in list.trim().split(',') {
            let (first, last) = part.split_once('-').unwrap_or((part, part));
            if let (Ok(first), Ok(last)) = (first.parse::<usize>(), last.parse::<usize>()) {
                (first..=last.min(1023)).for_each(|n| p.add(n));
            }
        }
        p
    }
}

/// How many logical processors this program may use. People, and programs that keep others in check, limit some to
/// a part of them, or to a part of the time.
pub fn processor_count() -> u32 {
    std::thread::available_parallelism().map_or(1, |n| n.get() as u32)
}

/// For `cache_groups()`.
pub fn find_caches() -> Vec<CacheGroup> {
    let mut out: Vec<CacheGroup> = Vec::new();
    let all = Processors::allowed().unwrap_or(Processors([!0; 16]));
    for n in (0..1024).filter(|n| all.0[n / 64] >> (n % 64) & 1 != 0) {
        if out.iter().any(|g| g.processors.0[n / 64] >> (n % 64) & 1 != 0) {
            continue;
        }
        for index in 0..8 {
            let of = |what: &str| told_by(&format!("/sys/devices/system/cpu/cpu{n}/cache/index{index}/{what}"));
            let Some(level) = of("level") else { break };
            if level.trim() != "3" {
                continue;
            }
            let (list, size) = (of("shared_cpu_list").unwrap_or_default(), of("size").unwrap_or_default());
            let processors = Processors::from_list(&list).and(&all);
            let size = size.trim();
            let unit = if size.ends_with('M') { 1 << 20 } else { 1 << 10 };
            let bytes = size.trim_end_matches(['K', 'M']).parse::<usize>().unwrap_or(0) * unit;
            if processors.count() != 0 && bytes != 0 {
                out.push(CacheGroup { processors, threads: processors.count(), bytes });
            }
        }
    }
    if out.is_empty() {
        out.push(CacheGroup { processors: all, threads: processor_count(), bytes: 8 << 20 });
    }
    out
}

/// Keeps the calling thread on the processors of a group while it lives.
pub struct StayNear {
    old: Option<Processors>,
}
impl StayNear {
    pub fn to(g: &CacheGroup) -> Self {
        let old = Processors::allowed().filter(|old| *old != g.processors);
        Self { old: old.filter(|_| set(&g.processors)) }
    }
}
impl Drop for StayNear {
    fn drop(&mut self) {
        if let Some(old) = &self.old {
            set(old);
        }
    }
}
fn set(p: &Processors) -> bool {
    unsafe { sched_setaffinity(0, Processors::SIZE, core::ptr::from_ref(p).cast()) == 0 }
}

// ---- whether this one has what the program needs

/// For `checks_processor!`. Does not come back if the processor is too old.
#[cfg(target_arch = "aarch64")]
pub unsafe extern "C" fn look_at_processor<const WHO: u32>() -> i32 {
    if libc::getauxval(libc::AT_HWCAP) & libc::HWCAP_CRC32 == 0 {
        libc::write(2, TOO_OLD.as_ptr().cast(), TOO_OLD.len());
        libc::_exit(2);
    }
    0
}

#[cfg(target_arch = "x86_64")]
pub use x86_64::look_at_processor;
#[cfg(target_arch = "x86_64")]
mod x86_64 {
    use libc::{PATH_MAX, SYS_execve, SYS_exit_group, SYS_readlink, SYS_write};

    use crate::base::processor::*;

    static NOT_ENOUGH: [u8; TOO_OLD.len()] = *TOO_OLD.as_bytes().first_chunk().unwrap();
    static NOT_THERE: [u8; MISSING.len()] = *MISSING.as_bytes().first_chunk().unwrap();
    /// Leads to the program that runs.
    static THIS: [u8; 15] = *b"/proc/self/exe\0";
    /// With zeros behind it, so that it fills a register.
    static PROGRAM: [u8; 16] = {
        let (mut out, mut i) = ([0; 16], 0);
        while i < NO_AVX2.len() {
            out[i] = NO_AVX2.as_bytes()[i];
            i += 1;
        }
        assert!(NO_AVX2.len() < 16);
        out
    };
    const LONGEST: usize = PATH_MAX as usize;
    static mut PATH: [u8; LONGEST + 16] = [0; LONGEST + 16];

    /// For `checks_processor!`: comes back if the processor has all that this build needs. If it has not, but would do for the other build, that program takes the place of this one: the same process, with
    /// the same files and terminal, and with the arguments and the environment that this function is called with.
    #[unsafe(naked)]
    pub unsafe extern "C" fn look_at_processor<const WHO: u32>() -> i32 {
        core::arch::naked_asm!(
            "push rbx",
            "push r12",
            "push r13",
            "mov r12, rsi",
            "mov r13, rdx",
            "xor eax, eax",
            "xor ecx, ecx",
            "cpuid",
            "cmp eax, {leaves}",
            "jb 3f",
            "mov eax, 1",
            "xor ecx, ecx",
            "cpuid",
            "not ecx",
            "test ecx, {facts_1}",
            "jnz 3f",
            "mov eax, 7",
            "xor ecx, ecx",
            "cpuid",
            "not ebx",
            "test ebx, {facts_7}",
            "jnz 3f",
            "mov eax, 0x80000001",
            "xor ecx, ecx",
            "cpuid",
            "not ecx",
            "test ecx, {facts_8}",
            "jnz 3f",
            // and the system saves the wide registers, too
            "mov eax, {saved}",
            "test eax, eax",
            "jz 2f",
            "xor ecx, ecx",
            "xgetbv",
            "not eax",
            "test eax, {saved}",
            "jnz 3f",
            "2:",
            "xor eax, eax",
            "pop r13",
            "pop r12",
            "pop rbx",
            "ret",
            // ---- the other build
            "3:",
            "mov eax, 1",
            "xor ecx, ecx",
            "cpuid",
            "not ecx",
            "test ecx, {least}",
            "jnz 6f",
            "mov eax, {who}",
            "test eax, eax",
            "jz 6f",
            // it lies in the folder of the program
            "mov eax, {readlink}",
            "lea rdi, [rip + {this}]",
            "lea rsi, [rip + {path}]",
            "mov edx, {longest}",
            "syscall",
            "4:",
            "sub rax, 1",
            "js 5f",
            "cmp byte ptr [rsi + rax], {stroke}",
            "jne 4b",
            "movups xmm0, xmmword ptr [rip + {program}]",
            "movups xmmword ptr [rsi + rax + 1], xmm0",
            "mov eax, {execve}",
            "mov rdi, rsi",
            "mov rsi, r12",
            "mov rdx, r13",
            "syscall",
            // it only comes back if there is none
            "5:",
            "lea rsi, [rip + {not_there}]",
            "mov edx, {not_there_size}",
            "jmp 7f",
            "6:",
            "lea rsi, [rip + {not_enough}]",
            "mov edx, {not_enough_size}",
            "7:",
            "mov eax, {write}",
            "mov edi, 2",
            "syscall",
            "mov eax, {exit}",
            "mov edi, 2",
            "syscall",
            "ud2",
            leaves = const LEAVES,
            facts_1 = const FACTS_1,
            facts_7 = const FACTS_7,
            facts_8 = const FACTS_8,
            least = const LEAST,
            saved = const SAVED,
            who = const if WITHOUT_AVX2 { ALONE } else { WHO },
            longest = const LONGEST,
            stroke = const b'/',
            readlink = const SYS_readlink,
            execve = const SYS_execve,
            write = const SYS_write,
            exit = const SYS_exit_group,
            this = sym THIS,
            path = sym PATH,
            program = sym PROGRAM,
            not_there = sym NOT_THERE,
            not_there_size = const MISSING.len(),
            not_enough = sym NOT_ENOUGH,
            not_enough_size = const TOO_OLD.len(),
        )
    }
}

/// The loader calls what stands in this section before anything else of the program.
#[macro_export]
macro_rules! before_everything {
    ($name:ident, $f:expr) => {
        #[used]
        #[unsafe(link_section = ".init_array.00001")]
        static $name: unsafe extern "C" fn() -> i32 = $f;
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_of_processors() {
        let of = |list: &str| Processors::from_list(list);
        assert_eq!((of("0-3,8\n").0[0], of("64,1023").0[1], of("64,1023").0[15]), (0x10f, 1, 1 << 63));
        assert_eq!((of("").count(), of("5-4000").count(), of("x-3").count()), (0, 1019, 0));
        assert!(of("1-5").has(&of("5")) && !of("1-5").has(&of("6")));
    }
}
