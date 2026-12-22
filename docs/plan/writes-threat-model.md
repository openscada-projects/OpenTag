# PLC writes: threat model and hardening pass (RFC 0002)

For the owner. It lists every way a write could reach a PLC that nobody meant, what closes each one, **which test holds it
closed**, and what is still open. First written after phase 1 (D-190, D-194, D-193; the pass itself is D-195), extended with
the drivers of phase 3 (D-590 to D-592). The write path is compiled into every shipped build since D-420 and **off by default**.
Nothing here was validated on a real PLC: every test runs against a simulator.

**The one rule behind all of it.** A write leaves the engine only through `WriteService` (`opentag-core::writes::service`), and
only after *all* of these hold at that moment: the build has the cargo feature `writes`, the node says `writes.enabled`, the kill
switch is off, this node is the active one of its pair (if it has one), the device and the tag have a grant an engineer wrote in
`project.json`, the role of the caller is in the grant, the value is valid and the current value is good and fresh, the
interlocks hold, the rate limits are not used up, the request is not a replay, the identity of the device matches its pin, the
confirmation (token, or a second principal) is complete, and the audit line was written first. A driver cannot be asked to write
anything else: `Driver` has no write method, and a `WriteFrame` can only be built by the pipeline.

## 1. Vectors and what closes them

| # | How a write could arrive | What closes it |
|---|---|---|
| 1 | **A node writes although nobody chose it.** The write path is compiled into every shipped build (D-420). | Compiled in is not on: with the default configuration the node answers `enabled: false` and every write route refuses until the node switch, the device switch, a grant on the tag and a role are all there. A build with `--no-default-features` and without `writes` has no `Writer`, no pipeline and no write route; CI builds and tests the crates that way too. |
| 2 | **Config: a grant appears without an engineer.** A device or a tag edited through the API. | A grant exists only in `project.json`, where an engineer writes it by hand. Every edit of a channel, a device or a tag over the API compares the grants before and after and refuses (422) an edit that adds, changes or drops one; a `PUT` that leaves the grant out keeps it. A tag with a grant cannot be renamed; deleting a device or a tag takes its grant along. No production code builds a `TagWrite` or a `DeviceWrites`. |
| 3 | **Config: a wildcard or broad grant.** | There is no wildcard form in the schema; numbers need `min`/`max`, strings `max_length` or `allowed`, arrays and structs are not writable, a grant on an unsupported driver or a disabled tag is refused at load. |
| 4 | **Config: writes switched on by accident.** | `writes.enabled` defaults to false; a device needs `writes.enabled` and a pinned identity; the interfaces of a grant must be listed by the node. A reload that flips the node switch writes an audit line (`write.node_state`), and turning writes off cancels what is waiting. |
| 5 | **API: wrong role.** A viewer, an operator on an admin route, an anonymous caller. | Methods that change something need an admin token, except the write routes and the two alarm acknowledgements, which an operator may use and a viewer may not; the pipeline checks the role again against the `roles` of the tag. Without any token the API answers this machine only and changes nothing but the first login (`POST /api/v1/setup`), which sets the admin token once: whoever can send requests on the machine before that can become admin, so set the token before writes are configured. |
| 6 | **API: a layer is off but the request goes through.** | The first layer that is off refuses, with a reason code and an audit line. The pipeline tests try every combination of six layers against a fake host; the end-to-end tests repeat it with a real engine and count the frames in a proxy: 5 layers for Modbus TCP (32 combinations), 6 with the identity pin for Logix, Modbus RTU and MELSEC (64 each). |
| 7 | **API: a bad value.** Wrong type, out of range, NaN, a step too large, a stale current value, an interlock false or unknown. | Validation in the core before any driver code; values are refused, never clamped; the current value must be good and at most 2 x its scan old for every write. |
| 8 | **API: the value does not fit the PLC.** A float tag that is really an INT, a bit in a word, an array, a string, a read-only area. | The driver refuses by shape (`Writer::refusal`, asked first) and again before the socket; Logix also compares the type the controller reports with the config. |
| 9 | **UI.** A button, a script in the browser. | The UI is only a client of the same routes; it cannot confirm for someone else, skip the token, or the second person. A browser sends the request time in `X-Request-Date` (D-192), nothing else is relaxed. Every server-side row of this table holds for the UI. |
| 10 | **MQTT north (SubDevice JSON, IoT Gateway, streams).** A message that writes. | The publishers only publish. Two source files may subscribe: the Sparkplug node (row 11) and the witness of a redundant pair, which reads lease messages only. |
| 11 | **Sparkplug B.** An NCMD/DCMD that writes a metric. | The only subscribed commands are NCMD/DCMD/STATE; the only command executed is `Node Control/Rebirth`, every other metric is refused and counted. |
| 12 | **OPC UA server.** A client writes a variable, calls a method. | Every variable is `CurrentRead`; every write service, `Call` and history update is refused, and so are the methods that would change a condition. |
| 13 | **KEP import, CSV import, merge of an import into a project.** An importer creates tags with grants. | An importer produces no `write` and no `writes` block (`Read/Write` in a KEPServerEX tag CSV is imported as read-only, with a warning), and a merge into an existing project neither creates, changes nor drops a grant. A new importer needs its own test of the same kind. |
| 14 | **Another driver.** PCCC and DF1, S7, FINS, OPC UA client, DNP3, BACnet, SNMP, ADS, IEC 104, EtherNet/IP (`enip`): read-only. Modbus TCP, Logix, Modbus RTU and MELSEC MC (D-590 to D-592) have a writer, and a read path next to it. | A driver can write only when its crate has a `Writer` **and** its name is in `WRITE_DRIVERS` (a grant on any other driver is refused at load). The others have no `Writer`, and each keeps its read-only guard: no source names a write service, and the send function refuses every request that is not a read. The read path of a driver with a writer has the same guard. The libplctag binding declares no write function. |
| 15 | **A frame nobody approved.** A driver (or a test helper in production code) builds a write. | `WriteFrame::new` is `pub(crate)`; the only other constructor is named `unchecked_for_tests` and the build fails if a `src/` file outside the pipeline names it. The Modbus TCP and Modbus RTU writers build FC05/06/15/16/22 only, the Logix writer 0x4D only, the MELSEC writer 1401 only (one or two words, or one bit), from the address of the approved frame; the RTU writer also refuses the broadcast unit id 0. |
| 16 | **Replay.** The same request sent again, an old one resent, a duplicate at the same instant. | `Idempotency-Key` (24 h, rebuilt from the audit file after a restart) and a request time within 60 s of the clock of the node. The key is reserved when it is checked, so two simultaneous requests with one key cannot both pass. |
| 17 | **Clock skew.** | The request time is checked against the clock of the node (60 s); tokens and pending requests expire by that clock. A client with a wrong clock is refused as a replay. A *node* clock stepped back extends the life of a token by the step (see G2). |
| 18 | **Two-person bypass.** The requester approves, one person holds two tokens, an approver without a write role, approval of a single-confirmation request. | The approver must be a different principal (token name, compared without regard to case), with a role in the `roles` of the tag; the checks run again at approval; two tokens with one name are refused at start-up; the modes do not mix. |
| 19 | **Token reuse.** A confirmation token used twice, by another user, after a config change, guessed. | 256-bit random token, constant-time compare, single use, bound to the principal, the value (typed again), the config revision and the identity pin, 60 s life; it is never written to the audit log or returned by a list. |
| 20 | **Kill switch fails.** It is thrown and writes continue; it is undone by a restart or reload; a write races it. | `writes.disabled` is checked with a `stat` on every request, survives restarts and reloads, and no route turns writes on. If the file cannot be created the switch still holds in memory and the answer says it is not persistent. A write already on the wire finishes and is audited; the next is refused. |
| 21 | **Audit tampering or loss.** A line edited or removed, the audit file unwritable, rotation drops lines, retention too short. | Hash chain (`opentag-engine audit-verify`); a write whose `write.request` or `write.sending` line cannot be written is refused (fail closed); rotation never overwrites; retention follows `writes.audit_retention_days` (at least 365). The status gives the audit head so a removed last line can be detected from outside. |
| 22 | **An outcome that is not what the client thinks.** A timeout reported as failed and retried, a read-back that disagrees. | A timeout after sending is `unknown`, never `failed`; the read-back decides; nothing is ever retried (one frame per request, counted on the wire); a mismatch is its own state. |
| 23 | **Concurrency.** Two writes to one device interleave, or race a poll. | One at a time per device (a lock around check, audit, send, read-back), on the wire lock of the channel. |
| 24 | **Secrets.** A token or the confirmation token in a log or the audit. | The API logs refusals with the *name* of the token, never the secret; the detail of an audit line is built from a fixed list of fields and the confirmation token is not one of them (no test looks for it). |
| 25 | **Cross-site requests from a browser.** | Bearer tokens in a header, no cookies, no CORS headers: a page on another origin cannot send the `Authorization` header (the preflight fails) and has no token anyway. `api.cors_origins` only lets another origin open the live feed, which cannot write. The first two parts are by design, without a test; the test holds the origin check of the live feed. |
| 26 | **The other servers and the consumers of values.** A Modbus TCP, IEC 104 or DNP3 master sends a write or a command to this node; a stream, an alarm, a derived tag or the data logger writes back. | Each server refuses every function that would change something, in the way its protocol does, and counts it. No north crate has a driver, a serial port or the libplctag binding in its build, none can switch the write path on, and all a server can ask of the engine is one value by name. |
| 27 | **A redundant pair (RFC 0003).** The standby writes, or takes over the write switch of the other node. | The active role is one of the layers of row 6: a standby refuses with `write.standby`. The project the standby copies carries the grants of the active node, because they are part of `project.json`; `node.yaml` is never copied, so each node has its own `writes.enabled`. Only a node with the secret of the pair can hand a project over. What is still open is G1. |

### The tests of each row

Written as `file::test`, the file from `engine/`. A test that is renamed or moved is renamed here in the same change. The tests of
the pipeline and of the writers need the cargo feature `writes`, which `cargo test` in `engine/` has on; `writes_gate.rs` of row 1
is compiled only without it and runs in the CI step "Without the write path" (`.github/workflows/rust-engine.yml`).

**Row 1**

- `crates/opentag-engine/tests/writes_in_release.rs::every_shipped_build_has_the_write_path_compiled_in`
- `crates/opentag-engine/tests/writes_in_release.rs::a_default_configuration_is_off_and_each_layer_is_needed_before_a_write_is_allowed`
- `crates/opentag-core/tests/no_write_in_driver_trait.rs::the_driver_trait_has_no_write_method`
- `crates/opentag-core/tests/no_write_in_driver_trait.rs::the_writer_capability_exists_only_in_the_writes_module`
- `crates/opentag-core/tests/no_write_in_driver_trait.rs::a_build_without_the_feature_has_no_writes_module`
- `crates/opentag-api/tests/api/writes_gate.rs::without_the_feature_there_is_no_write_route_and_an_operator_is_read_only`

**Row 2**

- `crates/opentag-core/tests/project_edit.rs::the_api_cannot_add_change_or_drop_a_grant_in_a_project_v2`
- `crates/opentag-engine/tests/writes_e2e.rs::editing_a_device_over_the_api_keeps_its_grants_and_cannot_change_them`
- `crates/opentag-core/tests/tag_references.rs::a_write_grant_stops_a_rename_and_an_interlock_that_reads_the_tag_does_too`
- `crates/opentag-core/tests/group_edit.rs::a_write_grant_refuses_the_rename_and_goes_with_a_deleted_tag`
- `crates/opentag-core/tests/no_grants_from_code.rs::no_production_code_creates_a_write_grant`

**Row 3**

- `crates/opentag-core/src/config/grants.rs::what_the_rfc_requires_is_enforced`
- `crates/opentag-core/src/config/grants.rs::driver_scale_and_enabled_rules`
- `crates/opentag-core/src/config/grants.rs::strings_bools_and_allowed_sets`
- `crates/opentag-core/src/config/grants.rs::the_dtypes_of_d470_take_no_write_grant`
- `crates/opentag-core/src/config/grants.rs::an_array_tag_takes_no_write_grant`
- `crates/opentag-core/src/config/grants.rs::two_person_cannot_be_offered_to_an_interface_that_cannot_confirm`
- `crates/opentag-core/tests/config_conformance.rs::invalid_fixtures_are_refused_with_the_expected_error`,
  with the vectors `project_write_*.json`, `project_group_disabled_has_write_grant.json` and `node_writes_*.json` of `tests/conformance/config/invalid/`

**Row 4**

- `crates/opentag-core/src/config/grants.rs::the_node_section_has_safe_defaults_and_hard_limits`
- `crates/opentag-core/src/config/grants.rs::a_device_needs_a_pinned_identity_to_enable_writes`
- `crates/opentag-core/src/config/grants.rs::grants_that_the_node_does_not_list_warn_or_fail`
- `crates/opentag-engine/tests/writes_e2e.rs::writes_are_off_by_default_even_with_grants_in_the_project`
- `crates/opentag-core/tests/writes_pipeline.rs::a_changed_node_switch_is_audited_and_the_status_gives_the_audit_head`
- `crates/opentag-core/tests/writes_pipeline.rs::turning_writes_off_in_the_config_cancels_what_is_waiting`

**Row 5**

- `crates/opentag-engine/tests/writes_e2e.rs::single_and_two_person_writes_against_a_real_engine`
- `crates/opentag-api/tests/api/auth.rs::without_any_token_it_only_reads_and_only_for_this_machine`
- `crates/opentag-api/tests/api/auth.rs::a_token_has_a_name_and_a_role`
- `crates/opentag-api/tests/api/auth.rs::an_operator_reads_and_changes_no_configuration`
- `crates/opentag-api/tests/api/auth.rs::a_token_is_needed_for_everything_that_is_not_open`
- `crates/opentag-api/src/serve.rs::without_a_token_the_api_binds_to_this_machine_only`
- `crates/opentag-api/src/paths.rs::only_the_two_acknowledgements_of_the_alarms_are_open_to_an_operator`

**Row 6**

- `crates/opentag-core/tests/writes_pipeline.rs::every_layer_alone_stops_the_write_with_zero_frames`
- `crates/opentag-core/tests/writes_pipeline.rs::a_frame_appears_if_and_only_if_every_layer_is_on`
- `crates/opentag-engine/tests/writes_modbus_e2e.rs::every_layer_alone_keeps_write_frames_off_the_wire`
- `crates/opentag-engine/tests/writes_modbus_e2e.rs::on_the_wire_a_frame_appears_if_and_only_if_every_layer_is_on`
- `crates/opentag-engine/tests/writes_logix_e2e.rs::every_layer_alone_keeps_write_frames_off_the_wire`
- `crates/opentag-engine/tests/writes_logix_e2e.rs::on_the_wire_a_frame_appears_if_and_only_if_every_layer_is_on`
- `crates/opentag-engine/tests/writes_rtu_e2e.rs::every_layer_alone_keeps_write_frames_off_the_wire`
- `crates/opentag-engine/tests/writes_rtu_e2e.rs::on_the_wire_a_frame_appears_if_and_only_if_every_layer_is_on`
- `crates/opentag-engine/tests/writes_melsec_e2e.rs::every_layer_alone_keeps_write_commands_off_the_wire`
- `crates/opentag-engine/tests/writes_melsec_e2e.rs::on_the_wire_a_command_appears_if_and_only_if_every_layer_is_on`

**Row 7**

- `crates/opentag-core/src/writes/validate.rs::type_is_exact`
- `crates/opentag-core/src/writes/validate.rs::range_is_refused_never_clamped`
- `crates/opentag-core/src/writes/validate.rs::non_finite_numbers_are_refused`
- `crates/opentag-core/src/writes/validate.rs::allowed_set_and_strings`
- `crates/opentag-core/src/writes/validate.rs::raw_outside_its_range_is_refused`
- `crates/opentag-core/src/writes/validate.rs::the_dtypes_of_d470_are_never_written`
- `crates/opentag-core/src/writes/interlock.rs::true_false_unknown_and_stale`
- `crates/opentag-core/src/writes/interlock.rs::not_equal_numbers_and_unknown_tags`
- `crates/opentag-core/tests/writes_pipeline.rs::validation_rules_refuse_with_their_reasons_and_no_frame`
- `crates/opentag-engine/tests/writes_modbus_e2e.rs::an_interlock_that_is_false_keeps_the_frame_off_the_wire`
- `crates/opentag-engine/tests/writes_logix_e2e.rs::an_interlock_that_is_false_keeps_the_frame_off_the_wire`
- `crates/opentag-engine/tests/writes_rtu_e2e.rs::an_interlock_that_is_false_keeps_the_frame_off_the_wire`
- `crates/opentag-engine/tests/writes_melsec_e2e.rs::an_interlock_that_is_false_keeps_the_command_off_the_wire`

**Row 8**

- `drivers/modbus_tcp/tests/modbus_write.rs::what_cannot_be_written_is_refused_before_the_socket`
- `drivers/modbus_tcp/tests/modbus_write.rs::a_refused_tag_puts_nothing_on_the_wire`
- `drivers/modbus_rtu/tests/rtu_write.rs::a_refused_tag_puts_nothing_on_the_wire`
- `drivers/melsec_mc/tests/mc_write.rs::what_cannot_be_written_is_refused_before_the_socket`
- `drivers/melsec_mc/tests/mc_write.rs::a_refused_tag_puts_nothing_on_the_wire`
- `drivers/ab_logix/tests/logix_write.rs::what_cannot_be_written_is_refused_by_shape`
- `drivers/ab_logix/tests/logix_write.rs::a_tag_that_is_not_what_the_config_says_puts_nothing_on_the_wire`
- `crates/opentag-engine/tests/writes_modbus_e2e.rs::with_every_layer_on_exactly_the_granted_frames_appear`
- `crates/opentag-engine/tests/writes_logix_e2e.rs::with_every_layer_on_exactly_the_granted_frames_appear`
- `crates/opentag-engine/tests/writes_rtu_e2e.rs::with_every_layer_on_exactly_the_granted_frames_appear`
- `crates/opentag-engine/tests/writes_melsec_e2e.rs::with_every_layer_on_exactly_the_granted_commands_appear`

**Row 9**

- `crates/opentag-engine/tests/writes_e2e.rs::the_request_time_may_come_in_x_request_date`
- `crates/opentag-engine/tests/writes_modbus_e2e.rs::whoami_tells_a_client_whether_to_show_write_controls`

**Row 10**

- `crates/opentag-north/tests/no_mqtt_subscription.rs::only_sparkplug_and_the_witness_of_a_pair_subscribe`

**Row 11**

- `north/sparkplug/tests/vectors.rs::command_vectors`

**Row 12**

- `north/opcua/tests/server.rs::variables_are_current_read_only_and_every_write_service_is_refused`
- `north/opcua/tests/server.rs::call_and_history_update_are_refused`
- `north/opcua/tests/conditions.rs::the_methods_that_would_change_a_condition_are_refused_and_change_nothing`

**Row 13**

- `crates/opentag-core/tests/kep_import.rs::an_import_never_creates_a_write_grant`
- `crates/opentag-core/tests/kep_csv.rs::an_import_creates_no_write_grant`
- `crates/opentag-core/tests/import_merge.rs::a_write_grant_is_never_created_changed_or_dropped_by_a_merge`
- `crates/opentag-core/tests/no_grants_from_code.rs::no_production_code_creates_a_write_grant`

**Row 14**

- `crates/opentag-drivers/tests/writers.rs::a_driver_has_a_writer_if_and_only_if_it_is_enabled_for_writes`
- `crates/opentag-core/src/config/grants.rs::only_the_listed_drivers_take_a_grant_or_a_device_switch`
- `drivers/s7/tests/read_only.rs::the_sources_never_build_a_write`
- `drivers/s7/tests/read_only.rs::every_buildable_request_is_a_read`
- `drivers/s7/tests/read_only.rs::write_var_plc_control_and_block_services_are_refused`
- `drivers/opcua_client/tests/read_only.rs::the_driver_sources_name_no_write_service`
- `drivers/snmp/tests/read_only.rs::no_source_names_a_write`
- `drivers/snmp/tests/read_only.rs::the_session_is_only_asked_to_read`
- `drivers/ads/tests/read_only.rs::no_source_names_a_write`
- `drivers/ads/tests/read_only.rs::the_commands_that_can_change_a_plc_cannot_be_built`
- `drivers/ads/tests/read_only.rs::every_frame_the_encoder_makes_is_command_1_2_4_6_or_7`
- `drivers/enip/tests/read_only.rs::no_source_names_a_write_a_connection_or_another_service`
- `drivers/enip/tests/read_only.rs::the_services_that_write_or_connect_never_appear_as_the_service_byte`
- `drivers/iec104/tests/read_only.rs::no_source_names_a_command`
- `crates/opentag-iec104/tests/read_only.rs::every_request_is_an_interrogation_or_a_read`
- `crates/opentag-iec104/tests/read_only.rs::only_request_rs_builds_a_sendable_asdu`
- `drivers/ab_df1/tests/driver.rs::only_read_commands_can_be_sent`
- `crates/opentag-dnp3/tests/frames.rs::no_request_this_codec_builds_can_change_the_process`
- `crates/opentag-bacnet/src/guard.rs::every_other_service_is_refused`
- `crates/opentag-bacnet/src/guard.rs::what_a_read_only_client_sends_passes`
- `drivers/omron_fins/src/wire.rs::only_the_three_read_commands_pass_the_guard`
- `crates/opentag-plctag-sys/tests/read_only.rs::the_ffi_crate_declares_only_allow_listed_read_functions`
- `crates/opentag-plctag-sys/tests/read_only.rs::no_engine_source_binds_or_calls_a_write_function`
- `drivers/ab_logix/tests/read_only.rs::the_read_path_never_names_a_write_service`
- `drivers/ab_logix/tests/read_only.rs::a_write_service_is_refused_even_inside_a_multiple_service_packet`
- `drivers/melsec_mc/tests/read_only.rs::the_read_path_never_names_a_write_command`
- `drivers/melsec_mc/tests/read_only.rs::a_write_or_control_frame_is_refused_for_every_subcommand`
- `drivers/modbus_tcp/tests/modbus_read_only.rs::the_read_path_never_names_a_write_api`
- `drivers/modbus_tcp/tests/modbus_read_only.rs::a_planned_block_only_uses_read_function_codes`
- `drivers/modbus_rtu/tests/rtu_plan_and_read_only.rs::the_read_path_never_names_a_write_api`
- `drivers/modbus_rtu/tests/rtu_plan_and_read_only.rs::a_block_with_another_function_code_is_never_sent`

**Row 15**

- `crates/opentag-core/tests/no_write_in_driver_trait.rs::no_source_file_builds_an_unapproved_frame`
- `drivers/modbus_tcp/tests/modbus_read_only.rs::the_write_module_is_feature_gated_and_uses_only_the_listed_requests`
- `drivers/modbus_rtu/tests/rtu_plan_and_read_only.rs::the_write_module_is_feature_gated_and_uses_only_the_listed_requests`
- `drivers/modbus_rtu/tests/rtu_write.rs::the_broadcast_address_and_reserved_units_are_never_written`
- `crates/opentag-engine/tests/writes_rtu_e2e.rs::a_device_configured_with_the_broadcast_unit_id_is_never_written`
- `drivers/melsec_mc/tests/read_only.rs::the_write_module_is_feature_gated_and_sends_only_the_batch_write`
- `drivers/melsec_mc/tests/mc_write.rs::the_write_door_lets_through_one_command_and_nothing_else`
- `drivers/ab_logix/tests/read_only.rs::the_write_module_is_feature_gated_and_carries_one_service`

**Row 16**

- `crates/opentag-core/tests/writes_pipeline.rs::replays_are_refused_and_survive_a_restart`
- `crates/opentag-core/tests/writes_pipeline.rs::one_key_used_by_many_requests_at_once_writes_once`
- `crates/opentag-core/tests/writes_pipeline.rs::a_key_is_not_burned_by_a_request_that_was_never_accepted`
- `crates/opentag-engine/tests/writes_e2e.rs::the_request_time_may_come_in_x_request_date`

**Row 17**

- `crates/opentag-core/tests/writes_pipeline.rs::previews_and_pending_requests_expire`
- `crates/opentag-core/tests/writes_pipeline.rs::replays_are_refused_and_survive_a_restart`

**Row 18**

- `crates/opentag-core/tests/writes_pipeline.rs::two_person_needs_a_second_principal`
- `crates/opentag-core/tests/writes_pipeline.rs::approval_runs_the_checks_again`
- `crates/opentag-core/tests/writes_pipeline.rs::the_two_person_rule_ignores_case_and_the_modes_do_not_mix`
- `crates/opentag-api/src/auth.rs::a_name_is_one_token`
- `crates/opentag-engine/tests/writes_e2e.rs::single_and_two_person_writes_against_a_real_engine`
- `crates/opentag-engine/tests/writes_modbus_e2e.rs::the_full_v2_path_two_person_maintenance_kill_switch_and_audit`
- `crates/opentag-engine/tests/writes_logix_e2e.rs::the_full_v2_path_two_person_maintenance_kill_switch_and_audit`
- `crates/opentag-engine/tests/writes_rtu_e2e.rs::two_person_the_kill_switch_across_a_restart_and_the_audit`
- `crates/opentag-engine/tests/writes_melsec_e2e.rs::two_person_the_kill_switch_across_a_restart_and_the_audit`

**Row 19**

- `crates/opentag-core/tests/writes_pipeline.rs::the_token_is_bound_and_single_use`
- `crates/opentag-core/tests/writes_pipeline.rs::previews_and_pending_requests_expire`

**Row 20**

- `crates/opentag-core/tests/writes_pipeline.rs::the_kill_switch_cancels_pending_survives_a_restart_and_has_no_off_call`
- `crates/opentag-core/tests/writes_pipeline.rs::a_write_in_flight_when_the_switch_is_thrown_finishes_and_the_next_is_refused`
- `crates/opentag-core/tests/writes_pipeline.rs::the_kill_switch_holds_even_when_its_file_cannot_be_created`
- `crates/opentag-engine/tests/writes_e2e.rs::the_kill_switch_stops_writes_and_survives_a_restart`

**Row 21**

- `crates/opentag-core/src/config/audit.rs::lines_are_chained_and_a_change_is_found`
- `crates/opentag-core/src/config/audit.rs::rotation_keeps_every_file_the_chain_runs_across_them_and_reads_cover_all`
- `crates/opentag-core/src/config/audit.rs::prune_deletes_only_rotated_files_older_than_the_retention`
- `crates/opentag-core/tests/writes_pipeline.rs::a_node_that_cannot_write_its_audit_does_not_write`
- `crates/opentag-core/tests/writes_pipeline.rs::a_changed_node_switch_is_audited_and_the_status_gives_the_audit_head`
- `crates/opentag-engine/src/main.rs::the_configured_audit_retention_is_honoured_and_never_below_a_year`

**Row 22**

- `drivers/modbus_tcp/tests/modbus_write.rs::no_answer_or_a_lost_connection_after_sending_is_unknown_and_not_retried`
- `drivers/ab_logix/tests/logix_write.rs::no_answer_or_a_lost_connection_after_sending_is_unknown_and_not_retried`
- `drivers/modbus_rtu/tests/rtu_write.rs::no_answer_after_sending_is_unknown_not_retried_and_closes_the_line`
- `drivers/modbus_rtu/tests/rtu_write.rs::a_connection_lost_after_sending_is_unknown`
- `drivers/melsec_mc/tests/mc_write.rs::no_answer_after_sending_is_unknown_not_retried_and_closes_the_socket`
- `drivers/melsec_mc/tests/mc_write.rs::a_connection_lost_after_sending_is_unknown`
- `crates/opentag-engine/tests/writes_modbus_e2e.rs::a_rejection_and_a_lost_answer_are_one_frame_each_and_never_retried`
- `crates/opentag-engine/tests/writes_logix_e2e.rs::a_rejection_and_a_lost_answer_are_one_frame_each_and_never_retried`
- `crates/opentag-engine/tests/writes_rtu_e2e.rs::a_rejection_a_lost_answer_and_a_silent_device_are_one_frame_each_and_never_retried`
- `crates/opentag-engine/tests/writes_melsec_e2e.rs::a_rejection_a_lost_answer_and_a_silent_plc_are_one_command_each_and_never_retried`
- `crates/opentag-core/tests/writes_pipeline.rs::outcomes_unknown_rejected_not_sent_and_never_retried`
- `crates/opentag-core/tests/writes_pipeline.rs::an_unknown_outcome_is_settled_by_the_read_back`
- `crates/opentag-core/tests/writes_pipeline.rs::a_read_back_mismatch_is_reported_not_hidden`

**Row 23**

- `crates/opentag-core/tests/writes_pipeline.rs::writes_to_one_device_go_out_one_at_a_time`

**Row 24**

- `crates/opentag-api/tests/api/refusals.rs::refusals_are_logged_once_each_with_who_and_no_secret`
- `crates/opentag-core/tests/writes_pipeline.rs::single_confirmation_end_to_end_and_the_audit_trail`

**Row 25**

- `crates/opentag-api/tests/api/live.rs::auth_and_origin_are_checked_before_the_upgrade`

**Row 26**

- `north/modbus/tests/server.rs::every_write_function_is_refused_with_exception_01_and_changes_nothing`
- `north/iec104/tests/frames.rs::every_command_is_answered_with_a_negative_confirmation_and_changes_nothing`
- `north/iec104/src/station.rs::every_command_is_refused_with_a_negative_confirmation_and_the_store_is_not_touched`
- `north/dnp3/tests/server.rs::every_function_code_but_read_confirm_and_delay_measure_is_refused_on_the_wire_and_changes_nothing`
- `north/dnp3/tests/server.rs::controls_writes_and_restarts_are_refused_and_counted_as_commands_other_refusals_are_not`
- `crates/opentag-north/tests/no_write_path.rs::no_driver_serial_or_ffi_crate_is_in_the_build_of_a_north_crate`
- `crates/opentag-north/tests/no_write_path.rs::no_north_crate_can_switch_a_write_path_on`
- `crates/opentag-north/tests/no_write_path.rs::the_sources_name_nothing_with_which_a_tag_or_a_device_could_be_written`
- `crates/opentag-north/tests/no_write_path.rs::the_only_thing_a_server_can_ask_for_is_one_value_by_name`

**Row 27**

- `crates/opentag-core/tests/writes_pipeline.rs::every_layer_alone_stops_the_write_with_zero_frames`
- `crates/opentag-engine/src/redundancy/copy.rs::only_the_files_of_a_project_inside_the_directory_are_copied`
- `crates/opentag-engine/src/redundancy/copy.rs::the_standby_pulls_the_project_only_from_an_active_node_and_only_with_the_pairs_secret`

## 2. Fixed in the hardening pass (D-195)

1. **Idempotency race.** The key was checked, then stored later: two simultaneous requests with one key (`confirm: none`) could both pass and write twice. The key is now reserved when checked and released only if the request is not accepted (the audit line failed). Held by `crates/opentag-core/tests/writes_pipeline.rs::one_key_used_by_many_requests_at_once_writes_once`.
2. **Kill switch could fail open.** If `writes.disabled` could not be created (read-only directory), `POST /api/v1/writes/off` answered an error and writes stayed on. The switch is now set in memory first; the answer says `persistent: false` and why. Held by `crates/opentag-core/tests/writes_pipeline.rs::the_kill_switch_holds_even_when_its_file_cannot_be_created`.
3. **`writes.audit_retention_days` was ignored.** The audit log pruned rotated files at the 365-day default whatever the node said. It now uses the setting (never below 365). Held by `crates/opentag-engine/src/main.rs::the_configured_audit_retention_is_honoured_and_never_below_a_year`.
4. **A reload that turns writes on or off was invisible.** The log now has `write.node_state` lines (start-up and every change of `writes.enabled`). Held by `crates/opentag-core/tests/writes_pipeline.rs::a_changed_node_switch_is_audited_and_the_status_gives_the_audit_head`.
5. **A removed last audit line was undetectable.** `GET /api/v1/writes/status` has `audit_head` (`seq`, `hash`); keep it off the node. Held by the same test as 4.
6. **Two-person: `Olga` and `olga` were two people.** The same-principal check ignores case. Held by `crates/opentag-core/tests/writes_pipeline.rs::the_two_person_rule_ignores_case_and_the_modes_do_not_mix`.
7. **Nothing proved that the API and the code cannot make a grant.** At the time of the pass the API could not change a project at all; today it can, and row 2 names the tests that keep it away from the grants. The scan `crates/opentag-core/tests/no_grants_from_code.rs::no_production_code_creates_a_write_grant` fails the build if production code ever builds one.

## 3. Open gaps

| # | Gap | Size | Recommendation |
|---|---|---|---|
| G1 | **Two nodes on one plant.** The pair of RFC 0003 is built, and a standby refuses every write (`write.standby`), at the request and again at the confirmation or approval. Open: two nodes that are *not* a pair do not know of each other, and with the same project and `writes.enabled` both write; a pair whose witness is not of kind `host` can have two actives: with kind `none` while the nodes are cut off from each other, with kind `mqtt` (best effort) when two claims meet; the lease fence that stops polls and service calls of a node that was frozen is not asked before a write, so there the write depends on the active flag and on the age of the current value; and no end-to-end test sends a write to a real standby (the pipeline test uses a fake host). | **big** | Enable writes on **one** node per plant, or on a pair with a witness of kind `host`, and say so in the commissioning checklist. Ask the fence in the write path of the worker too, and add the end-to-end test. |
| G2 | **Node clock steps.** Token and pending-request lifetimes use the wall clock; stepping it back extends them by the step, forward ends them early. The replay window is 60 s, so the exposure is bounded. | small | Needs root on the node. Use a monotonic clock for lifetimes if it ever matters. |
| G3 | **Anyone with file access to the node is the engineer.** They can edit `project.json`, `node.yaml`, delete `writes.disabled`, edit or truncate the audit file. | by design | The chain and `audit_head` make edits and truncation *detectable*, not impossible. Keep the head and rotated files off the node (syslog forward is RFC 0002 §11, not built). |
| G4 | **A principal is a token name.** Two people sharing a token name are one principal; one person with two tokens (two names) can satisfy the two-person rule alone. | by design | Procedure: one token per person, tokens in the environment of the service only, rotate after any kill-switch event. Real users come with RFC 0005, which is not written yet. |
| G5 | **Limits, pending requests and maintenance windows are in memory.** A restart resets rate limits and cancels pending requests and windows. | small | Restart needs root; cancelling is the safe direction. |
| G6 | **`read_back: false` on a grant** leaves an `unknown` outcome unresolved. | small | Leave `read_back` on (default); a commissioning checklist item. |
| G7 | **A tag with a grant can be pointed elsewhere.** An admin who edits a tag over the API, or merges an import, can change its address, type or scale; the grant stays and holds for the new address. Its name cannot change. Every edit over the API is in the audit log with the old and the new value. | open | An engineer's decision today. If it is not wanted, refuse a change of `address`, `dtype` or `scale` of a tag that has a grant, as a rename is refused. |
| G8 | **What the writers were tested on.** Logix: a ControlLogix simulator, no Micro800. Modbus RTU: an RTU-over-TCP simulator, never a serial port. MELSEC: a simulated MC PLC. PCCC and the other drivers have no writer. | scope | Phase 3, one driver per change (D-590); the drivers built so far are in `WRITE_DRIVERS`. |
| G9 | **The UI is not a security boundary.** | by design | Every control is enforced by the server. |
| G10 | **Nothing is validated on a real PLC.** Frame bytes are checked against our own simulators and the protocol specs, not against a vendor's device. | **big** | The owner's on-site commissioning, with the interlocks, `max_step`, `min`/`max` and a maintenance-only grant first. |

## 4. Flakes (a record of the pass)

At the time of the pass `writes` was not a default feature yet. `cargo test --features opentag-engine/writes` was run **10 times
at once** on one machine (96 test binaries each, including the real-engine end-to-end tests; ports and temp directories are per
process), three times:

1. On `main` before the pass: 10 of 10 passed.
2. After the fixes of section 2: **9 of 10 passed.** One run failed in `writes_logix_e2e` with "the engine did not become ready". The
   test helper picked a free port, released it, and started the engine; under ten suites at once another process can take the
   port in between (the engine then exits at start-up, D-079), or a loaded machine needs longer than 30 s. It is a test
   fragility, not a product fault. Fixed in `engine/crates/opentag-engine/tests/common/mod.rs`: an engine that exits at start-up
   is started again on a new port, readiness also requires that `/health` names this node's own unique `instance` (so a test can
   never talk to another test's engine), and the wait is 90 s.
3. After that fix: **10 of 10 passed**, no test failed in any run.

The same check today, in `engine/`:

```bash
for i in $(seq 1 10); do (cargo test --locked --no-fail-fast > run$i.log 2>&1) & done; wait
```
