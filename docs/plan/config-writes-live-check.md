# Live check of the tag, map and override writes

Run on 2026-12-01 against a real `opentag-engine run` (debug build) on a copy of `quickstart/config-sim`
(simulator devices, `api.tokens` with an admin `alice` and a viewer `vera`, `api.audit_log: audit.jsonl`),
with `curl`. Nothing was mocked. (A record of that day: today `alice` and `vera` would be [user accounts](../configuration/users.md).)

| Check | Seen |
|---|---|
| `POST …/tags` without `If-Match` | 428 |
| `POST …/tags` with a stale `If-Match` | 412, body names the current revision |
| `POST …/tags` valid | 201, `tag.create`, `devices.json` changed, `.bak` written |
| `POST …/tags` with a name the device has | 409 |
| `PATCH …/tags/{tag}` valid | 200, `tag.update` |
| `PATCH` as a viewer | 403 |
| `PATCH` with `dtype: bogus` | 422 naming the field; the file is unchanged |
| `PUT`, `PATCH`, `DELETE /map/devices/{id}` | 200 each (`map.put`, `map.update`, `map.delete`); stale `If-Match` 412 |
| `PUT /overrides/devices/{id}`, `PUT /overrides/channels/{ch}` | 200 (`override.put`, `override.channel`) |
| `PATCH` override with `enabled: "no"` | 422 (YAML 1.1 boolean spelling refused) |
| `DELETE` override, twice | 200, then 404 |
| `DELETE …/tags/{tag}`, twice | 200, then 404 |
| rename of a tag that has an override | 409 (the override would have to move) |
| `GET /project/pending` after the writes | `pending_reload: true`, `disk_valid: true`, channel listed as changed |
| `.bak` files | `devices.json.bak`, `devices_map.yaml.bak`, `overrides.yaml.bak` next to the new files |
| audit | one line per successful write, `who: alice`, `role: admin`; refused calls leave none; `opentag-engine audit-verify` reports 10 lines chained |
| engine log | no error lines during the run |

Nothing needed fixing. Not covered: a map or override file that has comments (the unit test
`map_and_override_writes_say_when_comments_are_lost` covers `comments_lost`; the quickstart files have none).
