//! KEPServerEX array tags for the importers (D-508): the array data types and the dimensions in the address.
//!
//! KEPServerEX has a data type for each scalar type and one more for an array of it ("Word Array", "Float Array", ...).
//! The size of the array is not in the data type but in the **address**, in a syntax that differs per driver family
//! (`400001 [10]`, `N7:0 [10]`, `Tag[0] [2,3]`, `DB1.DBW0 [5]`). [`split_array_address`] cuts the dimensions off an
//! address for the opentag driver that will read it and says why when it cannot; the importers put the result in
//! `Tag.array` (D-471) and keep the base address.
//!
//! **The codes.** The JSON export has `servermain.TAG_DATA_TYPE` as a number. The scalar codes (0 to 14) were already
//! in the importer; the array codes are the scalar code plus [`ARRAY_CODE_OFFSET`] (String Array 20 ... QWord Array
//! 34), which is how KEPServerEX's documentation of the data type enumeration lists them. That table was written from
//! the documentation, not read from an export (the project has none with an array tag): [`ARRAY_TYPES`] is the one
//! place to correct a number.

use super::arrays::{driver_reads_arrays, element_count, single_value_advice, MAX_ELEMENTS};

/// The array code of a scalar type is its scalar code plus this.
pub const ARRAY_CODE_OFFSET: i64 = 20;

/// The names of KEPServerEX's array data types and the scalar code each is an array of. The array code is
/// `scalar + ARRAY_CODE_OFFSET`. Names are as the tag properties and the CSV export write them.
pub const ARRAY_TYPES: [(&str, i64); 15] = [
    ("String Array", 0),
    ("Boolean Array", 1),
    ("Char Array", 2),
    ("Byte Array", 3),
    ("Short Array", 4),
    ("Word Array", 5),
    ("Long Array", 6),
    ("DWord Array", 7),
    ("Float Array", 8),
    ("Double Array", 9),
    ("BCD Array", 10),
    ("LBCD Array", 11),
    ("Date Array", 12),
    ("LLong Array", 13),
    ("QWord Array", 14),
];

/// The scalar code a KEPServerEX array type code is an array of; `None` for any other code.
pub fn element_code(code: i64) -> Option<i64> {
    let base = code.checked_sub(ARRAY_CODE_OFFSET)?;
    ARRAY_TYPES.iter().any(|(_, c)| *c == base).then_some(base)
}

/// The name of the array type of the scalar `base` code (`5` is `Word Array`).
pub fn array_type_name(base: i64) -> Option<&'static str> {
    ARRAY_TYPES.iter().find(|(_, c)| *c == base).map(|(n, _)| *n)
}

/// How a driver family writes the dimensions of an array.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Syntax {
    /// `400001 [10]`, `N7:0[10]`, `D100 [2][5]`: brackets after the address, a space or not; the address itself has none.
    Attached,
    /// `Tag[0] [2,3]`, `MAIN.aValues [10]`: a bracket in the address is an element, so the dimensions are the
    /// brackets after a space.
    Spaced,
    /// A bracket is an element index and the length of the array is in no address.
    Element,
}

fn syntax(driver: &str) -> Option<Syntax> {
    Some(match driver {
        "modbus_tcp" | "modbus_rtu" | "s7" | "melsec_mc" | "omron_fins" | "ab_pccc" | "ab_df1" => Syntax::Attached,
        "ab_logix" | "ads" | "opcua_client" => Syntax::Spaced,
        "bacnet_ip" => Syntax::Element,
        _ => return None,
    })
}

fn example(driver: &str) -> &'static str {
    match driver {
        "modbus_tcp" | "modbus_rtu" => "400001 [10]",
        "s7" => "DB1.DBW0 [5]",
        "melsec_mc" | "omron_fins" => "D100 [10]",
        "ab_pccc" | "ab_df1" => "N7:0 [10]",
        "ab_logix" => "Recipe [8], Grid[0] [2,3]",
        "ads" => "MAIN.aValues [10]",
        _ => "ns=2;s=Line1.Values [10]",
    }
}

/// The bracket groups at the end of `text`, last first: `(index of '[', inner text)`; each group is `[` to `]` with no
/// bracket inside.
fn trailing_groups(text: &str) -> Vec<(usize, &str)> {
    let mut out = Vec::new();
    let mut rest = text.trim_end();
    while let Some(head) = rest.strip_suffix(']') {
        let Some(open) = head.rfind('[') else { break };
        out.push((open, &head[open + 1..]));
        rest = head[..open].trim_end();
    }
    out
}

fn dimension(text: &str) -> Result<u32, String> {
    let t = text.trim();
    match t.parse::<u32>() {
        Ok(0) => Err("a dimension is at least 1".to_string()),
        Ok(n) => Ok(n),
        Err(_) => Err(format!("{t:?} is not a whole number of elements")),
    }
}

/// Cut the dimensions of an array off a KEPServerEX address for a device that opentag reads with `driver`:
/// `(the address without them, [n] or [rows, cols])`. `Err` is the reason this tag cannot be an array tag; it is
/// written for the import report.
pub fn split_array_address(driver: &str, address: &str) -> Result<(String, Vec<u32>), String> {
    if !driver_reads_arrays(driver) {
        return Err(format!("the {driver} driver reads single values only: {}", single_value_advice(driver)));
    }
    let Some(syntax) = syntax(driver) else {
        return Err(format!("the {driver} driver has no array syntax in a KEPServerEX address"));
    };
    if syntax == Syntax::Element {
        return Err("a bracket in a BACnet address is an element index and the length of a BACnet array is in no \
                    KEPServerEX address: add the tag by hand with array [n]"
            .to_string());
    }
    let text = address.trim();
    let groups = trailing_groups(text);
    // the groups that are dimensions: all of them (Attached), or the run that starts after a space (Spaced)
    let taken = match syntax {
        Syntax::Attached => groups.len(),
        _ => {
            let before = |open: usize| text[..open].chars().next_back();
            // groups are last first: the dimensions end at the first group (from the right) that follows a space
            let mut n = 0;
            for (i, (open, _)) in groups.iter().enumerate() {
                if before(*open).is_some_and(char::is_whitespace) {
                    n = i + 1;
                    break;
                }
                if before(*open) != Some(']') {
                    break;
                }
            }
            n
        }
    };
    if taken == 0 {
        return Err(format!(
            "the address has no dimension: KEPServerEX gives the size of an array in its address, as in {}",
            example(driver)
        ));
    }
    let groups = &groups[..taken];
    let base = text[..groups[taken - 1].0].trim_end().to_string();
    if base.is_empty() {
        return Err("the address is only a dimension".to_string());
    }
    let mut dims = Vec::new();
    for (_, inner) in groups.iter().rev() {
        for part in inner.split(',') {
            dims.push(dimension(part).map_err(|e| format!("the dimensions of {address:?}: {e}"))?);
        }
    }
    if dims.len() > 2 {
        return Err(format!("{} dimensions: opentag reads one [n] or two [rows, cols]", dims.len()));
    }
    let total = element_count(&dims);
    if total > MAX_ELEMENTS {
        return Err(format!("{total} elements, at most {MAX_ELEMENTS}"));
    }
    Ok((base, dims))
}

/// The address of an array tag as KEPServerEX writes it: the base address and its dimensions (`400001 [10]`,
/// `N7:0 [2][5]`).
pub fn address_with_dims(address: &str, dims: &[u32]) -> String {
    let suffix: String = dims.iter().map(|d| format!("[{d}]")).collect();
    format!("{} {suffix}", address.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(driver: &str, address: &str) -> Result<(String, Vec<u32>), String> {
        split_array_address(driver, address)
    }

    #[test]
    fn the_array_codes_are_the_scalar_codes_plus_twenty() {
        assert_eq!(element_code(25), Some(5));
        assert_eq!(element_code(20), Some(0));
        assert_eq!(element_code(34), Some(14));
        for code in [-1, 0, 5, 14, 15, 19, 35, 99] {
            assert_eq!(element_code(code), None, "{code}");
        }
        assert_eq!(array_type_name(5), Some("Word Array"));
        assert_eq!(ARRAY_TYPES.len(), 15);
        for (i, (_, base)) in ARRAY_TYPES.iter().enumerate() {
            assert_eq!(i as i64, *base);
        }
    }

    #[test]
    fn each_driver_family_writes_its_dimensions_its_own_way() {
        let ok = |driver: &str, address: &str, base: &str, dims: &[u32]| {
            assert_eq!(split(driver, address), Ok((base.to_string(), dims.to_vec())), "{driver} {address}");
        };
        ok("modbus_tcp", "400001 [10]", "400001", &[10]);
        ok("modbus_rtu", "400001[10]", "400001", &[10]);
        ok("modbus_tcp", "400001 [2][5]", "400001", &[2, 5]);
        ok("modbus_tcp", "400001 [2,5]", "400001", &[2, 5]);
        ok("s7", "DB1.DBW0 [5]", "DB1.DBW0", &[5]);
        ok("melsec_mc", "D100 [4]", "D100", &[4]);
        ok("omron_fins", "D0 [ 2 ] [ 2 ]", "D0", &[2, 2]);
        ok("ab_pccc", "N7:0 [10]", "N7:0", &[10]);
        ok("ab_df1", "F8:0[2][3]", "F8:0", &[2, 3]);
        ok("ab_logix", "Recipe [8]", "Recipe", &[8]);
        ok("ab_logix", "Tag[0] [2,3]", "Tag[0]", &[2, 3]);
        ok("ab_logix", "Tag[4] [2][3]", "Tag[4]", &[2, 3]);
        ok("ab_logix", "Program:Main.Grid[1,2] [4]", "Program:Main.Grid[1,2]", &[4]);
        ok("ads", "MAIN.aValues [10]", "MAIN.aValues", &[10]);
        ok("opcua_client", "ns=2;s=Line1.Values [10]", "ns=2;s=Line1.Values", &[10]);
    }

    #[test]
    fn what_cannot_be_an_array_says_why() {
        let why = |driver: &str, address: &str| split(driver, address).unwrap_err();
        // no dimension
        assert!(
            why("modbus_tcp", "400001").contains("no dimension") && why("modbus_tcp", "400001").contains("400001 [10]")
        );
        assert!(why("ab_pccc", "N7:0").contains("N7:0 [10]"));
        // a bracket without a space in a Spaced family is an element, not a size
        for a in ["Recipe[4]", "Tag[0][2]", "MAIN.a[3]", "ns=2;s=Foo[1]"] {
            let driver = if a.starts_with("MAIN") {
                "ads"
            } else if a.starts_with("ns=") {
                "opcua_client"
            } else {
                "ab_logix"
            };
            assert!(why(driver, a).contains("no dimension"), "{a}: {}", why(driver, a));
        }
        // a dimension that is nothing, zero or too many
        assert!(why("modbus_tcp", "400001 [0]").contains("at least 1"));
        assert!(why("modbus_tcp", "400001 [x]").contains("not a whole number"));
        assert!(why("modbus_tcp", "400001 [2][3][4]").contains("3 dimensions"));
        assert!(why("ab_logix", "Tag [2,3,4]").contains("3 dimensions"));
        assert!(why("modbus_tcp", "400001 [200][200]").contains("40000 elements, at most 10000"));
        assert!(why("modbus_tcp", "[10]").contains("only a dimension"));
        // a driver that cannot read arrays, with what to do instead; BACnet is not an address syntax at all
        assert!(why("dnp3", "AI:1 [4]").contains("one tag per point"));
        assert!(why("snmp", "1.3.6.1.2.1.1.3.0 [4]").contains("one tag per OID"));
        assert!(why("iec104", "1.1001 [4]").contains("one tag per information object"));
        assert!(why("bacnet_ip", "AO:1.PriorityArray [16]").contains("array [n]"));
    }

    #[test]
    fn the_csv_writer_puts_the_dimensions_back() {
        assert_eq!(address_with_dims("400001", &[10]), "400001 [10]");
        assert_eq!(address_with_dims("N7:0 ", &[2, 5]), "N7:0 [2][5]");
        for (driver, address) in [("modbus_tcp", "400001"), ("ab_logix", "Tag[0]"), ("ab_pccc", "N7:0")] {
            assert_eq!(split(driver, &address_with_dims(address, &[2, 5])), Ok((address.to_string(), vec![2, 5])));
        }
    }
}
