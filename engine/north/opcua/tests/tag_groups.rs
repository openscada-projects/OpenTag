//! TAG-15: the tag group objects of a device in the address space. A described group's folder carries the
//! description, an empty group is a folder a client can browse to, and the NodeIds of the tags are what the dotted
//! names always gave (`ns=2;s=Channel.Device.Group.Tag`).

mod common;

use std::sync::Arc;

use opcua::types::{
    AttributeId, BrowseDescription, BrowseDirection, BrowseResultMask, NodeClass, NodeId, ReferenceTypeId, Variant,
};
use tokio_util::sync::CancellationToken;

use opentag_core::config::{DType, Device, OpcUaServerCfg, Tag, TagGroup};
use opentag_core::health::{HealthStatus, State};
use opentag_core::store::TagStore;
use opentag_core::value::Value;
use opentag_north::plugin::{DeviceStatusReader, NorthContext, NorthPlugin};
use opentag_north_opcua::OpcUaNorth;

use common::{connect, good, nid, read_attr};

fn device() -> Device {
    let tags = vec![
        Tag::new("Level", "40001", DType::Uint16),
        Tag::new("Pump.Speed", "40002", DType::Uint16),
        Tag::new("Pump.Motor.Temp", "40003", DType::Uint16),
    ];
    let mut dev = Device::new("SITE/PLC", "SITE", "PLC", "modbus_tcp", "192.0.2.1", 502, tags);
    let group = |path: &str, d: Option<&str>| TagGroup { description: d.map(str::to_string), ..TagGroup::new(path) };
    dev.groups =
        vec![group("Pump", Some("Feed pump 1")), group("Spare", Some("nothing wired yet")), group("Later.On", None)];
    dev.validate().expect("a valid device");
    dev
}

async fn children(s: &opcua::client::Session, id: &NodeId) -> Vec<(String, NodeClass)> {
    let desc = BrowseDescription {
        node_id: id.clone(),
        browse_direction: BrowseDirection::Forward,
        reference_type_id: ReferenceTypeId::HierarchicalReferences.into(),
        include_subtypes: true,
        node_class_mask: 0,
        result_mask: BrowseResultMask::All as u32,
    };
    let r = s.browse(&[desc], 0, None).await.unwrap();
    let mut out: Vec<(String, NodeClass)> = r[0]
        .references
        .clone()
        .unwrap_or_default()
        .iter()
        .map(|x| (x.browse_name.name.to_string(), x.node_class))
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

async fn description(s: &opcua::client::Session, path: &str) -> String {
    let d = read_attr(s, &nid(path), AttributeId::Description).await;
    match d.value {
        Some(Variant::LocalizedText(text)) => text.text.as_ref().to_string(),
        _ => String::new(),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn group_folders_carry_their_description_and_an_empty_group_is_browsable() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let dev = device();
    let store = Arc::new(TagStore::with_options(64, None));
    let writer = store.register(&dev);
    assert!(writer.update([("Pump.Speed", &good(Value::Int(1450))), ("Pump.Motor.Temp", &good(Value::Int(61)))]));
    let cfg = OpcUaServerCfg {
        enabled: true,
        endpoint: format!("opc.tcp://127.0.0.1:{port}/opentag"),
        anonymous: true,
        update_ms: 20,
        ..OpcUaServerCfg::default()
    };
    let north = OpcUaNorth::new(cfg, vec![dev], &|_| None).unwrap().with_listener(listener);
    let status = DeviceStatusReader::new(|_| Some(HealthStatus { state: State::Ok, last_good: None, errors: 0 }));
    let mut ctx = NorthContext::new("opcua", store.reader(), status);
    let shutdown = CancellationToken::new();
    ctx.shutdown = shutdown.clone();
    let task = tokio::spawn(async move {
        if let Err(e) = Box::new(north).run(ctx).await {
            panic!("plugin: {e}")
        }
    });
    let (s, _h) = connect(port).await;

    // the tags are where the dotted names put them, as without group objects
    let speed = read_attr(&s, &nid("SITE.PLC.Pump.Speed"), AttributeId::Value).await;
    assert_eq!(speed.value, Some(Variant::from(1450u16)));
    let temp = read_attr(&s, &nid("SITE.PLC.Pump.Motor.Temp"), AttributeId::Value).await;
    assert_eq!(temp.value, Some(Variant::from(61u16)));

    // the device holds its groups (the empty ones too) and its tags; the diagnostics folder is the server's own
    let under: Vec<(String, NodeClass)> =
        children(&s, &nid("SITE.PLC")).await.into_iter().filter(|(n, _)| !n.starts_with('_')).collect();
    assert_eq!(
        under,
        [
            ("Later".to_string(), NodeClass::Object),
            ("Level".to_string(), NodeClass::Variable),
            ("Pump".to_string(), NodeClass::Object),
            ("Spare".to_string(), NodeClass::Object),
        ]
    );
    assert_eq!(children(&s, &nid("SITE.PLC.Later")).await, [("On".to_string(), NodeClass::Object)]);
    assert_eq!(children(&s, &nid("SITE.PLC.Later.On")).await, []);
    assert_eq!(children(&s, &nid("SITE.PLC.Spare")).await, []);
    assert_eq!(
        children(&s, &nid("SITE.PLC.Pump")).await,
        [("Motor".to_string(), NodeClass::Object), ("Speed".to_string(), NodeClass::Variable)]
    );

    // a group object's description is the Description attribute of its folder; a group without one has none
    assert_eq!(description(&s, "SITE.PLC.Pump").await, "Feed pump 1");
    assert_eq!(description(&s, "SITE.PLC.Spare").await, "nothing wired yet");
    assert_eq!(description(&s, "SITE.PLC.Pump.Motor").await, "");
    assert_eq!(description(&s, "SITE.PLC.Later.On").await, "");

    shutdown.cancel();
    let _ = task.await;
}

/// A group renamed through the config writer (the code behind `PATCH /api/v1/devices/{id}/groups/{path}`), then loaded
/// and served: an array tag of the group (D-471) is an array variable under the new path, with its shape and its
/// value, and nothing is left under the old path.
#[tokio::test(flavor = "multi_thread")]
async fn an_array_tag_of_a_renamed_group_is_served_as_an_array_under_the_new_path() {
    use opentag_core::config::audit::{Actor, AuditLog};
    use opentag_core::config::writes::ConfigWriter;
    use opentag_core::config::{config_revision, load_config};
    use serde_json::json;

    let dir = std::env::temp_dir().join(format!("opentag-opcua-renamed-group-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let project = json!({"version": 2, "revision": 1, "name": "p", "title": "T", "channels": [{"name": "SITE", "devices": [
        {"id": "SITE/PLC", "channel": "SITE", "name": "PLC", "driver": "modbus_tcp", "host": "192.0.2.1", "port": 502,
         "tags": [
            {"name": "Curve.Points", "address": "40010", "dtype": "int16", "array": [3]},
            {"name": "Curve.Sub.Grid", "address": "40020", "dtype": "float32", "array": [2, 2]},
            {"name": "Curve.Code", "address": "40030", "dtype": "bcd16"},
            {"name": "Level", "address": "40001", "dtype": "uint16"}],
         "groups": [{"path": "Curve", "description": "Pump curve"}]}]}]});
    std::fs::write(dir.join("project.json"), serde_json::to_string_pretty(&project).unwrap()).unwrap();
    std::fs::write(dir.join("node.yaml"), "instance: t\n").unwrap();
    load_config(&dir).expect("the project loads");
    let audit = AuditLog::new(Some(dir.join("audit.jsonl")));
    let actor = Actor { who: "ops".into(), role: "admin".into(), via: "api".into() };
    let rev = config_revision(&dir);
    ConfigWriter::new(dir.clone())
        .update_group(&audit, &actor, "SITE/PLC", "Curve", &json!({"name": "Profile"}), Some(&rev))
        .expect("the rename");
    let loaded = load_config(&dir).expect("the renamed project loads");
    let dev = loaded.devices().find(|d| d.id == "SITE/PLC").unwrap().clone();
    assert_eq!(dev.tags.iter().find(|t| t.name == "Profile.Points").unwrap().array, Some(vec![3]));

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let store = Arc::new(TagStore::with_options(64, None));
    let writer = store.register(&dev);
    let ints = |v: &[i64]| Value::List(v.iter().map(|i| Value::Int(*i)).collect());
    let floats = |v: &[f64]| Value::List(v.iter().map(|f| Value::Float(*f)).collect());
    assert!(writer.update([
        ("Profile.Points", &good(ints(&[10, -20, 30]))),
        ("Profile.Sub.Grid", &good(Value::List(vec![floats(&[1.0, 2.0]), floats(&[3.0, 4.5])]))),
        ("Profile.Code", &good(Value::Int(1234))),
    ]));
    let cfg = OpcUaServerCfg {
        enabled: true,
        endpoint: format!("opc.tcp://127.0.0.1:{port}/opentag"),
        anonymous: true,
        update_ms: 20,
        ..OpcUaServerCfg::default()
    };
    let north = OpcUaNorth::new(cfg, vec![dev], &|_| None).unwrap().with_listener(listener);
    let status = DeviceStatusReader::new(|_| Some(HealthStatus { state: State::Ok, last_good: None, errors: 0 }));
    let mut ctx = NorthContext::new("opcua", store.reader(), status);
    let shutdown = CancellationToken::new();
    ctx.shutdown = shutdown.clone();
    let task = tokio::spawn(async move {
        if let Err(e) = Box::new(north).run(ctx).await {
            panic!("plugin: {e}")
        }
    });
    let (s, _h) = connect(port).await;
    let elements = |v: opcua::types::DataValue| match v.value {
        Some(Variant::Array(a)) => (a.values.clone(), a.dimensions.clone()),
        other => panic!("not an array: {other:?}"),
    };

    // one dimension: ValueRank 1, ArrayDimensions [3], the value an Int16 array
    let points = nid("SITE.PLC.Profile.Points");
    assert_eq!(read_attr(&s, &points, AttributeId::ValueRank).await.value, Some(Variant::from(1i32)));
    assert_eq!(elements(read_attr(&s, &points, AttributeId::ArrayDimensions).await).0, vec![Variant::from(3u32)]);
    assert_eq!(
        elements(read_attr(&s, &points, AttributeId::Value).await).0,
        vec![Variant::from(10i16), Variant::from(-20i16), Variant::from(30i16)]
    );
    // two dimensions, one level further down
    let grid = nid("SITE.PLC.Profile.Sub.Grid");
    assert_eq!(read_attr(&s, &grid, AttributeId::ValueRank).await.value, Some(Variant::from(2i32)));
    let (values, dims) = elements(read_attr(&s, &grid, AttributeId::Value).await);
    assert_eq!(values.len(), 4);
    assert_eq!(dims, Some(vec![2, 2]));
    // a single value of a new data type next to them, and the group's description on the renamed folder
    let code = nid("SITE.PLC.Profile.Code");
    assert_eq!(read_attr(&s, &code, AttributeId::ValueRank).await.value, Some(Variant::from(-1i32)));
    assert!(read_attr(&s, &code, AttributeId::Value).await.value.is_some());
    assert_eq!(description(&s, "SITE.PLC.Profile").await, "Pump curve");
    // the old path is gone: no variable and no folder
    for old in ["SITE.PLC.Curve.Points", "SITE.PLC.Curve"] {
        let gone = read_attr(&s, &nid(old), AttributeId::NodeClass).await;
        assert_eq!(gone.status, Some(opcua::types::StatusCode::BadNodeIdUnknown), "{old}");
    }

    shutdown.cancel();
    let _ = task.await;
    let _ = std::fs::remove_dir_all(&dir);
}
