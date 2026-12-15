//! What a wait can end with instead of its value.

use std::any::Any;
use std::fmt;
use std::num::NonZeroU64;
use std::rc::Rc;

/// Identifies one process for its whole life. Compare it with `Process::id()`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct ProcessId(pub(crate) NonZeroU64);

/// Identifies one resource. Compare it with `id()` on the resource.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct ResourceId(pub(crate) NonZeroU64);

trait AnyDebug: Any + fmt::Debug {
    fn as_any(&self) -> &dyn Any;
}

impl<T: Any + fmt::Debug> AnyDebug for T {
    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Why a process was preempted from a `PreemptiveResource`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Preempted {
    /// The process that made the preempting request, or `None` if it was made
    /// outside any process.
    pub by: Option<ProcessId>,
    /// When the preempted request was granted.
    pub usage_since: f64,
    /// The resource.
    pub resource: ResourceId,
}

#[derive(Clone)]
enum Cause {
    None,
    Preempted(Preempted),
    Value(Rc<dyn AnyDebug>),
}

/// Delivered to a process by `Process::interrupt`, or by a preemption.
///
/// The interrupted wait returns `Err(Interrupt)`. The process may handle it and
/// wait again, or pass it on with `?`, which fails the process.
#[derive(Clone)]
pub struct Interrupt {
    cause: Cause,
}

impl Interrupt {
    pub(crate) fn new() -> Self {
        Interrupt { cause: Cause::None }
    }

    pub(crate) fn with<C: Any + fmt::Debug>(cause: C) -> Self {
        Interrupt { cause: Cause::Value(Rc::new(cause)) }
    }

    pub(crate) fn preemption(p: Preempted) -> Self {
        Interrupt { cause: Cause::Preempted(p) }
    }

    /// The cause given to `interrupt_with`, if it is a `C`.
    pub fn cause<C: Any>(&self) -> Option<&C> {
        match &self.cause {
            Cause::Value(v) => (**v).as_any().downcast_ref(),
            _ => None,
        }
    }

    /// Whether the interrupt carries no cause (`interrupt()` rather than
    /// `interrupt_with`, and not a preemption).
    pub fn has_no_cause(&self) -> bool {
        matches!(self.cause, Cause::None)
    }

    /// The preemption that caused this interrupt, if any.
    pub fn preempted(&self) -> Option<&Preempted> {
        match &self.cause {
            Cause::Preempted(p) => Some(p),
            _ => None,
        }
    }
}

impl fmt::Debug for Interrupt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.cause {
            Cause::None => write!(f, "Interrupt"),
            Cause::Preempted(p) => write!(f, "Interrupt({p:?})"),
            Cause::Value(v) => write!(f, "Interrupt({v:?})"),
        }
    }
}

impl fmt::Display for Interrupt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, f)
    }
}

impl std::error::Error for Interrupt {}

/// The value an event failed with, given to `Event::fail`.
#[derive(Clone)]
pub struct Failure(Rc<dyn AnyDebug>);

impl Failure {
    pub fn new<E: Any + fmt::Debug>(error: E) -> Self {
        Failure(Rc::new(error))
    }

    /// The failure value, if it is an `E`.
    pub fn downcast_ref<E: Any>(&self) -> Option<&E> {
        (*self.0).as_any().downcast_ref()
    }
}

impl fmt::Debug for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self.0)
    }
}

/// Why a wait on an event, process or condition did not produce its value.
#[derive(Clone, Debug)]
pub enum Error {
    /// The waiting process was interrupted, or the process it waited for
    /// ended with an interrupt it did not handle.
    Interrupted(Interrupt),
    /// The event, or one event of a condition, failed.
    Failed(Failure),
}

impl Error {
    /// A failure carrying `error`, for a process to return.
    pub fn failed<E: Any + fmt::Debug>(error: E) -> Self {
        Error::Failed(Failure::new(error))
    }

    /// The failure value, if this is a failure carrying an `E`.
    pub fn downcast_ref<E: Any>(&self) -> Option<&E> {
        match self {
            Error::Failed(f) => f.downcast_ref(),
            Error::Interrupted(_) => None,
        }
    }

    /// The interrupt, if this is one.
    pub fn interrupt(&self) -> Option<&Interrupt> {
        match self {
            Error::Interrupted(i) => Some(i),
            Error::Failed(_) => None,
        }
    }
}

impl From<Interrupt> for Error {
    fn from(i: Interrupt) -> Self {
        Error::Interrupted(i)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Interrupted(i) => write!(f, "{i:?}"),
            Error::Failed(x) => write!(f, "failed: {x:?}"),
        }
    }
}

impl std::error::Error for Error {}
