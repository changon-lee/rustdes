//! A type-erased slot for one event value, stored inline when it fits.
//!
//! Event slots live in one engine-wide table, so their values cannot be typed.
//! Typed handles (`Event<T>`, `Process<T>`, store gets) know T and are the only
//! callers of `get`/`take`, always with the type their slot was filled with.

use std::mem::{MaybeUninit, align_of, size_of};

type Buf = [usize; 3];

pub(crate) struct ValueBox {
    buf: MaybeUninit<Buf>,
    drop: Option<unsafe fn(*mut Buf)>,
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
    pub const EMPTY: ValueBox = ValueBox { buf: MaybeUninit::uninit(), drop: None };

    #[inline]
    pub fn is_set(&self) -> bool {
        self.drop.is_some()
    }

    #[inline]
    pub fn put<T>(&mut self, v: T) {
        debug_assert!(self.drop.is_none());
        let p = self.buf.as_mut_ptr();
        unsafe {
            if inline::<T>() {
                p.cast::<T>().write(v);
                self.drop = Some(drop_inline::<T>);
            } else {
                p.cast::<Box<T>>().write(Box::new(v));
                self.drop = Some(drop_boxed::<T>);
            }
        }
    }

    /// # Safety
    /// The box holds a T.
    #[inline]
    pub unsafe fn get<T>(&self) -> &T {
        debug_assert!(self.drop.is_some());
        let p = self.buf.as_ptr();
        unsafe { if inline::<T>() { &*p.cast::<T>() } else { &**p.cast::<Box<T>>() } }
    }

    /// # Safety
    /// The box holds a T. It is empty afterwards.
    #[inline]
    pub unsafe fn take<T>(&mut self) -> T {
        debug_assert!(self.drop.is_some());
        self.drop = None;
        let p = self.buf.as_ptr();
        unsafe { if inline::<T>() { p.cast::<T>().read() } else { *p.cast::<Box<T>>().read() } }
    }
}

impl Drop for ValueBox {
    fn drop(&mut self) {
        if let Some(d) = self.drop.take() {
            unsafe { d(self.buf.as_mut_ptr()) }
        }
    }
}
