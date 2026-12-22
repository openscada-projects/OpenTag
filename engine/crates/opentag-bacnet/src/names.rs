//! Names of object types, properties and enumerations (ASHRAE 135 clause 21). The numbers were checked against
//! `bacnet-types` 0.15.0 of rusty-bacnet (MIT).

pub const ANALOG_INPUT: u16 = 0;
pub const ANALOG_OUTPUT: u16 = 1;
pub const ANALOG_VALUE: u16 = 2;
pub const BINARY_INPUT: u16 = 3;
pub const BINARY_OUTPUT: u16 = 4;
pub const BINARY_VALUE: u16 = 5;
pub const DEVICE: u16 = 8;
pub const MULTI_STATE_INPUT: u16 = 13;
pub const MULTI_STATE_OUTPUT: u16 = 14;
pub const MULTI_STATE_VALUE: u16 = 19;

/// `(type, short name, KEPServerEX / CamelCase name)` of the object types opentag reads.
pub const OBJECT_TYPES: [(u16, &str, &str); 10] = [
    (ANALOG_INPUT, "AI", "AnalogInput"),
    (ANALOG_OUTPUT, "AO", "AnalogOutput"),
    (ANALOG_VALUE, "AV", "AnalogValue"),
    (BINARY_INPUT, "BI", "BinaryInput"),
    (BINARY_OUTPUT, "BO", "BinaryOutput"),
    (BINARY_VALUE, "BV", "BinaryValue"),
    (MULTI_STATE_INPUT, "MI", "MultiStateInput"),
    (MULTI_STATE_OUTPUT, "MO", "MultiStateOutput"),
    (MULTI_STATE_VALUE, "MV", "MultiStateValue"),
    (DEVICE, "DEV", "Device"),
];

/// Other spellings that are accepted in an address.
const OBJECT_ALIASES: [(&str, u16); 3] =
    [("MSI", MULTI_STATE_INPUT), ("MSO", MULTI_STATE_OUTPUT), ("MSV", MULTI_STATE_VALUE)];

/// Names of the other object types, for browse notes.
const OTHER_TYPES: [(u16, &str); 22] = [
    (6, "Calendar"),
    (7, "Command"),
    (9, "EventEnrollment"),
    (10, "File"),
    (11, "Group"),
    (12, "Loop"),
    (15, "NotificationClass"),
    (16, "Program"),
    (17, "Schedule"),
    (18, "Averaging"),
    (20, "TrendLog"),
    (23, "Accumulator"),
    (24, "PulseConverter"),
    (25, "EventLog"),
    (27, "TrendLogMultiple"),
    (29, "StructuredView"),
    (39, "BitStringValue"),
    (40, "CharacterStringValue"),
    (45, "IntegerValue"),
    (46, "LargeAnalogValue"),
    (48, "PositiveIntegerValue"),
    (56, "NetworkPort"),
];

pub fn object_short(object_type: u16) -> Option<&'static str> {
    OBJECT_TYPES.iter().find(|o| o.0 == object_type).map(|o| o.1)
}

pub fn object_long(object_type: u16) -> Option<&'static str> {
    OBJECT_TYPES
        .iter()
        .find(|o| o.0 == object_type)
        .map(|o| o.2)
        .or_else(|| OTHER_TYPES.iter().find(|o| o.0 == object_type).map(|o| o.1))
}

/// `AI`, `AnalogInput`, `MSV`, ... (case-insensitive) -> the object type number.
pub fn object_type_of(name: &str) -> Option<u16> {
    OBJECT_TYPES
        .iter()
        .find(|o| o.1.eq_ignore_ascii_case(name) || o.2.eq_ignore_ascii_case(name))
        .map(|o| o.0)
        .or_else(|| OBJECT_ALIASES.iter().find(|a| a.0.eq_ignore_ascii_case(name)).map(|a| a.1))
}

pub fn is_analog(t: u16) -> bool {
    matches!(t, ANALOG_INPUT | ANALOG_OUTPUT | ANALOG_VALUE)
}

pub fn is_binary(t: u16) -> bool {
    matches!(t, BINARY_INPUT | BINARY_OUTPUT | BINARY_VALUE)
}

pub fn is_multistate(t: u16) -> bool {
    matches!(t, MULTI_STATE_INPUT | MULTI_STATE_OUTPUT | MULTI_STATE_VALUE)
}

/// The nine analog, binary and multistate object types: they have Present_Value and Status_Flags.
pub fn is_point(t: u16) -> bool {
    is_analog(t) || is_binary(t) || is_multistate(t)
}

pub mod property {
    pub const ACTIVE_TEXT: u32 = 4;
    pub const APPLICATION_SOFTWARE_VERSION: u32 = 12;
    pub const COV_INCREMENT: u32 = 22;
    pub const DESCRIPTION: u32 = 28;
    pub const EVENT_STATE: u32 = 36;
    pub const FIRMWARE_REVISION: u32 = 44;
    pub const INACTIVE_TEXT: u32 = 46;
    pub const MAX_APDU_LENGTH_ACCEPTED: u32 = 62;
    pub const MODEL_NAME: u32 = 70;
    pub const NUMBER_OF_STATES: u32 = 74;
    pub const OBJECT_IDENTIFIER: u32 = 75;
    pub const OBJECT_LIST: u32 = 76;
    pub const OBJECT_NAME: u32 = 77;
    pub const OUT_OF_SERVICE: u32 = 81;
    pub const PRESENT_VALUE: u32 = 85;
    pub const PRIORITY_ARRAY: u32 = 87;
    pub const RELIABILITY: u32 = 103;
    pub const RELINQUISH_DEFAULT: u32 = 104;
    pub const SEGMENTATION_SUPPORTED: u32 = 107;
    pub const STATE_TEXT: u32 = 110;
    pub const STATUS_FLAGS: u32 = 111;
    pub const SYSTEM_STATUS: u32 = 112;
    pub const UNITS: u32 = 117;
    pub const VENDOR_IDENTIFIER: u32 = 120;
    pub const VENDOR_NAME: u32 = 121;
}

/// The largest property identifier (22 bits).
pub const MAX_PROPERTY: u32 = 4_194_303;

/// `(identifier, name)` as KEPServerEX writes them, sorted by identifier.
pub const PROPERTIES: [(u32, &str); 55] = [
    (0, "AckedTransitions"),
    (4, "ActiveText"),
    (6, "AlarmValue"),
    (7, "AlarmValues"),
    (11, "ApduTimeout"),
    (12, "ApplicationSoftwareVersion"),
    (15, "ChangeOfStateCount"),
    (16, "ChangeOfStateTime"),
    (17, "NotificationClass"),
    (22, "CovIncrement"),
    (25, "Deadband"),
    (28, "Description"),
    (31, "DeviceType"),
    (33, "ElapsedActiveTime"),
    (35, "EventEnable"),
    (36, "EventState"),
    (39, "FaultValues"),
    (40, "FeedbackValue"),
    (44, "FirmwareRevision"),
    (45, "HighLimit"),
    (46, "InactiveText"),
    (52, "LimitEnable"),
    (58, "Location"),
    (59, "LowLimit"),
    (62, "MaxApduLengthAccepted"),
    (65, "MaxPresValue"),
    (66, "MinimumOffTime"),
    (67, "MinimumOnTime"),
    (69, "MinPresValue"),
    (70, "ModelName"),
    (72, "NotifyType"),
    (73, "NumberOfApduRetries"),
    (74, "NumberOfStates"),
    (75, "ObjectIdentifier"),
    (76, "ObjectList"),
    (77, "ObjectName"),
    (79, "ObjectType"),
    (81, "OutOfService"),
    (84, "Polarity"),
    (85, "PresentValue"),
    (87, "PriorityArray"),
    (97, "ProtocolServicesSupported"),
    (98, "ProtocolVersion"),
    (103, "Reliability"),
    (104, "RelinquishDefault"),
    (106, "Resolution"),
    (107, "SegmentationSupported"),
    (110, "StateText"),
    (111, "StatusFlags"),
    (112, "SystemStatus"),
    (113, "TimeDelay"),
    (117, "Units"),
    (120, "VendorIdentifier"),
    (121, "VendorName"),
    (155, "DatabaseRevision"),
];

/// Short forms accepted in an address.
const PROPERTY_ALIASES: [(&str, u32); 5] = [
    ("PV", property::PRESENT_VALUE),
    ("SF", property::STATUS_FLAGS),
    ("NAME", property::OBJECT_NAME),
    ("DESC", property::DESCRIPTION),
    ("OOS", property::OUT_OF_SERVICE),
];

pub fn property_name(id: u32) -> Option<&'static str> {
    PROPERTIES.binary_search_by_key(&id, |p| p.0).ok().map(|i| PROPERTIES[i].1)
}

/// A property name or short form (case-insensitive) -> its identifier.
pub fn property_of(name: &str) -> Option<u32> {
    PROPERTIES
        .iter()
        .find(|p| p.1.eq_ignore_ascii_case(name))
        .map(|p| p.0)
        .or_else(|| PROPERTY_ALIASES.iter().find(|a| a.0.eq_ignore_ascii_case(name)).map(|a| a.1))
}

pub mod reliability {
    pub const NO_FAULT_DETECTED: u32 = 0;
    pub const CONFIGURATION_ERROR: u32 = 10;
    pub const COMMUNICATION_FAILURE: u32 = 12;
}

const RELIABILITY: [&str; 26] = [
    "no-fault-detected",
    "no-sensor",
    "over-range",
    "under-range",
    "open-loop",
    "shorted-loop",
    "no-output",
    "unreliable-other",
    "process-error",
    "multi-state-fault",
    "configuration-error",
    "reserved-11",
    "communication-failure",
    "member-fault",
    "monitored-object-fault",
    "tripped",
    "lamp-failure",
    "activation-failure",
    "renew-dhcp-failure",
    "renew-fd-registration-failure",
    "restart-auto-negotiation-failure",
    "restart-failure",
    "proprietary-command-failure",
    "faults-listed",
    "referenced-object-fault",
    "multi-state-out-of-range",
];

pub fn reliability_name(r: u32) -> String {
    RELIABILITY.get(r as usize).map_or_else(|| format!("reliability-{r}"), |s| (*s).to_string())
}

pub mod error_code {
    pub const OTHER: u32 = 0;
    pub const DEVICE_BUSY: u32 = 3;
    pub const OPERATIONAL_PROBLEM: u32 = 25;
    pub const READ_ACCESS_DENIED: u32 = 27;
    pub const SERVICE_REQUEST_DENIED: u32 = 29;
    pub const TIMEOUT: u32 = 30;
    pub const UNKNOWN_OBJECT: u32 = 31;
    pub const UNKNOWN_PROPERTY: u32 = 32;
    pub const UNSUPPORTED_OBJECT_TYPE: u32 = 36;
    pub const INVALID_ARRAY_INDEX: u32 = 42;
    pub const COV_SUBSCRIPTION_FAILED: u32 = 43;
    pub const NOT_COV_PROPERTY: u32 = 44;
    pub const OPTIONAL_FUNCTIONALITY_NOT_SUPPORTED: u32 = 45;
    pub const PROPERTY_IS_NOT_AN_ARRAY: u32 = 50;
}

pub mod error_class {
    pub const DEVICE: u32 = 0;
    pub const OBJECT: u32 = 1;
    pub const PROPERTY: u32 = 2;
    pub const RESOURCES: u32 = 3;
    pub const SECURITY: u32 = 4;
    pub const SERVICES: u32 = 5;
}

fn error_class_name(c: u32) -> String {
    match ["device", "object", "property", "resources", "security", "services", "vt", "communication"].get(c as usize) {
        Some(s) => (*s).to_string(),
        None => format!("class-{c}"),
    }
}

fn error_code_name(c: u32) -> String {
    use error_code as e;
    let name = match c {
        e::OTHER => "other",
        e::DEVICE_BUSY => "device-busy",
        e::OPERATIONAL_PROBLEM => "operational-problem",
        e::READ_ACCESS_DENIED => "read-access-denied",
        e::SERVICE_REQUEST_DENIED => "service-request-denied",
        e::TIMEOUT => "timeout",
        e::UNKNOWN_OBJECT => "unknown-object",
        e::UNKNOWN_PROPERTY => "unknown-property",
        e::UNSUPPORTED_OBJECT_TYPE => "unsupported-object-type",
        e::INVALID_ARRAY_INDEX => "invalid-array-index",
        e::COV_SUBSCRIPTION_FAILED => "cov-subscription-failed",
        e::NOT_COV_PROPERTY => "not-cov-property",
        e::OPTIONAL_FUNCTIONALITY_NOT_SUPPORTED => "optional-functionality-not-supported",
        e::PROPERTY_IS_NOT_AN_ARRAY => "property-is-not-an-array",
        _ => return format!("code-{c}"),
    };
    name.to_string()
}

/// `property: unknown-property`.
pub fn error_text(class: u32, code: u32) -> String {
    format!("{}: {}", error_class_name(class), error_code_name(code))
}

pub mod abort {
    pub const BUFFER_OVERFLOW: u8 = 1;
    pub const SEGMENTATION_NOT_SUPPORTED: u8 = 4;
    pub const APDU_TOO_LONG: u8 = 11;
}

pub mod reject {
    pub const BUFFER_OVERFLOW: u8 = 1;
    pub const UNRECOGNIZED_SERVICE: u8 = 9;
}

pub fn abort_name(r: u8) -> String {
    let names = [
        "other",
        "buffer-overflow",
        "invalid-apdu-in-this-state",
        "preempted-by-higher-priority-task",
        "segmentation-not-supported",
        "security-error",
        "insufficient-security",
        "window-size-out-of-range",
        "application-exceeded-reply-time",
        "out-of-resources",
        "tsm-timeout",
        "apdu-too-long",
    ];
    names.get(usize::from(r)).map_or_else(|| format!("abort-{r}"), |s| (*s).to_string())
}

pub fn reject_name(r: u8) -> String {
    let names = [
        "other",
        "buffer-overflow",
        "inconsistent-parameters",
        "invalid-parameter-data-type",
        "invalid-tag",
        "missing-required-parameter",
        "parameter-out-of-range",
        "too-many-arguments",
        "undefined-enumeration",
        "unrecognized-service",
        "invalid-data-encoding",
    ];
    names.get(usize::from(r)).map_or_else(|| format!("reject-{r}"), |s| (*s).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tables_are_sorted_and_names_resolve_both_ways() {
        assert!(PROPERTIES.windows(2).all(|w| w[0].0 < w[1].0), "sorted by identifier");
        assert!(crate::units::UNITS.windows(2).all(|w| w[0].0 < w[1].0), "units sorted");
        for (id, name) in PROPERTIES {
            assert_eq!(property_of(name), Some(id));
            assert_eq!(property_name(id), Some(name));
        }
        for (t, short, long) in OBJECT_TYPES {
            assert_eq!(object_type_of(short), Some(t));
            assert_eq!(object_type_of(&long.to_lowercase()), Some(t));
        }
        assert_eq!(object_type_of("msv"), Some(MULTI_STATE_VALUE));
        assert_eq!(crate::units::name(62), Some("degrees-celsius"));
        assert_eq!(crate::units::label(62), "°C");
        assert_eq!(crate::units::label(95), "");
        assert_eq!(crate::units::label(40_000), "units-40000");
    }
}
