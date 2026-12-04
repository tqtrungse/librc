/*
 * Copyright (c) 2019 The Crossbeam Project Developers.
 * Copyright (c) 2026 Trung Tran <tqtrungse@gmail.com>.
 *
 * SPDX-License-Identifier: Apache-2.0
 *
 * This file is derived from `crossbeam-utils` (src/backoff.rs), which is
 * dual-licensed under MIT OR Apache-2.0. This project uses it under the
 * Apache-2.0 terms:
 * https://github.com/crossbeam-rs/crossbeam/blob/v0.8.23/crossbeam-utils/src/backoff.rs
 *
 * Modified by Trung Tran: rewrote the documentation and removed the examples,
 * removed `Backoff::new`, replaced `is_completed` with `snooze_completed`
 * (one `snooze` step plus the completion check), used the `likely` branch
 * hint, and removed the `Debug` implementation. These changes are released
 * under Apache-2.0.
 */

use core::cell::Cell;

use crate::hint::likely;

const SPIN_LIMIT: u32 = 6;
const YIELD_LIMIT: u32 = 10;

/// Makes the current thread to wait in the short time.
///
/// It should be used to implement wait-retry in high contention multithreading environment
/// because of improving performance significantly.
///
/// It should not be used to replace other blocking mechanism.
pub struct Backoff {
    step: Cell<u32>,
}

impl Backoff {
    #[inline]
    pub fn reset(&self) {
        self.step.set(0);
    }

    /// Backs off in a lock-free loop.
    ///
    /// This method should be used when we need to retry an operation because another thread made
    /// progress.
    ///
    /// The processor may yield using the *YIELD* or *PAUSE* instruction.
    #[inline]
    pub fn spin(&self) {
        for _ in 0..1 << self.step.get().min(SPIN_LIMIT) {
            core::hint::spin_loop();
        }
        if self.step.get() <= SPIN_LIMIT {
            self.step.set(self.step.get() + 1);
        }
    }

    /// Backs off in a blocking loop.
    ///
    /// This method should be used when we need to wait for another thread to make progress.
    ///
    /// The processor may yield using the *YIELD* or *PAUSE* instruction and the current thread
    /// may yield by giving up a time slice to the OS scheduler.
    #[inline]
    pub fn snooze(&self) {
        if self.step.get() <= SPIN_LIMIT {
            for _ in 0..1 << self.step.get() {
                core::hint::spin_loop();
            }
            self.step.set(self.step.get() + 1);
        } else {
            std::thread::yield_now();
        }
    }

    /// Backs off in a blocking loop.
    ///
    /// This method should be used when we need to wait for another thread to make progress.
    ///
    /// The processor may yield using the *YIELD* or *PAUSE* instruction and the current thread
    /// may yield by giving up a time slice to the OS scheduler.
    ///
    /// Return `true` to advise to stop using backoff and
    /// block the current thread using a different synchronization mechanism instead.
    #[inline]
    pub fn snooze_completed(&self) -> bool {
        if likely(self.step.get() <= SPIN_LIMIT) {
            for _ in 0..1 << self.step.get() {
                core::hint::spin_loop();
            }
        } else {
            std::thread::yield_now();
        }

        if likely(self.step.get() <= YIELD_LIMIT) {
            self.step.set(self.step.get() + 1);
            return false;
        }
        true
    }
}

impl Default for Backoff {
    #[inline]
    fn default() -> Backoff {
        Self { step: Cell::new(0) }
    }
}

#[cfg(test)]
mod tests {
    use super::{Backoff, SPIN_LIMIT, YIELD_LIMIT};

    #[test]
    fn snooze_completed_advises_after_yield_limit() {
        let backoff = Backoff::default();

        for _ in 0..=YIELD_LIMIT {
            assert!(!backoff.snooze_completed());
        }

        assert!(backoff.snooze_completed());
        assert!(backoff.snooze_completed());
    }

    #[test]
    fn reset_restarts_backoff() {
        let backoff = Backoff::default();

        for _ in 0..=YIELD_LIMIT {
            backoff.snooze_completed();
        }
        assert!(backoff.snooze_completed());

        backoff.reset();

        assert!(!backoff.snooze_completed());
        for _ in 0..YIELD_LIMIT {
            assert!(!backoff.snooze_completed());
        }
        assert!(backoff.snooze_completed());
    }

    #[test]
    fn spin_advances_backoff() {
        let backoff = Backoff::default();

        for _ in 0..=SPIN_LIMIT {
            backoff.spin();
        }

        for _ in 0..(YIELD_LIMIT - SPIN_LIMIT) {
            assert!(!backoff.snooze_completed());
        }
        assert!(backoff.snooze_completed());
    }

    #[test]
    fn snooze_stops_advancing_at_spin_limit() {
        let backoff = Backoff::default();

        for _ in 0..(SPIN_LIMIT + 20) {
            backoff.snooze();
        }

        for _ in 0..(YIELD_LIMIT - SPIN_LIMIT) {
            assert!(!backoff.snooze_completed());
        }
        assert!(backoff.snooze_completed());
    }
}
