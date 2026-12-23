//! `schema/opentag-script.d.ts` is the contract of the stream script API (RFC 0006 section 9.3, D-211). These checks
//! keep it consistent with the RFC. The script host is `engine/north/streams/src/derived/js.rs` (`SHAPE_PRELUDE`
//! makes the `ctx` of a stream script); no test compares what it makes with the `.d.ts`, so a member added there has to
//! be added to `schema/opentag-script.d.ts` by hand.

use std::path::PathBuf;

fn dts() -> String {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../schema/opentag-script.d.ts");
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

/// The source with the comments removed, so a word in prose does not count as a member.
fn code_only(src: &str) -> String {
    let mut out = String::new();
    let mut chars = src.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut prev = ' ';
                for d in chars.by_ref() {
                    if prev == '*' && d == '/' {
                        break;
                    }
                    prev = d;
                }
            }
            '/' if chars.peek() == Some(&'/') => {
                for d in chars.by_ref() {
                    if d == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            }
            _ => out.push(c),
        }
    }
    out
}

#[test]
fn declares_the_entry_points() {
    let c = code_only(&dts());
    assert!(c.contains("export default function shape(frame: Frame, ctx: Ctx)"), "{c}");
    assert!(c.contains("export function derive("), "{c}");
}

#[test]
fn frame_triggers_match_the_rfc() {
    let src = dts();
    let c = code_only(&src);
    // RFC 0006 section 4: the kinds that put a frame in front of a shape. `any_of` reports the member that fired.
    for kind in ["on_change", "interval", "quality_change", "event", "batch"] {
        assert!(c.contains(&format!("\"{kind}\"")), "trigger kind {kind} missing");
    }
    assert!(!c.contains("\"any_of\""), "any_of never reaches a frame");
}

#[test]
fn nothing_can_change_a_tag() {
    let c = code_only(&dts()).to_lowercase();
    // No member whose name says it writes, sets, puts or sends; emit() only hands a message to the sink.
    for bad in ["write", "setvalue", "settag", "put(", "send(", "fetch", "require(", "settimeout", "setinterval"] {
        assert!(!c.contains(bad), "the script API must not contain `{bad}`");
    }
    // The only mutable member of the context is `state`.
    assert_eq!(c.matches("state: record").count(), 1);
}

#[test]
fn does_not_import_anything() {
    let c = code_only(&dts());
    assert!(!c.contains("import "), "the API file is self-contained");
}
