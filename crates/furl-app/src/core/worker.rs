//! Work in other threads whose results arrive in the thread of the window.
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::marker::PhantomData;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use furl_engine::StopToken;

use crate::ui::host::{Host, Post};

type Receiver = Rc<dyn Fn(Box<dyn Any>)>;
thread_local! {
    static WAITING: RefCell<HashMap<u64, Receiver>> = RefCell::default();
}
static LAST: AtomicU64 = AtomicU64::new(1);

/// Whoever waits for values from other threads. When this goes, nothing arrives any more.
pub struct Inbox<T>(u64, PhantomData<(*const (), fn(T))>);
impl<T: Send + 'static> Inbox<T> {
    pub fn new(take: impl Fn(T) + 'static) -> Self {
        let id = LAST.fetch_add(1, Ordering::Relaxed);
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
    /// `work` runs in another thread, `done` in this one with what came out, if anything did.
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
        let run = move || {
            let value = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&stop))).unwrap_or(None);
            sender.send(value);
        };
        if std::thread::Builder::new().name("furl worker".into()).spawn(run).is_err() {
            self.busy.set(false);
        }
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
