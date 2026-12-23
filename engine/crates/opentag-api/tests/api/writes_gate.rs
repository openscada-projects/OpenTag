//! What a build **without** the `writes` feature does with the write routes (RFC 0002): they do not exist, and an
//! `operator` token is read-only exactly as a `viewer` is. (With the feature, `opentag-engine/tests/writes_e2e.rs`
//! drives the real routes.)

use crate::client::{ADMIN, OPERATOR};
use crate::engine::api;

#[tokio::test]
async fn without_the_feature_there_is_no_write_route_and_an_operator_is_read_only() {
    let (a, _) = api();
    for path in
        ["/api/v1/writes/request", "/api/v1/writes/off", "/api/v1/writes/maintenance", "/api/v1/writes/w_1/approve"]
    {
        a.post(path).by(OPERATOR).await.expect(403);
        a.post(path).by(ADMIN).await.expect(404);
    }
    for path in ["/api/v1/writes", "/api/v1/writes/status", "/api/v1/writes/w_1"] {
        a.get(path).by(OPERATOR).await.expect(404);
    }
}
