//! The name of an account (RFC 0005 section 1). It is also the principal of a PLC write (RFC 0002) and what the audit log calls a
//! person, so a name means one account and is never changed.

/// Names the engine uses for itself in its logs, and `default`, the old name of the token of `api.token_env`.
pub const RESERVED: [&str; 7] = ["anonymous", "default", "desktop", "engine", "setup", "system", "unknown"];

pub const MAX_LEN: usize = 64;

/// The same account? Two names that differ in case only are: the two-person rule compares them that way.
pub fn is_same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// May a new account have this name? `Err` says why not.
pub fn check(name: &str) -> Result<(), String> {
    if name.is_empty() || name.chars().count() > MAX_LEN {
        return Err(format!("a user name has 1 to {MAX_LEN} characters"));
    }
    if !name.chars().all(may_have) {
        return Err("a user name has letters a to z, digits, '.', '_', '-' and '@' only".into());
    }
    if !begins_well(name) {
        return Err("a user name begins with a letter or a digit".into());
    }
    if is_reserved(name) {
        return Err(format!("the user name {name} is reserved for OpenTag itself"));
    }
    Ok(())
}

fn may_have(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '@')
}

fn begins_well(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphanumeric())
}

fn is_reserved(name: &str) -> bool {
    RESERVED.iter().any(|reserved| is_same(reserved, name))
}

/// The name of the account a token becomes (section 7): a token could have any name but an empty one.
pub(super) fn of_token(token: &str) -> String {
    let name: String = token.chars().map(|c| if may_have(c) { c } else { '-' }).collect();
    let name = if begins_well(&name) && !is_reserved(&name) { name } else { format!("user-{name}") };
    cut(&name, MAX_LEN)
}

/// `name`, `name-2`, `name-3`, …
pub(super) fn numbered(name: &str, n: usize) -> String {
    if n <= 1 {
        return name.to_string();
    }
    let behind = format!("-{n}");
    cut(name, MAX_LEN - behind.len()) + &behind
}

/// The first `len` characters of a name, all of which are ASCII.
fn cut(name: &str, len: usize) -> String {
    name.chars().take(len).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_letters_digits_and_four_signs_and_begins_with_one_of_the_first_two() {
        let longest = "a".repeat(64);
        for good in ["a", "7", "Anna", "anna.b_c-d@example", "4711", &longest] {
            assert_eq!(check(good), Ok(()), "{good}");
        }
        let too_long = "a".repeat(65);
        for (bad, why) in [
            ("", "1 to 64 characters"),
            (&too_long, "1 to 64 characters"),
            ("anna b", "only"),
            ("Ömer", "only"),
            ("anna\n", "only"),
            ("a:b", "only"),
            ("a/b", "only"),
            (".anna", "begins with"),
            ("-anna", "begins with"),
            ("_anna", "begins with"),
            ("@anna", "begins with"),
            ("system", "reserved"),
            ("Desktop", "reserved"),
            ("DEFAULT", "reserved"),
        ] {
            let refused = check(bad).unwrap_err();
            assert!(refused.contains(why), "{bad:?}: {refused}");
        }
        for reserved in RESERVED {
            assert!(check(reserved).is_err() && check(&reserved.to_uppercase()).is_err(), "{reserved}");
        }
    }

    #[test]
    fn two_names_that_differ_in_case_only_are_the_same() {
        assert!(is_same("Anna.B", "aNNA.b"));
        assert!(!is_same("anna", "anna2"));
        assert!(!is_same("k", "\u{212a}"), "a sign that only looks like one is another");
    }

    #[test]
    fn every_name_a_token_could_have_becomes_a_name_an_account_can_have() {
        let long = "x".repeat(100);
        for (token, account) in [
            ("ops", "ops"),
            ("Shift Lead", "Shift-Lead"),
            ("line 1", "line-1"),
            ("Ömer", "user--mer"),
            ("操作", "user---"),
            (".hidden", "user-.hidden"),
            ("-", "user--"),
            ("system", "user-system"),
            ("Desktop", "user-Desktop"),
            ("unknown", "user-unknown"),
            ("a\nb\0c", "a-b-c"),
            (&long, &long[..64]),
        ] {
            assert_eq!(of_token(token), account, "{token:?}");
            assert_eq!(check(&of_token(token)), Ok(()), "{token:?}");
        }
        let long_and_odd = "é".repeat(100);
        assert_eq!(check(&of_token(&long_and_odd)), Ok(()));
    }

    #[test]
    fn a_number_behind_a_name_keeps_it_short_enough() {
        assert_eq!(
            (numbered("ops", 1), numbered("ops", 2), numbered("ops", 13)),
            ("ops".into(), "ops-2".into(), "ops-13".into())
        );
        let long = "x".repeat(64);
        assert_eq!(numbered(&long, 1), long);
        assert_eq!(numbered(&long, 10), format!("{}-10", "x".repeat(61)));
        assert_eq!(check(&numbered(&long, 10)), Ok(()));
    }
}
