//! Processors as Windows sees them.
use core::arch::naked_asm;

use windows_sys::Win32::Storage::FileSystem::{GetFileType, WriteFile};
use windows_sys::Win32::System::Console::{GetConsoleWindow, GetStdHandle, STD_ERROR_HANDLE};
use windows_sys::Win32::System::Diagnostics::Debug::FatalAppExitW;
use windows_sys::Win32::System::Kernel::PROCESSOR_NUMBER;
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleFileNameW, GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows_sys::Win32::System::SystemInformation::{
    CacheInstruction, GROUP_AFFINITY, GetLogicalProcessorInformationEx, GetSystemInfo, RelationCache, SYSTEM_INFO,
    SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
};
use windows_sys::Win32::System::Threading::{
    ALL_PROCESSOR_GROUPS, ExitProcess, GetActiveProcessorCount, GetCurrentProcess, GetCurrentProcessorNumberEx,
    GetCurrentThread, GetProcessAffinityMask, GetProcessGroupAffinity, SetThreadGroupAffinity,
};

use crate::base::processor::{
    ALONE, FACTS_1, FACTS_7, FACTS_8, LEAST, LEAVES, MISSING, NO_AVX2, SAVED, TOO_OLD, WITHOUT_AVX2,
};
use crate::base::topology::CacheGroup;

/// Some logical processors, all of them in the same group of Windows.
#[derive(Clone, Copy, Debug)]
pub struct Processors {
    group: u16,
    mask: u64,
}
impl Processors {
    /// The one that the calling thread is running on.
    pub fn this_one() -> Self {
        let mut here = PROCESSOR_NUMBER::default();
        unsafe { GetCurrentProcessorNumberEx(&mut here) };
        Self { group: here.Group, mask: 1 << here.Number }
    }
    pub fn has(&self, other: &Self) -> bool {
        self.group == other.group && self.mask & other.mask != 0
    }
}

/// The processors this program is limited to, all of them in the same group, or 0 if there is no limit.
fn limit() -> u64 {
    let (mut ours, mut all) = (0, 0);
    unsafe {
        if GetProcessAffinityMask(GetCurrentProcess(), &mut ours, &mut all) != 0 && ours != all {
            return ours as u64;
        }
    }
    0
}

/// How many logical processors this program may use. People, and programs that keep others in check, limit some to
/// a part of them.
pub fn processor_count() -> u32 {
    let limited = limit();
    if limited != 0 {
        return limited.count_ones();
    }
    unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) }.max(1)
}

/// For `cache_groups()`.
pub fn find_caches() -> Vec<CacheGroup> {
    let mut out = Vec::new();
    let limited = limit();
    let (mut count, mut own) = (1u16, 0u16);
    unsafe {
        if limited != 0 {
            GetProcessGroupAffinity(GetCurrentProcess(), &mut count, &mut own);
        }
        let mut size = 0;
        GetLogicalProcessorInformationEx(RelationCache, core::ptr::null_mut(), &mut size);
        let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
        let base = buffer.as_mut_ptr().cast::<u8>();
        if size != 0 && GetLogicalProcessorInformationEx(RelationCache, base.cast(), &mut size) != 0 {
            let mut at = 0;
            while at < size {
                let i = &*base.add(at as usize).cast::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>();
                at += i.Size;
                let c = &i.Anonymous.Cache;
                if c.Level != 3 || c.Type == CacheInstruction {
                    continue;
                }
                let g = c.Anonymous.GroupMask;
                let mask = match limited {
                    0 => g.Mask as u64,
                    _ if g.Group == own => g.Mask as u64 & limited,
                    _ => 0,
                };
                if mask != 0 {
                    let processors = Processors { group: g.Group, mask };
                    out.push(CacheGroup { processors, threads: mask.count_ones(), bytes: c.CacheSize as usize });
                }
            }
        }
        if out.is_empty() {
            let mut s: SYSTEM_INFO = core::mem::zeroed();
            GetSystemInfo(&mut s);
            let mask = if limited != 0 { limited } else { s.dwActiveProcessorMask as u64 };
            let processors = Processors { group: own, mask };
            out.push(CacheGroup { processors, threads: processor_count(), bytes: 8 << 20 });
        }
    }
    out
}

/// Keeps the calling thread on the processors of a group while it lives.
pub struct StayNear {
    old: Option<GROUP_AFFINITY>,
}
impl StayNear {
    pub fn to(g: &CacheGroup) -> Self {
        let Processors { group, mask } = g.processors;
        let want = GROUP_AFFINITY { Mask: mask as usize, Group: group, Reserved: [0; 3] };
        let mut old = GROUP_AFFINITY::default();
        let changed = unsafe { SetThreadGroupAffinity(GetCurrentThread(), &want, &mut old) } != 0;
        Self { old: changed.then_some(old) }
    }
}
impl Drop for StayNear {
    fn drop(&mut self) {
        if let Some(old) = &self.old {
            unsafe { SetThreadGroupAffinity(GetCurrentThread(), old, core::ptr::null_mut()) };
        }
    }
}

// ---- whether this one has what the program needs

/// What people read, in a console or in a window.
#[repr(C)]
struct Text {
    console: *const u8,
    size: usize,
    window: *const u16,
}
unsafe impl Sync for Text {}
/// Letters of ASCII, with zeros behind them.
const fn wide<const N: usize>(text: &str) -> [u16; N] {
    let mut out = [0; N];
    let mut i = 0;
    while i < text.len() {
        out[i] = text.as_bytes()[i] as u16;
        i += 1;
    }
    out
}
macro_rules! text {
    ($name:ident, $console:expr, $window:expr) => {
        static $name: Text = {
            static WINDOW: [u16; $window.len() + 1] = wide($window);
            Text { console: $console.as_ptr(), size: $console.len(), window: WINDOW.as_ptr() }
        };
    };
}
text!(
    NOT_ENOUGH,
    TOO_OLD,
    "Furl needs a CPU with SSE4.2 and POPCNT (Intel since 2009, AMD since 2011). This PC's CPU doesn't have them."
);
text!(
    NOT_THERE,
    MISSING,
    "This PC's CPU has no AVX2, so Furl needs the file FurlNoAVX2.dll. It's missing or from another version. Please install \
     Furl again: https://github.com/rockenrooster/Furl/releases"
);
static LIBRARY: [u16; NO_AVX2.len() + 1] = wide(NO_AVX2);
/// Its only function has the version in its name, so nobody ever calls that of another one.
static FUNCTION: [u8; FUNCTION_NAME.len()] = *FUNCTION_NAME.as_bytes().first_chunk().unwrap();
const FUNCTION_NAME: &str = concat!("furl_", env!("CARGO_PKG_VERSION"), "\0");
/// No path is longer.
const LONGEST: usize = 32767;
static mut PATH: [u16; LONGEST + NO_AVX2.len() + 1] = [0; LONGEST + NO_AVX2.len() + 1];

/// For `checks_processor!`: comes back if the processor has all that this build needs. If it has not, but would do for the other build, that one does everything from here on, as a library in this
/// process, which ends with it.
#[unsafe(naked)]
pub unsafe extern "system" fn look_at_processor<const WHO: u32>() -> i32 {
    naked_asm!(
        // Windows has to find its way through here when something goes wrong in the library
        ".seh_proc {this}",
        "push rbx",
        ".seh_pushreg rbx",
        "push rsi",
        ".seh_pushreg rsi",
        "push rdi",
        ".seh_pushreg rdi",
        "sub rsp, 48", // room for the functions called, their fifth parameter and a number
        ".seh_stackalloc 48",
        ".seh_endprologue",
        "xor eax, eax",
        "xor ecx, ecx",
        "cpuid",
        "cmp eax, {leaves}",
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
        // and Windows saves the wide registers, too
        "mov eax, {saved}",
        "test eax, eax",
        "jz 5f",
        "xor ecx, ecx",
        "xgetbv",
        "not eax",
        "test eax, {saved}",
        "jnz 2f",
        "5:",
        "xor eax, eax",
        "add rsp, 48",
        "pop rdi",
        "pop rsi",
        "pop rbx",
        "ret",
        // ---- the other build
        "2:",
        "lea rsi, [rip + {not_enough}]",
        "mov eax, 1",
        "xor ecx, ecx",
        "cpuid",
        "not ecx",
        "test ecx, {least}",
        "jnz 7f",
        "mov edi, {who}",
        "test edi, edi",
        "jz 7f",
        // it lies in the folder of the program
        "lea rsi, [rip + {not_there}]",
        "lea rbx, [rip + {path}]",
        "xor ecx, ecx",
        "mov rdx, rbx",
        "mov r8d, {longest}",
        "call {own_name}",
        "3:",
        "sub eax, 1",
        "jb 7f",
        "cmp word ptr [rbx + 2 * rax], {backslash}",
        "jne 3b",
        "lea rcx, [rbx + 2 * rax + 2]",
        "lea rdx, [rip + {library}]",
        "4:",
        "movzx eax, word ptr [rdx]",
        "mov word ptr [rcx], ax",
        "add rdx, 2",
        "add rcx, 2",
        "test eax, eax",
        "jnz 4b",
        // and what it needs itself in that of Windows
        "mov rcx, rbx",
        "xor edx, edx",
        "mov r8d, {of_system}",
        "call {load}",
        "test rax, rax",
        "jz 7f",
        "mov rcx, rax",
        "lea rdx, [rip + {function}]",
        "call {find}",
        "test rax, rax",
        "jz 7f",
        "mov ecx, edi",
        "call rax",
        "mov ecx, eax",
        "call {exit}",
        "int3",
        // ---- or none of them: rsi has what to say
        "7:",
        "mov ecx, {errors}",
        "call {std_handle}",
        "mov rbx, rax",
        "call {console}",
        "test rax, rax",
        "jnz 8f",
        "mov rcx, rbx",
        "call {file_type}",
        "test eax, eax",
        "jnz 8f",
        "xor ecx, ecx",
        "mov rdx, qword ptr [rsi + 16]",
        "call {message}",
        "jmp 9f",
        "8:",
        "mov rcx, rbx",
        "mov rdx, qword ptr [rsi]",
        "mov r8, qword ptr [rsi + 8]",
        "lea r9, [rsp + 40]",
        "mov qword ptr [rsp + 32], 0",
        "call {write}",
        "9:",
        "mov ecx, 2",
        "call {exit}",
        "int3",
        ".seh_endproc",
        this = sym look_at_processor::<WHO>,
        leaves = const LEAVES,
        facts_1 = const FACTS_1,
        facts_7 = const FACTS_7,
        facts_8 = const FACTS_8,
        least = const LEAST,
        saved = const SAVED,
        who = const if WITHOUT_AVX2 { ALONE } else { WHO },
        longest = const LONGEST,
        backslash = const b'\\',
        of_system = const LOAD_LIBRARY_SEARCH_SYSTEM32,
        errors = const STD_ERROR_HANDLE,
        own_name = sym GetModuleFileNameW,
        load = sym LoadLibraryExW,
        find = sym GetProcAddress,
        std_handle = sym GetStdHandle,
        console = sym GetConsoleWindow,
        file_type = sym GetFileType,
        message = sym FatalAppExitW,
        write = sym WriteFile,
        exit = sym ExitProcess,
        not_enough = sym NOT_ENOUGH,
        not_there = sym NOT_THERE,
        path = sym PATH,
        library = sym LIBRARY,
        function = sym FUNCTION,
    )
}

/// The C runtime calls what stands in this section before anything else.
#[macro_export]
macro_rules! before_everything {
    ($name:ident, $f:expr) => {
        #[used]
        #[unsafe(link_section = ".CRT$XIC")]
        static $name: unsafe extern "system" fn() -> i32 = $f;
    };
}

#[cfg(test)]
mod tests {
    use core::ffi::CStr;

    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Memory::{PAGE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::{IsProcessorFeaturePresent, PF_XMMI64_INSTRUCTIONS_AVAILABLE};

    use super::*;

    /// Where this program has the address of a function of Windows, once for every part of it that asks for one.
    fn places_of(function: &CStr) -> Vec<*mut usize> {
        let base = unsafe { GetModuleHandleW(core::ptr::null()) }.cast::<u8>();
        let number = |at: usize| unsafe { base.add(at).cast::<u32>().read_unaligned() } as usize;
        let mut found = Vec::new();
        // the second table behind the header has the libraries, 20 bytes each: the names of their functions, and where the addresses are
        let mut library = number(number(60) + 144);
        while number(library + 16) != 0 {
            let (names, addresses) = (number(library), number(library + 16));
            let name = |i: usize| unsafe { base.add(names + 8 * i).cast::<u64>().read() } as usize;
            for i in (0..).take_while(|&i| name(i) != 0) {
                // with the first bit it has a number and no name
                if name(i) >> 63 == 0 && unsafe { CStr::from_ptr(base.add(name(i) + 2).cast()) } == function {
                    found.push(unsafe { base.add(addresses + 8 * i) }.cast());
                }
            }
            library += 20;
        }
        found
    }

    /// Before version 2004 Windows 10 says of every processor that it has no AVX2 (`IsProcessorFeaturePresent`), and Furl did not start there. The Windows here says no to everything, and that must not
    /// matter: only what the processor says, and what the system saves of it.
    #[test]
    fn a_windows_that_does_not_know_avx2() {
        extern "system" fn no(_: u32) -> i32 {
            0
        }
        let put = |place: *mut usize, function: usize| unsafe {
            let mut rights = 0;
            assert!(VirtualProtect(place.cast(), 8, PAGE_READWRITE, &mut rights) != 0);
            let before = place.replace(function);
            VirtualProtect(place.cast(), 8, rights, &mut rights);
            before
        };
        let places = places_of(c"IsProcessorFeaturePresent");
        let before: Vec<usize> = places.iter().map(|&p| put(p, no as *const () as usize)).collect();
        let knows_sse2 = unsafe { IsProcessorFeaturePresent(PF_XMMI64_INSTRUCTIONS_AVAILABLE) };
        let good = unsafe { look_at_processor::<{ ALONE }>() }; // which ends the program if it is not
        places.iter().zip(before).for_each(|(&p, function)| _ = put(p, function));
        assert_eq!((knows_sse2, good), (0, 0));
    }
}
