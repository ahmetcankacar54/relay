//! Which panics Relay survives. A panic inside a contained scope ([`contain`], [`Contained`])
//! unwinds to that scope and Relay keeps running; a panic anywhere else ends the process at once
//! ([`install_abort_on_uncontained_panic`]), so no thread dies quietly and leaves Relay
//! half-working. Release builds unwind for this; the hook keeps every other panic fatal.

use std::cell::Cell;
use std::marker::PhantomData;
use std::panic::UnwindSafe;
use std::sync::Once;

thread_local! {
    /// How many contained scopes this thread is inside now.
    static DEPTH: Cell<usize> = const { Cell::new(0) };
}

/// A contained scope on this thread, from [`Contained::enter`] until it drops (also while
/// unwinding). For a scope that a `Drop` cleans up after a panic instead of `catch_unwind`: the
/// panic unwinds the thread, and the process goes on. It stays on the thread that entered it.
#[must_use = "the scope is contained only while the guard lives"]
pub struct Contained {
    _on_this_thread: PhantomData<*const ()>,
}

impl Contained {
    pub fn enter() -> Self {
        let _ = DEPTH.try_with(|depth| depth.set(depth.get() + 1));
        Self {
            _on_this_thread: PhantomData,
        }
    }
}

impl Drop for Contained {
    fn drop(&mut self) {
        let _ = DEPTH.try_with(|depth| depth.set(depth.get().saturating_sub(1)));
    }
}

/// Runs `f` contained: a panic inside it is its `Err`, as with `std::panic::catch_unwind`, and
/// does not end the process.
pub fn contain<R>(f: impl FnOnce() -> R + UnwindSafe) -> std::thread::Result<R> {
    let _scope = Contained::enter();
    std::panic::catch_unwind(f)
}

/// `f` contained, for a library that asserts on the bytes of a file it reads (`rusty-leveldb`): a
/// panic inside it is the error `panicked` gives. What `f` holds is dropped on the way out, so it
/// must hold everything it uses.
pub fn contain_as_error<T, E>(
    f: impl FnOnce() -> Result<T, E>,
    panicked: impl FnOnce() -> E,
) -> Result<T, E> {
    contain(std::panic::AssertUnwindSafe(f)).unwrap_or_else(|_| Err(panicked()))
}

/// Whether this thread is inside a contained scope now.
pub fn is_contained() -> bool {
    DEPTH.try_with(|depth| depth.get() > 0).unwrap_or(false)
}

/// Installs the process's panic hook once: it calls the hook that was there before (which may
/// record the panic), then aborts the process unless the panicking thread is contained. Install
/// it after any hook that records panics.
pub fn install_abort_on_uncontained_panic() {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            previous(info);
            if !is_contained() {
                std::process::abort();
            }
        }));
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::panic::AssertUnwindSafe;

    fn depth() -> usize {
        DEPTH.with(Cell::get)
    }

    #[test]
    fn nothing_is_contained_outside_a_scope() {
        assert!(!is_contained());
        assert_eq!(depth(), 0);
    }

    #[test]
    fn scopes_nest_and_each_leaves_the_depth_it_found() {
        let outer = Contained::enter();
        assert!(is_contained());
        let inner = contain(|| {
            assert_eq!(depth(), 2);
            contain(depth).unwrap()
        })
        .unwrap();
        assert_eq!(inner, 3);
        assert_eq!(depth(), 1);
        drop(outer);
        assert!(!is_contained());
    }

    #[test]
    fn a_panic_inside_a_contained_closure_leaves_the_depth_as_it_was() {
        let outer = Contained::enter();
        let caught = contain(|| {
            let _deeper = Contained::enter();
            assert_eq!(depth(), 3);
            panic!("contained");
        });
        assert!(caught.is_err());
        assert_eq!(depth(), 1);
        drop(outer);
        assert_eq!(depth(), 0);
    }

    #[test]
    fn a_guard_dropped_by_unwinding_leaves_the_scope() {
        let caught = std::panic::catch_unwind(AssertUnwindSafe(|| {
            let _scope = Contained::enter();
            panic!("unwinds through the guard");
        }));
        assert!(caught.is_err());
        assert!(!is_contained());
    }

    #[test]
    fn the_depth_belongs_to_its_thread() {
        let _scope = Contained::enter();
        let other = std::thread::spawn(is_contained).join().unwrap();
        assert!(!other);
        assert!(is_contained());
    }
}
