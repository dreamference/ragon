//! What a row of Codex's log store, `logs_2.sqlite`, keeps of an event, so that no text of the user is
//! in it (specs/DREAMFERENCE_OBSERVABILITY.md O4). Not a module of the launcher: patch 0037 includes
//! this file in Codex's `log_db.rs` in the place of its formatter.
//!
//! The row stays, with its level, target, file and line, which name the message in the source. Of the
//! fields only numbers, the identifiers listed here and the messages listed here are kept; of anything
//! else, a new field of a later Codex too, the row has the size.
//!
//! To keep a value here, first read in the source that it can hold no prompt, reply, command, file or
//! error text.

// Codex's own tests of the store read back the texts they log. `tests/codex_log_store.rs` tests this.
#![cfg_attr(test, allow(dead_code))]

use std::fmt;
use std::fmt::Debug;

use tracing::field::Field;
use tracing::field::Visit;
use tracing_subscriber::field::RecordFields;
use tracing_subscriber::fmt::FormatFields;
use tracing_subscriber::fmt::format::Writer;

#[cfg(not(test))]
pub(super) use self::TextFree as DefaultFields;
#[cfg(test)]
pub(super) use tracing_subscriber::fmt::format::DefaultFields;

/// Fields that hold an identifier or a word of the program.
const IDENTIFIERS: [&str; 34] = [
    "api.path",
    "call_id",
    "codex.op",
    "conversation.id",
    "conversation_id",
    "event.name",
    "item_id",
    "item_type",
    "kind",
    "level",
    "method",
    "model",
    "operation",
    "otel.kind",
    "otel.name",
    "outcome",
    "phase",
    "provider",
    "request_id",
    "rpc.method",
    "rpc.system",
    "rpc.transport",
    "server_name",
    "status",
    "submission.id",
    "submission_id",
    "thread.id",
    "thread_id",
    "tool_name",
    "transport",
    "turn.id",
    "turn_id",
    "version",
    "wire_api",
];

/// Whole messages without a value in them. `ragon-admin logs mcp` looks for the MCP ones.
const MESSAGES: [&str; 10] = [
    "Agent loop exited",
    "Guardian V2 classification result",
    "MCP server startup failed",
    "Output item",
    "Service initialized as client",
    "Shutting down Codex instance",
    "Submission",
    "input stream terminated",
    "serve finished",
    "task cancelled",
];

const IDENTIFIER_MAX: usize = 128;

#[derive(Debug, Default)]
pub(super) struct TextFree;

impl<'writer> FormatFields<'writer> for TextFree {
    fn format_fields<R: RecordFields>(&self, writer: Writer<'writer>, fields: R) -> fmt::Result {
        let mut row = Row { writer, first: true, result: Ok(()) };
        fields.record(&mut row);
        row.result
    }
}

struct Row<'writer> {
    writer: Writer<'writer>,
    first: bool,
    result: fmt::Result,
}

impl Row<'_> {
    fn add(&mut self, text: fmt::Arguments<'_>) {
        let space = if std::mem::replace(&mut self.first, false) { "" } else { " " };
        if self.result.is_ok() {
            self.result = write!(self.writer, "{space}{text}");
        }
    }

    fn text(&mut self, field: &Field, value: &str) {
        let name = field.name();
        if name == "message" && MESSAGES.contains(&value) {
            return self.add(format_args!("{value}"));
        }
        // An id is often an `Option` or a string printed with `Debug`.
        let id = value.strip_prefix("Some(").and_then(|v| v.strip_suffix(')')).unwrap_or(value);
        let id = id.strip_prefix('"').and_then(|v| v.strip_suffix('"')).unwrap_or(id);
        let of_id = |b: u8| b.is_ascii_alphanumeric() || b"_.:/-".contains(&b);
        if IDENTIFIERS.contains(&name) && id.len() <= IDENTIFIER_MAX && id.bytes().all(of_id) {
            self.add(format_args!("{name}={id}"));
        } else {
            self.add(format_args!("{name}=[{} bytes]", value.len()));
        }
    }
}

impl Visit for Row<'_> {
    fn record_i64(&mut self, field: &Field, value: i64) {
        self.add(format_args!("{field}={value}"));
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.add(format_args!("{field}={value}"));
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.add(format_args!("{field}={value}"));
    }

    fn record_f64(&mut self, field: &Field, value: f64) {
        self.add(format_args!("{field}={value}"));
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        self.text(field, value);
    }

    fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
        self.text(field, &format!("{value:?}"));
    }
}
