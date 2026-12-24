# Modbus TCP server

OpenTag can serve its tags as a **Modbus TCP slave**, so a SCADA, HMI or PLC that speaks Modbus can read them. It is
**read-only**: reads (01, 02, 03, 04) are answered from the tag store, and every other function code, the writes 05, 06, 15,
16, 22 and 23 included, is answered with exception 01 (illegal function). A client cannot reach a PLC through it (ADR-0008).

It is off by default. It runs on the active node of a redundant pair only; a standby refuses connections, so a client that
retries finds the other node.

## Configure

In `node.yaml`:

```yaml
modbus_server:
  enabled: true
  bind: 127.0.0.1          # default; anything else needs allow_remote: true
  port: 5020               # 502 is the standard port but needs a privileged bind
  unit_ids: [1]            # unit ids answered; any other gets exception 0B; [] answers every id
  map:
    - {tag: "Water Plant.Tank1.Level_pct",  table: holding,  address: 0, type: float32}
    - {tag: "Water Plant.Tank1.Heartbeat",  table: holding,  address: 2, type: uint32, word_order: little}
    - {tag: "Water Plant.Tank1.Temp_C",     table: input,    address: 0, type: float32}
    - {tag: "Water Plant.Tank1.HighLevel",  table: coils,    address: 0, type: bool}
```

| Setting | Default | Meaning |
|---|---|---|
| `enabled` | `false` | Start the server. |
| `bind`, `port` | `127.0.0.1`, `5020` | Where it listens. |
| `allow_remote` | `false` | Required to bind to anything but loopback. Modbus has no authentication or encryption. |
| `allowed_clients` | `[]` | Client IP addresses that may connect (exact addresses); empty: any. Use it, and a firewall, on a network. |
| `unit_ids` | `[1]` | MBAP unit identifiers answered. |
| `max_connections` | `16` | More connections are closed at once. |
| `idle_timeout_s` | `300` | A connection that sends nothing for this long is closed; `0`: never. |
| `on_bad_quality` | `exception` | A tag without a good value: `exception` answers 04 (server device failure); `zero` returns zeros. |
| `fill_gaps` | `false` | A read across addresses with no tag returns zeros there instead of exception 02. |
| `map` | `[]` | The register map. |
| `quality_block` | off | Registers that say which map entries have no usable value ([below](#quality-block)). |

A map entry: `tag` is `<channel>.<device>.<tag>` as in the OPC UA address space; `table` is `holding` (function 03),
`input` (04), `coils` (01) or `discrete` (02); `address` is the zero-based protocol address; `type` is `bool` (coils and
discrete only) or `int16`, `uint16`, `int32`, `uint32`, `int64`, `uint64`, `float32`, `float64` (holding and input).
A value of more than one register takes consecutive addresses; `word_order: little` puts the low word first (`CDAB`), the
default is the high word first (`ABCD`). Bytes inside a register are always big-endian. Addresses may not overlap within a
table; that and the other mistakes are refused when the file loads.

The values are the tags' engineering values as the tag store holds them (scaling is already applied). A float is rounded to
the nearest integer for an integer type; a value that does not fit its type (a `uint16` of 70000, a string) is not good, and
`on_bad_quality` decides. A tag that is stale or has bad quality is not good either.

A map entry whose tag is not in the project (a device was renamed or removed) is skipped with a log line
(`modbus_server_tag_not_in_project`) instead of stopping the server.

## Generate the map

Nobody needs to write the map by hand. `opentag-engine modbus-map generate` reads the project (`--config DIR`, as `check` does)
and prints the `modbus_server:` block of `node.yaml`, in the format above, for the project's tags:

```bash
opentag-engine modbus-map generate --config /etc/opentag --quality > modbus.yaml     # then put the block into node.yaml
opentag-engine modbus-map generate --config /etc/opentag --channel "Water Plant" --numbers holding --out map.yaml
```

Nothing in the project or in `node.yaml` is changed: you read the block and paste it in. The block loads and passes
`opentag-engine check`. What was left out is printed on stderr, one line per tag with the reason, then the counts
(`6 mapped, 1 skipped`).

| Option | Default | Meaning |
|---|---|---|
| `--channel NAME`, `--device CHANNEL/DEVICE` | all | Only these (repeatable). A name the project does not have is an error. |
| `--unit N` | `1` | The unit id written to `unit_ids`. |
| `--start N` | `0` | The first address of every table. |
| `--numbers input\|holding` | `input` | The table of the numbers. |
| `--bools discrete\|coils` | `discrete` | The table of the bools. |
| `--word-order big\|little` | `big` | Written to every entry of more than one register. |
| `--quality`, `--quality-table`, `--quality-address` | off, `input`, `60000` | Switch on the [quality block](#quality-block). |
| `--format yaml\|csv` | `yaml` | `csv` has one line per point (tag, table, address, type, word order and the quality register and bit): the list to hand to the person who sets up the master. |
| `--out FILE`, `--force` | stdout | Write to a file. An existing file is never replaced without `--force` (exit 1). |

**Rules.** Only enabled channels, devices and tags. The order is channel name, device name, tag name, so the same project gives
the same map whatever order the files list things in; each table counts up from `--start` with no gaps. A tag added later
shifts the addresses after it, so generate once, keep the map, and add new tags by hand (or generate again and check the
masters).

| Tag | In the map as |
|---|---|
| `bool` | `bool` in the discrete (or coils) table |
| `int8`, `int16` | `int16` |
| `uint8`, `uint16`, `bcd16` | `uint16` |
| `int32` | `int32` |
| `uint32`, `bcd32` | `uint32` |
| `int64`, `uint64`, `float32`, `float64` | the same type (4 registers for the 64-bit ones) |
| any number with a scale | `float32` (`float64` for a `float64` tag): the store holds the engineering value, which is not an integer |
| string, date, array, disabled tag | left out, with the reason |
| a path that is ambiguous (device `A.B` with tag `T`, and device `A` with tag `B.T`) | left out |
| a tag that no longer fits below address 65535 (or below the quality block) | left out: "table is full" |

## Quality block

Modbus has no quality. A value that is not usable is exception 04 (or a zero with `on_bad_quality: zero`), which tells a
master only that *something* in its read is wrong. The quality block is a range of registers that tells it **which** points are
wrong, without an exception. It is **off** by default and read-only like everything else.

```yaml
modbus_server:
  quality_block: {enabled: true, table: input, address: 60000}
```

| Setting | Default | Meaning |
|---|---|---|
| `enabled` | `false` | Serve the block. |
| `table` | `input` | `input` (function 04) or `holding` (function 03). |
| `address` | `60000` | Zero-based address of the first register. |

**Layout.** One bit per entry of `map`, 16 to a register. Entry number `n` (the first entry of `map` is 0) is **bit `n mod 16`**
(bit 0 is the least significant bit of the 16-bit word) of the register at **`address + n div 16`**. The block takes
`ceil(entries / 16)` registers; unused bits of the last register are 0.

- bit **1**: the point is **not usable**: its tag has never been read, has bad or stale quality, is not a number, does not fit its
  type (a `uint16` of 70000), or its tag is not in the project (an entry that is skipped at start). The same test decides between
  a value and exception 04 / zero, so a set bit and a failing read always agree.
- bit **0**: the point is good.

With 20 entries the block is two registers; entry 17 is bit 1 of the second register (`address + 1`). The value is read at the
moment of the request, as the values are. Reading the block never gives exception 04, whatever the points are; a read that
mixes the block with values follows the usual rules for the values. The block has to fit below address 65535 and may not
overlap an entry of the same table (refused when the file loads); with `fill_gaps` the block counts as mapped. The block is
for the unit ids the server answers (all see the same map). `modbus-map generate --format csv` lists the register and bit of every
point.

Example: a master reads one register at 60000 and gets `0x0021`: entries 0 and 5 of the map are not usable.

## Exceptions

| Exception | When |
|---|---|
| 01 illegal function | Any function other than 01 to 04, and so every write. |
| 02 illegal data address | The range holds no tag, or has a gap and `fill_gaps` is off. |
| 03 illegal data value | Quantity 0 or above 125 registers (2000 bits); a request of the wrong length. |
| 04 server device failure | A tag in the range has no good value (`on_bad_quality: exception`). |
| 0B gateway target failed | A unit id that is not in `unit_ids`. |

A frame with a protocol id other than 0 or an impossible length closes the connection.

## Check it

```bash
opentag-engine check --config /etc/opentag          # the map is validated with the rest of node.yaml
```

Read it with any Modbus client; `modpoll` from the command line, for example:

```bash
modpoll -m tcp -p 5020 -a 1 -t 4:float -r 1 -c 1 127.0.0.1     # holding register 0 as float32
```

(`modpoll` counts registers from 1, the protocol address is one less.)

## Status

The node says whether the server listens, what it serves and what it has done, and why it is not listening when it is not.
The settings stay in `node.yaml`; nothing here changes them.

- **Web UI:** the [North servers](../web-ui.md#north-servers) page has a card for the server: listening or not (a failure to start
  in red, with the reason), the address and port, the points and the map entries that did not resolve, the connections, the counters.
- **API:** `GET /api/v1/modbus-server/status` (any account), and `GET /api/v1/north-servers` for this server and the three others in one list.
- **`/health`:** `north_servers.modbus` (`enabled`, `running`, `connections`). **`/metrics`:** `modbus_server_connections`,
  `modbus_server_points`, `modbus_server_running`, `modbus_server_requests_total{result="answered"|"refused"}`,
  `modbus_server_refused_commands_total`, `modbus_server_connections_total`, `modbus_server_connections_refused_total` and
  `modbus_server_bytes_total{direction="in"|"out"}`.

```json
{"name": "modbus", "enabled": true, "running": true, "bind": "127.0.0.1", "port": 5020, "listen": "127.0.0.1:5020",
 "since": "2026-12-17T04:09:19.402Z", "last_error": null, "last_error_at": null,
 "points": {"mapped": 2, "unresolved": 1,
            "unresolved_list": [{"tag": "Sim.S1.Gone", "reason": "device Sim.S1 has no tag Gone"}]},
 "connections": {"current": 1, "max": 16, "total": 3, "turned_away": 0, "listed_max": 100, "truncated": false,
                 "listed": [{"peer": "10.0.0.7:50122", "since": "2026-12-17T04:09:20.001Z", "requests": 2, "answered": 1,
                             "refused": 1, "refused_commands": 1, "bytes_in": 24, "bytes_out": 22}]},
 "requests": {"answered": 1, "refused": 1, "refused_commands": 1},
 "exceptions": {"total": 1, "by_code": [{"code": 1, "name": "illegal function", "count": 1}]},
 "malformed_frames": 0, "unit_ids": [1], "bytes": {"in": 24, "out": 22}}
```

| Field | Meaning |
|---|---|
| `running`, `listen`, `since` | the server listens, on which address, since when. A server that is off has `enabled: false` and zeros. |
| `last_error`, `last_error_at` | why the server did not start (the port is taken, the settings are refused): it goes when the server listens. Or the last thing that went wrong while it ran, such as a frame that is not Modbus TCP, with the client's address. |
| `points` | `mapped` points are served; `unresolved` map entries name a tag the project does not have (a renamed or disabled device) and are not served; `unresolved_list` gives each with the reason (at most 100). |
| `connections` | `current` of at most `max`; `total` accepted since the server started; `turned_away` over the limit or from a client that is not in `allowed_clients`. `listed` has at most 100 open connections, the oldest first, each with its own counters. |
| `requests.answered` | requests answered with data. |
| `requests.refused` | requests answered with an exception, whatever the code (`exceptions.by_code`). |
| `requests.refused_commands` | of the refused, the write function codes (05, 06, 15, 16, 21, 22, 23). Another unsupported function is refused too, but is not a command. |
| `malformed_frames` | frames with a protocol id other than 0 or an impossible length (the connection is closed). |

The counters start at zero when the server starts, and again at every reload that changes the server or the devices.

## Limits and not yet

- Read-only by design; there is no setting that turns writes on.
- No authentication, TLS or Modbus/TCP Security: restrict it with `allowed_clients` and a firewall, or run it on loopback
  behind a tunnel.
- A scale or another byte order per entry is not there: the values are the engineering values, `word_order` is per entry and
  the bytes inside a register are always big-endian (the generator writes `--word-order` to every multi-register entry).
- Strings and arrays are not mapped; neither is a bit of a register (use a derived tag to extract the bit).
- The settings are read from `node.yaml` only; the status page and API show what the server does and change nothing. The server
  also logs `modbus_server_started` (with the number of mapped and skipped tags) and `modbus_server_stopped` (connections,
  requests, exceptions).
- Tested against `tokio-modbus` and raw frames; not yet against a commercial SCADA or HMI client.
