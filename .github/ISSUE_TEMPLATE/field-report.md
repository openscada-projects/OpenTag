---
name: Field report (a driver against a real device)
about: The report of `opencap-engine field-check` on real equipment, passed or failed
labels: ''
---

<!--
This repository is public. Before you submit:
- keep the redaction on (do not use --no-redact) and read the report once: tag addresses and free text from the
  device are not changed and can still name your site; `--redact-names` replaces channel, device and tag names;
- no IP addresses, host names, serial numbers, credentials, site or customer names, packet captures, config files or
  KEPServerEX exports. Use invented names and 192.0.2.x if you have to write an address.
How to run the check and read the report: docs/commissioning/field-check.md
-->

**Driver:** <modbus_tcp | modbus_rtu | ab_logix | ab_pccc | ab_df1 | s7 | melsec_mc | omron_fins | dnp3 | bacnet_ip | snmp | iec104 | ads | opcua_client> · **Result:** <pass | pass with warnings | fail>
**Device model:** <maker and model, e.g. "CPU 1214C DC/DC/DC"> · **Firmware:** <version, or "unknown">
**Engine version:** <the "Engine" line of the report> · **Date of the run:** <YYYY-MM-DD>

### How the device is connected
<!-- directly on Ethernet, through a gateway or a serial converter (which kind), over a routed or a slow link -->

### Report
<!-- paste the Markdown file written by: opencap-engine field-check "<channel>/<device>" --expect FILE --cycles N --report OUT.md -->

### Where the expected values came from
<!-- the PLC's display, the vendor's programming software, a panel meter, another SCADA ... -->

### The driver's open points
<!-- the row of your driver in docs/commissioning/field-check.md, "What to verify on the first real device":
     what you found for each point, or that the device could not show it -->
- [ ]

### What did not work, or surprised you
<!-- a failed step, a hint that was right or wrong, a setting you had to change from its default -->

### Checklist
- [ ] The report was made with the redaction on, and I have read it: it names no site, address, person or customer
- [ ] The device is real equipment, not a simulator
- [ ] The expected values were read from somewhere other than OpenTag
