//! Something for the engine's log that came up while the accounts were read or changed. It is given back and not logged here,
//! because the command line shows it to a person instead. It never holds a password or a hash.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    /// Somebody should do something about it.
    pub is_warning: bool,
    pub text: String,
}

impl Note {
    pub(super) fn info(text: impl Into<String>) -> Self {
        Self { is_warning: false, text: text.into() }
    }

    pub(super) fn warning(text: impl Into<String>) -> Self {
        Self { is_warning: true, text: text.into() }
    }

    pub fn log(&self) {
        if self.is_warning {
            tracing::warn!(event = "accounts", "{}", self.text);
        } else {
            tracing::info!(event = "accounts", "{}", self.text);
        }
    }
}
