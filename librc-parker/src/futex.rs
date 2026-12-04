/*
 * Copyright (c) 2026 Trung Tran <tqtrungse@gmail.com>.
 *
 * SPDX-License-Identifier: Apache-2.0
 */

#[cfg(any(target_os = "linux", target_os = "android", target_os = "openbsd"))]
use core::ptr::null;
#[cfg(any(target_os = "freebsd", target_os = "openbsd"))]
use core::ptr::null_mut;
use core::sync::atomic::{AtomicU32, Ordering};
#[cfg(target_os = "freebsd")]
use core::{ffi::c_void, ptr::without_provenance_mut};
use std::time::{Duration, Instant};
#[cfg(target_os = "windows")]
use {
    core::ffi::c_void,
    std::sync::OnceLock,
    windows_sys::Win32::Foundation::{ERROR_TIMEOUT, GetLastError},
    windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryA},
    windows_sys::Win32::System::Threading::{INFINITE, WakeByAddressAll, WakeByAddressSingle},
};

#[cfg(feature = "util")]
use librc_util::unlikely;

// The `librc-util` dependency is optional. Use the same hint when it is off.
#[cfg(not(feature = "util"))]
#[inline(always)]
fn unlikely(value: bool) -> bool {
    if value {
        core::hint::cold_path();
    }
    value
}

#[cfg(unix)]
use crate::util::errno;
#[cfg(any(target_os = "linux", target_os = "android", target_os = "freebsd"))]
use crate::util::timeout_to_timespec;

const PARKED: u32 = u32::MAX;
const EMPTY: u32 = 0;
const NOTIFIED: u32 = 1;

/// The platform thread parker implementation.
pub struct ThreadParker {
    state: AtomicU32,
}

impl ThreadParker {
    #[allow(clippy::new_without_default)]
    #[inline]
    pub fn new() -> ThreadParker {
        ThreadParker {
            state: AtomicU32::new(EMPTY),
        }
    }

    // /// Prepares the parker. This should be called before adding it to the queue.
    // #[inline]
    // pub fn prepare_park(&self) {
    //     self.state.fetch_or(PARKED, Ordering::Relaxed);
    // }

    // /// Checks if the park timed out. This should be called while holding the
    // /// queue lock after `park_until` has returned false.
    // #[inline]
    // pub fn timed_out(&self) -> bool {
    //     self.state.load(Ordering::Relaxed) != 0
    // }

    /// Parks the thread until it is unparked. This should be called after it has
    /// been added to the queue, after unlocking the queue.
    #[inline]
    pub fn park(&self) {
        if self.state.fetch_sub(1, Ordering::Acquire) == NOTIFIED {
            return;
        }
        loop {
            wait(&self.state, PARKED);
            // Change NOTIFIED=>EMPTY and return in that case.
            if self
                .state
                .compare_exchange(NOTIFIED, EMPTY, Ordering::Acquire, Ordering::Acquire)
                .is_ok()
            {
                return;
            } else {
                // Spurious wake up. We loop to try again.
            }
        }
    }

    /// Parks the thread until it is unparked or the timeout is reached. This
    /// should be called after it has been added to the queue, after unlocking
    /// the queue.
    ///
    /// Returns TRUE if we were unparked, FALSE if we timed out.
    #[inline]
    pub fn park_until(&self, timeout: Instant) -> bool {
        // Change NOTIFIED=>EMPTY or EMPTY=>PARKED, and directly return in the
        // first case.
        if self.state.fetch_sub(1, Ordering::Acquire) == NOTIFIED {
            return true;
        }

        loop {
            let now = Instant::now();
            if timeout <= now {
                match self.state.swap(EMPTY, Ordering::Acquire) {
                    NOTIFIED => return true, // We got a timeout, but luckily another thread just unparked it.
                    PARKED => return false,  // Actual timeout, safely returned state to EMPTY.
                    _ => unreachable!("Inconsistent thread parker state"),
                }
            }
            wait_until(&self.state, PARKED, timeout - now);
            // Change NOTIFIED=>EMPTY and return in that case.
            if self
                .state
                .compare_exchange(NOTIFIED, EMPTY, Ordering::Acquire, Ordering::Acquire)
                .is_ok()
            {
                return true;
            } else {
                // Spurious wake up. We loop to try again.
            }
        }
    }

    /// Handle for a thread that is about to be unparked. We need to mark the thread
    /// as unparked while holding the queue lock, but we delay the actual unparking
    /// until after the queue lock is released.
    ///
    /// Wakes up the parked thread. This should be called after the queue lock is
    /// released to avoid blocking the queue for too long.
    #[inline]
    pub fn unpark(&self) {
        // Change PARKED=>NOTIFIED, EMPTY=>NOTIFIED, or NOTIFIED=>NOTIFIED, and
        // wake the thread in the first case.
        //
        // Note that even NOTIFIED=>NOTIFIED results in a White. This is on
        // purpose, to make sure every unpark() has a release-acquire ordering
        // with park().
        if self.state.swap(NOTIFIED, Ordering::Release) == PARKED {
            wake_one(&self.state);
        }
    }
}

//================
// Linux & android
//================

#[cfg(any(target_os = "linux", target_os = "android"))]
#[inline]
fn wait_until(atom: &AtomicU32, expected: u32, duration: Duration) -> bool {
    // Keep the timespec in a local variable. The syscall reads it through a
    // pointer, so it must live until the syscall returns.
    let abs_timespec = timeout_to_timespec(duration);
    let abs_timespec_ptr = abs_timespec
        .as_ref()
        .map_or(null(), |abs_timespec| abs_timespec as *const libc::timespec);

    let code = unsafe {
        libc::syscall(
            libc::SYS_futex,
            atom as *const AtomicU32,
            // Without FUTEX_CLOCK_REALTIME, FUTEX_WAIT_BITSET uses CLOCK_MONOTONIC.
            // This is the clock of `timeout_to_timespec`.
            libc::FUTEX_WAIT_BITSET | libc::FUTEX_PRIVATE_FLAG,
            expected,
            abs_timespec_ptr as *const libc::c_void,
            0,
            // FUTEX_BITSET_MATCH_ANY. The libc crate does not define it for Android.
            !0u32,
        )
    };

    debug_assert!(code == 0 || code == -1);
    if unlikely(code == -1) {
        debug_assert!(
            errno() == libc::EINTR
                || errno() == libc::EAGAIN
                || (!abs_timespec_ptr.is_null() && errno() == libc::ETIMEDOUT)
        );
        return !abs_timespec_ptr.is_null() && errno() == libc::ETIMEDOUT;
    }
    false
}

#[cfg(any(target_os = "linux", target_os = "android"))]
#[inline]
fn wait(atom: &AtomicU32, expected: u32) {
    // https://man7.org/linux/man-pages/man2/futex.2.html
    let code = unsafe {
        libc::syscall(
            libc::SYS_futex,
            atom as *const AtomicU32,
            libc::FUTEX_WAIT | libc::FUTEX_PRIVATE_FLAG,
            expected,
            // The syscall is variadic. Thus the pointer type must be explicit.
            null::<libc::timespec>(),
        )
    };

    debug_assert!(code == 0 || code == -1);
    if unlikely(code == -1) {
        debug_assert!(errno() == libc::EINTR || errno() == libc::EAGAIN);
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
#[inline]
fn wake_one(ptr: *const AtomicU32) {
    let code = unsafe {
        libc::syscall(
            libc::SYS_futex,
            ptr,
            libc::FUTEX_WAKE | libc::FUTEX_PRIVATE_FLAG,
            1i32,
        )
    };

    debug_assert!(code == 0 || code == 1 || code == -1);
    if unlikely(code == -1) {
        debug_assert_eq!(errno(), libc::EFAULT);
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
#[allow(
    dead_code,
    reason = "No code calls it now. It is for a future unpark_all."
)]
#[inline]
fn wake_all(ptr: *const AtomicU32) {
    let code = unsafe {
        libc::syscall(
            libc::SYS_futex,
            ptr,
            libc::FUTEX_WAKE | libc::FUTEX_PRIVATE_FLAG,
            i32::MAX,
        )
    };

    debug_assert!(code >= 0 || code == -1);
    if unlikely(code == -1) {
        debug_assert_eq!(errno(), libc::EFAULT);
    }
}

//=========
// Free BSD
//=========

#[cfg(target_os = "freebsd")]
#[inline]
fn wait_until(atom: &AtomicU32, expected: u32, duration: Duration) -> bool {
    // UMTX_OP_WAIT_UINT_PRIVATE reads an absolute CLOCK_MONOTONIC deadline from
    // a `_umtx_time` in `uaddr2`. `uaddr` contains the size of that struct.
    // Keep the struct in a local variable, so it lives until the syscall returns.
    let umtx_timeout = timeout_to_timespec(duration).map(|abs_timespec| libc::_umtx_time {
        _timeout: abs_timespec,
        _flags: libc::UMTX_ABSTIME,
        _clockid: libc::CLOCK_MONOTONIC as u32,
    });
    let (umtx_timeout_size, umtx_timeout_ptr) = match umtx_timeout.as_ref() {
        Some(umtx_timeout) => (
            without_provenance_mut::<c_void>(size_of::<libc::_umtx_time>()),
            umtx_timeout as *const libc::_umtx_time as *mut c_void,
        ),
        None => (null_mut(), null_mut()),
    };

    let code = unsafe {
        libc::_umtx_op(
            atom as *const AtomicU32 as *mut _,
            libc::UMTX_OP_WAIT_UINT_PRIVATE,
            expected as libc::c_ulong,
            umtx_timeout_size,
            umtx_timeout_ptr,
        )
    };

    debug_assert!(code == 0 || code == -1);
    if unlikely(code == -1) {
        debug_assert!(
            errno() == libc::EINTR
                || errno() == libc::EAGAIN
                || (umtx_timeout.is_some() && errno() == libc::ETIMEDOUT)
        );
        return umtx_timeout.is_some() && errno() == libc::ETIMEDOUT;
    }
    false
}

#[cfg(target_os = "freebsd")]
#[inline]
fn wait(atom: &AtomicU32, expected: u32) {
    let code = unsafe {
        libc::_umtx_op(
            atom as *const AtomicU32 as *mut _,
            libc::UMTX_OP_WAIT_UINT_PRIVATE,
            expected as libc::c_ulong,
            null_mut(),
            null_mut(),
        )
    };

    debug_assert!(code == 0 || code == -1);
    if unlikely(code == -1) {
        debug_assert!(errno() == libc::EINTR || errno() == libc::EAGAIN);
    }
}

#[cfg(target_os = "freebsd")]
#[inline]
fn wake_one(ptr: *const AtomicU32) {
    let code = unsafe {
        libc::_umtx_op(
            ptr as *mut _,
            libc::UMTX_OP_WAKE_PRIVATE,
            1,
            null_mut(),
            null_mut(),
        )
    };

    debug_assert!(code == 0 || code == 1 || code == -1);
    if unlikely(code == -1) {
        debug_assert_eq!(errno(), libc::EFAULT);
    }
}

#[cfg(target_os = "freebsd")]
#[allow(
    dead_code,
    reason = "No code calls it now. It is for a future unpark_all."
)]
#[inline]
fn wake_all(ptr: *const AtomicU32) {
    let code = unsafe {
        libc::_umtx_op(
            ptr as *mut _,
            libc::UMTX_OP_WAKE_PRIVATE,
            i32::MAX as libc::c_ulong,
            null_mut(),
            null_mut(),
        )
    };

    debug_assert!(code >= 0 || code == -1);
    if unlikely(code == -1) {
        debug_assert_eq!(errno(), libc::EFAULT);
    }
}

//=========
// Open BSD
//=========

#[cfg(target_os = "openbsd")]
fn wait_until(atom: &AtomicU32, expected: u32, duration: Duration) -> bool {
    // FUTEX_WAIT on OpenBSD reads a relative timeout. A duration that is too
    // large for `time_t` gets the maximum value.
    let rel_timespec = libc::timespec {
        tv_sec: duration.as_secs().try_into().unwrap_or(libc::time_t::MAX),
        tv_nsec: duration.subsec_nanos() as libc::c_long,
    };

    let code = unsafe {
        libc::futex(
            atom as *const AtomicU32 as *mut u32,
            libc::FUTEX_WAIT,
            expected as i32,
            &rel_timespec,
            null_mut(),
        )
    };

    // Return TRUE on a timeout, as on the other targets.
    code == -1 && errno() == libc::ETIMEDOUT
}

#[cfg(target_os = "openbsd")]
fn wait(atom: &AtomicU32, expected: u32) {
    unsafe {
        libc::futex(
            atom as *const AtomicU32 as *mut u32,
            libc::FUTEX_WAIT,
            expected as i32,
            null(),
            null_mut(),
        )
    };
}

#[cfg(target_os = "openbsd")]
fn wake_one(ptr: *const AtomicU32) {
    let code = unsafe { libc::futex(ptr as *mut u32, libc::FUTEX_WAKE, 1, null(), null_mut()) };
    // FUTEX_WAKE returns the number of woken threads. Zero is not an error.
    if unlikely(code < 0) {
        debug_assert_eq!(errno(), libc::EFAULT);
    }
}

#[cfg(target_os = "openbsd")]
#[allow(
    dead_code,
    reason = "No code calls it now. It is for a future unpark_all."
)]
fn wake_all(ptr: *const AtomicU32) {
    unsafe {
        libc::futex(
            ptr as *mut u32,
            libc::FUTEX_WAKE,
            i32::MAX,
            null(),
            null_mut(),
        );
    };
}

//========
// Windows
//========

#[cfg(target_os = "windows")]
static WAIT_ON_ADDRESS_PTR: OnceLock<Option<WaitOnAddressFn>> = OnceLock::new();

#[cfg(target_os = "windows")]
fn get_cached_ptr() -> Option<WaitOnAddressFn> {
    *WAIT_ON_ADDRESS_PTR.get_or_init(get_wait_on_address_ptr)
}

#[cfg(target_os = "windows")]
type WaitOnAddressFn = unsafe extern "system" fn(
    address: *const c_void,
    compare_address: *const c_void,
    address_size: usize,
    milliseconds: u32,
) -> i32;

#[cfg(target_os = "windows")]
fn get_wait_on_address_ptr() -> Option<WaitOnAddressFn> {
    unsafe {
        let mut h_module = LoadLibraryA(c"api-ms-win-core-synch-l1-2-0.dll".as_ptr().cast());
        if h_module.is_null() {
            h_module = LoadLibraryA(c"kernelbase.dll".as_ptr().cast());
        }
        if h_module.is_null() {
            return None;
        }
        let addr = GetProcAddress(h_module, c"WaitOnAddress".as_ptr().cast());
        addr.map(|ptr| std::mem::transmute::<_, WaitOnAddressFn>(ptr))
    }
}

#[cfg(target_os = "windows")]
#[inline]
fn wait_until(atom: &AtomicU32, expected: u32, duration: Duration) -> bool {
    let atom_ptr: *const AtomicU32 = atom;
    let expected_ptr: *const u32 = &expected;
    let timeout = duration
        .as_secs()
        .checked_mul(1000)
        .and_then(|x| x.checked_add((duration.subsec_nanos() as u64).div_ceil(1000000)))
        .map(|ms| {
            if ms > u32::MAX as u64 {
                INFINITE
            } else {
                ms as u32
            }
        })
        .unwrap_or(INFINITE);

    // https://learn.microsoft.com/en-us/windows/win32/api/synchapi/nf-synchapi-waitonaddress
    match get_cached_ptr() {
        Some(wait_on_address_fn) => {
            let success = unsafe {
                wait_on_address_fn(
                    atom_ptr.cast(),
                    expected_ptr.cast(),
                    size_of::<u32>(),
                    timeout,
                )
            };
            if unlikely(success == false.into()) {
                let err = unsafe { GetLastError() };
                debug_assert_eq!(err, ERROR_TIMEOUT);
                return err == ERROR_TIMEOUT;
            }
            false
        }
        None => panic!("only support from Windows 8"),
    }
}

#[cfg(target_os = "windows")]
#[inline]
fn wait(atom: &AtomicU32, expected: u32) {
    wait_until(atom, expected, Duration::MAX);
}

#[cfg(target_os = "windows")]
#[inline]
fn wake_one(atom_ptr: *const AtomicU32) {
    unsafe { WakeByAddressSingle(atom_ptr.cast()) };
}

#[cfg(target_os = "windows")]
#[allow(
    dead_code,
    reason = "No code calls it now. It is for a future unpark_all."
)]
#[inline]
fn wake_all(atom_ptr: *const AtomicU32) {
    unsafe { WakeByAddressAll(atom_ptr.cast()) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_until_sleeps_until_deadline() {
        let atom = AtomicU32::new(PARKED);
        let duration = Duration::from_millis(200);
        let start = Instant::now();

        // No thread changes the value, so only the timeout ends the wait.
        // A clock mismatch makes the wait return immediately.
        while !wait_until(&atom, PARKED, duration.saturating_sub(start.elapsed())) {}

        assert!(start.elapsed() >= duration);
        assert_eq!(atom.load(Ordering::Relaxed), PARKED);
    }
}
