//! Processors as Linux sees them.
use core::arch::naked_asm;

use libc::{SYS_exit_group, SYS_write, cpu_set_t, sched_getaffinity, sched_getcpu, sched_setaffinity};

use super::told_by;
use crate::base::processor::{FACTS_1, FACTS_7, FACTS_8, TOO_OLD};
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

// ---- whether this one is new enough

static TEXT: [u8; TOO_OLD.len()] = *TOO_OLD.as_bytes().first_chunk().unwrap();
/// Leaf 1, ecx: the system saves more than the first registers, and tells what.
const TELLS: u32 = 1 << 27;

/// For `checks_processor!`. Does not come back if the processor is too old.
#[unsafe(naked)]
pub unsafe extern "C" fn look_at_processor() -> i32 {
    naked_asm!(
        "push rbx",
        "xor eax, eax",
        "xor ecx, ecx",
        "cpuid",
        "cmp eax, 7",
        "jb 2f",
        "mov eax, 1",
        "xor ecx, ecx",
        "cpuid",
        "not ecx",
        "test ecx, {facts_1}",
        "jnz 2f",
        "mov eax, 7",
        "xor ecx, ecx",
        "cpuid",
        "not ebx",
        "test ebx, {facts_7}",
        "jnz 2f",
        "mov eax, 0x80000001",
        "xor ecx, ecx",
        "cpuid",
        "not ecx",
        "test ecx, {facts_8}",
        "jnz 2f",
        // and the system saves the wide registers, too
        "xor ecx, ecx",
        "xgetbv",
        "not eax",
        "test eax, 6",
        "jnz 2f",
        "xor eax, eax",
        "pop rbx",
        "ret",
        "2:",
        "mov edi, 2",
        "lea rsi, [rip + {text}]",
        "mov edx, {size}",
        "mov eax, {write}",
        "syscall",
        "mov edi, 2",
        "mov eax, {exit}",
        "syscall",
        "ud2",
        facts_1 = const FACTS_1 | TELLS,
        facts_7 = const FACTS_7,
        facts_8 = const FACTS_8,
        size = const TOO_OLD.len(),
        write = const SYS_write,
        exit = const SYS_exit_group,
        text = sym TEXT,
    )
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
