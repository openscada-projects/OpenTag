//! The data logger (docs/spec/data-logger.md): the log groups of the project, written to the destinations of the node.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::{json, Value};

use opentag_api::{HistoryFailure, HistoryRequest};
use opentag_core::config::PollerConfig;
use opentag_core::secrets;
use opentag_core::sync::{lock, rlock};
use opentag_core::system_tags::NorthState;
use opentag_datalogger::engine::KIND;
use opentag_datalogger::history::{self, Agg};
use opentag_datalogger::{LoggerPlugin, LoggerStatus};
use opentag_north::plugin::Outbox;

use super::agent::{NorthAgent, Slot};
use super::{outboxes, Poller};

pub(super) struct LoggerAgent {
    slot: Slot,
    /// What the running logger shows, or why there is none.
    status: Mutex<Result<Arc<LoggerStatus>, String>>,
}

impl Default for LoggerAgent {
    fn default() -> Self {
        Self { slot: Slot::default(), status: Mutex::new(Err("the logger has not started yet".into())) }
    }
}

impl LoggerAgent {
    fn set_status(&self, status: Result<Arc<LoggerStatus>, String>) {
        *lock(&self.status) = status;
    }

    /// `GET /api/v1/logger/status`.
    pub fn status_json(&self) -> Value {
        match &*lock(&self.status) {
            Ok(s) => json!({"running": true, "destinations": s.destinations(), "groups": s.groups()}),
            Err(why) => json!({"running": false, "reason": why, "destinations": [], "groups": []}),
        }
    }

    /// The firings that wait in the outbox of a destination, `None` when the running logger has no such destination.
    pub fn backlog(&self, destination: &str, limit: usize) -> Option<Value> {
        lock(&self.status).as_ref().ok()?.backlog(destination, limit)
    }
}

#[async_trait]
impl NorthAgent for LoggerAgent {
    fn name(&self) -> &'static str {
        "logger"
    }

    fn slot(&self) -> &Slot {
        &self.slot
    }

    fn is_witness(&self) -> bool {
        true
    }

    /// Open the outboxes of the destinations and run the project's log groups. A node with no destination runs no logger.
    async fn start(&self, engine: &Poller) {
        let mut run = self.slot.restart().await;
        let (node, directory, groups, saf) = {
            let l = rlock(&engine.loaded);
            let p = &l.poller;
            (p.logger.clone(), p.logger.directory(&p.saf.path), l.log_groups.clone(), p.saf.clone())
        };
        if node.destinations.is_empty() {
            self.set_status(Err(
                "the node defines no destination (node.yaml: logger.destinations), so no log group runs".into(),
            ));
            return;
        }
        for name in node.destinations.keys() {
            outboxes::report_location(&format!("logger-{name}"), &directory.join(format!("{name}.sqlite")));
        }
        let (logger, status) = LoggerPlugin::build_with(
            &node,
            &directory,
            &groups,
            &engine.channels_and_derived(),
            Arc::new(secrets::value),
            &saf,
        );
        self.set_status(Ok(status));
        run.spawn(Box::new(logger), engine.north_context(KIND));
    }

    async fn stop_task(&self) {
        self.slot.stop().await;
        self.set_status(Err("the logger is stopped".into()));
    }

    fn outboxes(&self) -> Vec<(String, Outbox)> {
        lock(&self.status).as_ref().map_or_else(|_| Vec::new(), |logger| logger.outboxes())
    }

    fn folders(&self, cfg: &PollerConfig) -> Vec<NorthState> {
        cfg.logger.destinations.keys().map(|name| NorthState::new(format!("logger-{name}"), "logger")).collect()
    }
}

/// `GET /api/v1/history`: one page of what a SQLite destination holds for a tag. Blocking.
pub(super) fn history_json(req: &HistoryRequest) -> Result<Value, HistoryFailure> {
    let query = history::Query {
        path: req.path.clone().into(),
        table: req.table.clone(),
        columns: req.columns.clone(),
        tag: req.tag.clone(),
        from: req.from,
        to: req.to,
        interval_s: req.interval_s,
        aggs: req.aggs.iter().filter_map(|a| Agg::parse(a)).collect(),
        limit: req.limit,
        cursor: req.cursor.clone(),
        before: req.before,
        silent_s: req.silent_s,
    };
    history::read(&query).map_err(|e| match e {
        history::Error::BadCursor => HistoryFailure::BadCursor,
        history::Error::Unavailable(m) => HistoryFailure::Unavailable(m),
        history::Error::Timeout => HistoryFailure::Timeout,
    })
}
