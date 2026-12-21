# 17 Data logger

> Source: the KEPServerEX DataLogger plug-in, as the owner uses it, summarised in our own words; it is not part of the
> V6 server manual the other feature files summarise. Spec: [`docs/spec/data-logger.md`](../../docs/spec/data-logger.md).

## What KEPServerEX does
Log groups of items, logged on a static interval or on data change with a deadband, into a database table through ODBC
in a narrow or wide format, with the server's tags mapped to columns.

## OpenTag
Log groups in the project writing to destinations the node names: CSV files, SQLite, PostgreSQL or any ODBC data source,
through a store-and-forward outbox. Read-only toward PLCs.

## Checklist rows
| ID | Feature | Decision | Status | Issue/PR | Milestone |
|---|---|---|---|---|---|
| DL-01 | Log groups in the project, destinations in the node settings, validated | Adapt | Done | D-284 | — |
| DL-02 | Interval and on-change triggers with deadband | Adopt | Done | D-284 | — |
| DL-03 | CSV files with rotation by atomic rename | Adapt | Done | D-284 | — |
| DL-04 | SQLite and PostgreSQL, tables created or existing, column mapping | Adapt | Done | D-284 | — |
| DL-05 | Store-and-forward: no row lost, order kept, no duplicates | Adopt | Done | D-284 | — |
| DL-06 | Credentials from environment variables only | Adopt | Done | D-284 | — |
| DL-07 | Logger API: groups, destinations, status, backlog | Adapt | Done | D-285 | — |
| DL-08 | DataLogger page: log groups, table mapping, status | Adopt | Done | D-286 | — |
| DL-09 | ODBC destination (SQL Server, MySQL, Oracle, PostgreSQL by ODBC), exactly once in one transaction | Adapt | Done | D-442 | — |
| DL-10 | Start/stop and condition triggers | Defer | Not started | — | — |
