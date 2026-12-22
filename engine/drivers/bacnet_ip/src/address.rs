//! Tag addresses. KEPServerEX BACnet/IP writes `<ObjectType>.<Instance>.<Property>[<index>] [COV]`
//! (`AnalogValue.100.PresentValue`, `AnalogValue.100.PriorityArray [4]`); opentag also takes the short form
//! `AI:1` / `AV:3.PV` and numbers for proprietary types and properties (`300:7.512`, `2.100.85`). Without a
//! property the present value is meant. The write modifiers `PRIORITY` and `RELINQUISH` are refused (ADR-0008).

use opentag_bacnet::names::{self, property};
use opentag_bacnet::value::{MAX_INSTANCE, MAX_OBJECT_TYPE};
use opentag_bacnet::ObjectId;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    Syntax,
    ObjectType,
    Instance,
    Property,
    Index,
    Modifier,
    ReadOnly,
    Cov,
    Dtype,
}

impl Reason {
    pub fn as_str(self) -> &'static str {
        match self {
            Reason::Syntax => "syntax",
            Reason::ObjectType => "object_type",
            Reason::Instance => "instance",
            Reason::Property => "property",
            Reason::Index => "index",
            Reason::Modifier => "modifier",
            Reason::ReadOnly => "read_only",
            Reason::Cov => "cov",
            Reason::Dtype => "dtype",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AddressError {
    pub reason: Reason,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BacnetAddress {
    pub object: ObjectId,
    pub property: u32,
    /// Array element (1..), or 0 for the length.
    pub index: Option<u32>,
    /// Changes of value are subscribed to.
    pub cov: bool,
}

impl BacnetAddress {
    /// The short form: `AI:1`, `AV:3.StatusFlags`, `BV:2 COV`.
    pub fn text(&self) -> String {
        let mut out = self.object.label();
        if self.property != property::PRESENT_VALUE || self.index.is_some() {
            out.push('.');
            match names::property_name(self.property) {
                Some(n) => out.push_str(n),
                None => out.push_str(&self.property.to_string()),
            }
        }
        if let Some(i) = self.index {
            out.push_str(&format!("[{i}]"));
        }
        if self.cov {
            out.push_str(" COV");
        }
        out
    }
}

fn digits(s: &str) -> Option<u64> {
    (!s.is_empty() && s.len() <= 10 && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok()).flatten()
}

const INTEGERS: [&str; 8] = ["int8", "uint8", "int16", "uint16", "int32", "uint32", "int64", "uint64"];
const FLOATS: [&str; 2] = ["float32", "float64"];

/// Which dtypes can hold what the property is, as far as the address alone says.
fn dtype_fits(a: &BacnetAddress, dtype: &str) -> Result<(), &'static str> {
    use property as p;
    let integer = INTEGERS.contains(&dtype);
    let numeric = integer || FLOATS.contains(&dtype);
    let t = a.object.object_type;
    let fits = |ok: bool, why: &'static str| ok.then_some(()).ok_or(why);
    // the dtypes no BACnet value reads as (D-470)
    match dtype {
        "bcd16" | "bcd32" => return Err("BACnet numbers are binary, not BCD: use an integer or float dtype"),
        "date" => {
            return Err("a BACnet Date and a Time are separate values without a time zone: read them with dtype string")
        }
        _ => {}
    }
    match a.property {
        p::PRESENT_VALUE | p::RELINQUISH_DEFAULT | p::PRIORITY_ARRAY if names::is_point(t) => fits(
            dtype != "bool" || names::is_binary(t),
            "an analog or multistate value is a number: use a numeric dtype",
        ),
        p::OBJECT_NAME
        | p::DESCRIPTION
        | p::VENDOR_NAME
        | p::MODEL_NAME
        | p::FIRMWARE_REVISION
        | p::APPLICATION_SOFTWARE_VERSION
        | p::ACTIVE_TEXT
        | p::INACTIVE_TEXT
        | p::STATE_TEXT => fits(dtype == "string", "this property is text: use dtype string"),
        p::STATUS_FLAGS => {
            fits(dtype == "string" || integer, "StatusFlags is a bit string: use an integer dtype or string")
        }
        p::UNITS | p::NUMBER_OF_STATES | p::RELIABILITY | p::EVENT_STATE | p::SYSTEM_STATUS => {
            fits(dtype == "string" || numeric, "this property is a number or a name: use a numeric dtype or string")
        }
        _ => Ok(()),
    }
}

/// What an array tag (D-506) may name: a property that is a BACnet array or list, read whole. `Err` says why not.
pub fn check_array_address(a: &BacnetAddress, dtype: &str) -> Result<(), String> {
    use property as p;
    if a.index.is_some() {
        return Err(
            "an array tag reads the whole property: leave out the index [n] (one element is a tag of its own)".into()
        );
    }
    if a.cov {
        return Err("an array tag is polled: COV notifies the present value and the status flags only".into());
    }
    match a.property {
        p::PRIORITY_ARRAY | p::STATE_TEXT => Ok(()),
        p::OBJECT_LIST if dtype == "string" => Ok(()),
        p::OBJECT_LIST => Err("the ObjectList holds object identifiers: use dtype string".into()),
        other => Err(format!(
            "{} is not a BACnet array or list opentag reads as an array tag (PriorityArray, StateText and ObjectList \
             are); use one tag per value",
            names::property_name(other).map_or_else(|| other.to_string(), str::to_string)
        )),
    }
}

pub fn parse_bacnet_address(address: &str, dtype: Option<&str>) -> Result<BacnetAddress, AddressError> {
    let fail = |reason: Reason, why: &str| {
        Err(AddressError { reason, message: format!("bad BACnet address {:?}: {why}", address.trim()) })
    };
    // the first word is the address; an index may follow after a space; then modifiers
    let mut words = address.split_whitespace().peekable();
    let Some(first) = words.next() else { return fail(Reason::Syntax, "empty") };
    let mut body = first.to_string();
    if words.peek().is_some_and(|w| w.starts_with('[')) {
        body.push_str(words.next().expect("peeked"));
    }
    let mut cov = false;
    for word in words {
        match word.to_ascii_uppercase().as_str() {
            "COV" if !cov => cov = true,
            "PRIORITY" | "RELINQUISH" => {
                return fail(Reason::ReadOnly, "PRIORITY and RELINQUISH are write modifiers; opentag only reads")
            }
            _ => return fail(Reason::Modifier, &format!("unknown modifier {word:?} (only COV)")),
        }
    }
    let mut index = None;
    if let Some(open) = body.find('[') {
        let Some(inner) = body[open + 1..].strip_suffix(']') else {
            return fail(Reason::Syntax, "an array index is written [n] at the end");
        };
        match digits(inner).and_then(|v| u32::try_from(v).ok()) {
            Some(v) => index = Some(v),
            None => return fail(Reason::Index, "the array index is a whole number"),
        }
        body.truncate(open);
    }
    let Some((type_text, tail)) = body.split_once(':').or_else(|| body.split_once('.')) else {
        return fail(Reason::Syntax, "expected TYPE:instance[.property], e.g. AI:1 or AV:3.PV");
    };
    let object_type = match names::object_type_of(type_text) {
        Some(t) => t,
        None => match digits(type_text) {
            Some(n) if n <= u64::from(MAX_OBJECT_TYPE) => n as u16,
            _ => {
                return fail(
                    Reason::ObjectType,
                    "unknown object type (AI, AO, AV, BI, BO, BV, MI, MO, MV, DEV, a KEPServerEX name or a number)",
                )
            }
        },
    };
    let mut parts = tail.split('.');
    let instance = match parts.next().and_then(digits) {
        Some(i) if i <= u64::from(MAX_INSTANCE) => i as u32,
        _ => return fail(Reason::Instance, "the instance is a number 0..4194303"),
    };
    let property = match parts.next() {
        None => property::PRESENT_VALUE,
        Some(text) => match names::property_of(text) {
            Some(p) => p,
            None => match digits(text) {
                Some(n) if n <= u64::from(names::MAX_PROPERTY) => n as u32,
                _ => return fail(Reason::Property, "unknown property (a KEPServerEX name, PV, SF or a number)"),
            },
        },
    };
    if parts.next().is_some() {
        return fail(Reason::Syntax, "members of a property (.ToFault) are not supported");
    }
    let out = BacnetAddress { object: ObjectId::new(object_type, instance), property, index, cov };
    if cov {
        let notified = matches!(property, property::PRESENT_VALUE | property::STATUS_FLAGS);
        if !names::is_point(object_type) || !notified || index.is_some() {
            return fail(
                Reason::Cov,
                "COV works for PresentValue and StatusFlags of analog, binary and multistate objects",
            );
        }
    }
    if let Some(d) = dtype {
        if let Err(why) = dtype_fits(&out, d) {
            return fail(Reason::Dtype, why);
        }
    }
    Ok(out)
}
