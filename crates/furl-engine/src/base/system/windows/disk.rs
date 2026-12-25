//! Memory that stands for a file raises an exception of Windows when the disk fails. This is what a C compiler makes of
//!
//! ```c
//! __try { f(x); return 0; }
//! __except (GetExceptionCode() == EXCEPTION_IN_PAGE_ERROR) { return 1; }
//! ```
use core::ffi::c_void;

core::arch::global_asm!(
    ".text",
    ".def furl_call_with_disk",
    ".scl 2",
    ".type 32",
    ".endef",
    ".globl furl_call_with_disk",
    ".p2align 4",
    "furl_call_with_disk:",
    ".seh_proc furl_call_with_disk",
    ".seh_handler __C_specific_handler, @unwind, @except",
    "push rbp",
    ".seh_pushreg rbp",
    "sub rsp, 32",
    ".seh_stackalloc 32",
    ".seh_endprologue",
    "mov rax, rcx",
    "mov rcx, rdx",
    ".Lfurl_disk_begin:",
    "call rax",
    "nop",
    ".Lfurl_disk_end:",
    "xor eax, eax",
    ".Lfurl_disk_return:",
    "add rsp, 32",
    "pop rbp",
    "ret",
    ".Lfurl_disk_failed:",
    "mov eax, 1",
    "jmp .Lfurl_disk_return",
    ".seh_handlerdata",
    ".long 1",
    ".long .Lfurl_disk_begin@IMGREL",
    ".long .Lfurl_disk_end@IMGREL",
    ".long .Lfurl_disk_filter@IMGREL",
    ".long .Lfurl_disk_failed@IMGREL",
    ".text",
    ".seh_endproc",
    // the filter: EXCEPTION_POINTERS* in rcx, and the code is the first thing in the record
    ".p2align 4",
    ".Lfurl_disk_filter:",
    "mov rax, qword ptr [rcx]",
    "xor ecx, ecx",
    "cmp dword ptr [rax], 0xC0000006",
    "sete cl",
    "mov eax, ecx",
    "ret",
);
unsafe extern "C-unwind" {
    /// 0, or 1 if the disk has failed.
    fn furl_call_with_disk(f: unsafe extern "C-unwind" fn(*mut c_void), x: *mut c_void) -> u32;
}
/// Calls f(x). False if the disk has failed in there.
///
/// # Safety
/// See `with_disk()`.
pub unsafe fn call_with_disk(f: unsafe extern "C-unwind" fn(*mut c_void), x: *mut c_void) -> bool {
    furl_call_with_disk(f, x) == 0
}

/// What such a failure looks like, for tests.
#[cfg(test)]
pub fn let_disk_fail() {
    use windows_sys::Win32::System::Diagnostics::Debug::RaiseException;
    unsafe { RaiseException(0xC000_0006, 0, 0, core::ptr::null()) };
}
