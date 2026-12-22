# DNP3 conformance vectors

For the `dnp3` driver (ADR-0014, ADR-0015, D-321). Format 1 (`../README.md`), read by
`engine/drivers/dnp3/tests/conformance.rs`.

- `addresses/` (`dnp3/addresses`): `input` is `{address, dtype}`; `expected` is `{point, index, attribute[, mask]}` or
  `{error}`. Written by hand from the address grammar of [the driver page](../../../docs/drivers/dnp3/index.md) and
  the address descriptions of PTC's DNP Client driver help.
- `decode/` (`dnp3/decode`): `input.fragment` is a response an **opendnp3 3.1.2** outstation sent
  (`engine/drivers/dnp3/tests/opendnp3_peer`) after the commands in `input.peer`; `expected` is the header, the IIN
  and every point, written from those commands and the peer's variation table, not from OpenTag's decoder. They were
  captured once with a throwaway script; the files are the definition. To capture more, run
  `engine/drivers/dnp3/tests/opendnp3_peer.rs` with `OPENTAG_DNP3_CAPTURE=<file>`.
