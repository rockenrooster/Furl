//! Gets files from the web, over HTTPS only, with the network code, certificates and proxy settings of Windows.
use std::ffi::c_void;
use std::sync::{Condvar, Mutex, MutexGuard};

use windows::Win32::Foundation::WIN32_ERROR;
use windows::Win32::Networking::WinHttp::*;
use windows::core::{Error, HSTRING, PCWSTR, Result, w};

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Answer {
    /// Of HTTP. 0: there was no answer, see `error`.
    pub status: u32,
    pub body: Vec<u8>,
    /// One sentence for people.
    pub error: String,
}
impl Answer {
    fn failed(error: impl Into<String>) -> Self {
        Self { error: error.into(), ..Default::default() }
    }
    pub fn good(&self) -> bool {
        (200..300).contains(&self.status)
    }
    /// What to say when that is not what it should be.
    pub fn trouble(&self) -> Option<String> {
        if !self.error.is_empty() {
            return Some(self.error.clone());
        }
        (!self.good()).then(|| t!("GitHub returned error {}.", self.status))
    }
}

pub trait Web: Send + Sync {
    /// Follows redirects. A good answer's body goes to `take` piece by piece, until that returns false; the answer then has an
    /// error. `Answer::body` stays empty.
    fn fetch(&self, url: &str, take: &mut dyn FnMut(&[u8]) -> bool) -> Answer;
    /// The address that this one leads to, without going there. None if it leads nowhere or if there is no telling.
    fn leads_to(&self, url: &str) -> Option<String>;
    /// From another thread: ends the request that is under way at once, and every later one, until `resume()`.
    fn stop(&self);
    fn resume(&self);
}
/// The whole body, if it is not larger than `most`.
pub fn get(web: &dyn Web, url: &str, most: usize) -> Answer {
    let (mut body, mut too_much) = (Vec::new(), false);
    let mut answer = web.fetch(url, &mut |data| {
        too_much = data.len() > most - body.len();
        if !too_much {
            body.extend_from_slice(data);
        }
        !too_much
    });
    if too_much {
        answer.error = t!("The server sent something unexpected.").into();
    }
    answer.body = body;
    answer
}

struct Handle(*mut c_void);
impl Drop for Handle {
    fn drop(&mut self) {
        _ = unsafe { WinHttpCloseHandle(self.0) };
    }
}

/// WinHTTP's own errors have no text in the system's tables.
fn describe(e: &Error) -> String {
    // the lower half of what Windows makes of an error of its own
    match e.code().0 as u32 & 0xffff {
        ERROR_WINHTTP_TIMEOUT => t!("The request timed out.").into(),
        ERROR_WINHTTP_NAME_NOT_RESOLVED | ERROR_WINHTTP_CANNOT_CONNECT => {
            t!("Couldn't reach GitHub. Check your internet connection.").into()
        }
        ERROR_WINHTTP_CONNECTION_ERROR => t!("The connection was interrupted.").into(),
        ERROR_WINHTTP_SECURE_FAILURE => t!("Furl couldn't connect to the server securely.").into(),
        code => t!("Network error {}.", code),
    }
}
const STOPPED: &str = "The download was stopped.";
const NO_ADDRESS: &str = "That is no address for updates.";

/// What there is to know about the request that is under way.
#[derive(Default)]
struct News {
    /// What the last call has led to: a number of bytes, or an error.
    came: Option<std::result::Result<u32, u32>>,
    /// Nothing more will be said about this request.
    closed: bool,
    /// Somebody does not want it any more, nor any other one.
    stopped: bool,
}
/// WinHTTP tells from threads of its own how things are. So whoever waits for a server can also be told to stop.
#[derive(Default)]
struct Line {
    news: Mutex<News>,
    more: Condvar,
}
impl Line {
    fn news(&self) -> MutexGuard<'_, News> {
        self.news.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn say(&self, what: impl FnOnce(&mut News)) {
        what(&mut self.news());
        self.more.notify_all();
    }
    fn wait_for<T>(&self, mut what: impl FnMut(&mut News) -> Option<T>) -> T {
        let mut news = self.news();
        loop {
            if let Some(x) = what(&mut news) {
                return x;
            }
            news = self.more.wait(news).unwrap_or_else(|e| e.into_inner());
        }
    }
    /// What a call of WinHTTP leads to in the end.
    fn after(&self, call: Result<()>) -> Result<u32> {
        call?;
        let stopped = Err(ERROR_WINHTTP_OPERATION_CANCELLED);
        let came = self.wait_for(|news| if news.stopped { Some(stopped) } else { news.came.take() });
        came.map_err(|code| WIN32_ERROR(code).into())
    }
    unsafe extern "system" fn hear(_: *mut c_void, line: usize, what: u32, about: *mut c_void, size: u32) {
        let Some(line) = (unsafe { (line as *const Line).as_ref() }) else { return };
        match what {
            WINHTTP_CALLBACK_STATUS_SENDREQUEST_COMPLETE | WINHTTP_CALLBACK_STATUS_HEADERS_AVAILABLE => {
                line.say(|news| news.came = Some(Ok(0)));
            }
            WINHTTP_CALLBACK_STATUS_READ_COMPLETE => line.say(|news| news.came = Some(Ok(size))),
            WINHTTP_CALLBACK_STATUS_REQUEST_ERROR => {
                let code = unsafe { (*about.cast::<WINHTTP_ASYNC_RESULT>()).dwError };
                line.say(|news| news.came = Some(Err(code)));
            }
            WINHTTP_CALLBACK_STATUS_HANDLE_CLOSING => line.say(|news| news.closed = true),
            _ => {}
        }
    }
}
/// Closed by whoever has made it and by nobody else, as another thread could do that in the middle of a call. When this is gone, WinHTTP has
/// finished with the request and with the memory that it was given.
struct Request<'a>(Option<Handle>, &'a Line);
impl Drop for Request<'_> {
    fn drop(&mut self) {
        drop(self.0.take());
        self.1.wait_for(|news| news.closed.then_some(()));
    }
}

/// What somebody wants of an address.
enum Want<'a> {
    /// What is there, piece by piece, until this returns false.
    Body(&'a mut dyn FnMut(&[u8]) -> bool),
    /// Only where it leads to. That becomes the body.
    Target,
}

pub struct WindowsWeb {
    /// How the program introduces itself.
    name: String,
    line: Line,
}
impl WindowsWeb {
    pub fn new(name: impl Into<String>) -> Self {
        Self { name: name.into(), line: Line::default() }
    }
    fn broken(&self, e: &Error) -> Answer {
        Answer::failed(if self.line.news().stopped { STOPPED.into() } else { describe(e) })
    }
    fn ask(&self, url: &str, want: Want) -> Result<Answer> {
        let url: &[u16] = &url.encode_utf16().collect::<Vec<u16>>();
        // a length of 0 would mean "up to the next zero", wherever that may be
        if url.is_empty() {
            return Ok(Answer::failed(NO_ADDRESS));
        }
        unsafe {
            let mut parts = URL_COMPONENTS {
                dwStructSize: size_of::<URL_COMPONENTS>() as u32,
                dwHostNameLength: u32::MAX,
                dwUrlPathLength: u32::MAX,
                dwExtraInfoLength: u32::MAX,
                ..Default::default()
            };
            if WinHttpCrackUrl(url, 0, &mut parts).is_err() || parts.nScheme != WINHTTP_INTERNET_SCHEME_HTTPS {
                return Ok(Answer::failed(NO_ADDRESS));
            }
            let text = |at: *mut u16, length: u32| std::slice::from_raw_parts(at, length as usize);
            let host = HSTRING::from_wide(text(parts.lpszHostName.0, parts.dwHostNameLength));
            // what follows the path comes right behind it
            let path = text(parts.lpszUrlPath.0, parts.dwUrlPathLength + parts.dwExtraInfoLength);
            let path = HSTRING::from_wide(path);

            // the error is that of the last call, so it has to be asked for before a handle is closed
            let some = |h: *mut c_void| if h.is_null() { Err(Error::from_thread()) } else { Ok(Handle(h)) };
            let name = HSTRING::from(&self.name);
            let none = PCWSTR::null();
            let session = WinHttpOpen(&name, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, none, none, WINHTTP_FLAG_ASYNC);
            let session = some(session)?;
            _ = WinHttpSetTimeouts(session.0, 15_000, 15_000, 30_000, 30_000);
            let connection = some(WinHttpConnect(session.0, &host, parts.nPort, 0))?;
            // redirects are followed, but never from a secure address to one that is not
            let verb = if matches!(want, Want::Target) { w!("HEAD") } else { w!("GET") };
            let request =
                WinHttpOpenRequest(connection.0, verb, &path, none, none, std::ptr::null(), WINHTTP_FLAG_SECURE);
            let handle = some(request)?;
            if matches!(want, Want::Target) {
                let stay = WINHTTP_DISABLE_REDIRECTS.to_ne_bytes();
                WinHttpSetOption(Some(request), WINHTTP_OPTION_DISABLE_FEATURE, Some(&stay))?;
            }
            let line = &raw const self.line as usize;
            WinHttpSetOption(Some(request), WINHTTP_OPTION_CONTEXT_VALUE, Some(&line.to_ne_bytes()))?;
            let events = WINHTTP_CALLBACK_STATUS_SENDREQUEST_COMPLETE
                | WINHTTP_CALLBACK_STATUS_HEADERS_AVAILABLE
                | WINHTTP_CALLBACK_STATUS_READ_COMPLETE
                | WINHTTP_CALLBACK_STATUS_REQUEST_ERROR
                | WINHTTP_CALLBACK_STATUS_HANDLE_CLOSING;
            let before = WinHttpSetStatusCallback(request, Some(Line::hear), events, 0);
            if before.is_some_and(|f| f as usize == usize::MAX) {
                return Err(Error::from_thread()); // nobody would ever hear anything
            }
            self.line.say(|news| (news.came, news.closed) = (None, false));
            let mut buffer = vec![0u8; 128 << 10]; // longer there than the request
            let _open = Request(Some(handle), &self.line);
            self.answer(request, &mut buffer, want)
        }
    }
    unsafe fn answer(&self, request: *mut c_void, buffer: &mut [u8], want: Want) -> Result<Answer> {
        unsafe {
            let (line, none) = (&self.line, std::ptr::null_mut());
            line.after(WinHttpSendRequest(request, None, None, 0, 0, &raw const *line as usize))?;
            line.after(WinHttpReceiveResponse(request, none))?;
            let (mut status, mut size) = (0u32, 4);
            let what = WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER;
            let to = Some((&raw mut status).cast());
            WinHttpQueryHeaders(request, what, PCWSTR::null(), to, &mut size, std::ptr::null_mut())?;
            let mut answer = Answer { status, ..Default::default() };
            let take = match want {
                Want::Body(take) => take,
                Want::Target => {
                    let mut target = [0u16; 1024];
                    let mut size = size_of_val(&target) as u32;
                    let to = Some(target.as_mut_ptr().cast());
                    let none = (PCWSTR::null(), std::ptr::null_mut());
                    WinHttpQueryHeaders(request, WINHTTP_QUERY_LOCATION, none.0, to, &mut size, none.1)?;
                    answer.body = String::from_utf16_lossy(&target[..size as usize / 2]).into_bytes();
                    return Ok(answer);
                }
            };
            if !answer.good() {
                return Ok(answer);
            }
            loop {
                let (to, room) = (buffer.as_mut_ptr().cast(), buffer.len() as u32);
                let n = line.after(WinHttpReadData(request, to, room, std::ptr::null_mut()))?;
                if n == 0 {
                    return Ok(answer);
                }
                if !take(&buffer[..n as usize]) {
                    return Ok(Answer::failed(STOPPED));
                }
            }
        }
    }
}
impl Web for WindowsWeb {
    fn fetch(&self, url: &str, take: &mut dyn FnMut(&[u8]) -> bool) -> Answer {
        self.ask(url, Want::Body(take)).unwrap_or_else(|e| self.broken(&e))
    }
    fn leads_to(&self, url: &str) -> Option<String> {
        let answer = self.ask(url, Want::Target).ok().filter(|a| (300..400).contains(&a.status))?;
        String::from_utf8(answer.body).ok()
    }
    fn stop(&self) {
        self.line.say(|news| news.stopped = true);
    }
    fn resume(&self) {
        self.line.say(|news| news.stopped = false);
    }
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::time::{Duration, Instant};

    use super::*;

    struct Over<'a>(&'a AtomicBool);
    impl Drop for Over<'_> {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
        }
    }
    /// How long threads had to wait for their turn so far, because the PC has a lot to do. This one only wants it for a moment, again and again, and everything beyond a tenth of a second is time that nobody here is to blame for.
    fn watch_the_pc(stuck: &AtomicU64, turns: &AtomicU64, over: &AtomicBool) {
        while !over.load(Ordering::Relaxed) {
            let asleep = Instant::now();
            std::thread::sleep(Duration::from_millis(10));
            let late = asleep.elapsed();
            if late > Duration::from_millis(100) {
                stuck.fetch_add(late.as_millis() as u64, Ordering::Relaxed);
            }
            turns.fetch_add(1, Ordering::Release);
        }
    }
    /// Somebody takes the call and never says a word. Whenever one gives up, that has to work at once, and nothing may be left over for
    /// the next request.
    #[test]
    fn a_server_that_says_nothing() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("https://{}/x", server.local_addr().unwrap());
        let web = WindowsWeb::new("Furl/test");
        let (stuck, turns, over) = (AtomicU64::new(0), AtomicU64::new(0), AtomicBool::new(false));
        std::thread::scope(|all| {
            all.spawn(|| watch_the_pc(&stuck, &turns, &over));
            // also if something is wrong, or nobody would ever hear of it
            let _over = Over(&over);
            for round in 0..60u64 {
                web.resume();
                let stuck_before = stuck.load(Ordering::Relaxed);
                let (answer, target, took) = std::thread::scope(|s| {
                    let asked = s.spawn(|| {
                        if round % 2 == 0 {
                            (Some(web.fetch(&url, &mut |_| true)), None)
                        } else {
                            (None, web.leads_to(&url))
                        }
                    });
                    std::thread::sleep(Duration::from_micros(round * round * 40));
                    let stopped = Instant::now();
                    web.stop();
                    let (answer, target) = asked.join().unwrap();
                    (answer, target, stopped.elapsed())
                });
                let answer = answer.unwrap_or_else(|| Answer::failed(STOPPED));
                assert_eq!((answer.status, &answer.error[..], target), (0, STOPPED, None), "round {round}");
                if took < Duration::from_secs(5) {
                    continue;
                }
                // it may still be stuck itself, and only then does it say for how long
                let turn = turns.load(Ordering::Acquire);
                while turns.load(Ordering::Acquire) == turn {
                    std::thread::sleep(Duration::from_millis(10));
                }
                // several threads wait for each other here, and each of them may have been stuck
                let stuck = Duration::from_millis(stuck.load(Ordering::Relaxed) - stuck_before);
                assert!(
                    took < Duration::from_secs(5) + 3 * stuck,
                    "round {round} took {took:?}, the PC was stuck for {stuck:?}"
                );
            }
        });
        // stopped before it begins, and an address where nobody is
        assert_eq!(web.fetch(&url, &mut |_| true).error, STOPPED);
        web.resume();
        drop(server);
        let answer = web.fetch(&url, &mut |_| true);
        assert!(answer.status == 0 && !answer.error.is_empty() && answer.error != STOPPED, "{answer:?}");
    }
}
