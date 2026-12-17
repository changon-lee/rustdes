//! `any_of` and `all_of`: one event over several.


use crate::engine::{Eng, EvKind, EvState, Inner};
use crate::error::Error;
use crate::event::{Waitable, into_future, lifecycle, sealed};

mod set_sealed {
    pub trait Sealed {}
}

/// A group of waitables for `Sim::any_of` and `Sim::all_of`: a tuple of up to
/// eight (of any mix of types), or a `Vec` of one type. Elements may be
/// borrowed (`&req`), so a condition does not need to own what it watches.
pub trait EventSet: set_sealed::Sealed {
    /// `any_of`'s value: for each element, `Some(value)` if it was processed by
    /// the time the condition triggered.
    type AnyOutput;
    /// `all_of`'s value: every element's value.
    type AllOutput;
    #[doc(hidden)]
    fn each<Visit: FnMut(&Inner, u32)>(&self, f: Visit);
    #[doc(hidden)]
    fn read_any(&self, snap: u64) -> Self::AnyOutput;
    #[doc(hidden)]
    fn read_all(&self) -> Self::AllOutput;
}

/// Whether event `ev` was processed, successfully, no later than `snap`.
#[inline]
fn done_by(inner: &Inner, ev: u32, snap: u64) -> bool {
    let s = inner.st().ev(ev);
    s.state == EvState::Processed && s.ok && s.stamp <= snap
}

macro_rules! tuple_set {
    ($($W:ident $i:tt),+) => {
        impl<$($W: Waitable),+> set_sealed::Sealed for ($($W,)+) {}
        impl<$($W: Waitable),+> EventSet for ($($W,)+) {
            type AnyOutput = ($(Option<$W::Output>,)+);
            type AllOutput = ($($W::Output,)+);
            #[inline]
            fn each<Visit: FnMut(&Inner, u32)>(&self, mut f: Visit) {
                $(f(self.$i.engine(), self.$i.slot());)+
            }
            fn read_any(&self, snap: u64) -> Self::AnyOutput {
                ($(if done_by(self.$i.engine(), self.$i.slot(), snap) { Some(self.$i.output()) } else { None },)+)
            }
            fn read_all(&self) -> Self::AllOutput {
                ($(self.$i.output(),)+)
            }
        }
    };
}

tuple_set!(A 0);
tuple_set!(A 0, B 1);
tuple_set!(A 0, B 1, C 2);
tuple_set!(A 0, B 1, C 2, D 3);
tuple_set!(A 0, B 1, C 2, D 3, E 4);
tuple_set!(A 0, B 1, C 2, D 3, E 4, F 5);
tuple_set!(A 0, B 1, C 2, D 3, E 4, F 5, G 6);
tuple_set!(A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7);

impl<W: Waitable> set_sealed::Sealed for Vec<W> {}

impl<W: Waitable> EventSet for Vec<W> {
    type AnyOutput = Vec<Option<W::Output>>;
    type AllOutput = Vec<W::Output>;
    fn each<Visit: FnMut(&Inner, u32)>(&self, mut f: Visit) {
        for w in self {
            f(w.engine(), w.slot());
        }
    }
    fn read_any(&self, snap: u64) -> Self::AnyOutput {
        self.iter().map(|w| done_by(w.engine(), w.slot(), snap).then(|| w.output())).collect()
    }
    fn read_all(&self) -> Self::AllOutput {
        self.iter().map(|w| w.output()).collect()
    }
}

/// Build the condition's event: trigger it now if its outcome is already
/// decided, else register it on the children still to come. The usual case,
/// no child processed yet, registers on every child; the rest is out of line.
/// The event is made after the children are checked, so a foreign child's
/// panic leaves nothing behind.
#[inline]
pub(crate) fn new_condition<S: EventSet>(inner: &Inner, set: &S, all: bool) -> u32 {
    let (mut count, mut processed) = (0u32, false);
    set.each(|eng, child| {
        if !std::ptr::eq(eng, inner) {
            foreign_event();
        }
        count += 1;
        processed |= inner.state(child) == EvState::Processed;
    });
    let ev = inner.alloc_event(if all { EvKind::AllOf } else { EvKind::AnyOf }, 1);
    if processed || count == 0 {
        decide_condition(inner, set, all, ev);
    } else {
        inner.st().ev(ev).aux = if all { count } else { 1 };
        set.each(|_, child| inner.add_cond_waiter(child, ev));
    }
    ev
}

#[cold]
#[inline(never)]
fn foreign_event() -> ! {
    panic!("dse: a condition's events must belong to its simulation")
}

/// `new_condition` when a child was already processed, or there is none.
#[inline(never)]
fn decide_condition<S: EventSet>(inner: &Inner, set: &S, all: bool, ev: u32) {
    let (mut count, mut done) = (0u32, 0u32);
    let mut failed: Option<Error> = None;
    set.each(|_, child| {
        count += 1;
        let s = inner.st().ev(child);
        if failed.is_none() && s.state == EvState::Processed {
            if s.ok {
                done += 1;
            } else {
                failed = Some(unsafe { s.value.get::<Error>() }.clone());
            }
        }
    });
    if let Some(e) = failed {
        inner.fail(ev, e);
    } else if count == 0 || if all { done == count } else { done > 0 } {
        inner.trigger_condition(ev);
    } else {
        inner.st().ev(ev).aux = if all { count - done } else { 1 };
        set.each(|_, child| {
            if inner.state(child) != EvState::Processed {
                inner.add_cond_waiter(child, ev);
            }
        });
    }
}

/// Succeeds when any of its events succeeded, with `Some(value)` for each event
/// processed by then. Fails when one of its events fails first. An empty set
/// succeeds at once.
pub struct AnyOf<S: EventSet> {
    pub(crate) inner: Eng,
    pub(crate) ev: u32,
    pub(crate) set: S,
}

/// Succeeds when all of its events succeeded, with all their values. Fails when
/// one of its events fails.
pub struct AllOf<S: EventSet> {
    pub(crate) inner: Eng,
    pub(crate) ev: u32,
    pub(crate) set: S,
}

macro_rules! condition {
    ($name:ident, $out:ident, $read:ident) => {
        impl<S: EventSet> $name<S> {
            /// The events this condition watches.
            pub fn events(&self) -> &S {
                &self.set
            }

            lifecycle!(inner; ev);
        }

        impl<S: EventSet> Drop for $name<S> {
            #[inline]
            fn drop(&mut self) {
                self.inner.drop_handle(self.ev);
            }
        }

        impl<S: EventSet> sealed::Sealed for $name<S> {}

        impl<S: EventSet> Waitable for $name<S> {
            type Output = S::$out;
            #[inline]
            fn engine(&self) -> &Inner {
                &self.inner
            }
            #[inline]
            fn slot(&self) -> u32 {
                self.ev
            }
            #[inline]
            fn output(&self) -> S::$out {
                condition!(@read self, $read)
            }
        }

        into_future!(impl[S: EventSet + Unpin] $name<S>);
    };
    // A condition that succeeded holds the processed-event count at its trigger.
    (@read $self:ident, read_any) => { $self.set.read_any(unsafe { *$self.inner.st().ev($self.ev).value.get::<u64>() }) };
    (@read $self:ident, read_all) => { $self.set.read_all() };
}

condition!(AnyOf, AnyOutput, read_any);
condition!(AllOf, AllOutput, read_all);
