/*
 * Copyright (c) 2026 Trung Tran <tqtrungse@gmail.com>.
 *
 * SPDX-License-Identifier: Apache-2.0
 */

use cfg_if::cfg_if;

// The futex backends use `errno`. The pthread backend does not.
#[cfg(all(
    any(
        target_os = "linux",
        target_os = "android",
        target_os = "freebsd",
        target_os = "openbsd"
    ),
    not(librc_parker_force_pthread)
))]
pub(crate) fn errno() -> libc::c_int {
    #[cfg(target_os = "linux")]
    unsafe {
        *libc::__errno_location()
    }
    #[cfg(target_os = "android")]
    unsafe {
        *libc::__errno()
    }
    #[cfg(target_os = "freebsd")]
    unsafe {
        *libc::__error()
    }
    #[cfg(target_os = "openbsd")]
    unsafe {
        *libc::__errno()
    }
}

cfg_if! {
    // These targets use an absolute deadline: the Linux, Android and FreeBSD
    // futex backends, and the pthread backend. The OpenBSD futex backend uses a
    // relative timeout. The Apple semaphore backend uses `dispatch_time`.
    if #[cfg(all(
        any(unix, target_os = "teeos"),
        any(
            librc_parker_force_pthread,
            all(target_vendor = "apple", miri),
            all(not(target_vendor = "apple"), not(target_os = "openbsd"))
        )
    ))] {
    use core::mem::MaybeUninit;
    use std::time::Duration;

    // x32 Linux uses a non-standard type for tv_nsec in timespec.
    // See https://sourceware.org/bugzilla/show_bug.cgi?id=16437
    #[cfg(all(target_arch = "x86_64", target_pointer_width = "32"))]
    #[allow(non_camel_case_types)]
    type tv_nsec_t = i64;
    #[cfg(not(all(target_arch = "x86_64", target_pointer_width = "32")))]
    #[allow(non_camel_case_types)]
    type tv_nsec_t = libc::c_long;

    #[inline]
    pub(crate) fn timeout_to_timespec(timeout: Duration) -> Option<libc::timespec> {
        // Handle overflows early on
        if timeout.as_secs() > libc::time_t::MAX as u64 {
            return None;
        }

        let now = timespec_now();
        let mut nsec = now.tv_nsec + timeout.subsec_nanos() as tv_nsec_t;
        let mut sec = now.tv_sec.checked_add(timeout.as_secs() as libc::time_t);
        if nsec >= 1_000_000_000 {
            nsec -= 1_000_000_000;
            sec = sec.and_then(|sec| sec.checked_add(1));
        }

        sec.map(|sec| libc::timespec {
            tv_nsec: nsec,
            tv_sec: sec,
        })
    }

    #[inline]
    fn timespec_now() -> libc::timespec {
        let mut now = MaybeUninit::<libc::timespec>::uninit();
        let clock = if cfg!(any(target_vendor = "apple", target_os = "teeos")) {
            // Apple and teeos targets do not support pthread_condattr_setclock.
            // Thus the timeout must use CLOCK_REALTIME.
            libc::CLOCK_REALTIME
        } else {
            libc::CLOCK_MONOTONIC
        };
        let r = unsafe { libc::clock_gettime(clock, now.as_mut_ptr()) };
        debug_assert_eq!(r, 0);
        // SAFETY: We know `libc::clock_gettime` has initialized the value.
        unsafe { now.assume_init() }
    }
    }
}
