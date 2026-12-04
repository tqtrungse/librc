/*
 * Copyright (c) 2026 Trung Tran <tqtrungse@gmail.com>.
 *
 * SPDX-License-Identifier: Apache-2.0
 */

use cfg_if::cfg_if;

mod util;

cfg_if! {
    // The `librc_parker_force_pthread` cfg selects the pthread backend on all
    // unix targets. Use it to test that backend on a target with a different
    // backend.
    if #[cfg(all(unix, librc_parker_force_pthread))] {
        #[path = "pthread.rs"]
        mod imp;
    } else if #[cfg(any(
        target_os = "linux",
        target_os = "android",
        target_os = "freebsd",
        target_os = "openbsd",
        all(target_os = "windows", not(target_vendor = "win7")),
    ))] {
        #[path = "futex.rs"]
        mod imp;
    } else if #[cfg(all(target_vendor = "apple", not(miri)))] {
        #[path = "semaphore.rs"]
        mod imp;
    } else if #[cfg(any(
        unix,
        target_os = "teeos",
    ))] {
        #[path = "pthread.rs"]
        mod imp;
    } else {
        compile_error!("Target platform is not supported.");
    }
}

pub use imp::ThreadParker;
