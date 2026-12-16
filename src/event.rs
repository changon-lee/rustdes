//! Events, processes, and the futures that wait for them.

use std::any::Any;
use std::fmt;
use std::future::Future;
use std::marker::PhantomData;
use std::pin::Pin;
use std::task::{Context, Poll};

use crate::engine::{Eng, EvState, Inner};
use crate::error::{Error, Interrupt, ProcessId};

pub(crate) mod sealed {
    pub trait Sealed {}
}

/// Something a process can wait for: an event, timeout, process, condition,
/// request, put or get. Await it directly (`(&ev).await` or `ev.await`), or
/// combine several with `Sim::any_of` and `Sim::all_of`.
pub trait Waitable: sealed::Sealed {
    /// What a successful wait produces.
    type Output;
    #[doc(hidden)]
    fn engine(&self) -> &Inner;
    #[doc(hidden)]
    fn slot(&self) -> u32;
    /// Read the value of a processed, successful event.
    #[doc(hidden)]
    fn output(&self) -> Self::Output;
    /// Whether it is an operation that settled at once, with no event:
    /// awaiting it returns its output without a wait.
    #[doc(hidden)]
    #[inline(always)]
    fn settled(&self) -> bool {
        false
    }
}

impl<W: Waitable + ?Sized> sealed::Sealed for &W {}

impl<W: Waitable + ?Sized> Waitable for &W {
    type Output = W::Output;
    #[inline]
    fn engine(&self) -> &Inner {
        (**self).engine()
    }
    #[inline]
    fn slot(&self) -> u32 {
        (**self).slot()
    }
    #[inline]
    fn output(&self) -> W::Output {
        (**self).output()
    }
    #[inline(always)]
    fn settled(&self) -> bool {
        (**self).settled()
    }
}

/// The future of awaiting a `Waitable`. It resolves when the event is
/// processed, or with `Err(Error::Interrupted)` when the process is interrupted.
#[must_use = "futures do nothing unless awaited"]
pub struct Wait<W> {
    w: W,
    registered: bool,
}

impl<W> Wait<W> {
    pub(crate) fn new(w: W) -> Self {
        Wait { w, registered: false }
    }
}

impl<W: Waitable + Unpin> Future for Wait<W> {
    type Output = Result<W::Output, Error>;

    #[inline(always)]
    fn poll(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = &mut *self;
        if !this.registered && this.w.settled() {
            return Poll::Ready(Ok(this.w.output()));
        }
        let inner = this.w.engine();
        if !this.registered {
            this.registered = true;
            if !inner.wait_on(this.w.slot()) {
                return Poll::Pending;
            }
        } else if let Some(i) = inner.take_interrupt() {
            return Poll::Ready(Err(Error::Interrupted(i)));
        }
        Poll::Ready(inner.outcome(this.w.slot()).map(|()| this.w.output()))
    }
}

/// Implement `IntoFuture` for a waitable type and for references to it.
macro_rules! into_future {
    (impl[$($g:tt)*] $ty:ty $(where $($b:tt)*)?) => {
        impl<$($g)*> ::std::future::IntoFuture for $ty $(where $($b)*)? {
            type Output = Result<<$ty as $crate::Waitable>::Output, $crate::Error>;
            type IntoFuture = $crate::event::Wait<$ty>;
            fn into_future(self) -> Self::IntoFuture {
                $crate::event::Wait::new(self)
            }
        }
        impl<'a, $($g)*> ::std::future::IntoFuture for &'a $ty $(where $($b)*)? {
            type Output = Result<<$ty as $crate::Waitable>::Output, $crate::Error>;
            type IntoFuture = $crate::event::Wait<&'a $ty>;
            fn into_future(self) -> Self::IntoFuture {
                $crate::event::Wait::new(self)
            }
        }
    };
}
pub(crate) use into_future;

/// Lifecycle queries shared by every event-like handle.
macro_rules! lifecycle {
    ($($eng:ident).+ ; $ev:ident) => {
        /// Whether it has been triggered (it has an outcome, maybe not yet processed).
        pub fn triggered(&self) -> bool {
            matches!(self.$($eng).+.state(self.$ev), $crate::engine::EvState::Triggered | $crate::engine::EvState::Processed)
        }

        /// Whether it has been processed (its waiters were woken).
        pub fn processed(&self) -> bool {
            self.$($eng).+.state(self.$ev) == $crate::engine::EvState::Processed
        }
    };
}
pub(crate) use lifecycle;

/// `lifecycle!` for an operation's handle, whose `ev` cell may say it
/// settled at once (at queue position `pos`).
macro_rules! op_lifecycle {
    ($($eng:ident).+) => {
        /// Whether it has been triggered (it has an outcome, maybe not yet processed).
        pub fn triggered(&self) -> bool {
            let ev = self.ev.get();
            ev == $crate::engine::SETTLED
                || matches!(self.$($eng).+.state(ev), $crate::engine::EvState::Triggered | $crate::engine::EvState::Processed)
        }

        /// Whether it has been processed (its waiters were woken).
        pub fn processed(&self) -> bool {
            let ev = self.ev.get();
            if ev == $crate::engine::SETTLED {
                self.$($eng).+.settled_processed(self.pos)
            } else {
                self.$($eng).+.state(ev) == $crate::engine::EvState::Processed
            }
        }
    };
}
pub(crate) use op_lifecycle;

// --- Event --------------------------------------------------------------------

/// An event that succeeds with a `T` or fails. Make one with `Sim::event` and
/// trigger it with `succeed` or `fail`; `Sim::timeout` makes one that succeeds
/// by itself later. Clones are handles to the same event.
pub struct Event<T> {
    pub(crate) inner: Eng,
    pub(crate) ev: u32,
    pub(crate) _t: PhantomData<fn() -> T>,
}

impl<T: 'static> Event<T> {
    /// Trigger the event with `value`. It is processed at the current time,
    /// after the entries already queued for it.
    ///
    /// # Panics
    /// If the event was already triggered.
    #[inline(always)]
    pub fn succeed(&self, value: T) {
        assert!(self.inner.state(self.ev) == EvState::Pending, "dse: the event was already triggered");
        self.inner.succeed(self.ev, value);
    }

    /// Trigger the event as failed with `error`. Waiters get `Err(Error::Failed)`.
    /// If nothing waits for it when it is processed, `run` panics, unless it
    /// was defused.
    ///
    /// # Panics
    /// If the event was already triggered.
    pub fn fail<E: Any + fmt::Debug>(&self, error: E) {
        assert!(self.inner.state(self.ev) == EvState::Pending, "dse: the event was already triggered");
        self.inner.fail(self.ev, Error::failed(error));
    }

    /// Let this event fail with nothing waiting for it, without a panic.
    pub fn defuse(&self) {
        self.inner.st().ev(self.ev).defused = true;
    }

    /// The outcome once triggered.
    pub fn value(&self) -> Option<Result<T, Error>>
    where
        T: Clone,
    {
        self.triggered().then(|| self.inner.outcome(self.ev).map(|()| Waitable::output(self)))
    }

    lifecycle!(inner; ev);
}

impl<T> Clone for Event<T> {
    #[inline]
    fn clone(&self) -> Self {
        self.inner.retain(self.ev);
        Event { inner: self.inner, ev: self.ev, _t: PhantomData }
    }
}

impl<T> Drop for Event<T> {
    #[inline(always)]
    fn drop(&mut self) {
        self.inner.drop_handle(self.ev);
    }
}

impl<T> sealed::Sealed for Event<T> {}

impl<T: Clone + 'static> Waitable for Event<T> {
    type Output = T;
    #[inline]
    fn engine(&self) -> &Inner {
        &self.inner
    }
    #[inline]
    fn slot(&self) -> u32 {
        self.ev
    }
    #[inline]
    fn output(&self) -> T {
        unsafe { self.inner.st().ev(self.ev).value.get::<T>() }.clone()
    }
}

into_future!(impl[T: Clone + 'static] Event<T>);

// --- Process ------------------------------------------------------------------

/// A running process. As a waitable, it succeeds with the value its future
/// returned in `Ok`, or fails with the `Error` it returned. Clones are handles
/// to the same process.
pub struct Process<T> {
    pub(crate) inner: Eng,
    pub(crate) ev: u32,
    pub(crate) id: ProcessId,
    pub(crate) _t: PhantomData<fn() -> T>,
}

impl<T: 'static> Process<T> {
    pub fn id(&self) -> ProcessId {
        self.id
    }

    /// True until its future returns.
    pub fn is_alive(&self) -> bool {
        self.inner.state(self.ev) == EvState::Pending
    }

    /// Interrupt the process at the current time, with no cause. What it
    /// waits for is cancelled, and that wait returns `Err(Interrupt)`. A process
    /// interrupted before it first ran fails without running.
    ///
    /// # Panics
    /// If the process has finished, or is the one calling.
    pub fn interrupt(&self) {
        self.inner.interrupt_process(self.ev, Interrupt::new());
    }

    /// `interrupt` with a cause, readable through `Interrupt::cause`.
    pub fn interrupt_with<C: Any + fmt::Debug>(&self, cause: C) {
        self.inner.interrupt_process(self.ev, Interrupt::with(cause));
    }

    /// The outcome once the process has finished.
    pub fn value(&self) -> Option<Result<T, Error>>
    where
        T: Clone,
    {
        self.triggered().then(|| self.inner.outcome(self.ev).map(|()| Waitable::output(self)))
    }

    lifecycle!(inner; ev);
}

impl<T> Clone for Process<T> {
    fn clone(&self) -> Self {
        self.inner.retain(self.ev);
        Process { inner: self.inner, ev: self.ev, id: self.id, _t: PhantomData }
    }
}

impl<T> Drop for Process<T> {
    #[inline]
    fn drop(&mut self) {
        self.inner.drop_handle(self.ev);
    }
}

impl<T> sealed::Sealed for Process<T> {}

impl<T: Clone + 'static> Waitable for Process<T> {
    type Output = T;
    #[inline]
    fn engine(&self) -> &Inner {
        &self.inner
    }
    #[inline]
    fn slot(&self) -> u32 {
        self.ev
    }
    #[inline]
    fn output(&self) -> T {
        unsafe { self.inner.st().ev(self.ev).value.get::<T>() }.clone()
    }
}

into_future!(impl[T: Clone + 'static] Process<T>);

// --- Sleep --------------------------------------------------------------------

/// The future of `Sim::wait`: no event, nothing allocated.
#[must_use = "futures do nothing unless awaited"]
pub struct Sleep<'a> {
    pub(crate) inner: &'a Inner,
    pub(crate) delay: f64,
    pub(crate) registered: bool,
}

impl Future for Sleep<'_> {
    type Output = Result<(), Interrupt>;

    #[inline(always)]
    fn poll(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Self::Output> {
        if !self.registered {
            self.registered = true;
            self.inner.sleep(self.delay);
            return Poll::Pending;
        }
        match self.inner.take_interrupt() {
            Some(i) => Poll::Ready(Err(i)),
            None => Poll::Ready(Ok(())),
        }
    }
}
