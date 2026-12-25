//! Memory that stands for a file cannot be read or written any more when the disk fails. The system tells the program in a way that Rust knows
//! nothing of, see `call_with_disk()` in `system`.
use core::ffi::c_void;
use core::mem::{ManuallyDrop, MaybeUninit};

use super::system::call_with_disk;

pub struct DiskFailed;

/// Calls f() and tells when memory in it could not be read or written because the disk failed. What f() was in the
/// middle of is abandoned then, without dropping anything: nothing that others wait for may be in there.
pub fn with_disk<R>(f: impl FnOnce() -> R) -> Result<R, DiskFailed> {
    struct Call<F, R> {
        f: ManuallyDrop<F>,
        result: MaybeUninit<R>,
    }
    unsafe extern "C-unwind" fn call<F: FnOnce() -> R, R>(x: *mut c_void) {
        let x = &mut *x.cast::<Call<F, R>>();
        x.result.write(ManuallyDrop::take(&mut x.f)());
    }
    fn of<F: FnOnce() -> R, R>(_: &Call<F, R>) -> unsafe extern "C-unwind" fn(*mut c_void) {
        call::<F, R>
    }
    let mut x = Call { f: ManuallyDrop::new(f), result: MaybeUninit::uninit() };
    unsafe {
        let run = of(&x);
        if call_with_disk(run, (&raw mut x).cast()) { Ok(x.result.assume_init()) } else { Err(DiskFailed) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base::system::let_disk_fail;

    struct Noted<'a>(&'a mut bool);
    impl Drop for Noted<'_> {
        fn drop(&mut self) {
            *self.0 = true;
        }
    }

    #[test]
    fn a_failing_disk_is_told() {
        assert_eq!(with_disk(|| 7).ok(), Some(7));
        let text = String::from("kept");
        assert_eq!(with_disk(|| text.len()).ok(), Some(4));
        for depth in 0..3 {
            fn fail(depth: u32) -> f64 {
                if depth == 0 {
                    let_disk_fail();
                    return 1.0;
                }
                fail(depth - 1) * 2.0
            }
            let mut dropped = false;
            let kept = (1.5f64, 2.5f64, depth);
            let r = with_disk(|| {
                let _noted = Noted(&mut dropped);
                fail(depth)
            });
            assert!(r.is_err());
            assert_eq!(kept, (1.5, 2.5, depth));
        }
    }

    #[test]
    fn panics_go_through() {
        let r = std::panic::catch_unwind(|| {
            let _ = with_disk(|| std::panic::resume_unwind(Box::new(5)));
        });
        assert_eq!(*r.unwrap_err().downcast::<i32>().unwrap(), 5);
    }
}
