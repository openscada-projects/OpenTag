//! The catalogue of drivers.

use crate::client::{detail, VIEWER};
use crate::engine::api;

#[tokio::test]
async fn the_list_is_short_and_one_driver_has_its_whole_entry() {
    let (a, _) = api();
    let list = a.read("/api/v1/drivers").await;
    assert_eq!(list["drivers"][0]["name"], "modbus_tcp");
    assert_eq!(list["drivers"][0]["supports_discovery"], false, "{list}");
    assert!(list["drivers"][0].get("params_schema").is_none(), "{list}");
    let one = a.read("/api/v1/drivers/modbus_tcp").await;
    assert_eq!(
        (one["params_schema"]["type"].as_str(), one["address_examples"][0].as_str()),
        (Some("object"), Some("400001"))
    );
    let unknown = a.get("/api/v1/drivers/nope").by(VIEWER).await.expect(404);
    assert!(detail(&unknown).contains("unknown driver"), "{unknown}");
    a.get("/api/v1/drivers").await.expect(401);
}
