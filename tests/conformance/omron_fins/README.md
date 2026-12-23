# Omron FINS conformance vectors

Address vectors for the `omron_fins` driver (ADR-0014, #54). Format 1, area `omron_fins/addresses`; the format and the
fields of `input` and `expected` are in [`../README.md`](../README.md#omron_finsaddresses). Read by
`engine/drivers/omron_fins/tests/address_vectors.rs`.

- `addresses/valid.json`: addresses KEPServerEX accepts for CS1, CJ1 and CJ2, with the area code and the word that go on
  the wire.
- `addresses/invalid.json`: addresses it refuses, with the kind of the error (`syntax`, `range`, `unsupported`).

The expected values were written by hand from two manuals: PTC's *Omron FINS Ethernet Driver* v1.083 (CS1 pp. 57-61, CJ1
pp. 62-66, CJ2 pp. 66-70) for the syntax and the ranges, and Omron W342 5-2-2 for the area codes. They were also
compared with the parser of a FINS simulator that has been removed since (D-159). Write a new vector from the manuals
too, not from what the driver answers.

[`docs/protocols/omron-fins.md`](../../../docs/protocols/omron-fins.md) §5 sums the syntax up. `E0_100` (Omron's own
notation) and `EM100` are refused on purpose: KEPServerEX writes `E00:00100` and `E00100`.
