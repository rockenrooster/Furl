//! Work in other threads whose results arrive in the thread of the window.
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::marker::PhantomData;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};

use furl_engine::base::pool::attempt;
use furl_engine::{Result, StopToken};

use crate::ui::host::{Host, Post};

type Receiver = Rc<dyn Fn(Box<dyn Any>)>;
thread_local! {
    static WAITING: RefCell<HashMap<u64, Receiver>> = RefCell::default();
    static LAST: Cell<u64> = const { Cell::new(0) };
}

/// Whoever waits for values from other threads. When this goes, nothing arrives any more.
pub struct Inbox<T>(u64, PhantomData<fn(T)>);
impl<T: Send + 'static> Inbox<T> {
    pub fn new(take: impl Fn(T) + 'static) -> Self {
        LAST.set(LAST.get() + 1);
        let id = LAST.get();
        let take = Rc::new(move |value: Box<dyn Any>| {
            if let Ok(value) = value.downcast() {
                take(*value);
            }
        });
        WAITING.with_borrow_mut(|w| w.insert(id, take));
        Self(id, PhantomData)
    }
    pub fn sender(&self, host: &dyn Host) -> Sender<T> {
        Sender { post: host.post(), id: self.0, kind: PhantomData }
    }
}
impl<T> Drop for Inbox<T> {
    fn drop(&mut self) {
        // what it held may have inboxes of its own
        let gone = WAITING.try_with(|w| w.borrow_mut().remove(&self.0));
        drop(gone);
    }
}
/// For the other threads.
pub struct Sender<T> {
    post: Post,
    id: u64,
    kind: PhantomData<fn(T)>,
}
impl<T> Clone for Sender<T> {
    fn clone(&self) -> Self {
        Self { post: self.post.clone(), id: self.id, kind: PhantomData }
    }
}
impl<T: Send + 'static> Sender<T> {
    pub fn send(&self, value: T) {
        let id = self.id;
        (self.post)(Box::new(move || {
            let take = WAITING.with_borrow(|w| w.get(&id).cloned());
            if let Some(take) = take {
                take(Box::new(value));
            }
        }));
    }
}

/// For everything that somebody waits for: a mistake in it is an error like any other. Otherwise the thread would be gone without a
/// word, and the window would wait for ever. The engine catches its own mistakes; this is about ours around it.
pub fn or_error<T>(work: impl FnOnce() -> Result<T>) -> Result<T> {
    attempt(|| Ok(work()?)).map_err(|e| e.into_error(Path::new("")))
}

/// In another thread, or in this one if there is no memory for another: a window that does not answer for a moment is better than one
/// that waits for ever.
pub fn elsewhere(
    work: impl FnOnce() + Send + 'static, start: impl FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<()>,
) {
    let work = Arc::new(Mutex::new(Some(work)));
    let take = |work: &Mutex<Option<_>>| work.lock().unwrap_or_else(PoisonError::into_inner).take();
    let theirs = work.clone();
    let started = start(Box::new(move || {
        if let Some(work) = take(&theirs) {
            work();
        }
    }));
    if started.is_err()
        && let Some(work) = take(&work)
    {
        work();
    }
}

/// Only cares about the newest request: a new one asks the running one to stop, whose result does not count any more, and
/// never keeps the caller waiting.
#[derive(Default)]
pub struct LatestWorker {
    /// For the result of the newest one.
    inbox: RefCell<Option<Box<dyn Any>>>,
    stop: RefCell<StopToken>,
    busy: Rc<Cell<bool>>,
}
impl LatestWorker {
    /// `work` runs in another thread, `done` in this one with what came out, if anything did. Nothing comes out of a mistake:
    /// whoever has to tell people about it uses `or_error()`.
    pub fn run<T: Send + 'static>(
        &self, host: &dyn Host, work: impl FnOnce(&StopToken) -> Option<T> + Send + 'static, done: impl Fn(T) + 'static,
    ) {
        self.cancel();
        let stop = StopToken::new();
        *self.stop.borrow_mut() = stop.clone();
        let busy = self.busy.clone();
        let inbox = Inbox::new(move |value: Option<T>| {
            busy.set(false);
            if let Some(value) = value {
                done(value);
            }
        });
        let sender = inbox.sender(host);
        *self.inbox.borrow_mut() = Some(Box::new(inbox));
        self.busy.set(true);
        let run = move || sender.send(catch_unwind(AssertUnwindSafe(|| work(&stop))).unwrap_or(None));
        elsewhere(run, |run| std::thread::Builder::new().name("furl worker".into()).spawn(run).map(drop));
    }
    pub fn cancel(&self) {
        self.stop.borrow().stop();
        drop(self.inbox.take());
        self.busy.set(false);
    }
    pub fn busy(&self) -> bool {
        self.busy.get()
    }
}
impl Drop for LatestWorker {
    fn drop(&mut self) {
        self.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    #[test]
    fn work_is_done_even_without_another_thread() {
        let here = std::thread::current().id();
        let (say, told) = channel();
        let tell = say.clone();
        elsewhere(
            move || tell.send(std::thread::current().id()).unwrap(),
            |_| Err(std::io::ErrorKind::OutOfMemory.into()),
        );
        assert_eq!(told.recv().unwrap(), here);
        elsewhere(
            move || say.send(std::thread::current().id()).unwrap(),
            |run| std::thread::Builder::new().spawn(run).map(drop),
        );
        assert_ne!(told.recv().unwrap(), here);
        assert!(told.recv().is_err(), "only once");
    }
}
