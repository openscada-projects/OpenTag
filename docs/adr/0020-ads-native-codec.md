# 0020. ADS: a native read-only codec; a second implementation and pyads as the independent peers

- Status: Accepted
- Date: 2026-12-03
- Deciders: technical lead (owner to confirm at merge)
- Follows: ADR-0018 (Rust-only engine, open source first), ADR-0004 section 5 and ADR-0008 (read-only drivers), ADR-0019 (the pattern)

## Context
Beckhoff TwinCAT PLCs speak ADS (Automation Device Specification) inside AMS (Automation Message Specification), here over
TCP port 48898. The driver has to read device information and state, read variables by symbol name and by index group and
offset, and upload the symbol table so browse can generate tags. Like every OpenTag driver it must be unable to change a
device. ADS is rich in ways to change one: Write, WriteControl (start and stop the PLC), ReadWrite (which is also how a
symbol handle is made and how the sum commands read many variables) and notifications that make the PLC keep state for the
client.

## Decision
1. **A small native codec** (`engine/drivers/ads`, about 3,500 lines with its tests), not a crate. ADR-0018 asks for an open source Rust
   crate first. The candidate was `ads` (ads-rs 0.4.4, MIT/Apache-2.0, Georg Brandl). It passes `cargo deny` and works,
   and it is used here as a test oracle (below). It was not adopted as the driver because it is a blocking client with its
   own reader thread (the engine's drivers are async and are cancelled by dropping a future), its `Client` offers `write`,
   `write_control`, `write_read` and notifications so the read-only rule would rest on a wrapper around a wide API, it has
   no timeout of a single request that closes the connection, and it makes symbol handles with ReadWrite. The codec the
   driver needs is three request types of a few bytes each plus the replies. No C library was considered.
2. **Three requests only.** `codec::Request` has `ReadDeviceInfo` (command 1), `Read` (2) and `ReadState` (4). There is no
   variant for the others, so the driver cannot send them. Symbols are read by their **place** (the symbol table says
   index group, offset and size), not by symbol handle (ReadWrite) and not by the sum commands (ReadWrite), and the symbol
   table is uploaded with plain Reads of index groups 0xF00F, 0xF00B and 0xF00E. When the table changes the driver notices
   by reading the symbol version (0xF008) every `symbol_check_s` and after an error that says an address is gone.
3. **A read-only gate in three layers.** (a) The enum above, and a test that encodes more than 2,000 requests (any index
   group, offset and length) and checks every frame is command 1, 2 or 4. (b) `tests/read_only.rs` scans the driver's
   sources (comments, strings and unit tests blanked) and fails on a name of Write, WriteControl, ReadWrite, a notification,
   a symbol handle, a sum command or the index groups of those; it checks that the only call that writes to the socket
   (`write_all`) is in `conn.rs`, once, with an encoded request. (c) The simulator, the pyads peer and the engine's end to
   end test count what arrived: any command but 1, 2 and 4 fails them. The address parser refuses `write:`, `set:`,
   `notify:`, `sum:` and similar prefixes.
4. **A wrapper for what a TCP client must do.** One request is outstanding at a time; the answer is matched by invoke id
   (an answer with another id is skipped); every request runs under a timeout and a timeout closes the connection (a late
   answer could not be told from the next). Router errors in the AMS header are explained at connect: 6 "target port not
   found" (the AMS port is wrong or the runtime is not started), 7 "target machine not found" (no route for this client's
   NetId in the PLC, with how to add one).
5. **No secrets.** ADS has no password. A PLC lets a client in when its route table has an entry for the client's AMS
   NetId, so the project holds only the PLC's NetId and port, and this client's NetId when it is not the default.
6. **No notifications.** They would be cheaper than polling for fast variables, but they put state in the PLC (a
   notification handle per variable, which the PLC keeps until it is deleted or the connection drops), need AddDeviceNotification
   and DeleteDeviceNotification (commands the read-only rule forbids), and the engine polls by design. Not done.
7. **Tests.** The testkit gets a TwinCAT device (`AdsSim`: the three reads, a symbol table, a data type table, symbol
   version, fault injection, counters of every command that arrives; Write, WriteControl, ReadWrite and notifications are
   counted and refused). The independent checks are listed below. Conformance vectors: addresses, values, and request
   frames as Beckhoff's own AdsLib builds them.

## What is independent, and what is not
- **Golden request frames.** `tests/conformance/ads/frames/requests.json` holds the bytes that Beckhoff's AdsLib sends
  (captured through pyads 3.6.0, which wraps AdsLib) for ReadDeviceInfo, ReadState and three Reads. The encoder must produce
  them byte for byte.
- **pyads' test server** (pyads 3.6.0, MIT, a Python ADS server) is the only open-source ADS server. `tests/peer.rs` runs it
  as a separate process and reads device info, state and variables by index group and offset. It is partial: it answers a
  Read only for the exact index group and offset of a variable it holds (so the peer test turns merging off), it does not
  answer (it raises) a Read it cannot place, and its symbol upload is a stub.
- **ads-rs as an oracle** (`tests/oracle.rs`, dev-dependency only): its client reads the simulator, and its
  `decode_symbol_info` decodes the symbol and data type tables the simulator uploads; the driver's own parsers must agree
  with it field by field. This is the only independent check of the upload formats. It found one thing: ads-rs reads 64 bytes
  of the upload info (Beckhoff's header documents 24), so the simulator pads to 64.
- **Not independent:** the simulator's encoders were written by the same author as the driver's parsers, from Beckhoff's
  documentation. A symbol table from a real TwinCAT (extended flags, attributes, type GUIDs, pointers, references,
  function blocks with methods, enumerations, `WSTRING`, `LTIME`) has not been seen. Nothing here has run against a real PLC.

## Consequences
- The engine gains no runtime dependency; `ads` (and its `zerocopy`, `crossbeam-channel`, `itertools`, `byteorder`,
  `thiserror` tree) is a development dependency of the driver crate. A feature `driver-ads` (default on).
- The peer tests skip with a message where Python with pyads is missing unless `OPENCAP_REQUIRE_ADS_PEER` is set, which
  `.github/workflows/ads-peer.yml` sets after `pip install pyads==3.6.0`.
- If a crate with an async, read-only-by-construction client appears, `conn.rs` and `codec.rs` are the only files to replace.

## Alternatives considered
- `ads` 0.4.4 as the driver: above.
- pyads / AdsLib through FFI: a C++ library with a write API, and the C dependency ADR-0018 allows only when no Rust way works.
- Symbol handles (ReadWrite 0xF003) and sum reads (ReadWrite 0xF080): one round trip for many variables, but ReadWrite is
  the command that can write; a Read of a place needs only the symbol table, and neighbours are merged into one Read.

## Amendment, 2026-12-10 (D-497, D-498): two notification commands are allowed

The lead reviewed this change and keeps it (D-516).

The text above is left as it was written. Decision 6 ("No notifications"), the "three requests only" of decision 2 and the
three-layer gate of decision 3 are changed as follows.

- **Why this is reopened.** The push path (D-460 to D-463) lets a driver deliver changes between scans. For ADS the only
  way to learn of a change between two scans is a device notification, and a TwinCAT's polled variable can change and
  change back inside one scan period. Decision 6 gave "the engine polls by design" as a reason; D-460 ended that.
- **What is allowed: exactly two more commands.** AddDeviceNotification (command 6) and DeleteDeviceNotification (7),
  and only with the transmission mode "on change" (`ADSTRANS_SERVERONCHA`, 4). `codec::Request` now has five variants:
  ReadDeviceInfo (1), Read (2), ReadState (4), AddDeviceNotification (6), DeleteDeviceNotification (7). Write (3),
  WriteControl (5), ReadWrite (9) and any other command still have no variant, so the driver cannot send them. The
  notification frames the PLC sends (command 8) are only received and parsed.
- **The cost, stated plainly.** A notification is state in the PLC: a handle per notified place that the PLC keeps until it
  is deleted or the connection ends. It does not change a variable or the PLC's mode, which is what the rule protects, but
  it is not nothing: a controller has a limited number of handles, and a client that crashes leaves handles until the
  router sees the connection close. The driver deletes its handles on a clean stop and when tags change, adds them again
  after a reconnect, and treats "no more handles" as a reason to poll the rest (D-497).
- **The gate, re-drawn.** (a) The enum, and the fuzz test now checks every frame is command 1, 2, 4, 6 or 7, that an Add
  has 40 bytes of data with the on-change mode and zero reserved bytes, and a Delete 4. (b) `tests/read_only.rs` still fails
  on the names of Write, WriteControl, ReadWrite, a symbol handle, a sum command and their index groups, and on a command
  id of 3, 5, 8, 9 or 10 in `command_id`; the names of the two allowed commands are no longer forbidden. It checks that only
  `codec.rs` and `conn.rs` call `encode_request` and that `write_all` is in `conn.rs` once. (c) The simulator counts every
  command id that arrives; the push tests assert that nothing but 1, 2, 4, 6 and 7 appeared.
- **Still not done.** The server-cycle transmission mode (it is not natural for a change-driven path); symbol handles and
  sum commands (ReadWrite); anything else of the "Not independent" list above. The pyads test server accepts the two
  requests but never sends a notification over TCP, so the stream frames are checked against ads-rs only (D-499).
