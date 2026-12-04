use std::time::{Duration, Instant};

use librc_parker::ThreadParker;

// All backends must allow an unpark call from a different thread.
const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<ThreadParker>();
};

#[test]
fn park_until_returns_true_on_wake_before_deadline() {
    let parker = ThreadParker::new();
    let start = Instant::now();

    std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(20));
            parker.unpark();
        });

        assert!(parker.park_until(start + Duration::from_secs(5)));
    });

    assert!(start.elapsed() < Duration::from_secs(1));
}

#[test]
fn park_until_returns_false_on_timeout() {
    let parker = ThreadParker::new();
    let start = Instant::now();

    assert!(!parker.park_until(start + Duration::from_millis(50)));

    assert!(start.elapsed() >= Duration::from_millis(40));
}

#[test]
fn park_until_consumes_an_early_wake() {
    let parker = ThreadParker::new();

    parker.unpark();

    assert!(parker.park_until(Instant::now() + Duration::from_secs(5)));
}

#[test]
fn park_until_with_past_deadline_returns_false() {
    let parker = ThreadParker::new();
    let deadline = Instant::now();

    assert!(!parker.park_until(deadline));
    // The state must be EMPTY again, so an unpark call is not lost.
    parker.unpark();
    assert!(parker.park_until(deadline));
    assert!(!parker.park_until(deadline));
}

#[test]
fn park_after_timeout_still_wakes() {
    let parker = ThreadParker::new();

    assert!(!parker.park_until(Instant::now() + Duration::from_millis(20)));

    let start = Instant::now();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(20));
            parker.unpark();
        });

        assert!(parker.park_until(start + Duration::from_secs(5)));
    });

    assert!(start.elapsed() < Duration::from_secs(1));
}
