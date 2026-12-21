//! BACnet values to tag values, and StatusFlags / Reliability / error codes to qualities (spike §5, the mapping
//! table ADR-0006 asks for).

use opentag_bacnet::names::{self, error_class, error_code, property, reliability};
use opentag_bacnet::{units, BacValue};
use opentag_core::value::{Quality, Value};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Flags {
    pub in_alarm: bool,
    pub fault: bool,
    pub overridden: bool,
    pub out_of_service: bool,
}

impl Flags {
    /// From the value of StatusFlags (a bit string).
    pub fn of(values: &[BacValue]) -> Option<Flags> {
        match values {
            [BacValue::Bits(b)] => {
                Some(Flags { in_alarm: b.get(0), fault: b.get(1), overridden: b.get(2), out_of_service: b.get(3) })
            }
            _ => None,
        }
    }
}

/// The quality of a present value. The first matching rule wins: communication-failure -> `bad_comm`;
/// configuration-error -> `bad_config`; any other reliability but no-fault-detected, or FAULT -> `bad_decode`;
/// OUT_OF_SERVICE -> `stale`; in alarm or overridden -> `good` (the value is current).
pub fn quality(flags: Option<Flags>, rel: Option<u32>) -> Quality {
    let flags = flags.unwrap_or_default();
    match rel {
        Some(reliability::COMMUNICATION_FAILURE) => Quality::BadComm,
        Some(reliability::CONFIGURATION_ERROR) => Quality::BadConfig,
        Some(r) if r != reliability::NO_FAULT_DETECTED => Quality::BadDecode,
        _ if flags.fault => Quality::BadDecode,
        _ if flags.out_of_service => Quality::Stale,
        _ => Quality::Good,
    }
}

/// The quality of a property the device answered with an error: something that will not read until the
/// configuration (or the device) changes is `bad_config`; a passing condition is `bad_comm`.
pub fn error_quality(class: u32, code: u32) -> Quality {
    match code {
        error_code::DEVICE_BUSY | error_code::OPERATIONAL_PROBLEM | error_code::TIMEOUT => Quality::BadComm,
        error_code::OTHER if class == error_class::DEVICE => Quality::BadComm,
        _ if class == error_class::RESOURCES => Quality::BadComm,
        _ => Quality::BadConfig,
    }
}

fn two(v: u8) -> String {
    if v == 255 {
        "**".into()
    } else {
        format!("{v:02}")
    }
}

fn as_text(v: &BacValue, id: u32) -> Result<String, String> {
    Ok(match v {
        BacValue::Text(s) => s.clone(),
        BacValue::Null => "null".into(),
        BacValue::Boolean(b) => b.to_string(),
        BacValue::Unsigned(u) => u.to_string(),
        BacValue::Signed(i) => i.to_string(),
        BacValue::Real(f) => f.to_string(),
        BacValue::Double(f) => f.to_string(),
        BacValue::Enumerated(e) => match id {
            property::UNITS => units::name(*e).map_or_else(|| e.to_string(), str::to_string),
            property::RELIABILITY => names::reliability_name(*e),
            _ => e.to_string(),
        },
        BacValue::Bits(b) => b.text(),
        BacValue::ObjectId(o) => o.label(),
        BacValue::Octets(b) => b.iter().map(|x| format!("{x:02x}")).collect(),
        BacValue::Date(d) => {
            let year = if d[0] == 255 { "****".into() } else { (1900 + u32::from(d[0])).to_string() };
            format!("{year}-{}-{}", two(d[1]), two(d[2]))
        }
        BacValue::Time(t) => format!("{}:{}:{}.{}", two(t[0]), two(t[1]), two(t[2]), two(t[3])),
        BacValue::Constructed(_) => return Err("a constructed value cannot be a tag".into()),
    })
}

/// A whole number, when the value is one.
fn integer(v: &BacValue) -> Result<i128, String> {
    let whole = |f: f64| -> Result<i128, String> {
        (f.is_finite() && f.fract() == 0.0 && f.abs() < 1e30)
            .then_some(f as i128)
            .ok_or_else(|| format!("{f} is not a whole number: use a float dtype"))
    };
    Ok(match v {
        BacValue::Boolean(b) => i128::from(*b),
        BacValue::Unsigned(u) => i128::from(*u),
        BacValue::Signed(i) => i128::from(*i),
        BacValue::Enumerated(e) => i128::from(*e),
        BacValue::Real(f) => whole(f64::from(*f))?,
        BacValue::Double(f) => whole(*f)?,
        BacValue::Bits(b) => i128::from(b.mask().ok_or("a bit string of more than 64 bits")?),
        BacValue::Null => return Err("the value is Null".into()),
        other => return Err(format!("{} is not a number", other.kind())),
    })
}

fn scalar(v: &BacValue, dtype: &str, id: u32) -> Result<Value, String> {
    let range = |lo: i128, hi: i128| -> Result<i128, String> {
        let n = integer(v)?;
        (lo..=hi).contains(&n).then_some(n).ok_or_else(|| format!("{n} does not fit {dtype}"))
    };
    let signed = |lo: i64, hi: i64| range(i128::from(lo), i128::from(hi)).map(|n| Value::Int(n as i64));
    let unsigned = |hi: u64| range(0, i128::from(hi)).map(|n| Value::from_u64(n as u64));
    match dtype {
        "string" => Ok(Value::Str(as_text(v, id)?)),
        "bool" => match integer(v)? {
            0 => Ok(Value::Bool(false)),
            1 => Ok(Value::Bool(true)),
            n => Err(format!("{n} is not a bool")),
        },
        "int8" => signed(i8::MIN.into(), i8::MAX.into()),
        "uint8" => unsigned(u8::MAX.into()),
        "int16" => signed(i16::MIN.into(), i16::MAX.into()),
        "int32" => signed(i32::MIN.into(), i32::MAX.into()),
        "int64" => signed(i64::MIN, i64::MAX),
        "uint16" => unsigned(u16::MAX.into()),
        "uint32" => unsigned(u32::MAX.into()),
        "uint64" => unsigned(u64::MAX),
        "float32" | "float64" => {
            let f = match v {
                BacValue::Real(f) => f64::from(*f),
                BacValue::Double(f) => *f,
                BacValue::Unsigned(u) => *u as f64,
                BacValue::Signed(i) => *i as f64,
                BacValue::Enumerated(e) => f64::from(*e),
                BacValue::Null => return Err("the value is Null".into()),
                other => return Err(format!("{} is not a number", other.kind())),
            };
            if dtype == "float32" && f.is_finite() && f.abs() > f64::from(f32::MAX) {
                return Err(format!("{f} does not fit float32"));
            }
            Ok(Value::Float(f))
        }
        other => Err(format!("dtype {other} is not supported")),
    }
}

/// The elements of an array tag (D-506): exactly the `declared` number of them, each read as a single value of the
/// dtype. A device answers a PriorityArray with a Null for every priority nobody has written; no number stands for
/// that, so a numeric array with a Null in it fails (the whole tag, as any array does) and says which element and
/// what to do. As text a Null is `null`, which is what it is.
fn elements(values: &[BacValue], dtype: &str, id: u32, declared: u32) -> Result<Value, String> {
    if values.len() != declared as usize {
        return Err(format!("the device holds {} elements and the tag declares [{declared}]", values.len()));
    }
    let mut out = Vec::with_capacity(values.len());
    for (i, v) in values.iter().enumerate() {
        if matches!(v, BacValue::Null) && dtype != "string" {
            let what = if id == property::PRIORITY_ARRAY { "priority " } else { "element " };
            return Err(format!(
                "{what}{} is Null (not written): a {dtype} array cannot hold it; read the array as dtype string, where Null is \
                 the text null, or read the present value",
                i + 1
            ));
        }
        out.push(scalar(v, dtype, id).map_err(|e| format!("element {}: {e}", i + 1))?);
    }
    Ok(Value::List(out))
}

/// The values a property was answered with, as a tag of `dtype`. A whole array or list becomes a list; with
/// `declared` (an array tag) it must have exactly that many elements.
pub fn convert(
    values: &[BacValue],
    dtype: &str,
    id: u32,
    index: Option<u32>,
    declared: Option<u32>,
) -> Result<Value, String> {
    if let Some(n) = declared {
        return elements(values, dtype, id, n);
    }
    let array =
        index.is_none() && matches!(id, property::PRIORITY_ARRAY | property::STATE_TEXT | property::OBJECT_LIST);
    match values {
        [one] if !array => scalar(one, dtype, id),
        [] if !array => Err("the reply holds no value".into()),
        many => Ok(Value::List(many.iter().map(|v| scalar(v, dtype, id)).collect::<Result<_, _>>()?)),
    }
}

#[cfg(test)]
mod tests {
    use opentag_bacnet::{BitString, ObjectId};

    use super::*;

    #[test]
    fn values_follow_the_dtype() {
        let one = |v: BacValue, dtype: &str, id: u32| convert(&[v], dtype, id, None, None);
        assert_eq!(one(BacValue::Real(21.5), "float32", 85), Ok(Value::Float(21.5)));
        assert_eq!(one(BacValue::Real(21.0), "int16", 85), Ok(Value::Int(21)));
        assert!(one(BacValue::Real(21.5), "int16", 85).is_err());
        assert!(one(BacValue::Real(40000.0), "int16", 85).is_err());
        assert_eq!(one(BacValue::Signed(-128), "int8", 85), Ok(Value::Int(-128)));
        assert_eq!(one(BacValue::Unsigned(255), "uint8", 85), Ok(Value::Int(255)));
        assert!(
            one(BacValue::Unsigned(128), "int8", 85).is_err() && one(BacValue::Unsigned(256), "uint8", 85).is_err()
        );
        assert!(one(BacValue::Double(1e300), "float32", 85).is_err());
        assert_eq!(one(BacValue::Enumerated(1), "bool", 85), Ok(Value::Bool(true)));
        assert!(one(BacValue::Enumerated(2), "bool", 85).is_err());
        assert_eq!(one(BacValue::Unsigned(3), "uint32", 85), Ok(Value::Int(3)));
        assert!(one(BacValue::Signed(-1), "uint16", 85).is_err());
        assert_eq!(one(BacValue::Unsigned(u64::MAX), "uint64", 85), Ok(Value::UInt(u64::MAX)));
        assert!(one(BacValue::Null, "float32", 87).is_err());
        let flags = BacValue::Bits(BitString::from_bools(&[true, false, false, true]));
        assert_eq!(one(flags.clone(), "uint16", 111), Ok(Value::Int(0b1001)));
        assert_eq!(one(flags, "string", 111), Ok(Value::Str("1001".into())));
        assert_eq!(one(BacValue::Enumerated(62), "string", 117), Ok(Value::Str("degrees-celsius".into())));
        assert_eq!(one(BacValue::Enumerated(62), "uint16", 117), Ok(Value::Int(62)));
        assert_eq!(one(BacValue::Enumerated(1), "string", 103), Ok(Value::Str("no-sensor".into())));
        assert_eq!(one(BacValue::ObjectId(ObjectId::new(0, 7)), "string", 75), Ok(Value::Str("AI:7".into())));
        assert_eq!(one(BacValue::Date([126, 12, 3, 4]), "string", 56), Ok(Value::Str("2026-12-03".into())));
        let states = [BacValue::Text("Off".into()), BacValue::Text("On".into())];
        assert_eq!(
            convert(&states, "string", 110, None, None),
            Ok(Value::List(vec![Value::Str("Off".into()), Value::Str("On".into())]))
        );
        assert_eq!(convert(&states[..1], "string", 110, Some(1), None), Ok(Value::Str("Off".into())));
        assert!(convert(&[], "float32", 85, None, None).is_err());
    }

    #[test]
    fn an_array_tag_has_exactly_the_declared_elements_each_decoded_as_one_value() {
        let states = [BacValue::Text("Off".into()), BacValue::Text("On".into())];
        let text = |s: &str| Value::Str(s.into());
        assert_eq!(convert(&states, "string", 110, None, Some(2)), Ok(Value::List(vec![text("Off"), text("On")])));
        let e = convert(&states, "string", 110, None, Some(3)).unwrap_err();
        assert!(e.contains("holds 2 elements") && e.contains("[3]"), "{e}");
        // a priority array: sixteen slots, the written ones numbers, the others Null
        let mut slots = vec![BacValue::Null; 16];
        slots[7] = BacValue::Real(40.0);
        let as_text = convert(&slots, "string", 87, None, Some(16)).unwrap();
        let Value::List(l) = &as_text else { panic!("a list") };
        assert_eq!((l.len(), &l[0], &l[7]), (16, &text("null"), &text("40")));
        let e = convert(&slots, "float32", 87, None, Some(16)).unwrap_err();
        assert!(e.contains("priority 1 is Null") && e.contains("dtype string"), "{e}");
        // with every slot written the numbers are numbers
        let full = vec![BacValue::Real(1.5); 4];
        assert_eq!(convert(&full, "float32", 87, None, Some(4)), Ok(Value::List(vec![Value::Float(1.5); 4])));
        // an element that does not fit fails the tag and names the element
        let e = convert(&[BacValue::Real(1.0), BacValue::Real(70000.0)], "int16", 87, None, Some(2)).unwrap_err();
        assert!(e.contains("element 2") && e.contains("does not fit"), "{e}");
        // a single value is not an array of one
        assert_eq!(
            convert(&[BacValue::Real(1.0)], "float32", 85, None, Some(1)),
            Ok(Value::List(vec![Value::Float(1.0)]))
        );
    }
}
