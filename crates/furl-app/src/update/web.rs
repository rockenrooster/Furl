//! Gets files from the web, over HTTPS only, with the network code, certificates and proxy settings of Windows.
use std::ffi::c_void;
use std::sync::{Arc, Condvar, Mutex};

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
        (!self.good()).then(|| format!("GitHub does not answer (error {}).", self.status))
    }
}

pub trait Web: Send + Sync {
    /// Follows redirects. A good answer's body goes to `take` piece by piece, until that returns false; the answer then has an
    /// error. `Answer::body` stays empty.
    fn fetch(&self, url: &str, take: &mut dyn FnMut(&[u8]) -> bool) -> Answer;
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
        answer.error = "The server sent something unexpected.".into();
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
// WinHTTP lets other threads close a handle.
unsafe impl Send for Handle {}

/// WinHTTP's own errors have no text in the system's tables.
fn describe(e: &Error) -> String {
    // the lower half of what Windows makes of an error of its own
    match e.code().0 as u32 & 0xffff {
        ERROR_WINHTTP_TIMEOUT => "The server did not answer in time.".into(),
        ERROR_WINHTTP_NAME_NOT_RESOLVED | ERROR_WINHTTP_CANNOT_CONNECT => {
            "GitHub cannot be reached. Check the internet connection.".into()
        }
        ERROR_WINHTTP_CONNECTION_ERROR => "The connection was interrupted.".into(),
        ERROR_WINHTTP_SECURE_FAILURE => "There is no secure connection to the server.".into(),
        code => format!("The network does not work (error {code})."),
    }
}
const STOPPED: &str = "The download was stopped.";
const NO_ADDRESS: &str = "That is no address for updates.";

/// One async WinHTTP request's synchronization state.
enum Event {
    SendComplete,
    HeadersAvailable,
    ReadComplete(usize),
    Error(u32),
}
#[derive(Default)]
struct CallInner {
    stopped: bool,
    closed: bool,
    event: Option<Event>,
}
struct CallState {
    lock: Mutex<CallInner>,
    cv: Condvar,
}
impl CallState {
    fn new() -> Arc<Self> {
        Arc::new(Self { lock: Mutex::default(), cv: Condvar::new() })
    }
    fn wait(&self) -> Result<Event> {
        let mut inner = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if inner.stopped {
                return Err(Error::from_hresult(windows::core::HRESULT(0)));
            }
            if let Some(ev) = inner.event.take() {
                return Ok(ev);
            }
            inner = self.cv.wait(inner).unwrap_or_else(|e| e.into_inner());
        }
    }
    fn is_stopped(&self) -> bool {
        self.lock.lock().unwrap_or_else(|e| e.into_inner()).stopped
    }
    fn signal_stop(&self) {
        self.lock.lock().unwrap_or_else(|e| e.into_inner()).stopped = true;
        self.cv.notify_all();
    }
    fn wait_closed(&self) {
        let mut inner = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        while !inner.closed {
            inner = self.cv.wait(inner).unwrap_or_else(|e| e.into_inner());
        }
    }
}

unsafe extern "system" fn on_winhttp_status(
    _internet: *mut c_void, context: usize, status: u32, info: *mut c_void, info_len: u32,
) {
    if context == 0 {
        return;
    }
    let ptr = context as *const CallState;
    if status == WINHTTP_CALLBACK_STATUS_HANDLE_CLOSING {
        // Reclaim the Arc transferred into WINHTTP_OPTION_CONTEXT_VALUE once WinHTTP guarantees no more callbacks.
        let call = unsafe { Arc::from_raw(ptr) };
        call.lock.lock().unwrap_or_else(|e| e.into_inner()).closed = true;
        call.cv.notify_all();
        return;
    }
    let call = unsafe { &*ptr };
    let event = match status {
        WINHTTP_CALLBACK_STATUS_SENDREQUEST_COMPLETE => Some(Event::SendComplete),
        WINHTTP_CALLBACK_STATUS_HEADERS_AVAILABLE => Some(Event::HeadersAvailable),
        WINHTTP_CALLBACK_STATUS_READ_COMPLETE => Some(Event::ReadComplete(info_len as usize)),
        WINHTTP_CALLBACK_STATUS_REQUEST_ERROR if !info.is_null() && info_len as usize >= size_of::<WINHTTP_ASYNC_RESULT>() => {
            let res = unsafe { &*info.cast::<WINHTTP_ASYNC_RESULT>() };
            Some(Event::Error(res.dwError))
        }
        WINHTTP_CALLBACK_STATUS_REQUEST_ERROR => Some(Event::Error(ERROR_WINHTTP_CONNECTION_ERROR)),
        _ => None,
    };
    if let Some(event) = event {
        call.lock.lock().unwrap_or_else(|e| e.into_inner()).event = Some(event);
        call.cv.notify_all();
    }
}

#[derive(Default)]
struct Active {
    stopped: bool,
    calls: Vec<Arc<CallState>>,
}

/// Owns the async request handle and guarantees `WinHttpCloseHandle` + `HANDLE_CLOSING` complete before callers drop
/// their read buffer or context.
struct AsyncRequest<'a> {
    handle: *mut c_void,
    call: Arc<CallState>,
    active: &'a Mutex<Active>,
}
impl Drop for AsyncRequest<'_> {
    fn drop(&mut self) {
        {
            let mut active = self.active.lock().unwrap_or_else(|e| e.into_inner());
            active.calls.retain(|c| !Arc::ptr_eq(c, &self.call));
        }
        _ = unsafe { WinHttpCloseHandle(self.handle) };
        self.call.wait_closed();
    }
}

fn slice_component(at: *mut u16, length: u32, url: &[u16]) -> Option<&[u16]> {
    if length == 0 {
        return Some(&[]);
    }
    if at.is_null() {
        return None;
    }
    let diff = (at as usize).checked_sub(url.as_ptr() as usize)?;
    if diff % size_of::<u16>() != 0 {
        return None;
    }
    let start = diff / size_of::<u16>();
    let end = start.checked_add(length as usize)?;
    url.get(start..end)
}

pub struct WindowsWeb {
    /// How the program introduces itself.
    name: String,
    active: Mutex<Active>,
}
impl WindowsWeb {
    pub fn new(name: impl Into<String>) -> Self {
        Self { name: name.into(), active: Mutex::default() }
    }
    fn active(&self) -> std::sync::MutexGuard<'_, Active> {
        self.active.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn broken(&self, e: &Error) -> Answer {
        Answer::failed(if self.active().stopped { STOPPED.into() } else { describe(e) })
    }
    fn ask(&self, url: &[u16], take: &mut dyn FnMut(&[u8]) -> bool) -> Result<Answer> {
        // a length of 0 would mean "up to the next zero", wherever that may be
        if url.is_empty() {
            return Ok(Answer::failed(NO_ADDRESS));
        }
        let call = CallState::new();
        {
            let mut active = self.active();
            if active.stopped {
                return Ok(Answer::failed(STOPPED));
            }
            active.calls.push(call.clone());
        }
        unsafe {
            let mut parts = URL_COMPONENTS {
                dwStructSize: size_of::<URL_COMPONENTS>() as u32,
                dwHostNameLength: u32::MAX,
                dwUrlPathLength: u32::MAX,
                dwExtraInfoLength: u32::MAX,
                ..Default::default()
            };
            let cracked = WinHttpCrackUrl(url, 0, &mut parts);
            if cracked.is_err() || parts.nScheme != WINHTTP_INTERNET_SCHEME_HTTPS {
                self.active().calls.retain(|c| !Arc::ptr_eq(c, &call));
                return Ok(Answer::failed(NO_ADDRESS));
            }
            let Some(host_slice) = slice_component(parts.lpszHostName.0, parts.dwHostNameLength, url)
                .filter(|s| !s.is_empty())
            else {
                self.active().calls.retain(|c| !Arc::ptr_eq(c, &call));
                return Ok(Answer::failed(NO_ADDRESS));
            };
            let Some(path_slice) = slice_component(parts.lpszUrlPath.0, parts.dwUrlPathLength, url) else {
                self.active().calls.retain(|c| !Arc::ptr_eq(c, &call));
                return Ok(Answer::failed(NO_ADDRESS));
            };
            let Some(extra_slice) = slice_component(parts.lpszExtraInfo.0, parts.dwExtraInfoLength, url) else {
                self.active().calls.retain(|c| !Arc::ptr_eq(c, &call));
                return Ok(Answer::failed(NO_ADDRESS));
            };
            let Some(total) = path_slice.len().checked_add(extra_slice.len()) else {
                self.active().calls.retain(|c| !Arc::ptr_eq(c, &call));
                return Ok(Answer::failed(NO_ADDRESS));
            };
            let mut combined = Vec::with_capacity(total);
            combined.extend_from_slice(path_slice);
            combined.extend_from_slice(extra_slice);
            let host = HSTRING::from_wide(host_slice);
            let path = HSTRING::from_wide(&combined);

            // the error is that of the last call, so it has to be asked for before a handle is closed
            let some = |h: *mut c_void| if h.is_null() { Err(Error::from_thread()) } else { Ok(Handle(h)) };
            let name = HSTRING::from(&self.name);
            let none = PCWSTR::null();
            let session =
                WinHttpOpen(&name, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, none, none, WINHTTP_FLAG_ASYNC);
            let session = match some(session) {
                Ok(s) => s,
                Err(e) => {
                    self.active().calls.retain(|c| !Arc::ptr_eq(c, &call));
                    return Err(e);
                }
            };
            _ = WinHttpSetTimeouts(session.0, 15_000, 15_000, 30_000, 30_000);
            let connection = match some(WinHttpConnect(session.0, &host, parts.nPort, 0)) {
                Ok(c) => c,
                Err(e) => {
                    self.active().calls.retain(|c| !Arc::ptr_eq(c, &call));
                    return Err(e);
                }
            };
            // redirects are followed, but never from a secure address to one that is not
            let raw_request =
                WinHttpOpenRequest(connection.0, w!("GET"), &path, none, none, std::ptr::null(), WINHTTP_FLAG_SECURE);
            let request = match some(raw_request) {
                Ok(r) => r,
                Err(e) => {
                    self.active().calls.retain(|c| !Arc::ptr_eq(c, &call));
                    return Err(e);
                }
            };
            let prev = WinHttpSetStatusCallback(
                request.0,
                Some(on_winhttp_status),
                WINHTTP_CALLBACK_FLAG_SENDREQUEST_COMPLETE
                    | WINHTTP_CALLBACK_FLAG_HEADERS_AVAILABLE
                    | WINHTTP_CALLBACK_FLAG_READ_COMPLETE
                    | WINHTTP_CALLBACK_FLAG_REQUEST_ERROR
                    | WINHTTP_CALLBACK_STATUS_HANDLE_CLOSING,
                0,
            );
            if prev.map(|f| f as usize) == Some(usize::MAX) {
                self.active().calls.retain(|c| !Arc::ptr_eq(c, &call));
                return Err(Error::from_thread());
            }
            let ctx = Arc::into_raw(call.clone()) as usize;
            let ctx_bytes = ctx.to_ne_bytes();
            if let Err(e) = WinHttpSetOption(Some(request.0), WINHTTP_OPTION_CONTEXT_VALUE, Some(&ctx_bytes)) {
                drop(Arc::from_raw(ctx as *const CallState));
                self.active().calls.retain(|c| !Arc::ptr_eq(c, &call));
                return Err(e);
            }
            // Buffer must outlive `req`, whose Drop waits for HANDLE_CLOSING before returning.
            let mut buffer = vec![0u8; 128 << 10];
            let req = AsyncRequest { handle: request.0, call: call.clone(), active: &self.active };
            // Ownership of closing `request.0` now belongs to `req`.
            std::mem::forget(request);
            let result = Self::answer(req.handle, &call, &mut buffer, take);
            drop(req);
            result
        }
    }
    unsafe fn answer(
        request: *mut c_void, call: &CallState, buffer: &mut [u8], take: &mut dyn FnMut(&[u8]) -> bool,
    ) -> Result<Answer> {
        let winhttp_err = |code: u32| Error::from_hresult(windows::core::HRESULT::from_components(1, 7, code & 0xffff));
        unsafe {
            if call.is_stopped() {
                return Ok(Answer::failed(STOPPED));
            }
            WinHttpSendRequest(request, None, None, 0, 0, 0)?;
            match call.wait() {
                Ok(Event::SendComplete) => {}
                Ok(Event::Error(code)) => return Err(winhttp_err(code)),
                Ok(_) => return Err(winhttp_err(ERROR_WINHTTP_CONNECTION_ERROR)),
                Err(_) => return Ok(Answer::failed(STOPPED)),
            }
            if call.is_stopped() {
                return Ok(Answer::failed(STOPPED));
            }
            WinHttpReceiveResponse(request, std::ptr::null_mut())?;
            match call.wait() {
                Ok(Event::HeadersAvailable) => {}
                Ok(Event::Error(code)) => return Err(winhttp_err(code)),
                Ok(_) => return Err(winhttp_err(ERROR_WINHTTP_CONNECTION_ERROR)),
                Err(_) => return Ok(Answer::failed(STOPPED)),
            }
            let (mut status, mut size) = (0u32, 4);
            let what = WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER;
            let to = Some((&raw mut status).cast());
            WinHttpQueryHeaders(request, what, PCWSTR::null(), to, &mut size, std::ptr::null_mut())?;
            let answer = Answer { status, ..Default::default() };
            if !answer.good() {
                return Ok(answer);
            }
            loop {
                if call.is_stopped() {
                    return Ok(Answer::failed(STOPPED));
                }
                WinHttpReadData(request, buffer.as_mut_ptr().cast(), buffer.len() as u32, std::ptr::null_mut())?;
                let n = match call.wait() {
                    Ok(Event::ReadComplete(n)) => n.min(buffer.len()),
                    Ok(Event::Error(code)) => return Err(winhttp_err(code)),
                    Ok(_) => return Err(winhttp_err(ERROR_WINHTTP_CONNECTION_ERROR)),
                    Err(_) => return Ok(Answer::failed(STOPPED)),
                };
                if n == 0 {
                    return Ok(answer);
                }
                if !take(&buffer[..n]) {
                    return Ok(Answer::failed(STOPPED));
                }
            }
        }
    }
}
impl Web for WindowsWeb {
    fn fetch(&self, url: &str, take: &mut dyn FnMut(&[u8]) -> bool) -> Answer {
        let url: Vec<u16> = url.encode_utf16().collect();
        self.ask(&url, take).unwrap_or_else(|e| self.broken(&e))
    }
    fn stop(&self) {
        let calls = {
            let mut active = self.active();
            active.stopped = true;
            active.calls.clone()
        };
        for call in calls {
            call.signal_stop();
        }
    }
    fn resume(&self) {
        self.active().stopped = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_empty_and_non_https_urls() {
        let web = WindowsWeb::new("Furl/test");
        let empty = web.fetch("", &mut |_| true);
        assert_eq!(empty.error, NO_ADDRESS);
        let http = web.fetch("http://example.com/file", &mut |_| true);
        assert_eq!(http.error, NO_ADDRESS);
    }

    #[test]
    fn pre_stopped_fetch_returns_stopped() {
        let web = WindowsWeb::new("Furl/test");
        web.stop();
        let ans = web.fetch("https://example.com/file", &mut |_| true);
        assert_eq!(ans.error, STOPPED);
        web.resume();
    }

    #[test]
    fn slice_component_checks_bounds_and_null() {
        let url: Vec<u16> = "https://example.com/a?b=1".encode_utf16().collect();
        assert_eq!(slice_component(std::ptr::null_mut(), 0, &url), Some(&[][..]));
        assert_eq!(slice_component(std::ptr::null_mut(), 1, &url), None);
        assert_eq!(slice_component(url.as_ptr().cast_mut(), u32::MAX, &url), None);
    }
}
