# Redundancy (active and standby)

Two nodes of one project can run as a **pair**: the **active** node polls the PLCs and publishes north, the **standby** does
neither and takes over when the active stops. Design, failure analysis and the tests: [RFC 0003](../rfc/0003-redundancy.md).

> **Status: phases R1 and R2 (beta).** The witness, the lease with its epoch, planned switchover and give-back are built and
> tested on the wire, including a minute of random kills, freezes and cuts. The project is **not yet copied** to the standby
> (R3), and OPC UA `ServiceLevel`, Sparkplug and UI banner (R4) and replicated alarm state (R5) are open: see the end of this page.

## How it decides

The two nodes exchange a signed heartbeat. That alone cannot tell "my peer is dead" from "the network between us is cut", and
two nodes polling one PLC is the failure to prevent. So a third party, the **witness**, holds one **lease**: *which node is active,
at which epoch, until when*. A node polls only while it holds the lease.

- The active node **renews** the lease every heartbeat, and **stops polling by itself** before the lease can run out at the witness
  (two heartbeats earlier): the successor never polls while the old active still does. A node that cannot renew is `isolated`.
- A standby **claims** the lease only when it is free or expired **and** the peer is not an active node, and, after the witness
  was out of reach, only after two quiet heartbeats.
- Every claim raises the **epoch**, a number that never goes back (the witness keeps it in a file). A heartbeat from an active
  node at a higher epoch makes the other one stand by.
- A frozen active (a paused virtual machine) finds, when it wakes, that its lease ran out while it slept, and stops at its first look.

| Witness | What it is | Strength |
|---|---|---|
| `host` (**recommended**) | `opencap-engine witness` on a **third machine** (a Raspberry Pi is enough): one arbiter, so a claim is atomic | strong: two actives cannot be granted |
| `mqtt` (the default) | a retained message on the MQTT broker both nodes already use: `<mqtt.topic_prefix>/_pair/<pair>/lease` | best effort, no stronger than the broker: a broker has no compare-and-set, so two nodes that claim in the same instant could both be told yes. Use `host` where two pollers would hurt, for example a Micro800 |
| `none` | the peer heartbeat only | none: a cut between the nodes lets both poll until it heals (the higher epoch then stays). Needs `i_accept_split_brain: true`, for a pair on a direct cable |

## Set it up

Both nodes run the same project (copy `project.json` yourself, see below) and each has its own `node.yaml`:

```yaml
# node A (the primary)
redundancy:
  enabled: true
  pair: plant-a                      # the same on both nodes (and on the witness: --pair)
  priority: primary                  # primary | secondary
  peer: 192.0.2.12:4850              # the other node's redundancy port (UDP)
  listen: 0.0.0.0:4850
  secret_env: OPENCAP_PAIR_SECRET    # the NAME of the variable that holds the shared secret
  heartbeat_ms: 1000
  takeover_ms: 6000                  # the lease lasts this long; at least 3 x heartbeat_ms
  witness: {kind: host, host: 192.0.2.30:4851}     # or {kind: mqtt}, or {kind: none, i_accept_split_brain: true}
  give_back: manual                  # or auto (needs a witness)
  give_back_after_s: 300             # auto: how long the primary stands by, ready, before it asks for the duty back
```

Node B is the same with `priority: secondary` and the addresses the other way round. The witness machine runs
`opencap-engine witness --pair plant-a --listen 0.0.0.0:4851 --state-dir /var/lib/opencap-witness` with the **same**
`OPENCAP_PAIR_SECRET` ([`deploy/opencap-witness.service`](https://github.com/openscada-projects/opencap/blob/main/deploy/opencap-witness.service)).
Every message of the pair, to the peer and to the witness, carries an HMAC-SHA256 under that secret; a datagram that is not signed
with it, or is replayed, is dropped and counted. Open UDP `4850` between the nodes and `4851` to the witness and nowhere else.
The load refuses a pair that is not consistent, with a plain sentence.

## What each role does

| | active | standby, isolated |
|---|---|---|
| polling the PLCs | yes | **no**: it sends no request, so a PLC with few connection slots is not asked twice |
| MQTT data, Sparkplug B, OPC UA server | yes | not running (the node's own status topic stays) |
| alarms, data logger, streams, derived tags | yes | not running |
| writes | accepted | refused (`write.standby`) |
| web UI, API, `/health` | yes | yes (`/health/ready` is 200 and says `role: standby`) |

A standby that becomes active starts all of this from its own copy of the project; its tag values are stale for one scan. A
configuration reload on a standby keeps the new project and polls nothing until the node is active.

## Takeover, hand-over and give-back

- **Start.** The primary claims the lease at once, the secondary waits two heartbeats; a node that finds the lease held by its peer
  stands by. A node that starts beside an active peer stands by, whatever its priority.
- **Takeover.** When the active node dies or is cut off, its lease runs out (at most `takeover_ms`), the standby claims it and starts
  polling: about `takeover_ms` plus one scan. A standby takes over even if it is itself unhealthy (a broken project, a full disk):
  data from a degraded node is better than none, and `/health` says `degraded`.
- **Without the witness.** A witness that is down while both nodes are healthy changes nothing: the active node keeps polling when
  the standby also cannot reach it. If the active node then dies, the standby does **not** take over (it cannot prove the
  active is dead); when the witness is back it claims after two quiet heartbeats.
- **Planned switchover.** `POST /api/v1/redundancy/switchover` (admin) on the active node: it stops polling and every north agent,
  releases the lease, and the peer claims it (about one scan without data). The node that handed over does not claim again for
  three lease times. Refused with 409 on a node that is not active, has no witness, or whose peer is not up and ready.
- **Give-back.** `give_back: manual` (the default): a returning primary stays standby until an admin switches over.
  `give_back: auto`: after the primary has stood by, ready, for `give_back_after_s`, it asks the active secondary to hand over.

## What to read

- `GET /api/v1/redundancy` (viewer): `{enabled, pair, priority, witness, status: {role, epoch, since_ms, reason, peer_node, peer_role,
  peer_epoch, peer_silent_for_ms, peer_up, witness, witness_ok, lease_holder, sent, received, rejected_*, takeovers, demotions,
  switchovers}}`.
- `/health` gains `role` (`active`, `standby`, `isolated`, `starting`), `epoch` and `pair_ok`; its `status` is `degraded` while the
  peer is silent.
- The log: `pair.started`, `pair.role_changed` (with the reason: `claimed`, `takeover`, `peer_holds_lease`, `lease_lost`,
  `lease_unrenewed`, `peer_has_higher_epoch`, `switchover`, `giveback`), `pair.witness_unreachable`, `pair.bad_mac`, `pair.no_witness`;
  `node_active` and `node_standby` when the node starts or stops its work.

## Known limits (RFC 0003 phases)

- A frozen active that wakes up may send a request or two before its redundancy task runs (milliseconds); a pair without a witness
  polls twice until a cut heals.
- R3: the project is not copied from the active to the standby (copy it yourself), and a UI edit on a standby is not refused.
- R4: the OPC UA server does not run on a standby (no `ServiceLevel` yet); no UI banner.
- R5: alarm state is not replicated: an unacknowledged alarm is raised again after a takeover.
- The witness is one machine: if it is down and the active node then fails, nobody takes over until it is back (by design: a
  standby cannot tell a dead active from a cut network without it). Make the witness reliable, or use the broker.
