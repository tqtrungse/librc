/*
 * Copyright (c) 2026 Trung Tran <tqtrungse@gmail.com>.
 *
 * SPDX-License-Identifier: Apache-2.0
 */

use core::ffi;
use core::sync::atomic::{AtomicI8, Ordering};
use std::time::Instant;

#[allow(non_camel_case_types)]
type dispatch_semaphore_t = *mut ffi::c_void;

#[allow(non_camel_case_types)]
type dispatch_time_t = u64;

const DISPATCH_TIME_NOW: dispatch_time_t = 0;
const DISPATCH_TIME_FOREVER: dispatch_time_t = !0;

// Contained in libSystem.dylib, which is linked by default.
unsafe extern "C" {
    fn dispatch_time(when: dispatch_time_t, delta: i64) -> dispatch_time_t;
    fn dispatch_semaphore_create(val: isize) -> dispatch_semaphore_t;
    fn dispatch_semaphore_wait(dsema: dispatch_semaphore_t, timeout: dispatch_time_t) -> isize;
    fn dispatch_semaphore_signal(dsema: dispatch_semaphore_t) -> isize;
    fn dispatch_release(object: *mut ffi::c_void);
}

const EMPTY: i8 = 0;
const NOTIFIED: i8 = 1;
const PARKED: i8 = -1;

pub struct ThreadParker {
    semaphore: dispatch_semaphore_t,
    state: AtomicI8,
}

// SAFETY: The dispatch semaphore functions are thread-safe. The parker owns the
// semaphore and releases it only in `drop`. `state` is atomic.
unsafe impl Send for ThreadParker {}
unsafe impl Sync for ThreadParker {}

impl ThreadParker {
    #[allow(clippy::new_without_default)]
    #[inline]
    pub fn new() -> Self {
        let semaphore = unsafe { dispatch_semaphore_create(0) };
        assert!(
            !semaphore.is_null(),
            "failed to create dispatch semaphore for thread synchronization"
        );
        Self {
            semaphore,
            state: AtomicI8::new(EMPTY),
        }
    }

    pub fn park(&self) {
        // The semaphore counter must be zero at this point, because unparking
        // threads will not actually increase it until we signaled that we
        // are waiting.

        // Change NOTIFIED to EMPTY and EMPTY to PARKED.
        if self.state.fetch_sub(1, Ordering::Acquire) == NOTIFIED {
            return;
        }

        // Another thread may increase the semaphore counter from this point on.
        // If it is faster than us, we will decrement it again immediately below.
        // If we are faster, we wait.

        // Ensure that the semaphore counter has actually been decremented, even
        // if the call timed out for some reason.
        while unsafe { dispatch_semaphore_wait(self.semaphore, DISPATCH_TIME_FOREVER) } != 0 {}

        // At this point, the semaphore counter is zero again.

        // We were definitely woken up, so we don't need to check the state.
        // Still, we need to reset the state using a swap to observe the state
        // change with acquire ordering.
        self.state.swap(EMPTY, Ordering::Acquire);
    }

    pub fn park_until(&self, timeout: Instant) -> bool {
        if self.state.fetch_sub(1, Ordering::Acquire) == NOTIFIED {
            return true;
        }

        // Wait one time only. A past deadline gives a zero timeout. The wait
        // then returns immediately, unless an unpark call already posted a signal.
        let nanos = timeout
            .saturating_duration_since(Instant::now())
            .as_nanos()
            .try_into()
            .unwrap_or(i64::MAX);
        let dispatch_timeout = unsafe { dispatch_time(DISPATCH_TIME_NOW, nanos) };
        let is_timeout = unsafe { dispatch_semaphore_wait(self.semaphore, dispatch_timeout) } != 0;

        // Reset the state and observe the change with acquire ordering.
        let state = self.state.swap(EMPTY, Ordering::Acquire);
        // A successful wait consumes a signal. Only an unpark call posts a
        // signal, and it sets the state to NOTIFIED first.
        debug_assert!(is_timeout || state == NOTIFIED);
        if state == NOTIFIED && is_timeout {
            // The unpark call changed the state after the wait timed out.
            // It will post a signal. Consume that signal to reset the
            // semaphore counter.
            self.drain_pending_signal();
        }
        state == NOTIFIED
    }

    /// Waits for the semaphore signal from a concurrent `unpark` call.
    /// Consumes the signal.
    fn drain_pending_signal(&self) {
        while unsafe { dispatch_semaphore_wait(self.semaphore, DISPATCH_TIME_FOREVER) } != 0 {}
    }

    #[inline]
    pub fn unpark(&self) {
        let state = self.state.swap(NOTIFIED, Ordering::Release);
        if state == PARKED {
            unsafe {
                dispatch_semaphore_signal(self.semaphore);
            }
        }
    }
}

impl Drop for ThreadParker {
    fn drop(&mut self) {
        // SAFETY:
        // We always ensure that the semaphore count is reset, so this will
        // never cause an exception.
        unsafe {
            dispatch_release(self.semaphore);
        }
    }
}
