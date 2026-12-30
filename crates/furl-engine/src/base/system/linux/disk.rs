//! Memory that stands for a file brings the signal SIGBUS when the disk fails, when it is full, or when somebody has made the file shorter. The
//! thread that gets it goes back to where it has called `call_with_disk()`, as if that had returned.
use core::cell::Cell;
use core::ffi::{c_int, c_void};
use core::mem::{MaybeUninit, zeroed};
use core::ptr::null;
use std::sync::OnceLock;

use libc::{BUS_ADRERR, SA_ONSTACK, SA_SIGINFO, SIG_DFL, SIG_IGN, SIGBUS, sigaction, siginfo_t, ucontext_t};

/// Where a thread goes on.
#[repr(C)]
struct WayBack {
    stack: usize,
    place: usize,
}
thread_local! {
    static WAY_BACK: Cell<*const WayBack> = const { Cell::new(null()) };
}

#[cfg(target_arch = "aarch64")]
core::arch::global_asm!(
    ".text",
    ".globl furl_call_with_disk",
    ".hidden furl_call_with_disk",
    ".type furl_call_with_disk, %function",
    ".p2align 4",
    "furl_call_with_disk:",
    ".cfi_startproc",
    "stp x29, x30, [sp, #-160]!",
    ".cfi_def_cfa_offset 160",
    ".cfi_offset x29, -160",
    ".cfi_offset x30, -152",
    "mov x29, sp",
    ".cfi_def_cfa_register x29",
    // what others expect to find unchanged
    "stp x19, x20, [sp, #16]",
    ".cfi_offset x19, -144",
    ".cfi_offset x20, -136",
    "stp x21, x22, [sp, #32]",
    ".cfi_offset x21, -128",
    ".cfi_offset x22, -120",
    "stp x23, x24, [sp, #48]",
    ".cfi_offset x23, -112",
    ".cfi_offset x24, -104",
    "stp x25, x26, [sp, #64]",
    ".cfi_offset x25, -96",
    ".cfi_offset x26, -88",
    "stp x27, x28, [sp, #80]",
    ".cfi_offset x27, -80",
    ".cfi_offset x28, -72",
    "stp d8, d9, [sp, #96]",
    ".cfi_offset d8, -64",
    ".cfi_offset d9, -56",
    "stp d10, d11, [sp, #112]",
    ".cfi_offset d10, -48",
    ".cfi_offset d11, -40",
    "stp d12, d13, [sp, #128]",
    ".cfi_offset d12, -32",
    ".cfi_offset d13, -24",
    "stp d14, d15, [sp, #144]",
    ".cfi_offset d14, -16",
    ".cfi_offset d15, -8",
    "mov x9, sp",
    "adr x10, 3f",
    "stp x9, x10, [x2]",
    "mov x9, x0",
    "mov x0, x1",
    "blr x9",
    "mov w0, #0",
    "2:",
    "mov x29, sp",
    "ldp x19, x20, [sp, #16]",
    "ldp x21, x22, [sp, #32]",
    "ldp x23, x24, [sp, #48]",
    "ldp x25, x26, [sp, #64]",
    "ldp x27, x28, [sp, #80]",
    "ldp d8, d9, [sp, #96]",
    "ldp d10, d11, [sp, #112]",
    "ldp d12, d13, [sp, #128]",
    "ldp d14, d15, [sp, #144]",
    "ldp x29, x30, [sp], #160",
    ".cfi_remember_state",
    ".cfi_def_cfa sp, 0",
    "ret",
    // here somebody arrives from the middle of f, with the stack as it was
    "3:",
    ".cfi_restore_state",
    "mov w0, #1",
    "b 2b",
    ".cfi_endproc",
    ".size furl_call_with_disk, . - furl_call_with_disk",
);
/// Whoever was in the middle of something with the wide registers has left them full, and that would hold up all that comes after. The build for processors without AVX2 has none.
#[cfg(all(target_arch = "x86_64", target_feature = "avx2"))]
macro_rules! empty_wide_registers {
    () => {
        "vzeroupper"
    };
}
#[cfg(all(target_arch = "x86_64", not(target_feature = "avx2")))]
macro_rules! empty_wide_registers {
    () => {
        ""
    };
}
#[cfg(target_arch = "x86_64")]
core::arch::global_asm!(
    ".text",
    ".globl furl_call_with_disk",
    ".hidden furl_call_with_disk",
    ".type furl_call_with_disk, @function",
    ".p2align 4",
    "furl_call_with_disk:",
    ".cfi_startproc",
    "push rbp",
    ".cfi_def_cfa_offset 16",
    ".cfi_offset rbp, -16",
    "mov rbp, rsp",
    ".cfi_def_cfa_register rbp",
    // what others expect to find unchanged
    "push rbx",
    ".cfi_offset rbx, -24",
    "push r12",
    ".cfi_offset r12, -32",
    "push r13",
    ".cfi_offset r13, -40",
    "push r14",
    ".cfi_offset r14, -48",
    "push r15",
    ".cfi_offset r15, -56",
    "sub rsp, 8",
    "mov [rdx], rsp",
    "lea rax, [rip + 3f]",
    "mov [rdx + 8], rax",
    "mov rax, rdi",
    "mov rdi, rsi",
    "call rax",
    "xor eax, eax",
    "2:",
    "add rsp, 8",
    "pop r15",
    "pop r14",
    "pop r13",
    "pop r12",
    "pop rbx",
    "pop rbp",
    ".cfi_remember_state",
    ".cfi_def_cfa rsp, 8",
    "ret",
    // here somebody arrives from the middle of f, with the stack as it was
    "3:",
    ".cfi_restore_state",
    empty_wide_registers!(),
    "mov eax, 1",
    "jmp 2b",
    ".cfi_endproc",
    ".size furl_call_with_disk, . - furl_call_with_disk",
);
unsafe extern "C-unwind" {
    /// 0, or 1 if the disk has failed.
    fn furl_call_with_disk(f: unsafe extern "C-unwind" fn(*mut c_void), x: *mut c_void, back: *mut WayBack) -> u32;
}

/// Who has taken care of this signal before.
static BEFORE: OnceLock<sigaction> = OnceLock::new();

unsafe extern "C" fn on_signal(signal: c_int, info: *mut siginfo_t, context: *mut c_void) {
    let back = WAY_BACK.get();
    if !back.is_null() && (*info).si_code == BUS_ADRERR {
        let registers = &mut (*context.cast::<ucontext_t>()).uc_mcontext;
        #[cfg(target_arch = "x86_64")]
        {
            registers.gregs[libc::REG_RSP as usize] = (*back).stack as i64;
            registers.gregs[libc::REG_RIP as usize] = (*back).place as i64;
        }
        #[cfg(target_arch = "aarch64")]
        {
            registers.sp = (*back).stack as u64;
            registers.pc = (*back).place as u64;
        }
        return;
    }
    // it is nobody's here
    match BEFORE.get() {
        Some(x) if x.sa_sigaction != SIG_DFL && x.sa_sigaction != SIG_IGN => {
            let f: extern "C" fn(c_int, *mut siginfo_t, *mut c_void) = core::mem::transmute(x.sa_sigaction);
            f(signal, info, context);
        }
        // the same happens at once again, and ends the program
        _ => {
            let mut usual: sigaction = zeroed();
            usual.sa_sigaction = SIG_DFL;
            sigaction(SIGBUS, &usual, core::ptr::null_mut());
        }
    }
}
fn prepare() {
    BEFORE.get_or_init(|| unsafe {
        let mut ours: sigaction = zeroed();
        ours.sa_sigaction = on_signal as *const () as usize;
        ours.sa_flags = SA_SIGINFO | SA_ONSTACK;
        let mut before = MaybeUninit::<sigaction>::zeroed();
        sigaction(SIGBUS, &ours, before.as_mut_ptr());
        before.assume_init()
    });
}

/// Calls f(x). False if the disk has failed in there.
///
/// # Safety
/// See `with_disk()`.
pub unsafe fn call_with_disk(f: unsafe extern "C-unwind" fn(*mut c_void), x: *mut c_void) -> bool {
    /// Also when f() unwinds.
    struct Restore(*const WayBack);
    impl Drop for Restore {
        fn drop(&mut self) {
            WAY_BACK.set(self.0);
        }
    }
    prepare();
    let mut back = WayBack { stack: 0, place: 0 };
    let _restore = Restore(WAY_BACK.replace(&raw const back));
    furl_call_with_disk(f, x, &raw mut back) == 0
}

/// What such a failure looks like, for tests: a file that ends before the memory that stands for it.
#[cfg(test)]
pub fn let_disk_fail() {
    use libc::{MAP_SHARED, PROT_READ, SYS_memfd_create, close, mmap, munmap, syscall};
    unsafe {
        let file = syscall(SYS_memfd_create, c"furl".as_ptr(), 0) as c_int;
        let p = mmap(core::ptr::null_mut(), 4096, PROT_READ, MAP_SHARED, file, 0).cast::<u8>();
        close(file);
        core::hint::black_box(p.read_volatile());
        munmap(p.cast(), 4096);
    }
}
