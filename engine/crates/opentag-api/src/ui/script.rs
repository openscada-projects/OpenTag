//! What is sent of a script of our own: every line but those that are nothing but a `//` comment.
//!
//! An empty line stands in the place of each, so that an error in a browser names the line of the source. This is no reader of
//! JavaScript: it looks at one line at a time. It is right because no line of our scripts begins with `//` inside a string, a
//! template literal or a block comment, and the tests hold that.

/// Whether a line is nothing but a `//` comment.
fn is_comment(line: &[u8]) -> bool {
    line.trim_ascii_start().starts_with(b"//")
}

/// The script with an empty line for each line that is nothing but a `//` comment.
pub(super) fn without_comment_lines(script: &[u8]) -> Vec<u8> {
    let lines = script.split(|byte| *byte == b'\n').map(|line| if is_comment(line) { &[] } else { line });
    lines.collect::<Vec<_>>().join(&b'\n')
}

#[cfg(test)]
mod tests {
    use super::super::{serve, HeaderMap, FILES};
    use super::*;

    #[test]
    fn a_line_with_code_is_sent_with_its_comment() {
        let script = b"/* stays */ a(); // stays\n  // goes\n\tb(\"// stays\"); /* stays */\n\n//goes";
        let sent = b"/* stays */ a(); // stays\n\n\tb(\"// stays\"); /* stays */\n\n";
        assert_eq!(without_comment_lines(script), sent);
    }

    #[tokio::test]
    async fn a_script_of_ours_is_sent_line_for_line_and_every_other_file_as_it_is() {
        let mut left_out = 0;
        for file in FILES.iter() {
            let path = file.path;
            let body = serve(path, &HeaderMap::new()).into_body();
            let sent = axum::body::to_bytes(body, usize::MAX).await.unwrap();
            if path.starts_with("vendor/") || !path.ends_with(".js") {
                assert!(sent == file.bytes, "{path} is changed");
                continue;
            }
            let lines = |text| <[u8]>::split(text, |byte| *byte == b'\n').collect::<Vec<_>>();
            let (source, sent) = (lines(file.bytes), lines(&sent));
            assert_eq!(source.len(), sent.len(), "the lines of {path}");
            for (n, (source, sent)) in source.into_iter().zip(sent).enumerate() {
                let right = if is_comment(source) { sent.is_empty() } else { sent == source };
                assert!(right, "{path}:{} is sent as {:?}", n + 1, String::from_utf8_lossy(sent));
                left_out += usize::from(is_comment(source));
            }
        }
        assert!(left_out > 500, "{left_out} comment lines in all scripts");
    }

    #[test]
    fn no_line_of_our_scripts_looks_like_a_comment_and_is_none() {
        for file in FILES.iter().filter(|f| f.is_our_script()) {
            let (path, script) = (file.path, std::str::from_utf8(file.bytes).expect("a script is UTF-8"));
            // for a browser a line ends at each of these too, and what follows on it would be code
            assert!(!script.contains(['\r', '\u{2028}', '\u{2029}']), "{path} has an end of a line that is no `\\n`");
            let in_code = begins_in_code(script).unwrap_or_else(|lost| panic!("{path}:{lost}"));
            assert_eq!(in_code.len(), script.split('\n').count(), "the lines of {path}");
            for (n, (line, in_code)) in script.split('\n').zip(in_code).enumerate() {
                assert!(
                    in_code || !is_comment(line.as_bytes()),
                    "{path}:{}: this line belongs to a string, a template literal or a block comment that begins above it, \
                     and would be sent empty: {line}",
                    n + 1
                );
            }
        }
    }

    #[test]
    fn a_line_that_only_looks_like_a_comment_is_found() {
        for script in [
            "`\n// x\n`",
            "`${a}\n// x`",
            "`${`b`}\n// x`",
            "`\\`\n// x`",
            "`\\${\n// x`",
            "/*\n// x */",
            "a /* ' */ + /*\n// x */ b",
            "\"a\\\n// x\"",
            "'\"\\\n// x'",
        ] {
            assert!(!begins_in_code(script).unwrap()[1], "{script}");
        }
        for script in [
            "// ` /*\n// x",
            "/* ` */\n// x",
            "/** // */\n// x",
            "\"`\" + '/*'\n// x",
            "'\\'`'\n// x",
            "`${a}`\n// x",
            "`${ {b: 1} }`\n// x",
            "`${\n// x\na}`",
            "a = /[/`\"]\\/'/g\n// x",
            "return /`/\n// x",
            "(a) / b / \"`\"\n// x",
        ] {
            assert!(begins_in_code(script).unwrap()[1], "{script}");
        }
        for script in ["`\n// x", "\"\n// x", "/*\n// x", "(\n// x", "(]\n// x", "if (a) /'/.test(b)\n// x"] {
            assert!(begins_in_code(script).is_err(), "{script}");
        }
    }

    /// For each line of a script whether it begins in code: not inside a string, a template literal or a block comment. An error
    /// with the line where the scanner loses its way, for what it says of all lines below would be worth nothing.
    fn begins_in_code(script: &str) -> Result<Vec<bool>, String> {
        let bytes = script.as_bytes();
        // `open`: how each bracket is closed, and a '`' for the `${` of a template literal, which goes on behind the `}`
        let (mut lines, mut open, mut before, mut at) = (vec![true], Vec::new(), "", 0);
        while at < bytes.len() {
            let (rest, first) = (&script[at..], bytes[at]);
            let comment = rest.starts_with("//") || rest.starts_with("/*");
            let template = first == b'`' || (first == b'}' && open.last() == Some(&b'`'));
            let end = match first {
                _ if rest.starts_with("//") => Some(rest.find('\n').unwrap_or(rest.len())),
                _ if comment => rest[2..].find("*/").map(|end| end + 4),
                _ if template => literal_end(rest, b'`'),
                b'"' | b'\'' => literal_end(rest, first),
                b'/' if !divides(before) => literal_end(rest, b'/'),
                _ => Some(rest.bytes().take_while(|byte| is_in_a_name(*byte)).count().max(1)),
            };
            let lost =
                || format!("{}: no end or no beginning of this: {}", lines.len(), rest.lines().next().unwrap_or(""));
            let token = &rest[..end.ok_or_else(lost)?];
            match token {
                "(" => open.push(b')'),
                "[" => open.push(b']'),
                "{" => open.push(b'}'),
                ")" | "]" | "}" if open.pop() != Some(first) => return Err(lost()),
                _ if template => {
                    if first == b'}' {
                        open.pop();
                    }
                    if token.ends_with("${") {
                        open.push(b'`');
                    }
                }
                _ => {}
            }
            lines.extend(token.matches('\n').map(|_| token == "\n"));
            if !comment && !token.trim().is_empty() {
                before = token;
            }
            at += token.len();
        }
        if open.is_empty() {
            Ok(lines)
        } else {
            Err(format!("{}: {} brackets are open at the end", lines.len(), open.len()))
        }
    }

    /// The length of the literal at the start of `text`: a string, a regular expression (`quote` is `/`), or a template literal
    /// up to its end or its next `${`. Only the last goes over the end of a line that has no `\` before it.
    fn literal_end(text: &str, quote: u8) -> Option<usize> {
        let bytes = text.as_bytes();
        let (mut at, mut in_class) = (1, false);
        loop {
            match *bytes.get(at)? {
                b'\\' => at += 1,
                b'\n' if quote != b'`' => return None,
                b'$' if quote == b'`' && bytes.get(at + 1) == Some(&b'{') => return Some(at + 2),
                b'[' if quote == b'/' => in_class = true,
                b']' => in_class = false,
                byte if byte == quote && !in_class => return Some(at + 1),
                _ => {}
            }
            at += 1;
        }
    }

    /// Whether a `/` behind this token divides; otherwise it begins a regular expression.
    fn divides(before: &str) -> bool {
        const TAKES_A_VALUE: [&str; 11] =
            ["return", "typeof", "case", "in", "of", "delete", "void", "throw", "new", "else", "do"];
        let is_a_value = |last: u8| is_in_a_name(last) || b")]}\"'`".contains(&last);
        before.bytes().last().is_some_and(is_a_value) && !TAKES_A_VALUE.contains(&before)
    }

    fn is_in_a_name(byte: u8) -> bool {
        byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$' || !byte.is_ascii()
    }
}
