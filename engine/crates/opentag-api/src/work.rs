//! Where the work of a handler runs. The async threads are shared with the pollers, MQTT and the servers (D-656), so a
//! handler that computes much or waits for the disk does it elsewhere.

use std::num::NonZeroUsize;
use std::sync::OnceLock;

use axum::http::StatusCode;
use tokio::sync::Semaphore;
use tokio::task::spawn_blocking;

use crate::answer::Problem;

/// At most this many heavy answers are built at once: half the cores, at least one, so the API cannot take them all.
fn heavy_permits() -> &'static Semaphore {
    static PERMITS: OnceLock<Semaphore> = OnceLock::new();
    PERMITS.get_or_init(|| {
        let cores = std::thread::available_parallelism().map_or(2, NonZeroUsize::get);
        Semaphore::new((cores / 2).max(1))
    })
}

/// Build an answer that takes the processor: a read of the configuration, a document with every device in it. A panic in
/// `f` is a panic of the caller.
pub(crate) async fn off_runtime<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    let _permit = heavy_permits().acquire().await.expect("the semaphore is never closed");
    match spawn_blocking(f).await {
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
