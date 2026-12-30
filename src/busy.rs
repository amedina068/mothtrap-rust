//! The mark of a thread that runs code of the SDK, and the guard around the code of the app.
//!
//! The SDK calls code of the app: `Display`, `Debug`, `Serialize`, `before_send` and the logger. That code can
//! log a line, capture an error or panic. The mark stops a second capture inside the first one.

use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};

thread_local! {
    static BUSY: Cell<bool> = const { Cell::new(false) };
}

/// True when this thread runs code of the SDK, or when the thread ends.
pub(crate) fn is_busy() -> bool {
    BUSY.try_with(Cell::get).unwrap_or(true)
}

/// Sets the mark until its drop.
#[derive(Debug)]
pub(crate) struct Mark {
    before: bool,
}

impl Mark {
    pub(crate) fn set() -> Self {
        Self {
            before: BUSY.try_with(|busy| busy.replace(true)).unwrap_or(true),
        }
    }
}

impl Drop for Mark {
    fn drop(&mut self) {
        // The thread can end, and then it has no mark.
        let _ = BUSY.try_with(|busy| busy.set(self.before));
    }
}

/// Runs code that can panic, with the mark. `None` tells about a panic.
///
/// With `panic = "abort"`, a panic still ends the process.
pub(crate) fn guarded<T>(work: impl FnOnce() -> T) -> Option<T> {
    let _mark = Mark::set();
    catch_unwind(AssertUnwindSafe(work)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mark_in_a_mark_keeps_the_outer_one() {
        assert!(!is_busy());
        let outer = Mark::set();
        drop(Mark::set());
        assert!(is_busy());
        drop(outer);
        assert!(!is_busy());
    }

    #[test]
    fn a_panic_gives_none_and_removes_the_mark() {
        assert_eq!(guarded(|| 1), Some(1));
        assert_eq!(guarded(|| -> i32 { panic!("a test panic") }), None);
        assert!(!is_busy());
    }
}
