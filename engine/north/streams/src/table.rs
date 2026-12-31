//! What a message becomes in a database: the INSERT that OpenTag writes for a `table` (D-684), and the parameters of any SQL
//! sink. The senders and the preview both use this, so the row a preview shows is the row the database is given.
//!
//! Every parameter is sent as text (that is how a hand-written statement gets it too) and made into its type in the
//! statement, where the databases differ. The names in a statement are checked by the load rules (letters, digits
//! and `_`) and quoted here; the values are never part of its text.

use opentag_core::config::streams::{ContentType, FieldType, ShapeSpec, SinkSpec, StreamSpec, MESSAGE_NAMES};
use serde_json::Value as Json;

/// The database behind a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    Postgres,
    /// MySQL and MariaDB.
    Mysql,
    SqlServer,
    Oracle,
}

impl Dialect {
    /// From the type of a connection in `node.yaml`.
    pub fn of(connection_kind: &str) -> Option<Dialect> {
        match connection_kind {
            "postgres" => Some(Dialect::Postgres),
            "mysql" => Some(Dialect::Mysql),
            "sqlserver" => Some(Dialect::SqlServer),
            "oracle" => Some(Dialect::Oracle),
            _ => None,
        }
    }

    fn quote(self, name: &str) -> String {
        match self {
            Dialect::Postgres => format!("\"{}\"", name.replace('"', "\"\"")),
            Dialect::Mysql => format!("`{}`", name.replace('`', "``")),
            Dialect::SqlServer => format!("[{}]", name.replace(']', "]]")),
            // a name that was written without quotes is kept in capitals, and only the exact name is found with them
            Dialect::Oracle => format!("\"{}\"", name.to_ascii_uppercase().replace('"', "\"\"")),
        }
    }

    /// The `n`th parameter (from 1), a text, as a value of `kind`.
    fn value(self, n: usize, kind: FieldType) -> String {
        match self {
            Dialect::Postgres => format!(
                "${n}{}",
                match kind {
                    FieldType::Text => "",
                    // exact, and assignable to every number column
                    FieldType::Number => "::numeric",
                    FieldType::Integer => "::bigint",
                    FieldType::Boolean => "::boolean",
                    FieldType::Time => "::timestamptz",
                }
            ),
            // a text goes into a number column by itself; a boolean is a small integer; a time has no `T` and no zone
            Dialect::Mysql => match kind {
                FieldType::Text | FieldType::Number | FieldType::Integer => "?".into(),
                FieldType::Boolean => "(? = 'true')".into(),
                FieldType::Time => "CAST(REPLACE(REPLACE(?, 'T', ' '), 'Z', '') AS DATETIME(3))".into(),
            },
            Dialect::SqlServer => match kind {
                FieldType::Text => format!("@P{n}"),
                FieldType::Number => format!("CAST(@P{n} AS float)"),
                FieldType::Integer => format!("CAST(@P{n} AS bigint)"),
                FieldType::Boolean => format!("CAST(@P{n} AS bit)"),
                FieldType::Time => format!("CAST(@P{n} AS datetime2(3))"),
            },
            // a text goes into a number column by itself; before version 23 a column cannot be a boolean. The sender sets the
            // time zone of the session to UTC, so a column with a zone gets the right one
            Dialect::Oracle => match kind {
                FieldType::Text | FieldType::Number | FieldType::Integer => format!(":{n}"),
                FieldType::Boolean => format!("CASE :{n} WHEN 'true' THEN 1 WHEN 'false' THEN 0 END"),
                FieldType::Time => format!("TO_TIMESTAMP(:{n}, 'YYYY-MM-DD\"T\"HH24:MI:SS.FF\"Z\"')"),
            },
        }
    }
}

/// The INSERT for one row and the name of each of its parameters, in order. With a `key` column the row is written once
/// however often it is sent: the column takes `_uid`, and a row whose key is there already is left as it is.
pub fn insert(d: Dialect, table: &str, key: Option<&str>, columns: &[(String, FieldType)]) -> (String, Vec<String>) {
    let own_name = d.quote(table.rsplit('.').next().unwrap_or(table));
    let table = table.split('.').map(|p| d.quote(p)).collect::<Vec<_>>().join(".");
    let mut names: Vec<String> = Vec::new();
    let mut quoted: Vec<String> = Vec::new();
    let mut values: Vec<String> = Vec::new();
    // the key is the first parameter: SQL Server names it a second time
    let key_column = key.map(|k| (k.to_string(), "_uid".to_string(), FieldType::Text));
    for (column, param, kind) in key_column.into_iter().chain(columns.iter().map(|(c, t)| (c.clone(), c.clone(), *t))) {
        names.push(param);
        quoted.push(d.quote(&column));
        values.push(d.value(names.len(), kind));
    }
    let (cols, vals) = (quoted.join(", "), values.join(", "));
    let statement = match (d, key.map(|k| d.quote(k))) {
        (_, None) => format!("INSERT INTO {table} ({cols}) VALUES ({vals})"),
        (Dialect::Postgres, Some(k)) => {
            format!("INSERT INTO {table} ({cols}) VALUES ({vals}) ON CONFLICT ({k}) DO NOTHING")
        }
        (Dialect::Mysql, Some(k)) => {
            format!("INSERT INTO {table} ({cols}) VALUES ({vals}) ON DUPLICATE KEY UPDATE {k} = {k}")
        }
        (Dialect::SqlServer, Some(k)) => {
            format!(
                "INSERT INTO {table} ({cols}) SELECT {vals} WHERE NOT EXISTS (SELECT 1 FROM {table} WHERE {k} = @P1)"
            )
        }
        // the form of the other databases, `INSERT ... SELECT`, takes no text of more than 4,000 bytes
        (Dialect::Oracle, Some(k)) => {
            format!("INSERT /*+ IGNORE_ROW_ON_DUPKEY_INDEX({own_name}({k})) */ INTO {table} ({cols}) VALUES ({vals})")
        }
    };
    (statement, names)
}

/// The sink as its sender runs it on a connection of type `connection_kind`: a `table` becomes its statement, a CSV file
/// of a `fields` shape gets the names of the fields as its first line. Every other sink is as it was.
pub fn resolved_sink(spec: &StreamSpec, connection_kind: &str) -> SinkSpec {
    let mut sink = spec.sink.clone();
    let ShapeSpec::Fields { fields, content_type, .. } = &spec.shape else { return sink };
    match &mut sink {
        SinkSpec::Sql(sql) => {
            if let (Some(t), Some(d)) = (sql.table.take(), Dialect::of(connection_kind)) {
                let columns: Vec<(String, FieldType)> =
                    fields.iter().map(|f| (f.name.clone(), f.effective_type().unwrap_or(FieldType::Text))).collect();
                let (s, p) = insert(d, &t, sql.key_column.take().as_deref(), &columns);
                (sql.statement, sql.params) = (Some(s), p);
            }
        }
        SinkSpec::File(file) if file.header.is_none() && *content_type == ContentType::Csv => {
            file.header = Some(crate::fields::csv_header(fields));
        }
        _ => {}
    }
    sink
}

/// What a message says of itself: the parameters whose names start with `_`.
#[derive(Debug, Clone, Copy)]
pub struct Own<'a> {
    /// The message's stable key.
    pub key: &'a str,
    pub stream: &'a str,
    /// When its frame was made.
    pub at: &'a str,
}

/// The text of each parameter: a field of the shaped JSON object (`a.b` reaches into an object), or the message's own
/// `_key`, `_uid`, `_stream` and `_at`. `Err`: the message can never fit the statement (a field that is missing, or a message
/// that is not a JSON object); the database is not asked.
///
/// `_uid` is `<key>@<at>`. The key alone counts the rows of the outbox file, and counts from 1 again when that file is
/// deleted: a new row would then have the key of an old one and be left out as a duplicate.
pub fn bind(payload: &[u8], own: Own, names: &[String]) -> Result<Vec<Option<String>>, String> {
    let body: Json = if names.iter().any(|n| !MESSAGE_NAMES.contains(&n.as_str())) {
        match serde_json::from_slice(payload) {
            Ok(v @ Json::Object(_)) => v,
            Ok(_) => return Err("the shaped message is not a JSON object".into()),
            Err(e) => return Err(format!("the shaped message is not JSON: {e}")),
        }
    } else {
        Json::Null
    };
    names
        .iter()
        .map(|name| match name.as_str() {
            "_key" => Ok(Some(own.key.to_string())),
            "_uid" => Ok(Some(format!("{}@{}", own.key, own.at))),
            "_stream" => Ok(Some(own.stream.to_string())),
            "_at" => Ok(Some(own.at.to_string())),
            path => {
                let mut v = &body;
                for part in path.split('.') {
                    v = v.get(part).ok_or_else(|| format!("the shaped message has no field {path:?}"))?;
                }
                Ok(match v {
                    Json::Null => None,
                    Json::String(s) => Some(s.clone()),
                    other => Some(other.to_string()),
                })
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use opentag_core::config::streams::sql_placeholders;
    use serde_json::json;

    fn columns() -> Vec<(String, FieldType)> {
        [
            ("ts", FieldType::Time),
            ("tag", FieldType::Text),
            ("value", FieldType::Number),
            ("n", FieldType::Integer),
            ("ok", FieldType::Boolean),
        ]
        .map(|(n, t)| (n.to_string(), t))
        .to_vec()
    }

    #[test]
    fn each_database_gets_its_own_insert() {
        let names = |k: bool| -> Vec<String> {
            let own = if k { vec!["_uid"] } else { vec![] };
            own.into_iter().chain(["ts", "tag", "value", "n", "ok"]).map(String::from).collect()
        };
        let (s, p) = insert(Dialect::Postgres, "plant.readings", Some("k"), &columns());
        assert_eq!(
            s,
            r#"INSERT INTO "plant"."readings" ("k", "ts", "tag", "value", "n", "ok") VALUES ($1, $2::timestamptz, $3, $4::numeric, $5::bigint, $6::boolean) ON CONFLICT ("k") DO NOTHING"#
        );
        assert_eq!(p, names(true));
        let (s, p) = insert(Dialect::Mysql, "readings", Some("k"), &columns());
        assert_eq!(
            s,
            "INSERT INTO `readings` (`k`, `ts`, `tag`, `value`, `n`, `ok`) VALUES (?, CAST(REPLACE(REPLACE(?, 'T', ' '), 'Z', '') AS DATETIME(3)), ?, ?, ?, (? = 'true')) ON DUPLICATE KEY UPDATE `k` = `k`"
        );
        assert_eq!(p, names(true));
        let (s, p) = insert(Dialect::SqlServer, "dbo.readings", Some("k"), &columns());
        assert_eq!(
            s,
            "INSERT INTO [dbo].[readings] ([k], [ts], [tag], [value], [n], [ok]) SELECT @P1, CAST(@P2 AS datetime2(3)), @P3, CAST(@P4 AS float), CAST(@P5 AS bigint), CAST(@P6 AS bit) WHERE NOT EXISTS (SELECT 1 FROM [dbo].[readings] WHERE [k] = @P1)"
        );
        assert_eq!(p, names(true));
        let (s, p) = insert(Dialect::Oracle, "plant.Readings", Some("k"), &columns());
        assert_eq!(
            s,
            r#"INSERT /*+ IGNORE_ROW_ON_DUPKEY_INDEX("READINGS"("K")) */ INTO "PLANT"."READINGS" ("K", "TS", "TAG", "VALUE", "N", "OK") VALUES (:1, TO_TIMESTAMP(:2, 'YYYY-MM-DD"T"HH24:MI:SS.FF"Z"'), :3, :4, :5, CASE :6 WHEN 'true' THEN 1 WHEN 'false' THEN 0 END)"#
        );
        assert_eq!(p, names(true));
        // without a key column: a plain insert, and one parameter less
        for d in [Dialect::Postgres, Dialect::Mysql, Dialect::SqlServer, Dialect::Oracle] {
            let (s, p) = insert(d, "readings", None, &columns());
            let once = ["CONFLICT", "DUPLICATE", "DUPKEY"].iter().any(|word| s.contains(word));
            assert!(s.contains(" VALUES (") && !once, "{s}");
            assert_eq!(p, names(false));
            for key in [None, Some("k")] {
                let (s, p) = insert(d, "readings", key, &columns());
                assert_eq!(sql_placeholders(&s).unwrap(), p.len(), "{s}");
            }
        }
    }

    fn spec(shape: Json, sink: Json) -> StreamSpec {
        serde_json::from_value(json!({"id": "s", "select": {"include": ["A/B/*"]}, "trigger": {"kind": "on_change"},
                                      "shape": shape, "sink": sink}))
        .unwrap()
    }

    #[test]
    fn a_table_becomes_a_statement_and_other_sinks_stay_as_they_are() {
        let fields = |ct: &str| {
            json!({"kind": "fields", "content_type": ct, "fields": [
            {"name": "ts", "source": "time"}, {"name": "v", "source": "value", "type": "number"}]})
        };
        let s = spec(fields("json"), json!({"type": "sql", "connection": "d", "table": "t", "key_column": "k"}));
        let SinkSpec::Sql(sql) = resolved_sink(&s, "postgres") else { panic!() };
        assert!(sql.statement.unwrap().starts_with("INSERT INTO \"t\" (\"k\", \"ts\", \"v\")"));
        assert_eq!((sql.params.join(","), sql.table, sql.key_column), ("_uid,ts,v".to_string(), None, None));
        let by_hand = json!({"type": "sql", "connection": "d", "statement": "SELECT $1", "params": ["v"]});
        let s = spec(fields("json"), by_hand);
        assert_eq!(resolved_sink(&s, "postgres"), s.sink);
        // a CSV file of fields starts with their names, unless the stream says what it starts with
        let file = |h: Json| {
            let mut v = json!({"type": "file", "connection": "f", "path": "a.csv"});
            if !h.is_null() {
                v["header"] = h;
            }
            v
        };
        let header = |s: &StreamSpec| match resolved_sink(s, "file") {
            SinkSpec::File(file) => file.header,
            _ => panic!(),
        };
        assert_eq!(header(&spec(fields("csv"), file(Json::Null))).as_deref(), Some("ts,v"));
        assert_eq!(header(&spec(fields("csv"), file(json!("x")))).as_deref(), Some("x"));
        assert_eq!(header(&spec(fields("json"), file(Json::Null))), None);
        let jq = json!({"kind": "jq", "program": "."});
        assert_eq!(header(&spec(jq, file(Json::Null))), None);
    }

    fn own() -> Own<'static> {
        Own { key: "to-db:node:7", stream: "to-db", at: "2026-12-01T10:00:00.200Z" }
    }

    fn names(n: &[&str]) -> Vec<String> {
        n.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parameters_are_fields_of_the_shaped_object_or_the_messages_own_names() {
        let body =
            r#"{"tag":"Plant/P1/LEVEL","value":12.5,"ok":true,"gone":null,"q":{"a":[1,2]},"s":{"n":"x"},"_mine":1}"#;
        let n = names(&["tag", "value", "ok", "gone", "q", "s.n", "_key", "_uid", "_stream", "_at", "_mine"]);
        let got = bind(body.as_bytes(), own(), &n).unwrap();
        let want = [
            Some("Plant/P1/LEVEL"),
            Some("12.5"),
            Some("true"),
            None,
            Some(r#"{"a":[1,2]}"#),
            Some("x"),
            Some("to-db:node:7"),
            Some("to-db:node:7@2026-12-01T10:00:00.200Z"),
            Some("to-db"),
            Some("2026-12-01T10:00:00.200Z"),
            Some("1"),
        ];
        assert_eq!(got, want.map(|w| w.map(String::from)).to_vec());
    }

    #[test]
    fn a_message_that_cannot_fit_the_statement_is_refused_with_the_field() {
        let e = |payload: &str, n: &[&str]| bind(payload.as_bytes(), own(), &names(n)).unwrap_err();
        assert!(e("not json", &["a"]).contains("not JSON"));
        assert!(e("[1,2]", &["a"]).contains("not a JSON object"));
        assert_eq!(e(r#"{"level":1}"#, &["levle"]), "the shaped message has no field \"levle\"");
        assert!(e(r#"{"a":1}"#, &["a.b"]).contains("a.b"));
        // a name of its own is no field: `_foo` is looked for in the message
        assert!(e(r#"{"a":1}"#, &["_foo"]).contains("_foo"));
        // the message's own names need no body
        assert!(bind(b"not json", own(), &names(&["_key", "_uid"])).is_ok());
    }
}
