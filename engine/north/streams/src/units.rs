//! The fixed unit table of RFC 0006 §5.3 (`unit "degC" "degF"`) and of `ctx.units.convert` in the script API:
//! temperature, pressure, flow, volume, length, speed and energy. A pair outside the table is an error, never a guess.
//! Linear units go through a base unit; temperature has its own formulas.

/// `(name, factor to the base unit of the group)`; the base unit has factor 1.
const PRESSURE: &[(&str, f64)] = &[
    ("Pa", 1.0),
    ("kPa", 1e3),
    ("MPa", 1e6),
    ("mbar", 100.0),
    ("bar", 1e5),
    ("psi", 6_894.757_293_168),
    ("atm", 101_325.0),
    ("mmHg", 133.322_387_415),
];
const FLOW: &[(&str, f64)] = &[
    ("m3/s", 1.0),
    ("m3/h", 1.0 / 3600.0),
    ("L/s", 1e-3),
    ("L/min", 1e-3 / 60.0),
    ("L/h", 1e-3 / 3600.0),
    ("gal/min", 3.785_411_784e-3 / 60.0),
];
const VOLUME: &[(&str, f64)] = &[("m3", 1.0), ("L", 1e-3), ("mL", 1e-6), ("gal", 3.785_411_784e-3)];
const LENGTH: &[(&str, f64)] = &[("m", 1.0), ("mm", 1e-3), ("cm", 1e-2), ("km", 1e3), ("in", 0.0254), ("ft", 0.3048)];
const SPEED: &[(&str, f64)] = &[("m/s", 1.0), ("km/h", 1.0 / 3.6), ("mph", 0.447_04), ("kn", 1852.0 / 3600.0)];
const ENERGY: &[(&str, f64)] = &[("J", 1.0), ("kJ", 1e3), ("MJ", 1e6), ("Wh", 3600.0), ("kWh", 3.6e6), ("MWh", 3.6e9)];
const TEMPERATURE: &[&str] = &["degC", "degF", "K"];

const GROUPS: &[&[(&str, f64)]] = &[PRESSURE, FLOW, VOLUME, LENGTH, SPEED, ENERGY];

fn factor(group: &[(&str, f64)], unit: &str) -> Option<f64> {
    group.iter().find(|(n, _)| *n == unit).map(|(_, f)| *f)
}

/// Is `from -> to` in the table? (Used at load for literal arguments.)
pub fn known_pair(from: &str, to: &str) -> bool {
    if TEMPERATURE.contains(&from) && TEMPERATURE.contains(&to) {
        return true;
    }
    GROUPS.iter().any(|g| factor(g, from).is_some() && factor(g, to).is_some())
}

/// The unit names of the table by group: a conversion stays inside one (the Fields tab offers them so).
pub fn unit_groups() -> Vec<Vec<&'static str>> {
    std::iter::once(TEMPERATURE.to_vec()).chain(GROUPS.iter().map(|g| g.iter().map(|(n, _)| *n).collect())).collect()
}

/// Every unit name of the table (the IDE lists them).
pub fn unit_names() -> Vec<&'static str> {
    unit_groups().concat()
}

/// Convert `v` from `from` to `to`.
pub fn convert(v: f64, from: &str, to: &str) -> Result<f64, String> {
    if from == to && (TEMPERATURE.contains(&from) || GROUPS.iter().any(|g| factor(g, from).is_some())) {
        return Ok(v);
    }
    if TEMPERATURE.contains(&from) && TEMPERATURE.contains(&to) {
        let kelvin = match from {
            "degC" => v + 273.15,
            "degF" => (v - 32.0) * 5.0 / 9.0 + 273.15,
            _ => v,
        };
        return Ok(match to {
            "degC" => kelvin - 273.15,
            "degF" => (kelvin - 273.15) * 9.0 / 5.0 + 32.0,
            _ => kelvin,
        });
    }
    for g in GROUPS {
        if let (Some(a), Some(b)) = (factor(g, from), factor(g, to)) {
            return Ok(v * a / b);
        }
    }
    Err(format!("no conversion from {from:?} to {to:?} in the unit table"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() <= 1e-9 * b.abs().max(1.0)
    }

    #[test]
    fn temperature() {
        assert!(close(convert(100.0, "degC", "degF").unwrap(), 212.0));
        assert!(close(convert(32.0, "degF", "degC").unwrap(), 0.0));
        assert!(close(convert(0.0, "degC", "K").unwrap(), 273.15));
        assert!(close(convert(-40.0, "degC", "degF").unwrap(), -40.0));
    }

    #[test]
    fn linear_groups() {
        assert!(close(convert(1.0, "bar", "kPa").unwrap(), 100.0));
        assert!(
            close(convert(14.5037738, "psi", "bar").unwrap(), 1.0)
                || (convert(14.5037738, "psi", "bar").unwrap() - 1.0).abs() < 1e-6
        );
        assert!(close(convert(3600.0, "m3/h", "m3/s").unwrap(), 1.0));
        assert!(close(convert(60.0, "L/min", "L/s").unwrap(), 1.0));
        assert!(close(convert(1.0, "kWh", "MJ").unwrap(), 3.6));
        assert!(close(convert(36.0, "km/h", "m/s").unwrap(), 10.0));
        assert!(close(convert(1.0, "ft", "in").unwrap(), 12.0));
        assert!(close(convert(1.0, "m3", "L").unwrap(), 1000.0));
    }

    #[test]
    fn unknown_pairs_are_errors() {
        assert!(convert(1.0, "bar", "m").is_err(), "pressure to length");
        assert!(convert(1.0, "degC", "bar").is_err());
        assert!(convert(1.0, "furlong", "m").is_err());
        assert!(convert(1.0, "furlong", "furlong").is_err(), "same unit, but not in the table");
        assert!(known_pair("degC", "degF") && known_pair("bar", "psi") && !known_pair("bar", "degC"));
        assert!(unit_names().contains(&"kWh"));
    }
}
