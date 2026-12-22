//! A field-check report for people: the progress lines on the console and the Markdown file. Both are written from
//! the JSON report, which is already redacted, so the three never disagree. Pure.

use serde_json::Value as Json;

use super::redact::Redactor;

/// Tags listed in the Markdown table; the JSON report has every tag.
const MD_TAG_ROWS: usize = 60;

fn s(v: &Json) -> &str {
    v.as_str().unwrap_or_default()
}

/// A JSON value as a person reads it: a string without its quotes, anything else as JSON.
fn plain(v: &Json) -> String {
    match v {
        Json::Null => "-".into(),
        Json::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// The first lines of the console output: what is checked, with which build, and whether the output is redacted.
pub fn header_line(device_id: &str, driver: Option<&str>, engine: &Json, r: &Redactor) -> String {
    let driver = driver.map(|d| format!(" ({d})")).unwrap_or_default();
    let redaction = if !r.enabled() {
        "redaction: OFF (--no-redact): this output can hold addresses, serial numbers and names; do not post it as it is"
    } else if r.names_redacted() {
        "redaction: on, names too: host names, addresses, serial numbers, credentials and the channel, device and tag names are replaced"
    } else {
        "redaction: on: host names, addresses, serial numbers and credentials are replaced; channel, device and tag names are kept (--redact-names replaces them)"
    };
    format!(
        "opentag field check: {device_id}{driver}; opentag {} on {} {}\n{redaction}\n",
        s(&engine["version"]),
        s(&engine["os"]),
        s(&engine["arch"])
    )
}

/// One step on the console: its verdict, name and summary, then its details indented.
pub fn step_lines(step: &Json) -> Vec<String> {
    let verdict = match s(&step["verdict"]) {
        "fail" => "FAIL",
        "warning" => "WARNING",
        other => other,
    };
    let mut lines = vec![format!("{verdict:<8} {:<10} {}", s(&step["step"]), s(&step["summary"]))];
    for d in step["details"].as_array().into_iter().flatten() {
        lines.push(format!("{:<19} - {}", "", s(d)));
    }
    lines
}

pub fn result_line(result: &str, failed: &[String]) -> String {
    match result {
        "pass" => "\nresult: PASS".to_string(),
        "warning" => "\nresult: PASS WITH WARNINGS".to_string(),
        _ => format!("\nresult: FAIL (failed: {})", failed.join(", ")),
    }
}

/// One row of the expected values that did not match, with both values.
pub fn expected_line(row: &Json) -> String {
    let what = match (row["address"].as_str(), row["dtype"].as_str()) {
        (Some(a), Some(d)) => format!("{} ({a}, {d})", s(&row["tag"])),
        _ => s(&row["tag"]).to_string(),
    };
    let tolerance = row["tolerance"].as_str().map(|t| format!(" (tolerance {t})")).unwrap_or_default();
    let reason = row["reason"].as_str().map(|why| format!(": {why}")).unwrap_or_default();
    match s(&row["result"]) {
        "mismatch" => format!(
            "{what}: expected {}{tolerance}, read {}; matched in {} of {} good reads{reason}",
            s(&row["expected"]),
            plain(&row["read"]),
            row["matched"],
            row["compared"]
        ),
        _ => format!("{what}: expected {}, not read{reason}", s(&row["expected"])),
    }
}

/// A table cell: no pipe and no line break can end it early.
fn cell(text: &str) -> String {
    text.replace('|', "\\|").replace(['\n', '\r'], " ")
}

fn code(text: &str) -> String {
    if text.is_empty() {
        String::new()
    } else {
        format!("`{}`", cell(text).replace('`', "'"))
    }
}

fn other_qualities(qualities: &Json) -> String {
    let mut others: Vec<(String, u64)> = qualities
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(q, _)| q.as_str() != "good")
        .map(|(q, n)| (q.clone(), n.as_u64().unwrap_or(0)))
        .collect();
    others.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    others.iter().map(|(q, n)| format!("{q} x{n}")).collect::<Vec<_>>().join(", ")
}

/// The report as Markdown, to paste into an issue or keep next to the commissioning notes.
pub fn render_markdown(report: &Json) -> String {
    let mut md: Vec<String> = Vec::new();
    let title = match s(&report["result"]) {
        "pass" => "PASS",
        "warning" => "PASS WITH WARNINGS",
        _ => "FAIL",
    };
    md.push(format!("# opentag field check: {title}"));
    md.push(String::new());
    let list = |v: &Json| v.as_array().into_iter().flatten().map(s).collect::<Vec<_>>().join("; ");
    let redaction = &report["redaction"];
    if redaction["enabled"] == true {
        md.push(format!(
            "> **Redaction: on.** Replaced: {}. **Not replaced:** {}. Read the report before you post it.",
            list(&redaction["replaced"]),
            list(&redaction["kept"])
        ));
    } else {
        md.push(
            "> **Redaction: OFF (`--no-redact`).** This report can hold host names, addresses, serial numbers and names. Do not post it in public as it is."
                .to_string(),
        );
    }
    md.push(String::new());

    let (engine, device) = (&report["engine"], &report["device"]);
    md.push("| | |".into());
    md.push("|---|---|".into());
    let mut row = |k: &str, v: String| md.push(format!("| {k} | {v} |"));
    row("Result", format!("**{}**", s(&report["result"])));
    row("Date (UTC)", cell(s(&report["generated_at"])));
    row(
        "Engine",
        format!(
            "opentag {} ({} engine), {} {}, rustc {}",
            s(&engine["version"]),
            s(&engine["engine"]),
            s(&engine["os"]),
            s(&engine["arch"]),
            s(&engine["rust"])
        ),
    );
    row(
        "Build",
        format!(
            "drivers: {}; PLC write path: {}",
            engine["drivers"].as_array().into_iter().flatten().map(s).collect::<Vec<_>>().join(", "),
            if engine["writes_built"] == true { "built in, never used by field-check" } else { "not built" }
        ),
    );
    row("Config revision", code(&plain(&engine["config_revision"])));
    if device.is_object() {
        row("Device", code(s(&device["id"])));
        row("Driver", code(s(&device["driver"])));
        row("Address", format!("{}, port {}", code(s(&device["host"])), device["port"]));
        row(
            "Settings",
            format!(
                "scan_ms {}, min_scan_ms {}, timeout_ms {}, retries {}{}",
                device["scan_ms"],
                device["min_scan_ms"],
                device["timeout_ms"],
                device["retries"],
                if device["enabled"] == false { ", disabled in the configuration" } else { "" }
            ),
        );
        row("Params", code(&device["params"].to_string()));
        row(
            "Identity",
            if report["identity"].is_object() { code(&report["identity"].to_string()) } else { "not reported".into() },
        );
    }
    let read_data = report["steps"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|st| st["step"] == "read")
        .map(|st| st["data"].clone())
        .unwrap_or(Json::Null);
    row(
        "Run",
        format!(
            "{} cycles asked, {} run, {} ms apart; {} expected values",
            report["options"]["cycles"],
            plain(&read_data["cycles_run"]),
            plain(&read_data["interval_ms"]),
            report["options"]["expected_values"]
        ),
    );
    md.push(String::new());

    md.push("## Steps".into());
    md.push(String::new());
    md.push("| Step | Verdict | Result |".into());
    md.push("|---|---|---|".into());
    let steps: Vec<&Json> = report["steps"].as_array().into_iter().flatten().collect();
    for st in &steps {
        let verdict = match s(&st["verdict"]) {
            v @ ("fail" | "warning") => format!("**{v}**"),
            v => v.to_string(),
        };
        md.push(format!("| {} | {verdict} | {} |", s(&st["step"]), cell(s(&st["summary"]))));
    }
    md.push(String::new());
    for st in steps.iter().filter(|st| st["details"].as_array().is_some_and(|d| !d.is_empty())) {
        md.push(format!("**{}**", s(&st["step"])));
        md.push(String::new());
        for d in st["details"].as_array().into_iter().flatten() {
            // a hint belongs to the line above it
            match s(d).strip_prefix("  ") {
                Some(sub) => md.push(format!("    - {sub}")),
                None => md.push(format!("- {}", s(d))),
            }
        }
        md.push(String::new());
    }

    let t = &report["timing"];
    if t.is_object() {
        md.push("## Cycle times".into());
        md.push(String::new());
        md.push("| Cycles timed | Min ms | Avg ms | p95 ms | Max ms | First cycle ms | `check` estimate ms | Fastest scan ms | ms per request | Load measured | Load estimated |".into());
        md.push("|---|---|---|---|---|---|---|---|---|---|---|".into());
        let pct = |v: &Json| v.as_f64().map(|x| format!("{:.0} %", x * 100.0)).unwrap_or_else(|| "-".into());
        md.push(format!(
            "| {} | {} | {} | {} | {} | {}{} | {} | {} | {} | {} | {} |",
            t["cycles"],
            t["min_ms"],
            t["avg_ms"],
            t["p95_ms"],
            t["max_ms"],
            t["first_cycle_ms"],
            if t["includes_connect"] == true {
                " (the only cycle; includes the connect)"
            } else {
                " (includes the connect)"
            },
            t["est_cycle_ms"],
            t["scan_ms"],
            t["per_request_ms"],
            pct(&t["measured_load"]),
            pct(&t["est_load"])
        ));
        md.push(String::new());
    }

    let expected: Vec<&Json> = report["expected"].as_array().into_iter().flatten().collect();
    if !expected.is_empty() {
        md.push("## Expected values".into());
        md.push(String::new());
        md.push("| Tag | Address | Type | Expected | Tolerance | Read | Result | Matched | Notes |".into());
        md.push("|---|---|---|---|---|---|---|---|---|".into());
        for x in &expected {
            let mut notes: Vec<String> = x["reason"].as_str().map(str::to_string).into_iter().collect();
            notes.extend(x["hints"].as_array().into_iter().flatten().map(|h| format!("hint: {}", s(h))));
            let result = match s(&x["result"]) {
                "match" => "match".to_string(),
                other => format!("**{other}**"),
            };
            md.push(format!(
                "| {} | {} | {} | {} | {} | {} | {result} | {} of {} | {} |",
                code(s(&x["tag"])),
                code(s(&x["address"])),
                s(&x["dtype"]),
                code(s(&x["expected"])),
                x["tolerance"].as_str().unwrap_or("-"),
                if x["read"].is_null() { "-".to_string() } else { code(&plain(&x["read"])) },
                x["matched"],
                x["compared"],
                cell(&notes.join("; "))
            ));
        }
        md.push(String::new());
    }

    let tags: Vec<&Json> = report["tags"].as_array().into_iter().flatten().collect();
    if !tags.is_empty() {
        md.push("## Tags".into());
        md.push(String::new());
        let count = |state: &str| tags.iter().filter(|t| t["state"] == state).count();
        md.push(format!(
            "{} tags: {} good in every cycle, {} never good, {} flapping, {} rejected by the driver (bad_config), {} not read.",
            tags.len(),
            count("good"),
            count("never_good"),
            count("flapping"),
            count("bad_config"),
            count("not_read")
        ));
        md.push(String::new());
        md.push("| Tag | Address | Type | Reads | Good | Other qualities | State |".into());
        md.push("|---|---|---|---|---|---|---|".into());
        // the tags with a problem first: they are what the reader looks for
        let mut ordered: Vec<&&Json> = tags.iter().filter(|t| t["state"] != "good").collect();
        ordered.extend(tags.iter().filter(|t| t["state"] == "good"));
        for t in ordered.iter().take(MD_TAG_ROWS) {
            let state = match s(&t["state"]) {
                "good" => "good".to_string(),
                other => format!("**{other}**"),
            };
            let mut other = other_qualities(&t["qualities"]);
            if let Some(why) = t["reason"].as_str() {
                other = if other.is_empty() { why.to_string() } else { format!("{other}; {why}") };
            }
            md.push(format!(
                "| {} | {} | {} | {} | {} | {} | {state} |",
                code(s(&t["name"])),
                code(s(&t["address"])),
                s(&t["dtype"]),
                t["reads"],
                t["good"],
                cell(&other)
            ));
        }
        if tags.len() > MD_TAG_ROWS {
            md.push(String::new());
            md.push(format!(
                "{} more tags are not listed here; the JSON report (`--json`) has every tag.",
                tags.len() - MD_TAG_ROWS
            ));
        }
        md.push(String::new());
    }
    md.push(
        "Made by `opentag-engine field-check`. How to read and submit it: docs/commissioning/field-check.md.".into(),
    );
    md.join("\n") + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample() -> Json {
        json!({
            "report": "opentag-field-check", "format": 1, "generated_at": "2026-12-10T09:00:00Z", "result": "fail",
            "failed_steps": ["expect"],
            "redaction": {"enabled": true, "names": false, "replaced": ["the device's host name"], "kept": ["tag names"]},
            "engine": {"version": "0.1.0", "engine": "rust", "os": "Linux", "arch": "x86_64", "rust": "1.90.0",
                       "drivers": ["modbus_tcp", "simulator"], "writes_built": true, "config_revision": "abc123"},
            "device": {"id": "Plant A/PLC1", "driver": "modbus_tcp", "host": "[host]", "port": 502, "enabled": true,
                       "scan_ms": 1000, "min_scan_ms": 1000, "timeout_ms": 3000, "retries": 2,
                       "params": {"unit_id": 1, "note": "a|b"}},
            "identity": {"vendor": "ACME", "serial": "[redacted]"},
            "options": {"cycles": 10, "interval_ms": null, "expected_values": 2},
            "steps": [
                {"step": "config", "verdict": "pass", "summary": "2 tags in 1 block", "details": [], "data": {}},
                {"step": "read", "verdict": "warning", "summary": "10 cycles", "details": ["slow"], "data": {"cycles_run": 10, "interval_ms": 1000}},
                {"step": "expect", "verdict": "fail", "summary": "1 of 2 expected values match",
                 "details": ["FLOW (400010, float32): expected 42.5, read 17096.0", "  hint: swapped"], "data": {}},
                {"step": "browse", "verdict": "skipped", "summary": "no browse | service", "details": [], "data": {}},
            ],
            "timing": {"cycles": 9, "min_ms": 0.4, "avg_ms": 0.5, "p95_ms": 0.7, "max_ms": 0.7, "first_cycle_ms": 2.1,
                       "includes_connect": false, "est_cycle_ms": 50.0, "scan_ms": 1000, "per_request_ms": 0.5,
                       "measured_load": 0.0005, "est_load": 0.05},
            "expected": [
                {"tag": "FLOW", "address": "400010", "dtype": "float32", "expected": "42.5", "tolerance": null,
                 "read": 17096.0, "result": "mismatch", "matched": 0, "compared": 10, "reason": null, "hints": ["swapped"]},
                {"tag": "LEVEL", "address": "400001", "dtype": "uint16", "expected": "1200", "tolerance": "5",
                 "read": 1203, "result": "match", "matched": 10, "compared": 10, "reason": null, "hints": []},
                {"tag": "GONE", "address": null, "dtype": null, "expected": "1", "tolerance": null,
                 "read": null, "result": "unknown_tag", "matched": 0, "compared": 0, "reason": "the device has no tag of this name", "hints": []},
            ],
            "tags": [
                {"name": "LEVEL", "address": "400001", "dtype": "uint16", "reads": 10, "good": 10, "qualities": {"good": 10}, "state": "good", "reason": null},
                {"name": "FLOW", "address": "400010", "dtype": "float32", "reads": 10, "good": 7, "qualities": {"good": 7, "bad_comm": 2, "bad_decode": 1}, "state": "flapping", "reason": null},
                {"name": "BAD", "address": "4x", "dtype": "int16", "reads": 10, "good": 0, "qualities": {"bad_config": 10}, "state": "bad_config", "reason": "not a Modbus address"},
            ],
        })
    }

    #[test]
    fn the_console_lines_show_verdicts_and_both_values() {
        let report = sample();
        assert_eq!(step_lines(&report["steps"][0]), ["pass     config     2 tags in 1 block"]);
        assert_eq!(
            step_lines(&report["steps"][2]),
            [
                "FAIL     expect     1 of 2 expected values match",
                "                    - FLOW (400010, float32): expected 42.5, read 17096.0",
                "                    -   hint: swapped"
            ]
        );
        assert_eq!(step_lines(&report["steps"][1])[0], "WARNING  read       10 cycles");
        assert_eq!(step_lines(&report["steps"][3])[0], "skipped  browse     no browse | service");
        assert_eq!(result_line("pass", &[]), "\nresult: PASS");
        assert_eq!(result_line("warning", &[]), "\nresult: PASS WITH WARNINGS");
        assert_eq!(result_line("fail", &["read".into(), "expect".into()]), "\nresult: FAIL (failed: read, expect)");
        assert_eq!(
            expected_line(&report["expected"][0]),
            "FLOW (400010, float32): expected 42.5, read 17096.0; matched in 0 of 10 good reads"
        );
        assert_eq!(
            expected_line(&report["expected"][2]),
            "GONE: expected 1, not read: the device has no tag of this name"
        );
        let with_tolerance = json!({"tag": "T", "address": "1", "dtype": "int16", "expected": "5", "tolerance": "1%", "read": 9,
                                    "result": "mismatch", "matched": 2, "compared": 3, "reason": null});
        assert_eq!(
            expected_line(&with_tolerance),
            "T (1, int16): expected 5 (tolerance 1%), read 9; matched in 2 of 3 good reads"
        );
        let text = json!({"tag": "N", "address": "a", "dtype": "string", "expected": "Pump", "read": "Pumq", "result": "mismatch",
                          "matched": 0, "compared": 1, "reason": null});
        assert!(expected_line(&text).contains("expected Pump, read Pumq;"), "a string is shown without quotes");
    }

    #[test]
    fn the_header_says_whether_the_output_is_redacted() {
        let engine = sample()["engine"].clone();
        let on = header_line("Plant A/PLC1", Some("modbus_tcp"), &engine, &Redactor::new(true));
        assert!(
            on.starts_with(
                "opentag field check: Plant A/PLC1 (modbus_tcp); opentag 0.1.0 on Linux x86_64\nredaction: on: "
            ),
            "{on}"
        );
        let off = header_line("Plant A/PLC1", None, &engine, &Redactor::new(false));
        assert!(
            off.starts_with(
                "opentag field check: Plant A/PLC1; opentag 0.1.0 on Linux x86_64\nredaction: OFF (--no-redact)"
            ),
            "{off}"
        );
        let mut names = Redactor::new(true);
        names.add_name("Plant A/PLC1", "channel-1/device-1");
        assert!(header_line("channel-1/device-1", None, &engine, &names).contains("redaction: on, names too"));
    }

    #[test]
    fn the_markdown_report_has_every_section_and_safe_cells() {
        let md = render_markdown(&sample());
        for line in [
            "# opentag field check: FAIL",
            "> **Redaction: on.** Replaced: the device's host name. **Not replaced:** tag names. Read the report before you post it.",
            "| Result | **fail** |",
            "| Date (UTC) | 2026-12-10T09:00:00Z |",
            "| Engine | opentag 0.1.0 (rust engine), Linux x86_64, rustc 1.90.0 |",
            "| Build | drivers: modbus_tcp, simulator; PLC write path: built in, never used by field-check |",
            "| Config revision | `abc123` |",
            "| Device | `Plant A/PLC1` |",
            "| Driver | `modbus_tcp` |",
            "| Address | `[host]`, port 502 |",
            "| Settings | scan_ms 1000, min_scan_ms 1000, timeout_ms 3000, retries 2 |",
            "| Params | `{\"unit_id\":1,\"note\":\"a\\|b\"}` |",
            "| Identity | `{\"vendor\":\"ACME\",\"serial\":\"[redacted]\"}` |",
            "| Run | 10 cycles asked, 10 run, 1000 ms apart; 2 expected values |",
            "## Steps",
            "| config | pass | 2 tags in 1 block |",
            "| read | **warning** | 10 cycles |",
            "| expect | **fail** | 1 of 2 expected values match |",
            "| browse | skipped | no browse \\| service |",
            "**expect**",
            "- FLOW (400010, float32): expected 42.5, read 17096.0",
            "    - hint: swapped",
            "## Cycle times",
            "| 9 | 0.4 | 0.5 | 0.7 | 0.7 | 2.1 (includes the connect) | 50.0 | 1000 | 0.5 | 0 % | 5 % |",
            "## Expected values",
            "| `FLOW` | `400010` | float32 | `42.5` | - | `17096.0` | **mismatch** | 0 of 10 | hint: swapped |",
            "| `LEVEL` | `400001` | uint16 | `1200` | 5 | `1203` | match | 10 of 10 |  |",
            "| `GONE` |  |  | `1` | - | - | **unknown_tag** | 0 of 0 | the device has no tag of this name |",
            "## Tags",
            "3 tags: 1 good in every cycle, 0 never good, 1 flapping, 1 rejected by the driver (bad_config), 0 not read.",
            "| `FLOW` | `400010` | float32 | 10 | 7 | bad_comm x2, bad_decode x1 | **flapping** |",
            "| `BAD` | `4x` | int16 | 10 | 0 | bad_config x10; not a Modbus address | **bad_config** |",
            "| `LEVEL` | `400001` | uint16 | 10 | 10 |  | good |",
        ] {
            assert!(md.lines().any(|l| l == line), "missing line: {line}\n{md}");
        }
        // the tags with a problem come before the good ones
        let at = |needle: &str| md.find(needle).unwrap();
        assert!(at("| `FLOW` | `400010` | float32 | 10 | 7") < at("| `LEVEL` | `400001` | uint16 | 10 | 10"));
        assert!(md.ends_with("docs/commissioning/field-check.md.\n"));
    }

    #[test]
    fn a_report_without_a_device_or_with_many_tags_still_renders() {
        let mut report = sample();
        report["redaction"] = json!({"enabled": false, "names": false, "replaced": [], "kept": []});
        report["device"] = Json::Null;
        report["identity"] = Json::Null;
        report["timing"] = Json::Null;
        report["expected"] = json!([]);
        report["result"] = json!("pass");
        report["tags"] = Json::Array(
            (0..MD_TAG_ROWS + 5)
                .map(|i| json!({"name": format!("T{i}"), "address": "1", "dtype": "int16", "reads": 1, "good": 1, "qualities": {"good": 1}, "state": "good"}))
                .collect(),
        );
        let md = render_markdown(&report);
        assert!(md.starts_with("# opentag field check: PASS\n\n> **Redaction: OFF (`--no-redact`).**"), "{md}");
        assert!(!md.contains("| Device |") && !md.contains("## Cycle times") && !md.contains("## Expected values"));
        assert_eq!(md.lines().filter(|l| l.starts_with("| `T")).count(), MD_TAG_ROWS);
        assert!(md.contains("5 more tags are not listed here"));
        report["result"] = json!("warning");
        report["identity"] = Json::Null;
        assert!(render_markdown(&report).starts_with("# opentag field check: PASS WITH WARNINGS"));
    }
}
