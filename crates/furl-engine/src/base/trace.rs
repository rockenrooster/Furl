//! Developer aid: records what every thread does. Compiled in only with the feature `trace`; writes to the file
//! named by the environment variable FURL_TRACE when `write()` is called.

/// `let _span = span("sort");` marks what this thread does until the value goes away.
#[cfg(not(feature = "trace"))]
#[inline(always)]
pub fn span(_name: &'static str) -> Span {
    Span
}
#[cfg(not(feature = "trace"))]
#[must_use]
pub struct Span;
#[cfg(not(feature = "trace"))]
#[inline(always)]
pub fn allocated(_bytes: usize, _fresh: bool) {}
#[cfg(not(feature = "trace"))]
#[inline(always)]
pub fn write() {}

#[cfg(feature = "trace")]
pub use on::{Span, allocated, span, write};

#[cfg(feature = "trace")]
mod on {
    use core::arch::x86_64::_rdtsc;
    use core::cell::Cell;
    use std::collections::BTreeMap;
    use std::fmt::Write;
    use std::sync::Mutex;
    use std::time::Instant;

    use windows_sys::Win32::System::Threading::GetCurrentThread;
    use windows_sys::Win32::System::WindowsProgramming::QueryThreadCycleTime;

    struct Event {
        name: &'static str,
        thread: usize,
        start: Instant,
        end: Instant,
        cycles: u64,
    }
    #[derive(Default)]
    struct Memory {
        fresh: usize,
        reused: usize,
        count: usize,
    }
    struct Log {
        zero: Instant,
        zero_cycles: u64,
        events: Vec<Event>,
        threads: usize,
        memory: BTreeMap<&'static str, Memory>,
    }
    static LOG: Mutex<Option<Log>> = Mutex::new(None);
    thread_local! {
        static THREAD: Cell<usize> = const { Cell::new(usize::MAX) };
        static SPAN: Cell<&'static str> = const { Cell::new("-") };
    }

    fn with_log<R>(f: impl FnOnce(&mut Log) -> R) -> R {
        let mut log = LOG.lock().unwrap_or_else(|e| e.into_inner());
        f(log.get_or_insert_with(|| Log {
            zero: Instant::now(),
            zero_cycles: unsafe { _rdtsc() },
            events: Vec::new(),
            threads: 0,
            memory: BTreeMap::new(),
        }))
    }
    fn cycles_so_far() -> u64 {
        let mut n = 0;
        unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut n) };
        n
    }

    #[must_use]
    pub struct Span {
        name: &'static str,
        outer: &'static str,
        start: Instant,
        cycles: u64, // that the thread has really been running
    }
    pub fn span(name: &'static str) -> Span {
        with_log(|_| ());
        Span { name, outer: SPAN.replace(name), start: Instant::now(), cycles: cycles_so_far() }
    }
    impl Drop for Span {
        fn drop(&mut self) {
            SPAN.set(self.outer);
            let end = Instant::now();
            let cycles = cycles_so_far() - self.cycles;
            with_log(|log| {
                if THREAD.get() == usize::MAX {
                    THREAD.set(log.threads);
                    log.threads += 1;
                }
                log.events.push(Event { name: self.name, thread: THREAD.get(), start: self.start, end, cycles });
            });
        }
    }

    /// Counts memory fetched from the system or from the recycler for the innermost span of the thread.
    pub fn allocated(bytes: usize, fresh: bool) {
        with_log(|log| {
            let m = log.memory.entry(SPAN.get()).or_default();
            *if fresh { &mut m.fresh } else { &mut m.reused } += bytes;
            m.count += 1;
        });
    }

    pub fn write() {
        let Some(path) = std::env::var_os("FURL_TRACE") else { return };
        with_log(|log| {
            let ms = |t: Instant| t.duration_since(log.zero).as_secs_f64() * 1e3;
            let elapsed = ms(Instant::now());
            let cycles = unsafe { _rdtsc() }.saturating_sub(log.zero_cycles) as f64;
            let per_ms = if elapsed > 0.0 { cycles / elapsed } else { 1.0 };
            let mut out = String::new();
            for e in &log.events {
                let _ = writeln!(
                    out,
                    "{}\t{}\t{:.3}\t{:.3}\t{:.3}",
                    e.name,
                    e.thread,
                    ms(e.start),
                    ms(e.end),
                    e.cycles as f64 / per_ms
                );
            }
            let _ = std::fs::write(&path, out);
            let mut out = String::new();
            for (name, m) in &log.memory {
                let _ = writeln!(
                    out,
                    "{name:<16} {:5} blocks, {:8.1} MB fresh, {:8.1} MB reused",
                    m.count,
                    m.fresh as f64 / 1e6,
                    m.reused as f64 / 1e6
                );
            }
            let mut memory = path.clone();
            memory.push(".mem");
            let _ = std::fs::write(memory, out);
        });
    }
}
