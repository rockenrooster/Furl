//! What the engine needs of the operating system, apart from files, which are the business of `archive/io`. There is one of these for every
//! system, with the same functions in all of them, so that nothing above has to ask where it is running.
//!
//! - `memory`: big blocks, address space, and how much is left
//! - `threads`: sleeping until a number in memory changes, priorities, time
//! - `processors`: how many there are, which of them share a cache, and whether they are new enough
//! - `disk`: what comes of memory that stands for a file when the disk fails
//! - `library`: functions of libraries that are only loaded when somebody needs them
//! - `crypto`: random numbers and ciphers
//! - `letters`: old character sets, messages, and local time
#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
pub use linux::*;
#[cfg(windows)]
pub use windows::*;

/// The same for all of them.
#[cfg(test)]
mod tests {
    use core::sync::atomic::{AtomicU32, Ordering};

    use super::crypto::{Cbc, Ecb, Gcm, Sha256, random, stretch};
    use super::*;

    fn bytes(hex: &str) -> Vec<u8> {
        (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()).collect()
    }

    #[test]
    fn ciphers_as_the_standards_have_them() {
        let key = bytes("feffe9928665731c6d6a8f9467308308feffe9928665731c6d6a8f9467308308");
        let gcm = Gcm::new(&key.try_into().unwrap()).unwrap();
        let nonce: [u8; 12] = bytes("cafebabefacedbaddecaf888").try_into().unwrap();
        let context = bytes("feedfacedeadbeeffeedfacedeadbeefabaddad2");
        let text = bytes(
            "d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a721c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b39",
        );
        let coded = bytes(
            "522dc1f099567d07f47f37a32a84427d643a8cdcbfe5c0c97598a2bd2555d1aa8cb08e48590dbb3da7b08b1056828838c5f61e6393ba7a0abcc9f662",
        );
        let (mut out, mut tag) = (vec![0; text.len()], [0; 16]);
        gcm.seal(&nonce, &context, &text, &mut out, &mut tag).unwrap();
        assert_eq!((&out, &tag[..]), (&coded, &bytes("76fc6ece0f4e1768cddf8853bb2d551b")[..]));
        assert!(gcm.open(&nonce, &context, &coded, &mut out, &tag) && out == text);
        tag[0] ^= 1;
        assert!(!gcm.open(&nonce, &context, &coded, &mut out, &tag));

        let key = bytes("603deb1015ca71be2b73aef0857d77811f352c073b6108d72d9810a30914dff4");
        let cbc = Cbc::new(&key.try_into().unwrap()).unwrap();
        let mut vector = core::array::from_fn(|i| i as u8);
        let mut data = bytes("6bc1bee22e409f96e93d7e117393172aae2d8a571e03ac9c9eb76fac45af8e51");
        let (first, second) = data.split_at_mut(16);
        cbc.encrypt(&mut vector, first).unwrap();
        cbc.encrypt(&mut vector, second).unwrap();
        assert_eq!(data, bytes("f58c4c04d6e5f1ba779eabfb5f7bfbd69cfc4e967edb808d679f777bc6702c7d"));

        let key = bytes("603deb1015ca71be2b73aef0857d77811f352c073b6108d72d9810a30914dff4");
        let ecb = Ecb::new(&key.try_into().unwrap()).unwrap();
        let data = bytes("6bc1bee22e409f96e93d7e117393172aae2d8a571e03ac9c9eb76fac45af8e51");
        let mut blocks = data.as_chunks().0.to_vec();
        ecb.encrypt(&mut blocks).unwrap();
        assert_eq!(blocks.as_flattened(), bytes("f3eed1bdb5d2a03c064b5a7e3db181f8591ccb10d410ed26dc5ba74a31362870"));

        let mut key = [0; 32];
        stretch(b"password", b"salt", 1, &mut key).unwrap();
        assert_eq!(key[..], bytes("867f70cf1ade02cff3752599a3a53dc4af34c7a669815ae5d513554e1c8cf252"));
        stretch(b"password", b"salt", 4096, &mut key).unwrap();
        assert_eq!(key[..], bytes("d197b1b33db0143e018b12f3d1d1479e6cdebdcc97c5c0f87f6902e072f457b5"));
        let mut hash = Sha256::new().unwrap();
        hash.add(b"a").unwrap();
        hash.add(b"bc").unwrap();
        hash.finish(&mut key).unwrap();
        assert_eq!(key[..], bytes("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"));
        let (mut a, mut b) = ([0; 32], [0; 32]);
        random(&mut a).unwrap();
        random(&mut b).unwrap();
        assert!(a != b && a != [0; 32]);
    }

    #[test]
    fn memory_and_threads() {
        for bytes in [64 << 10, 9 << 20] {
            let (p, slice) = big_block(bytes, 4 << 20);
            assert!(!p.is_null());
            let all = unsafe { core::slice::from_raw_parts_mut(p, bytes) };
            assert!(all.iter().all(|x| *x == 0));
            all.fill(1);
            let step = if slice == 0 { bytes } else { slice };
            (0..bytes).step_by(step).for_each(|at| unsafe { give_back(p.add(at), step.min(bytes - at)) });
        }
        let p = reserve(1 << 20);
        unsafe {
            assert!(!p.is_null() && commit(p.add(65536), 65536));
            *p.add(65536 + 65535) = 1;
            give_back(p, 1 << 20);
        }
        assert!(available() != 0 && available() <= installed() && left_to_ask_for() != 0);

        let number = AtomicU32::new(0);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                while number.load(Ordering::Acquire) == 0 {
                    sleep_on(&number, 0);
                }
                number.store(2, Ordering::Release);
                wake_all(&number);
            });
            std::thread::sleep(std::time::Duration::from_millis(5));
            number.store(1, Ordering::Release);
            wake_all(&number);
            while number.load(Ordering::Acquire) != 2 {
                sleep_on(&number, 1);
            }
        });
        let clock = ThreadClock::new();
        let before = thread_time();
        let start = std::time::Instant::now();
        // On a busy PC others may have the processor for all of that time, so it is not over before this thread has done something as well.
        let mut turns = 0;
        while start.elapsed().as_millis() < 20 || turns < 200_000 {
            turns += 1;
        }
        let ran = (thread_time() - before) as f64 / clock.per_millisecond();
        // On a slow PC the turns alone take longer than 20 ms, in an emulator 67. But a thread never runs for longer than time has passed.
        let passed = start.elapsed().as_secs_f64() * 1e3;
        assert!((1.0..passed + 40.0).contains(&ran), "{ran} of {passed} ms");
    }

    #[test]
    fn letters_and_time() {
        assert_eq!(from_wide(&to_wide("ä€😀")), "ä€😀\0");
        assert_eq!(decoded(b"abc", old_code_pages()[1]).as_deref(), Some("abc"));
        assert_eq!(encoded("abc", old_code_pages()[0]).as_deref(), Some(&b"abc"[..]));
        assert_eq!(encoded("日本 ä ж", old_code_pages()[0]), None);
        let noon = 134_265_600_000_000_000; // a day in June of 2026
        assert_eq!(local_time(noon).and_then(from_local_time), Some(noon));
        assert!(local_time(noon).unwrap().abs_diff(noon) <= 14 * 3600 * 10_000_000);
        assert!(!message_of(2).is_empty());
    }
}
