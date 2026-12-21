# 16 Alarms and events

> Source: the KEPServerEX Alarms & Events plug-in (OPC AE), as the owner uses it, summarised in our own words; it is
> not part of the V6 server manual the other feature files summarise. Spec: [`docs/spec/alarms.md`](../../docs/spec/alarms.md).

## What KEPServerEX does
Conditions per tag (level limits, deviation, rate of change, digital), each with severity and message, grouped in areas;
an event list that operators acknowledge; delivery to OPC AE clients.

## OpenTag
Conditions per tag in the project (`alarms`), a state machine with acknowledgement that survives restarts, the REST API,
MQTT topics and an Alarms & Events page. Read-only toward PLCs: an acknowledgement is never written to a device. OPC AE
is deferred (IF-05).

## Checklist rows
| ID | Feature | Decision | Status | Issue/PR | Milestone |
|---|---|---|---|---|---|
| ALM-01 | Alarm definitions in the project, validated | Adapt | Done | D-280, D-281 | — |
| ALM-02 | Limit alarms HIHI/HI/LO/LOLO with deadband and delays | Adopt | Done | D-280, D-282 | — |
| ALM-03 | Digital (state) alarms | Adopt | Done | D-280, D-282 | — |
| ALM-04 | Rate of change alarms | Adopt | Done | D-280, D-282 | — |
| ALM-05 | States and acknowledgement | Adapt | Done | D-280, D-282 | — |
| ALM-06 | Bad quality holds or raises | Adapt | Done | D-280, D-282 | — |
| ALM-07 | State and history survive a restart | Adopt | Done | D-282 | — |
| ALM-08 | Alarm API: active, history, acknowledge, definitions | Adapt | Done | D-281 | — |
| ALM-09 | Acknowledgements in the audit log | Adapt | Done | D-281 | — |
| ALM-10 | Alarm events in the event log | Adopt | Done | D-282 | — |
| ALM-11 | MQTT state and event topics | Adapt | Done | D-282 | — |
| ALM-12 | Alarms & Events page and per-tag alarm editor | Adopt | Done | D-283 | — |
| ALM-13 | OPC AE, OPC UA Alarms & Conditions, Sparkplug alarms | Defer | Not started | IF-05 | — |
| ALM-14 | Deviation alarms, shelving, suppression, areas | Defer | Not started | — | — |
