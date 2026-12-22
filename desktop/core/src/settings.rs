//! What the person set (`settings.json`), and what the app remembers for them. No secret is in it.

use serde::{Deserialize, Serialize};

/// Everything is off in a new installation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// The app goes on in the tray when its window is closed.
    pub keep_in_tray: bool,
    /// Start the bundled engine with the app.
    pub start_engine_on_launch: bool,
    /// Open the engine that was opened last with the app.
    pub open_last_on_launch: bool,
    /// The id of the engine that was opened last. It may have been deleted since.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_profile: Option<String>,
    /// Where the bundled engine listened last, so that its address stays the same.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub engine_port: Option<u16>,
}

/// The switches a person changes; the rest stays as it is.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Switches {
    pub keep_in_tray: Option<bool>,
    pub start_engine_on_launch: Option<bool>,
    pub open_last_on_launch: Option<bool>,
}

impl Settings {
    pub fn set(&mut self, switches: &Switches) {
        for (setting, wanted) in [
            (&mut self.keep_in_tray, switches.keep_in_tray),
            (&mut self.start_engine_on_launch, switches.start_engine_on_launch),
            (&mut self.open_last_on_launch, switches.open_last_on_launch),
        ] {
            *setting = wanted.unwrap_or(*setting);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_of_any_version_is_read_and_a_new_installation_does_nothing_by_itself() {
        let read = |text| serde_json::from_str::<Settings>(text).unwrap();
        assert_eq!(read("{}"), Settings::default());
        assert_eq!(serde_json::to_value(Settings::default()).unwrap().as_object().unwrap().len(), 3);
        // as release 1.0.1 writes it, and a key from the future
        let old = r#"{"keep_in_tray": true, "start_engine_on_launch": false, "open_last_on_launch": true,
                      "last_profile": "p1", "colour": "blue"}"#;
        let expected = Settings {
            keep_in_tray: true,
            open_last_on_launch: true,
            last_profile: Some("p1".into()),
            ..Settings::default()
        };
        assert_eq!(read(old), expected);
    }

    #[test]
    fn a_switch_changes_only_itself() {
        let mut settings = Settings { keep_in_tray: true, engine_port: Some(4711), ..Settings::default() };
        settings.set(&serde_json::from_str(r#"{"open_last_on_launch": true}"#).unwrap());
        assert!(settings.keep_in_tray && settings.open_last_on_launch && !settings.start_engine_on_launch);
        assert_eq!(settings.engine_port, Some(4711));
        assert!(serde_json::from_str::<Switches>(r#"{"engine_port": 1}"#).is_err());
    }
}
