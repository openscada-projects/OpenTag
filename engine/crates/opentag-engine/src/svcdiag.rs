//! Wording for why registering the Windows event log source failed (the CI smoke test saw
//! `register the event log source: ERROR: Access is denied.` on some runs and not on others, and the message
//! said nothing about who was asking or what was already there). Pure text handling, so it is tested on
//! every platform; `winsvc.rs` runs the commands and passes their output in.

/// What `whoami /groups` says about the process's integrity level: `Some(true)` for High (an elevated
/// administrator) or System, `Some(false)` for Medium or Low (an administrator's filtered token, or a
/// standard user), `None` when no mandatory label is in the output.
pub fn elevated(whoami_groups: &str) -> Option<bool> {
    // the well-known SIDs of the mandatory labels: Low 4096, Medium 8192, High 12288, System 16384
    let has = |sid: &str| whoami_groups.contains(sid);
    if has("S-1-16-12288") || has("S-1-16-16384") {
        Some(true)
    } else if has("S-1-16-8192") || has("S-1-16-4096") || has("S-1-16-8448") {
        Some(false)
    } else {
        None
    }
}

/// The first line of `whoami /groups` that names a mandatory label, trimmed (for the message).
pub fn integrity_line(whoami_groups: &str) -> Option<String> {
    whoami_groups
        .lines()
        .find(|l| l.contains("Mandatory Label") || l.contains("S-1-16-"))
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// One failed command, in full: what ran, how it ended, and everything it printed.
pub fn command_failure(command: &str, exit: Option<i32>, stdout: &str, stderr: &str) -> String {
    let how = match exit {
        Some(c) => format!("exit {c}"),
        None => "no exit code (ended by a signal)".to_string(),
    };
    let mut text = format!("`{command}` failed ({how})");
    for (label, out) in [("stderr", stderr.trim()), ("stdout", stdout.trim())] {
        if !out.is_empty() {
            text.push_str(&format!("; {label}: {out}"));
        }
    }
    text
}

/// The message of `service install` when creating the event source failed: the command's own failure, what
/// is known about the caller's rights, and whether the source was already there.
pub fn register_failure(failure: &str, groups: Result<&str, &str>, source_key: Result<bool, &str>) -> String {
    let who = match groups {
        Ok(g) => match (elevated(g), integrity_line(g)) {
            (Some(true), Some(l)) => format!("the process is elevated ({l})"),
            (Some(false), Some(l)) => {
                format!("the process is NOT elevated ({l}): start an elevated prompt (Run as administrator)")
            }
            _ => "`whoami /groups` shows no mandatory integrity label".to_string(),
        },
        Err(e) => format!("could not run `whoami /groups`: {e}"),
    };
    let key = match source_key {
        Ok(true) => "the event source key already exists".to_string(),
        Ok(false) => "the event source key does not exist".to_string(),
        Err(e) => format!("could not look up the event source key: {e}"),
    };
    format!("{failure}. {who}. {key}.")
}

#[cfg(test)]
mod tests {
    use super::*;

    const HIGH: &str = "GROUP INFORMATION\n\
Group Name                                                    Type             SID          Attributes\n\
============================================================= ================ ============ ==================================================\n\
Everyone                                                      Well-known group S-1-1-0      Mandatory group, Enabled by default, Enabled group\n\
BUILTIN\\Administrators                                        Alias            S-1-5-32-544 Mandatory group, Enabled by default, Enabled group, Group owner\n\
Mandatory Label\\High Mandatory Level                          Label            S-1-16-12288\n";
    const MEDIUM: &str = "BUILTIN\\Administrators Alias S-1-5-32-544 Group used for deny only\n\
Mandatory Label\\Medium Mandatory Level Label            S-1-16-8192\n";

    #[test]
    fn the_integrity_level_comes_from_the_mandatory_label_sid() {
        assert_eq!(elevated(HIGH), Some(true));
        assert_eq!(elevated(MEDIUM), Some(false), "an administrator's filtered token is not elevated");
        assert_eq!(elevated("Everyone Well-known group S-1-1-0"), None);
        assert_eq!(elevated("S-1-16-16384"), Some(true), "System counts");
        assert!(integrity_line(HIGH).unwrap().contains("High Mandatory Level"));
        assert_eq!(integrity_line("nothing"), None);
    }

    #[test]
    fn a_failed_command_is_shown_whole() {
        let t = command_failure(
            "eventcreate /L APPLICATION /SO opentag-engine",
            Some(1),
            "",
            "ERROR: Access is denied.\r\n",
        );
        assert_eq!(
            t,
            "`eventcreate /L APPLICATION /SO opentag-engine` failed (exit 1); stderr: ERROR: Access is denied."
        );
        let t = command_failure("x", Some(2), "partial", "bad");
        assert!(t.contains("stderr: bad") && t.contains("stdout: partial"), "{t}");
        assert!(command_failure("x", None, "", "").contains("no exit code"));
    }

    #[test]
    fn the_install_error_names_rights_and_the_existing_source() {
        let f = command_failure("eventcreate", Some(1), "", "ERROR: Access is denied.");
        let m = register_failure(&f, Ok(MEDIUM), Ok(false));
        assert!(m.contains("NOT elevated") && m.contains("Medium Mandatory Level"), "{m}");
        assert!(m.contains("does not exist") && m.contains("Access is denied"), "{m}");
        let m = register_failure(&f, Ok(HIGH), Ok(true));
        assert!(m.contains("the process is elevated") && m.contains("already exists"), "{m}");
        let m = register_failure(&f, Err("not found"), Err("reg: denied"));
        assert!(m.contains("could not run `whoami /groups`: not found"), "{m}");
        assert!(m.contains("could not look up the event source key: reg: denied"), "{m}");
        assert!(register_failure(&f, Ok("S-1-1-0"), Ok(false)).contains("no mandatory integrity label"));
    }
}
