# 0019. SNMP: the snmp2 crate behind a read-only gate; credentials from environment variables only

- Status: Accepted
- Date: 2026-12-03
- Deciders: technical lead (owner to confirm at merge)
- Follows: ADR-0018 (Rust-only engine, open source first), ADR-0004 section 5 and ADR-0008 (read-only drivers)

## Context
Network devices, UPSs, meters and many gateways expose their data through SNMP. The driver has to speak
v1, v2c and v3 (v3 for the sites that forbid community strings), read with GET, GETNEXT and GETBULK, and
list an agent's tree for tag generation. Like every OpenTag driver it must be unable to change a device.
SNMP also has a secret problem the other drivers have less of: a community string is a password sent
in clear text, and v3 has a user and two passphrases.

## Decision
1. **Use the `snmp2` crate** (0.5.3, MIT OR Apache-2.0, features `tokio`, `crypto-rust`, `heap_buffers`;
   no OpenSSL, no C). ADR-0018 asks for an open source Rust crate first. The candidates were `snmp2` (v1, v2c
   and v3 with MD5 and SHA-1/2 authentication, DES and AES-128/192/256 privacy, async on tokio) and `csnmp`
   (CC0, no v3). Only `snmp2` covers the requirement. cargo-deny passes (licences, bans, sources,
   advisories).
2. **A read-only gate.** `snmp2` also has `set`. Only `engine/drivers/snmp/src/conn.rs` touches the session,
   and it calls `get_many`, `getnext`, `getbulk` and `init`. A test (`tests/read_only.rs`) scans the driver's
   sources and fails on any write call, and the simulator and the engine tests count what reaches the agent:
   one SET or anything else but a read fails them. The address parser refuses `set:`, `write:`, `trap:`
   and `inform:`.
3. **A wrapper for what the crate lacks.** The async session has no timeout and does not skip a late reply, so
   every request runs under `tokio::time::timeout` and, after a timeout or a mismatched reply, the socket is
   replaced (v3 discovery repeated). A reply the crate cannot parse is a communication failure, not a panic.
4. **Credentials only from environment variables.** Parameters hold the names (`community_env`, `username_env`,
   `auth_password_env`, `priv_password_env`), read when the driver connects. The plain keys `community`,
   `username`, `password` and the like are refused at load time, with a message that does not repeat the
   value. No secret is logged, put in an error, in the identity or in a debug print (`Credentials` and
   `Conn` print a fixed text). The KEPServerEX importer leaves the community and passwords behind and says
   which parameters to set.
5. **No MIB files.** Addresses are numeric OIDs, or a name from a small built-in table plus an index.
   Browse names what it knows and numbers the rest. MIB parsing is a feature of its own.
6. **Tests.** An in-process agent in the testkit (v1 and v2c, a BER codec of its own that reproduces a real
   reply byte for byte); net-snmp's `snmpd` as the independent peer, started from the test with a temporary
   configuration (v1, v2c, v3 at every level, wrong credentials, walks compared with `snmpwalk`); golden
   replies captured from `snmpd` as conformance vectors. The peer tests skip with a message where `snmpd` is
   missing unless `OPENCAP_REQUIRE_SNMPD` is set, which the CI workflow sets.

## Consequences
- The engine gains the `snmp2` dependency tree (asn1-rs, nom, RustCrypto) and a feature `driver-snmp`
  (default on).
- v3 is tested against one stack only (the in-process agent speaks v1 and v2c). AES-192/256 key extension and
  SHA-2 authentication are not verified against an independent agent. The driver page says so.
- If `snmp2` is abandoned, the codec can be replaced behind `conn.rs`: nothing else names it.

## Alternatives considered
- `csnmp`: no SNMPv3.
- net-snmp through FFI: a C library with a write API, and the C dependency ADR-0018 only allows when no Rust
  crate works.
- A native codec: more code to keep correct (v3 key localisation, USM, privacy) than the crate, and no
  reason to when the crate works against `snmpd`.

## Amendment (2026-12-10): notifications (D-500, D-501)
The lead reviewed the one datagram this allows and keeps it (D-516).

The driver can receive SNMPv1 traps, v2c traps and informs (`traps: true`), on the push path of ADR-0004. The receiving code is
its own (`trap.rs`, a UDP listener and a strict BER walk of the envelope; `snmp2` only decodes the values, under a guard); nothing
about the choice of `snmp2` changes, and no dependency was added but `chrono`, already in the workspace.

**The read-only gate is widened by exactly one datagram.** Point 2 above said that no source file of the driver may name an
InformRequest or a trap. Receiving them needs the names, and an inform must be acknowledged (RFC 3416 section 4.2.7). Now: `trap.rs`
alone may name `Trap`, `InformRequest` and `MSG_INFORM`; it sends exactly one kind of datagram, the Response to an inform that
passed every check, made by changing the PDU type byte of the received bytes to Response (same request id and bindings, no
longer); `tests/read_only.rs` counts the places that can send (none elsewhere, one there), lists the PDU types the file may name
(0xa2, 0xa4, 0xa6, 0xa7; never SET) and still fails on any SET. The request side (`conn.rs`: `get_many`, `getbulk`, `getnext`, `init`)
is unchanged. SNMPv3 notifications are not supported and `traps` with version 3 is refused: `snmp2` has no receiving side of USM, and
writing one is a decision of its own.
