//! Waiting for a condition, not for a time: a test never sleeps and hopes that something has happened by then.
//!
//! A test says what it waits for and how long that may take on a slow and busy machine, and goes on as soon as it holds. The
//! limit is generous on purpose, because it costs nothing while the code is right. When it runs out the test fails at its
//! own line and names what did not happen.

use std::future::Future;
use std::panic::Location;
use std::time::{Duration, Instant};

/// Blocks until `ok` holds, at most `secs` seconds, and says how long it took. For a test without a runtime, and for one
/// that looks at a whole engine from outside.
#[track_caller]
pub fn until(what: &str, secs: impl Into<f64>, mut ok: impl FnMut() -> bool) -> Duration {
    let limit = Duration::from_secs_f64(secs.into());
    let started = Instant::now();
    while !ok() {
        assert!(started.elapsed() < limit, "timed out after {limit:?} waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
    started.elapsed()
}

/// [`until`] for an async test: the other tasks of the runtime go on while it waits.
#[track_caller]
pub fn eventually<'a>(
    what: &'a str,
    secs: impl Into<f64>,
    mut ok: impl FnMut() -> bool + 'a,
) -> impl Future<Output = Duration> + 'a {
    let limit = Duration::from_secs_f64(secs.into());
    let test = Location::caller();
    async move {
        let started = Instant::now();
        while !ok() {
            assert!(started.elapsed() < limit, "timed out after {limit:?} waiting for {what} ({test})");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        started.elapsed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_goes_on_as_soon_as_the_condition_holds() {
        let mut looks = 0;
        let took = until("the third look", 60, || {
            looks += 1;
            looks == 3
        });
        assert_eq!(looks, 3);
        assert!(took < Duration::from_secs(30), "{took:?}");
    }

    #[test]
    #[should_panic(expected = "timed out after 100ms waiting for something that never happens")]
    fn it_gives_up_and_says_what_did_not_happen() {
        until("something that never happens", 0.1, || false);
    }

    #[tokio::test]
    async fn the_other_tasks_go_on_while_an_async_test_waits() {
        let (tx, mut rx) = tokio::sync::oneshot::channel();
        tokio::spawn(async move { tx.send(()) });
        eventually("the other task to have run", 60, || rx.try_recv().is_ok()).await;
    }

    #[tokio::test]
    #[should_panic(expected = "wait.rs")]
    async fn an_async_test_that_gives_up_names_its_own_line() {
        eventually("something that never happens", 0.1, || false).await;
    }
}
