# System tags

![System tags in the web UI](assets/guide/32-system-tags.png)
*The `_System` node of the project tree lists every system tag with its value and quality.*


Besides your own tags, OpenTag serves diagnostic values about itself, its channels and its devices. They appear in the web
UI under `_System`, in `GET /api/v1/system/tags` (and in a device's values with `?include_system=true`), in the OPC UA
server next to the device's tags, and in the MQTT payload when a device sets `publish.include_system_tags: true`.
Names starting with `_System` and `_Statistics` are reserved: a channel may not be called `_System`, and a device may not be
called `_System` or `_Statistics`.

## Node: `_System.*`

| Tags | Meaning |
|---|---|
| `_ProductName`, `_ProductVersion`, `_Version`, `_Engine`, `_Instance` | what is running (`_Instance` is `node.yaml` `instance`) |
| `_ProjectName`, `_ProjectTitle`, `_ProjectRevision` | the loaded configuration and its revision |
| `_StartTime`, `_UptimeS` | when the process started and for how long it has run |
| `_DateTime`, `_DateTimeLocal`, `_Date`, `_Time`, `_Date_Day`, `_Date_DayOfWeek`, `_Date_Month`, `_Date_Year2`, `_Date_Year4`, `_Time_Hour`, `_Time_Hour24`, `_Time_Minute`, `_Time_Second`, `_Time_PM` | the clock; local values use `payload.timezone` |
| `_TotalTagCount`, `_ActiveTagCount` | enabled tags, and those currently scanned |
| `_ClientCount`, `_OpcClientNames` | OPC UA client sessions |
| `_DevicesOk`, `_DevicesOffline`, `_DevicesDemoted`, `_DevicesDisabled` | device counts by state |
| `_MqttConnected` | the broker connection |
| `_OutboxMessages`, `_OutboxAgeS`, `_OutboxDropped` | store-and-forward queue length, age of the oldest message, messages dropped by the size cap |
| `_North.<agent>.*` | one folder per durable agent: `mqtt`, `sparkplug`, `logger-<destination>`. `_Kind`, `_Enabled`, `_LastError`, and the `_Outbox*` values: `_OutboxMessages`, `_OutboxBytes`, `_OutboxAgeS`, `_OutboxCapacityBytes` (what the size cap and the disk reserve still allow), `_OutboxFull`, `_OutboxDiskFreeBytes` (above the reserve), `_OutboxDiskLow`, `_OutboxAvailable` (false: running from memory), `_OutboxPaused`, `_OutboxDropped`, `_OutboxDroppedDisk`, `_OutboxMemoryMessages`. `mqtt` and `sparkplug` also have `_Connected` and `_Published` |
| `_Streams.<id>.*` | one folder per declared [output stream](configuration/streams.md), numbers since the last reload: `_State` (`ok`, `connecting`, `backlog`, `paused`, `faulted`, `idle`, `disabled`), `_Frames`, `_Messages` (made by the shape), `_Published` (accepted into the outbox), `_Dropped` (refused or beyond the rate limit), `_RateLimited`, `_PausedDropped`, `_Skipped`, `_Filtered`, `_ScriptErrors` (frames the shape could not render), `_Rejected` (rejected for good by the sink), `_Lag` (seconds the oldest unsent message of the stream's connection outbox has waited), `_OutboxCount`, `_OutboxBytes` (that outbox, shared by the streams of one connection), `_RatePerS` (messages a second over the last minute), `_LastError`, `_LastErrorTime`. Other streams can select them |
| `_Redundancy._Mode`, `_Redundancy._Role` | `standalone` / `active` (no redundancy yet) |

## Channel: `<Channel>._System.*` and `<Channel>._Statistics.*`

`_System`: `_Enabled`, `_Driver`, `_Description`, `_DeviceCount`.
`_Statistics`: `_SuccessfulReads`, `_FailedReads`, `_RequestsOk`, `_Timeouts`, `_ConnErrors`, `_BadConfig`, `_OtherErrors`,
`_PendingReads`, `_MaxPendingReads`, `_Overruns`.

## Device: `<Channel>.<Device>._System.*` and `._Statistics.*`

| Tags | Meaning |
|---|---|
| `_State` | `ok`, `offline` or `demoted` |
| `_Error`, `_NoError`, `_SecondsInError`, `_ErrorCount`, `_LastError` | whether the device is failing, for how long, and the last error text |
| `_Connected`, `_FailedConnection`, `_AutoDemoted` | connection and demotion state |
| `_LastGood` | time of the last good read |
| `_CycleMs`, `_Overruns` | duration of the last poll cycle; cycles longer than the scan rate |
| `_Enabled`, `_Driver`, `_DeviceId`, `_Description`, `_Simulated` | configuration mirrors |
| `_ScanMode`, `_ScanRateMs`, `_RequestTimeout`, `_RequestAttempts` | scan and retry settings |
| `_AutoDemotionEnabled`, `_AutoDemotedFailureCount`, `_AutoDemotionIntervalMS` | demotion settings |
| `_Statistics._SuccessfulReads`, `_FailedReads`, `_RequestsOk`, `_Timeouts`, `_ConnErrors`, `_BadConfig`, `_OtherErrors` | read counters |

Counters named like KEPServerEX's (`_SuccessfulReads`, `_FailedReads`) are 32-bit and wrap; OpenTag's own counters are 64-bit.
The same numbers are in `/metrics` and `/health` ([API reference](api/index.md)).
