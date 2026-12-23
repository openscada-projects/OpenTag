//! Where the work of a handler runs. The async threads are shared with the pollers, MQTT and the servers (D-656), so a
//! handler that computes much or waits for the disk does it elsewhere.

use std::num::NonZeroUsize;
use std::sync::OnceLock;

use axum::http::StatusCode;
use tokio::sync::Semaphore;
use tokio::task::spawn_blocking;

use crate::answer::Problem;

/// Half the cores, at least one, so the API cannot take them all.
fn half_the_cores() -> Semaphore {
    let cores = std::thread::available_parallelism().map_or(2, NonZeroUsize::get);
    Semaphore::new((cores / 2).max(1))
}

/// At most this many heavy answers are built at once.
fn heavy_permits() -> &'static Semaphore {
    static PERMITS: OnceLock<Semaphore> = OnceLock::new();
    PERMITS.get_or_init(half_the_cores)
}

/// Build an answer that takes the processor: a read of the configuration, a document with every device in it. A panic in
/// `f` is a panic of the caller.
pub(crate) async fn off_runtime<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    under(heavy_permits(), f).await
}

/// The permit goes with the work, which goes on when the client that asked for it has left.
async fn under<T: Send + 'static>(permits: &'static Semaphore, f: impl FnOnce() -> T + Send + 'static) -> T {
    let permit = permits.acquire().await.expect("the semaphore is never closed");
    let work = move || {
        let _permit = permit;
        f()
    };
    match spawn_blocking(work).await {
        Ok(v) => v,
        Err(e) => std::panic::resume_unwind(e.into_panic()),
    }
}

/// Do something that waits for the disk or for a lock: a change, an entry of the audit log, a query. A panic in `f` is a
/// 500 that says "{what} failed".
pub(crate) async fn blocking<T: Send + 'static>(
    what: &str,
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Problem> {
    let done = spawn_blocking(f).await;
    done.map_err(|e| Problem::new(StatusCode::INTERNAL_SERVER_ERROR, format!("{what} failed: {e}")))
}

/// [`blocking`] for a read of the history, which can compute for seconds. They have a limit of their own, so the other heavy
/// answers do not wait for them.
pub(crate) async fn read_history<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, Problem> {
    static PERMITS: OnceLock<Semaphore> = OnceLock::new();
    let permit = PERMITS.get_or_init(half_the_cores).acquire().await.expect("the semaphore is never closed");
    let work = move || {
        let _permit = permit;
        f()
    };
    blocking("the read of the history", work).await
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use opentag_testkit::wait::eventually;

    use super::*;

    #[tokio::test]
    async fn work_whose_client_has_left_still_counts() {
        static ONE: Semaphore = Semaphore::const_new(1);
        let (begun, has_begun) = mpsc::channel();
        let (go_on, may_go_on) = mpsc::channel::<()>();
        let client = tokio::spawn(under(&ONE, move || {
            begun.send(()).unwrap();
            may_go_on.recv().unwrap();
        }));
        eventually("the work has begun", 20, || has_begun.try_recv().is_ok()).await;
        client.abort();
        assert!(client.await.is_err(), "the client is gone");
        assert_eq!(ONE.available_permits(), 0, "the work goes on");
        go_on.send(()).unwrap();
        eventually("the permit is back", 20, || ONE.available_permits() == 1).await;
    }
}
