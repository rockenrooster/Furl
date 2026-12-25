//! The processors this program may use, and which of them share a last-level cache.
use std::sync::OnceLock;

use windows_sys::Win32::System::Kernel::PROCESSOR_NUMBER;
use windows_sys::Win32::System::SystemInformation::{
    CacheInstruction, GROUP_AFFINITY, GetLogicalProcessorInformationEx, GetSystemInfo, RelationCache, SYSTEM_INFO,
    SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
};
use windows_sys::Win32::System::Threading::{
    ALL_PROCESSOR_GROUPS, GetActiveProcessorCount, GetCurrentProcess, GetCurrentProcessorNumberEx, GetCurrentThread,
    GetProcessAffinityMask, GetProcessGroupAffinity, SetThreadGroupAffinity,
};

#[derive(Clone, Copy, Debug)]
pub struct CacheGroup {
    /// Windows processor group
    pub group: u16,
    /// logical processors in it
    pub mask: u64,
    pub threads: u32,
    /// size of the cache
    pub bytes: usize,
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

/// One entry per last-level cache, at least one. Processors outside of any L3 are left out.
pub fn cache_groups() -> &'static [CacheGroup] {
    static GROUPS: OnceLock<Vec<CacheGroup>> = OnceLock::new();
    GROUPS.get_or_init(|| unsafe {
        let mut out = Vec::new();
        let limited = limit();
        let (mut count, mut own) = (1u16, 0u16);
        let has_own = limited != 0 && GetProcessGroupAffinity(GetCurrentProcess(), &mut count, &mut own) != 0;
        let mut size = 0;
        GetLogicalProcessorInformationEx(RelationCache, core::ptr::null_mut(), &mut size);
        let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
        let base = buffer.as_mut_ptr().cast::<u8>();
        if size != 0 && GetLogicalProcessorInformationEx(RelationCache, base.cast(), &mut size) != 0 {
            let mut at = 0u32;
            while at < size {
                if size - at < (size_of::<u32>() * 2) as u32 {
                    break;
                }
                let i = &*base.add(at as usize).cast::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>();
                if i.Size < (size_of::<u32>() * 2) as u32 || at.checked_add(i.Size).is_none_or(|next| next > size) {
                    break;
                }
                at += i.Size;
                let c = &i.Anonymous.Cache;
                if c.Level != 3 || c.Type == CacheInstruction {
                    continue;
                }
                let g = c.Anonymous.GroupMask;
                let mask = match limited {
                    0 => g.Mask as u64,
                    _ if !has_own || g.Group == own => g.Mask as u64 & limited,
                    _ => 0,
                };
                if mask != 0 {
                    out.push(CacheGroup {
                        group: g.Group,
                        mask,
                        threads: mask.count_ones(),
                        bytes: c.CacheSize as usize,
                    });
                }
            }
        }
        if out.is_empty() {
            let mut s: SYSTEM_INFO = core::mem::zeroed();
            GetSystemInfo(&mut s);
            out.push(CacheGroup {
                group: own,
                mask: if limited != 0 { limited } else { s.dwActiveProcessorMask as u64 },
                threads: processor_count(),
                bytes: 8 << 20,
            });
        }
        out
    })
}

/// Which of the caches the calling thread is using at the moment.
pub fn cache_here() -> usize {
    let mut here = PROCESSOR_NUMBER::default();
    unsafe { GetCurrentProcessorNumberEx(&mut here) };
    cache_groups().iter().position(|g| g.group == here.Group && g.mask >> here.Number & 1 != 0).unwrap_or(0)
}

/// Keeps the calling thread on the processors of a group while it lives.
pub struct StayNear {
    old: Option<GROUP_AFFINITY>,
}
impl StayNear {
    pub fn to(g: &CacheGroup) -> Self {
        let want = GROUP_AFFINITY { Mask: g.mask as usize, Group: g.group, Reserved: [0; 3] };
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
