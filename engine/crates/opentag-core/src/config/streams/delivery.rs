//! What happens to a message while its sink is down (RFC 0006 §7).

use serde::{Deserialize, Serialize};

use super::{d_true, range};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DropPolicy {
    /// The outbox is full: the oldest messages go (the default, as the SaF of the device payloads).
    #[default]
    Oldest,
    Newest,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RateLimit {
    pub messages_per_s: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetrySpec {
    #[serde(default = "d_retry_initial")]
    pub initial_ms: i64,
    #[serde(default = "d_retry_max")]
    pub max_ms: i64,
}

fn d_retry_initial() -> i64 {
    500
}
fn d_retry_max() -> i64 {
    30_000
}

impl Default for RetrySpec {
    fn default() -> Self {
        RetrySpec { initial_ms: d_retry_initial(), max_ms: d_retry_max() }
    }
}

/// What happens to a message while the sink is down (RFC 0006 §7).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeliverySpec {
    /// Messages are kept in the stream's SQLite outbox until the sink took them (at least once).
    #[serde(default = "d_true")]
    pub durable: bool,
    #[serde(default = "d_outbox_bytes")]
    pub max_bytes: i64,
    #[serde(default)]
    pub drop: DropPolicy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate_limit: Option<RateLimit>,
    #[serde(default)]
    pub retry: RetrySpec,
    /// How many dead letters (messages the sink can never send) are kept for the stream, newest first; 0 keeps
    /// none but still counts them.
    #[serde(default = "d_dead_max")]
    pub dead_max: i64,
}

fn d_dead_max() -> i64 {
    1000
}

fn d_outbox_bytes() -> i64 {
    256 * 1024 * 1024
}

impl Default for DeliverySpec {
    fn default() -> Self {
        DeliverySpec {
            durable: true,
            max_bytes: d_outbox_bytes(),
            drop: DropPolicy::Oldest,
            rate_limit: None,
            retry: RetrySpec::default(),
            dead_max: d_dead_max(),
        }
    }
}

impl DeliverySpec {
    /// `path` ends in `.delivery`.
    pub(super) fn check(&self, path: &str) -> Result<(), String> {
        range(&format!("{path}.max_bytes"), self.max_bytes, 1024 * 1024, 1 << 40)?;
        range(&format!("{path}.dead_max"), self.dead_max, 0, 100_000)?;
        if let Some(r) = &self.rate_limit {
            if !r.messages_per_s.is_finite() || r.messages_per_s <= 0.0 || r.messages_per_s > 100_000.0 {
                return Err(format!("{path}.rate_limit.messages_per_s: must be above 0 and at most 100000"));
            }
        }
        range(&format!("{path}.retry.initial_ms"), self.retry.initial_ms, 10, 3_600_000)?;
        range(&format!("{path}.retry.max_ms"), self.retry.max_ms, 10, 86_400_000)?;
        if self.retry.max_ms < self.retry.initial_ms {
            return Err(format!("{path}.retry.max_ms: must not be less than initial_ms"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::samples::{problem, stream, with};

    #[test]
    fn delivery() {
        let p = |v: serde_json::Value| problem(with(&["delivery"], v));
        assert!(p(json!({"max_bytes": 10})).contains("max_bytes"));
        assert!(p(json!({"rate_limit": {"messages_per_s": 0}})).contains("above 0"));
        assert!(p(json!({"retry": {"initial_ms": 1000, "max_ms": 500}})).contains("less than initial_ms"));
        assert!(p(json!({"drop": "random"})).contains("unknown variant"));
        stream(with(
            &["delivery"],
            json!({"durable": false, "drop": "newest", "rate_limit": {"messages_per_s": 200.0}}),
        ))
        .unwrap()
        .validate("s")
        .unwrap();
    }
}
