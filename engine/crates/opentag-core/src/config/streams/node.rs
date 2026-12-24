//! The `streams` section of `node.yaml`: the master switch and the limits of the node.

use serde::{Deserialize, Serialize};

use super::{d_true, range};

/// What a script may use (`streams.script`, RFC 0006 §9.2).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptLimits {
    #[serde(default = "d_threads")]
    pub threads: i64,
    #[serde(default = "d_budget")]
    pub call_budget: i64,
    #[serde(default = "d_wall")]
    pub wall_ms: i64,
    #[serde(default = "d_memory")]
    pub memory_mib: i64,
    #[serde(default = "d_output")]
    pub output_max_bytes: i64,
}

fn d_threads() -> i64 {
    2
}
fn d_budget() -> i64 {
    1_000_000
}
fn d_wall() -> i64 {
    50
}
fn d_memory() -> i64 {
    16
}
fn d_output() -> i64 {
    1_048_576
}

impl Default for ScriptLimits {
    fn default() -> Self {
        ScriptLimits {
            threads: d_threads(),
            call_budget: d_budget(),
            wall_ms: d_wall(),
            memory_mib: d_memory(),
            output_max_bytes: d_output(),
        }
    }
}

/// The `streams` section of `node.yaml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StreamsNodeCfg {
    /// Master switch for user streams (built-in presets are unaffected).
    #[serde(default = "d_true")]
    pub enabled: bool,
    #[serde(default = "d_max_streams")]
    pub max_streams: i64,
    #[serde(default = "d_max_tags")]
    pub max_selected_tags: i64,
    #[serde(default = "d_outbox_dir")]
    pub outbox_dir: String,
    /// The folders below which the API may make a `file` connection write. One that is written into the file by hand is not
    /// held to them.
    #[serde(default = "d_file_dirs")]
    pub file_dirs: Vec<String>,
    #[serde(default)]
    pub script: ScriptLimits,
}

fn d_max_streams() -> i64 {
    64
}
fn d_max_tags() -> i64 {
    100_000
}
fn d_outbox_dir() -> String {
    "data/outbox".into()
}
fn d_file_dirs() -> Vec<String> {
    vec!["data/exports".into()]
}

impl Default for StreamsNodeCfg {
    fn default() -> Self {
        StreamsNodeCfg {
            enabled: true,
            max_streams: d_max_streams(),
            max_selected_tags: d_max_tags(),
            outbox_dir: d_outbox_dir(),
            file_dirs: d_file_dirs(),
            script: ScriptLimits::default(),
        }
    }
}

impl StreamsNodeCfg {
    pub fn is_default(&self) -> bool {
        *self == StreamsNodeCfg::default()
    }

    pub fn validate(&self) -> Result<(), String> {
        range("streams.max_streams", self.max_streams, 1, 1024)?;
        range("streams.max_selected_tags", self.max_selected_tags, 1, 10_000_000)?;
        let is_path = |dir: &str| !dir.trim().is_empty() && !dir.contains('\0');
        if !is_path(&self.outbox_dir) {
            return Err("streams.outbox_dir: must be a directory path".into());
        }
        if let Some(at) = self.file_dirs.iter().position(|dir| !is_path(dir)) {
            return Err(format!("streams.file_dirs[{at}]: must be a directory path"));
        }
        let s = &self.script;
        range("streams.script.threads", s.threads, 1, 16)?;
        range("streams.script.call_budget", s.call_budget, 1_000, 1_000_000_000)?;
        range("streams.script.wall_ms", s.wall_ms, 1, 10_000)?;
        range("streams.script.memory_mib", s.memory_mib, 1, 1024)?;
        range("streams.script.output_max_bytes", s.output_max_bytes, 1024, 64 * 1024 * 1024)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_limits_have_bounds() {
        assert!(StreamsNodeCfg::default().validate().is_ok() && StreamsNodeCfg::default().is_default());
        let mut c = StreamsNodeCfg::default();
        c.script.wall_ms = 0;
        assert!(c.validate().unwrap_err().contains("streams.script.wall_ms"));
        c = StreamsNodeCfg { max_streams: 0, ..Default::default() };
        assert!(c.validate().unwrap_err().contains("max_streams"));
        c = StreamsNodeCfg { file_dirs: Vec::new(), ..Default::default() };
        assert!(c.validate().is_ok(), "no folder at all is a choice");
        c.file_dirs = vec!["data/exports".into(), " ".into()];
        assert!(c.validate().unwrap_err().contains("streams.file_dirs[1]"));
    }
}
