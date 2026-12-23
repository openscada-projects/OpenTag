//! How a frame becomes messages (RFC 0006 §5): a template, a `jq` program, a script or a list of fields. The shaping itself is in
//! `opentag-streams`.

use serde::{Deserialize, Serialize};

use super::fields::{check_fields, FieldRows, FieldSpec};
use super::script_file::check_script_file;

const MAX_TEMPLATE_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContentType {
    #[default]
    Json,
    Csv,
    Text,
}

impl ContentType {
    pub fn mime(self) -> &'static str {
        match self {
            ContentType::Json => "application/json",
            ContentType::Csv => "text/csv",
            ContentType::Text => "text/plain",
        }
    }
}

/// How a frame becomes messages (RFC 0006 §5): level 1 template, level 2 `jq` mapping, level 3 script.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ShapeSpec {
    Template {
        #[serde(default)]
        content_type: ContentType,
        template: String,
    },
    Jq {
        program: String,
    },
    /// `file` (`scripts/<name>.js` next to the project) or `source`, not both.
    Script {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        file: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<String>,
        /// Keep `ctx.state` across restarts.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        persist: bool,
    },
    /// A list of named, typed fields instead of a program (D-683): one row per reading or one per frame.
    Fields {
        #[serde(default)]
        rows: FieldRows,
        /// `json` (an object) or `csv` (one line, the fields in their order).
        #[serde(default)]
        content_type: ContentType,
        fields: Vec<FieldSpec>,
    },
    /// Built-in presets only (ids starting with `_`); refused in a project file.
    Preset {
        name: String,
    },
}

impl ShapeSpec {
    /// `path` ends in `.shape`.
    pub(super) fn check(&self, path: &str) -> Result<(), String> {
        match self {
            ShapeSpec::Template { template, .. } => {
                if template.trim().is_empty() {
                    return Err(format!("{path}.template: is empty"));
                }
                if template.len() > MAX_TEMPLATE_BYTES {
                    return Err(format!("{path}.template: is longer than {MAX_TEMPLATE_BYTES} bytes"));
                }
            }
            ShapeSpec::Jq { program } => {
                if program.trim().is_empty() {
                    return Err(format!("{path}.program: is empty"));
                }
                if program.len() > MAX_TEMPLATE_BYTES {
                    return Err(format!("{path}.program: is longer than {MAX_TEMPLATE_BYTES} bytes"));
                }
            }
            ShapeSpec::Script { file, source, .. } => match (file, source) {
                (Some(f), None) => check_script_file(&format!("{path}.file"), f)?,
                (None, Some(s)) if s.trim().is_empty() => return Err(format!("{path}.source: is empty")),
                (None, Some(s)) if s.len() > MAX_TEMPLATE_BYTES => {
                    return Err(format!("{path}.source: is longer than {MAX_TEMPLATE_BYTES} bytes; use a file"));
                }
                (None, Some(_)) => {}
                _ => return Err(format!("{path}: a script has either file or source")),
            },
            ShapeSpec::Fields { rows, content_type, fields } => check_fields(path, *rows, *content_type, fields)?,
            ShapeSpec::Preset { name } => {
                return Err(format!("{path}: preset {name:?} is built in; a project file cannot declare a preset"));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::samples::{problem, stream, with};

    #[test]
    fn shapes() {
        let p = |t: serde_json::Value| problem(with(&["shape"], t));
        assert!(p(json!({"kind": "template", "template": "  "})).contains("is empty"));
        assert!(p(json!({"kind": "jq", "program": ""})).contains("is empty"));
        assert!(p(json!({"kind": "script"})).contains("either file or source"));
        assert!(p(json!({"kind": "script", "file": "scripts/a.js", "source": "x"})).contains("either file or source"));
        for bad in [
            "/etc/passwd",
            "scripts/../x.js",
            "scripts\\a.js",
            "C:/a.js",
            "other/a.js",
            "scripts/a.txt",
            "scripts//a.js",
        ] {
            let e = p(json!({"kind": "script", "file": bad}));
            assert!(e.contains("shape.file"), "{bad}: {e}");
        }
        assert!(p(json!({"kind": "preset", "name": "iot_gateway"})).contains("built in"));
        for ok in [
            json!({"kind": "script", "file": "scripts/plant-a.js", "persist": true}),
            json!({"kind": "script", "source": "export default function shape(f){return null}"}),
            json!({"kind": "jq", "program": ".samples | length"}),
        ] {
            stream(with(&["shape"], ok.clone())).unwrap().validate("s").unwrap();
        }
    }
}
