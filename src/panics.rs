//! Panics that are caught because the work is asked for again and again. Rust writes a message
//! for every panic, caught or not; one that comes back every two seconds would push everything
//! else out of the journal, which is kept in RAM.

use std::cell::Cell;
use std::panic::{catch_unwind, set_hook, take_hook, AssertUnwindSafe};

thread_local! {
    /// Is work running on this thread whose panic has been reported before?
    static KNOWN: Cell<bool> = const { Cell::new(false) };
}

/// From here on a panic inside [`catch`] with `known` is not written to the log.
pub(crate) fn report_known_ones_once() {
    let report = take_hook();
    set_hook(Box::new(move |info| {
        if !KNOWN.get() {
            report(info);
        }
    }));
}

/// Runs `run`; `None` if it panics. `known`: it has done so before, and that was reported.
pub(crate) fn catch<T>(known: bool, run: impl FnOnce() -> T) -> Option<T> {
    let outside = KNOWN.replace(known);
    let done = catch_unwind(AssertUnwindSafe(run));
    KNOWN.set(outside);
    done.ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_known_panic_is_not_reported_again() {
        const TEXT: &str = "simulated, again and again";
        let (tell, reports) = std::sync::mpsc::channel();
        let before = take_hook();
        set_hook(Box::new(move |info| {
            // Other tests panic meanwhile.
            if info.payload_as_str() == Some(TEXT) {
                let _ = tell.send(());
            }
            before(info);
        }));
        report_known_ones_once();
        for known in [false, true, true] {
            assert!(catch(known, || panic!("{TEXT}")).is_none());
        }
        assert_eq!(reports.try_iter().count(), 1);
    }

    #[test]
    fn only_a_known_panic_is_quiet_and_only_while_it_runs() {
        let inner = Cell::new(true);
        let outer = catch(true, || {
            catch(false, || inner.set(KNOWN.get()));
            let quiet = KNOWN.get();
            assert!(!quiet, "simulated");
        });
        assert!(outer.is_none());
        assert!(!inner.get(), "a new panic inside is reported");
        assert!(!KNOWN.get());
        assert_eq!(catch(true, || KNOWN.get()), Some(true));
    }
}
