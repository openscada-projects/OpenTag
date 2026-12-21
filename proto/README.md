# `proto/`

`third_party/sparkplug_b.proto` is the Eclipse Tahu Sparkplug B protobuf schema, vendored unmodified (EPL-2.0, see
`third_party/README.md`). `engine/north/sparkplug/build.rs` compiles it with `protox` (pure Rust, no `protoc` needed) and
generates the Rust types with `prost`.

The engine's own out-of-process plugin protocol (`opentag.plugin.v1`) and the Python driver host that spoke it were
removed (D-170); this directory no longer holds a plugin contract.
