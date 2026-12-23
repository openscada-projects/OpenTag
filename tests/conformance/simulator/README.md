# Simulator driver conformance vectors

`vectors.json` pins the address grammar and the value functions of the `simulator` driver (D-071,
[ADR-0014](../../../docs/adr/0014-conformance-by-simulators-and-vectors.md)). The formulas are in
[`docs/driver_params.md`](../../../docs/driver_params.md), section `simulator`. Read by
`engine/drivers/simulator/tests/vectors.rs`. The file has a shape of its own, not format 1 of the
[other areas](../README.md).

- `valid[]`: `{address, dtype, at_ms, expected, params?, reads?, tolerance?, note?}`. Parse `address` for a tag of
  `dtype` with `params` (the device's `params`, default `{}`), compute the value with the clock at `at_ms`
  (milliseconds since 1970-01-01T00:00:00Z) and, for `COUNTER`, the 1-based read count `reads` (default 1).
  The result must equal `expected` exactly and have its JSON type (integer, float, boolean, string); with
  `tolerance`, a float within that absolute difference. float32 values are given as the exact double of the float32.
- `invalid[]`: `{address, dtype, error, params?}`. Parsing must fail with a message that contains `error`.

All data is synthetic. The RANDOM values and the SINE values off the axis were computed by an earlier implementation of the
same formulas; the rest were worked out by hand. No value may change: two nodes, or two runs, that read at the
same instant get the same values (D-071).
