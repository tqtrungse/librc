/*
 * Copyright (c) 2026 Trung Tran <tqtrungse@gmail.com>.
 *
 * SPDX-License-Identifier: Apache-2.0
 */

use core::cell::{Cell, UnsafeCell};
#[cfg(not(any(target_vendor = "apple", target_os = "teeos")))]
use core::mem::MaybeUninit;
use std::time::Instant;

use crate::util::timeout_to_timespec;

// Helper type for putting a thread to sleep until some other thread wakes it up
pub struct ThreadParker {
    // The pthread objects are on the heap. POSIX does not allow a copy of an
    // initialized mutex or condvar, and a move of the parker copies its fields.
    inner: Box<Inner>,
}

struct Inner {
    // TRUE when an unpark call left a token that the next park call consumes.
    // Read and write it only while the mutex is locked.
    notified: Cell<bool>,
    mutex: UnsafeCell<libc::pthread_mutex_t>,
    condvar: UnsafeCell<libc::pthread_cond_t>,
}

// SAFETY: The mutex protects all access to `notified`. The pthread objects do
// not move, because they are on the heap. The pthread functions are thread-safe.
unsafe impl Send for ThreadParker {}
unsafe impl Sync for ThreadParker {}

impl ThreadParker {
    #[allow(clippy::new_without_default)]
    #[inline]
    pub fn new() -> ThreadParker {
        let parker = ThreadParker {
            inner: Box::new(Inner {
                notified: Cell::new(false),
                mutex: UnsafeCell::new(libc::PTHREAD_MUTEX_INITIALIZER),
                condvar: UnsafeCell::new(libc::PTHREAD_COND_INITIALIZER),
            }),
        };
        // Initialize the condvar before other threads can get a reference.
        parker.init();
        parker
    }

    #[inline]
    pub fn park(&self) {
        let r = unsafe { libc::pthread_mutex_lock(self.inner.mutex.get()) };
        debug_assert_eq!(r, 0);
        while !self.inner.notified.get() {
            let r = unsafe {
                libc::pthread_cond_wait(self.inner.condvar.get(), self.inner.mutex.get())
            };
            debug_assert_eq!(r, 0);
        }
        // Consume the token.
        self.inner.notified.set(false);
        let r = unsafe { libc::pthread_mutex_unlock(self.inner.mutex.get()) };
        debug_assert_eq!(r, 0);
    }

    #[inline]
    pub fn park_until(&self, timeout: Instant) -> bool {
        let r = unsafe { libc::pthread_mutex_lock(self.inner.mutex.get()) };
        debug_assert_eq!(r, 0);
        let is_notified = loop {
            if self.inner.notified.get() {
                // Consume the token.
                self.inner.notified.set(false);
                break true;
            }
            let now = Instant::now();
            if timeout <= now {
                break false;
            }

            if let Some(deadline) = timeout_to_timespec(timeout - now) {
                let r = unsafe {
                    libc::pthread_cond_timedwait(
                        self.inner.condvar.get(),
                        self.inner.mutex.get(),
                        &deadline,
                    )
                };
                if deadline.tv_sec < 0 {
                    // On some systems, negative timeouts will return EINVAL. In
                    // that case we won't sleep and will just busy loop instead,
                    // which is the best we can do.
                    debug_assert!(r == 0 || r == libc::ETIMEDOUT || r == libc::EINVAL);
                } else {
                    debug_assert!(r == 0 || r == libc::ETIMEDOUT);
                }
            } else {
                // Timeout calculation overflowed, just sleep indefinitely
                let r = unsafe {
                    libc::pthread_cond_wait(self.inner.condvar.get(), self.inner.mutex.get())
                };
                debug_assert_eq!(r, 0);
            }
        };
        let r = unsafe { libc::pthread_mutex_unlock(self.inner.mutex.get()) };
        debug_assert_eq!(r, 0);
        is_notified
    }

    #[inline]
    pub fn unpark(&self) {
        let r = unsafe { libc::pthread_mutex_lock(self.inner.mutex.get()) };
        debug_assert_eq!(r, 0);

        self.inner.notified.set(true);

        // We notify while holding the lock here to avoid races with the target
        // thread. In particular, the thread could exit after we unlock the
        // mutex, which would make the condvar access invalid memory.
        let r = unsafe { libc::pthread_cond_signal(self.inner.condvar.get()) };
        debug_assert_eq!(r, 0);
        let r = unsafe { libc::pthread_mutex_unlock(self.inner.mutex.get()) };
        debug_assert_eq!(r, 0);
    }

    // The condvar clock must be the clock of `timeout_to_timespec`. Apple and
    // teeos targets do not have `pthread_condattr_setclock`. On these targets,
    // the condvar keeps the static initializer and uses CLOCK_REALTIME.
    #[cfg(not(any(target_vendor = "apple", target_os = "teeos")))]
    fn init(&self) {
        let mut attr = MaybeUninit::<libc::pthread_condattr_t>::uninit();
        let r = unsafe { libc::pthread_condattr_init(attr.as_mut_ptr()) };
        debug_assert_eq!(r, 0);
        let r =
            unsafe { libc::pthread_condattr_setclock(attr.as_mut_ptr(), libc::CLOCK_MONOTONIC) };
        debug_assert_eq!(r, 0);
        let r = unsafe { libc::pthread_cond_init(self.inner.condvar.get(), attr.as_ptr()) };
        debug_assert_eq!(r, 0);
        let r = unsafe { libc::pthread_condattr_destroy(attr.as_mut_ptr()) };
        debug_assert_eq!(r, 0);
    }

    #[cfg(any(target_vendor = "apple", target_os = "teeos"))]
    fn init(&self) {}
}

impl Drop for ThreadParker {
    #[inline]
    fn drop(&mut self) {
        // On DragonFly pthread_mutex_destroy() returns EINVAL if called on a
        // mutex that was just initialized with libc::PTHREAD_MUTEX_INITIALIZER.
        // Once it is used (locked/unlocked) or pthread_mutex_init() is called,
        // this behavior no longer occurs. The same applies to condvars.
        unsafe {
            let r = libc::pthread_mutex_destroy(self.inner.mutex.get());
            debug_assert!(r == 0 || r == libc::EINVAL);
            let r = libc::pthread_cond_destroy(self.inner.condvar.get());
            debug_assert!(r == 0 || r == libc::EINVAL);
        }
    }
}
