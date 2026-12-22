//! A client that closes its connection before it has its answer (D-724). The server drops the future of the answer then,
//! at whatever `await` it has come to; a test does the same when it aborts its request.

use std::future::IntoFuture;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use opentag_api::EngineView;
use opentag_testkit::wait::eventually;
use serde_json::{json, Value};
use tokio::sync::Semaphore;

use crate::client::{people, Api, ADMIN};

/// An engine whose reload waits for the test.
struct Slow {
    begun: AtomicBool,
    go_on: Semaphore,
    done: AtomicBool,
}

impl Slow {
    fn new() -> Arc<Self> {
        Arc::new(Self { begun: AtomicBool::new(false), go_on: Semaphore::new(0), done: AtomicBool::new(false) })
    }
}

#[async_trait]
impl EngineView for Slow {
    async fn reload_by(&self, _who: &str, _via: &str) -> Result<Value, String> {
        self.begun.store(true, Ordering::SeqCst);
        self.go_on.acquire().await.unwrap().forget();
        self.done.store(true, Ordering::SeqCst);
        Ok(json!({"reloaded": true}))
    }

    async fn test_device(&self, _device: Value) -> Result<Value, String> {
        panic!("a fault in the engine");
    }
}

#[tokio::test]
async fn a_reload_runs_to_its_end_without_its_client() {
    let engine = Slow::new();
    let api = Api::bare(engine.clone(), people());
    let client = tokio::spawn(api.post("/api/v1/reload").by(ADMIN).into_future());
    eventually("the reload has begun", 20, || engine.begun.load(Ordering::SeqCst)).await;
    client.abort();
    assert!(client.await.is_err(), "the client is gone");
    engine.go_on.add_permits(1);
    eventually("the reload has come to its end", 20, || engine.done.load(Ordering::SeqCst)).await;
}

/// Its task is not the one of the connection, so the client gets an answer.
#[tokio::test]
async fn a_panic_is_an_answer() {
    let api = Api::bare(Slow::new(), people());
    let said = api.post("/api/v1/devices/test").by(ADMIN).json(json!({})).await.expect(500);
    assert_eq!(said["detail"], "the request failed, a fault of the engine: its output says where");
}
