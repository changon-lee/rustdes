//! A type-erased slot for one event value, stored inline when it fits.
//!
//! Event slots live in one engine-wide table, so their values cannot be typed.
//! Typed handles (`Event<T>`, `Process<T>`, store gets) know T and are the only
//! callers of `get`/`take`, always with the type their slot was filled with.

use std::mem::{ManuallyDrop, MaybeUninit, align_of, size_of};

type Buf = [usize; 2];

/// `tag` says what the buffer holds: nothing (`EMPTY_TAG`), a value with no
/// drop glue (`PLAIN_TAG`), or a value whose drop function is the tag itself.
/// So freeing a slot that held a plain value (a number, a unit) calls nothing.
/// The tag is a pointer, not an integer, so a drop function keeps its
/// provenance and can be called again.
pub(crate) struct ValueBox {
    buf: MaybeUninit<Buf>,
    tag: *const (),
}

const EMPTY_TAG: *const () = std::ptr::null();
const PLAIN_TAG: *const () = std::ptr::without_provenance(1);

/// Whether `tag` is a drop function (above `PLAIN_TAG`).
#[inline(always)]
fn has_drop(tag: *const ()) -> bool {
    tag.addr() > PLAIN_TAG.addr()
}

const fn inline<T>() -> bool {
    size_of::<T>() <= size_of::<Buf>() && align_of::<T>() <= align_of::<Buf>()
}

unsafe fn drop_inline<T>(p: *mut Buf) {
    unsafe { p.cast::<T>().drop_in_place() }
}

unsafe fn drop_boxed<T>(p: *mut Buf) {
    unsafe { drop(p.cast::<Box<T>>().read()) }
}

impl ValueBox {
    pub const EMPTY: ValueBox = ValueBox { buf: MaybeUninit::uninit(), tag: EMPTY_TAG };

    #[inline]
    pub fn is_set(&self) -> bool {
        self.tag != EMPTY_TAG
    }

    #[inline]
    pub fn put<T>(&mut self, v: T) {
        debug_assert!(self.tag == EMPTY_TAG);
        let p = self.buf.as_mut_ptr();
        unsafe {
            if inline::<T>() {
                p.cast::<T>().write(v);
                let d: unsafe fn(*mut Buf) = drop_inline::<T>;
                self.tag = if std::mem::needs_drop::<T>() { d as *const () } else { PLAIN_TAG };
            } else {
                p.cast::<Box<T>>().write(Box::new(v));
                let d: unsafe fn(*mut Buf) = drop_boxed::<T>;
                self.tag = d as *const ();
            }
        }
    }

    /// # Safety
    /// The box holds a T.
    #[inline]
    pub unsafe fn get<T>(&self) -> &T {
        debug_assert!(self.tag != EMPTY_TAG);
        let p = self.buf.as_ptr();
        unsafe { if inline::<T>() { &*p.cast::<T>() } else { &**p.cast::<Box<T>>() } }
    }

    /// A clone of the T in the box at `this`. `T::clone` is user code, which
    /// may reach the simulation and grow its event table, moving the box; so
    /// the box is read first and not referenced while the clone runs. An
    /// inline value is cloned from a bitwise copy, which is then forgotten; a
    /// boxed one where it is, in its own block, which does not move.
    ///
    /// # Safety
    /// The box holds a T, and keeps it (its event stays alive) while the clone runs.
    #[inline(always)]
    pub unsafe fn clone_out<T: Clone>(this: *const ValueBox) -> T {
        let p = unsafe { &raw const (*this).buf }.cast::<u8>();
        if inline::<T>() {
            let copy = ManuallyDrop::new(unsafe { p.cast::<T>().read() });
            T::clone(&copy)
        } else {
            let b = unsafe { p.cast::<*const T>().read() };
            unsafe { (*b).clone() }
        }
    }

    /// # Safety
    /// The box holds a T. It is empty afterwards.
    #[inline]
    pub unsafe fn take<T>(&mut self) -> T {
        debug_assert!(self.tag != EMPTY_TAG);
        self.tag = EMPTY_TAG;
        let p = self.buf.as_ptr();
        unsafe { if inline::<T>() { p.cast::<T>().read() } else { *p.cast::<Box<T>>().read() } }
    }

    /// Whether emptying the box must run a drop function.
    #[inline(always)]
    pub fn needs_drop(&self) -> bool {
        has_drop(self.tag)
    }

    /// Empty a box whose value (if any) has no drop glue.
    #[inline(always)]
    pub fn forget_plain(&mut self) {
        debug_assert!(!self.needs_drop());
        self.tag = EMPTY_TAG;
    }

    /// Empty the box, returning a guard that drops the old value when dropped
    /// (the drop may run user code, so callers drop it once they hold no
    /// borrow of the engine). Returns None when nothing needs dropping.
    #[inline(always)]
    pub fn clear(&mut self) -> Option<ValueBox> {
        let tag = std::mem::replace(&mut self.tag, EMPTY_TAG);
        has_drop(tag).then(|| ValueBox { buf: self.buf, tag })
    }
}

impl Drop for ValueBox {
    fn drop(&mut self) {
        if has_drop(self.tag) {
            // SAFETY: a tag above PLAIN_TAG is the drop function of the value put.
            let d: unsafe fn(*mut Buf) = unsafe { std::mem::transmute(self.tag) };
            unsafe { d(self.buf.as_mut_ptr()) }
        }
    }
}
