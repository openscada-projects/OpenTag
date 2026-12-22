//! What Linux and Windows do in different ways. Each has its file with the same functions; the rest of the app does not ask
//! which system it runs on.

#[cfg_attr(windows, path = "platform/windows.rs")]
#[cfg_attr(not(windows), path = "platform/linux.rs")]
mod system;

pub(crate) use system::{browse, set_start_at_login, starts_at_login};

/// Tells the app that nobody asked to see it: the system started it at login.
pub const MINIMIZED: &str = "--minimized";

/// The app in the lists of the system.
const NAME: &str = "opentag-desktop";

/// The name of this computer with the characters a node may have in its name.
pub(crate) fn computer_name() -> String {
    let mut name = system::computer_name().unwrap_or_default().trim().to_ascii_lowercase();
    name.retain(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if name.is_empty() {
        name.push_str("desktop");
    }
    name
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_name_of_the_computer_is_one_a_node_can_have() {
        let name = super::computer_name();
        assert!(!name.is_empty() && !name.contains(char::is_whitespace), "{name:?}");
        assert_ne!(name, "desktop", "this computer has a name");
    }
}
