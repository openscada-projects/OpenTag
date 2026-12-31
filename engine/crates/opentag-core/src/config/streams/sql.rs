//! What OpenTag reads in the SQL statement of a stream: that it is one statement, and how many parameters it has.

/// The number of parameters of a statement: the highest `$n` (PostgreSQL) or `@Pn` (SQL Server), else the number of `?` (MySQL),
/// else the highest `:n` (Oracle), outside string literals, quoted names, comments and dollar-quoted text. An error when a `;`
/// ends the statement before more text follows (a script is not one statement) or a parameter has the number 0.
pub fn sql_placeholders(sql: &str) -> Result<usize, String> {
    let b = sql.as_bytes();
    let (mut i, mut max, mut ended, mut marks, mut colons) = (0, 0usize, false, 0usize, 0usize);
    while i < b.len() {
        let c = b[i];
        if ended && !c.is_ascii_whitespace() && !(c == b'-' && b.get(i + 1) == Some(&b'-')) {
            return Err("one statement only: text follows a ';'".into());
        }
        match c {
            b'\'' | b'"' => {
                i += 1;
                while i < b.len() {
                    if b[i] == c {
                        if b.get(i + 1) == Some(&c) {
                            i += 1; // a doubled quote is a quote
                        } else {
                            break;
                        }
                    }
                    i += 1;
                }
                if i >= b.len() {
                    return Err("a quote is not closed".into());
                }
            }
            b'-' if b.get(i + 1) == Some(&b'-') => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                let end = sql[i + 2..].find("*/").ok_or("a comment is not closed")?;
                i += end + 3;
            }
            b';' => ended = true,
            // MySQL's placeholder (a PostgreSQL statement may use `?` as the jsonb operator: `$n` wins when there are any)
            b'?' => marks += 1,
            // SQL Server's placeholder `@P1`; `@@IDENTITY` and other `@@` names are not parameters
            b'@' => {
                if b.get(i + 1) == Some(&b'@') {
                    i += 1;
                } else if matches!(b.get(i + 1), Some(b'P' | b'p')) {
                    let digits = b[i + 2..].iter().take_while(|d| d.is_ascii_digit()).count();
                    if digits > 0 {
                        let n: usize =
                            sql[i + 2..i + 2 + digits].parse().map_err(|_| "a parameter number is too large")?;
                        if n == 0 || n > 64 {
                            return Err(format!("@P{n}: parameters are @P1 to @P64"));
                        }
                        max = max.max(n);
                        i += 1 + digits;
                    }
                }
            }
            // Oracle's placeholder `:1`; a cast (`a::1`) and a slice of an array (`a[1:2]`) of PostgreSQL are none
            b':' if b.get(i + 1) == Some(&b':') => i += 1,
            b':' if i == 0
                || !matches!(b[i - 1], b'0'..=b'9' | b'A'..=b'Z' | b'a'..=b'z' | b'_' | b'[' | b']' | b')') =>
            {
                let digits = b[i + 1..].iter().take_while(|d| d.is_ascii_digit()).count();
                if digits > 0 {
                    let n: usize = sql[i + 1..i + 1 + digits].parse().map_err(|_| "a parameter number is too large")?;
                    if n == 0 || n > 64 {
                        return Err(format!(":{n}: parameters are :1 to :64"));
                    }
                    colons = colons.max(n);
                    i += digits;
                }
            }
            b'$' => {
                let digits = b[i + 1..].iter().take_while(|d| d.is_ascii_digit()).count();
                if digits > 0 {
                    let n: usize = sql[i + 1..i + 1 + digits].parse().map_err(|_| "a parameter number is too large")?;
                    if n == 0 || n > 64 {
                        return Err(format!("${n}: parameters are $1 to $64"));
                    }
                    max = max.max(n);
                    i += digits;
                } else {
                    // $$ ... $$ or $tag$ ... $tag$
                    let tag_len = b[i + 1..].iter().take_while(|d| d.is_ascii_alphanumeric() || **d == b'_').count();
                    if b.get(i + 1 + tag_len) == Some(&b'$') {
                        let tag = &sql[i..i + tag_len + 2];
                        let end = sql[i + tag.len()..].find(tag).ok_or("dollar-quoted text is not closed")?;
                        i += tag.len() + end + tag.len() - 1;
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }
    Ok([max, marks.min(64), colons].into_iter().find(|n| *n > 0).unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::sql_placeholders;

    #[test]
    fn placeholders_are_counted_outside_quotes_comments_and_dollar_quotes() {
        assert_eq!(sql_placeholders("INSERT INTO t VALUES ($1, $2::text, $3)").unwrap(), 3);
        assert_eq!(sql_placeholders("SELECT 1").unwrap(), 0);
        assert_eq!(sql_placeholders("SELECT '$9', \"$8\", 'it''s $7' -- $6\n, $1").unwrap(), 1);
        assert_eq!(sql_placeholders("SELECT /* $5 */ $2, $$ $4 $$, $q$ $3 $q$").unwrap(), 2);
        assert_eq!(sql_placeholders("SELECT $1; ").unwrap(), 1);
        assert_eq!(sql_placeholders("SELECT $1; -- done").unwrap(), 1);
        assert!(sql_placeholders("SELECT $1; SELECT $2").unwrap_err().contains("one statement"));
        assert!(sql_placeholders("SELECT 'open").is_err());
        assert!(sql_placeholders("SELECT /* open").is_err());
        assert!(sql_placeholders("SELECT $0").is_err());
        assert!(sql_placeholders("SELECT $65").is_err());
        // SQL Server's @P1 (and not the @@ globals, nor a variable that merely starts with P)
        assert_eq!(sql_placeholders("INSERT INTO t VALUES (@P1, CAST(@P2 AS float), @@IDENTITY, @Plant)").unwrap(), 2);
        assert_eq!(sql_placeholders("SELECT '@P9', @p3").unwrap(), 3);
        assert!(sql_placeholders("SELECT @P0").is_err());
        // MySQL's `?`, outside quotes; a PostgreSQL statement with `$n` ignores the jsonb operator `?`
        assert_eq!(sql_placeholders("INSERT INTO t VALUES (?, CAST(? AS SIGNED), 'a?b')").unwrap(), 2);
        assert_eq!(sql_placeholders("SELECT $1 WHERE doc ? 'k'").unwrap(), 1);
        // Oracle's `:n`, and what PostgreSQL has with a colon in it
        assert_eq!(sql_placeholders("INSERT INTO t VALUES (:1, TO_TIMESTAMP(:2, 'HH24:MI'), :1, n=:3)").unwrap(), 3);
        assert_eq!(sql_placeholders("SELECT a[1:2], a[:2], (b)::int, 'x:4' FROM t").unwrap(), 0);
        assert_eq!(sql_placeholders("SELECT a[2:$1], b::text").unwrap(), 1);
        assert!(sql_placeholders("SELECT :0 FROM dual").is_err());
        assert!(sql_placeholders("SELECT :65 FROM dual").is_err());
    }
}
