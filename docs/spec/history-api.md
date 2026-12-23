# History API: reading logged values back (issue #443)

`GET /api/v1/history` returns what the data logger (`data-logger.md`) wrote for one tag, so a dashboard, a report or a script
does not need its own database client. This note is the design; decisions D-690 to D-695 and D-746 in `docs/decisions.md`.

## 1. Which destinations can be read back

| Destination | Read back | Why |
|---|---|---|
| **SQLite** | **yes** (this version) | The file is on the node, so the engine can open it itself, read-only, without a credential, a driver or a network hop. WAL mode (D-284) lets a reader and the logger's writer work at once. |
| PostgreSQL, ODBC | no | The logger holds the credentials only to *write*; a read path would need a second connection pool, TLS and per-dialect SQL (the ODBC dialects differ in `LIMIT`, `TOP`, `ROWNUM`, time casts, date truncation) and would put the historian's load on the engine. The database already has a query language: read it there. |
| CSV | no | A file per rotation, no index, no types; a "read" is a scan of text files. |
| InfluxDB | not a destination | There is no InfluxDB destination (data-logger.md section 9); nothing to read. If one is added it brings its own read path. |

A **wide** group (one row per firing, one column per tag) is not read either: the column of a tag depends on `columns` and the
type on the tag, and a narrow table is the one shape a generic query can rely on. A group is read when it is narrow, its
destination is SQLite, and (unless `logger` names it) it is enabled.

## 2. Request

`GET /api/v1/history?tag=<ref>&from=<RFC3339>&to=<RFC3339>[&logger=<id>][&interval=<n>[smhd]][&agg=...][&limit=][&cursor=][&before=true]`

- `tag`: `Channel/Device/Tag`, required. `from` (inclusive) and `to` (exclusive): RFC 3339 with any offset, required, `from < to`.
- `logger`: the **id of the log group**. Without it the route takes the one enabled narrow SQLite group whose `select` matches the
  tag (the patterns of the streams, also `group:` and `device:`, `exclude` applied); none is a 404, several a 400 that lists them.
- No `interval`: raw rows. `interval` (`30s`, `5m`, `1h`, `1d`; whole seconds, 1 s to 366 d): buckets, computed by SQLite. `agg` is
  a comma list of `min,max,avg,first,last,count,quality` (default `min,max,avg,count`) and needs `interval`.
- `limit`: rows a page (default 1000, at most 10 000) or buckets a page (default 1000, at most 5 000). `cursor`: the `next_cursor`
  of the last answer, with the other parameters unchanged.
- `before=true`: also `before`, the last row before `from` (D-746). A group that writes on change may have written the value that held
  when the range began long before it.

## 3. Answer

```json
{"tag": "Plant A/PLC1/LEVEL", "logger": "tanks", "table": "plant", "from": "...", "to": "...", "interval_s": null, "limit": 1000,
 "retain_days": 30, "rows": [{"time": "2026-03-01T10:00:00.000000Z", "value": 1.0, "text": null, "quality": "good"}],
 "next_cursor": null}
```

Rows come in time order (ties in the order they were written) with the stored `value`, `text` and `quality`: a value that was not good is
`value: null`, a text tag has `text`. Buckets (`"buckets"` instead of `"rows"`): `start` (aligned to the Unix epoch, so the first bucket
may begin before `from`), the aggregates asked for, and `not_good`, how many rows of the bucket have a quality other than `good`.
`count` and the other aggregates use the rows that have a numeric value, so a bucket with only bad rows has `count: 0` and nulls.
`first` and `last` are by time. Buckets with no rows are left out (no gap filling). `quality` is the quality of the last row of the bucket,
with a value or without: `last` alone would let a value hold through the hours in which a device did not answer.

`before` (with `before=true`) is a row, or `null` when there is none. The table has no index on the tag, so the 200 000 rows before the
range are looked at, of all tags, and no more: a row further back is not found.

## 4. Bounds

Every limit is checked before anything is read; a request over one is a **400** whose message names the limit and what to change.

| Limit | Value |
|---|---|
| range `to - from` | 366 days |
| buckets in the range (`range / interval`) | 100 000 |
| rows a page | 10 000 |
| buckets a page | 5 000 |
| one statement | 5 s, then it is interrupted (503) |
| concurrent reads | the API's heavy-handler pool (D-656), at most half the cores |

**Cursors.** Raw: `(time, rowid)` of the last row; the next page is a keyset query, so a row written meanwhile does not shift the
pages and none is repeated. Buckets: a page covers `limit` buckets of *time*, so one statement reads a bounded part of the table; the
cursor is the start of the next stretch. A page of sparse data may therefore hold fewer than `limit` buckets, or none, and still have a
`next_cursor`: follow it until it is `null`.

## 5. Not blocking the logger

- The reader opens its **own read-only connection** (`SQLITE_OPEN_READ_ONLY`, `query_only`) for each call and closes it. The logger's
  writer keeps its connection (WAL, `synchronous=FULL`); in WAL a reader sees a snapshot, never takes the write lock, and the writer
  never waits for a reader. `busy_timeout` is 1 s on the reader's side only.
- The 5 s interrupt (from a watchdog thread, `sqlite3_interrupt`) means a reader never holds a snapshot long enough to keep the WAL
  from being checkpointed.
- The read runs through `off_runtime` (D-656): not on the poller threads, and never more than half the cores at once.
- The sink creates an **index on the time column** of a table it creates (`CREATE INDEX IF NOT EXISTS`, in the same transaction as the
  table; tables made before get it with the next firing). It serves the time range of a read and the retention `DELETE` (5a). A read
  filters by tag after the range, so a narrow table with many tags reads every row of the range: keep `limit`, range and interval small
  on a table of a thousand tags.

## 6. Retention

Rows older than the group's `retain_days` are deleted by the logger (data-logger.md 5a), so a range older than that comes back
empty, with no error; the answer carries `retain_days` so a client can tell. History does not read the outbox: a firing that has not
reached the file yet (the destination is down or behind) is not in it. A read never creates a table or file: before the first firing
the answer is an empty page.

## 7. Roles

Any token (viewer, operator, admin), as every `GET` of `/api/v1/logger`. A viewer can read every logged tag of every SQLite group, so
who may *see* the data is the same decision as who may see the live values. Nothing is written, so nothing is audited.
