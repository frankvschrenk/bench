//! Tool dispatcher — the bench's reason for existing.
//
// Every call (from /mcp, from bench-mcp via POST /call/<operation>) lands in
// `call`: route to the tool handler, render the reply as JSON, and emit
// telemetry (a ToolEvent for the window's live feed and a bench_events row
// for the audit log). Unknown operations only get the error reply — no
// telemetry — matching the Bun handler. Until 14.11.2026 this answered NATS
// request-reply on bench.> / {instance}.bench.>; the reply shapes are unchanged.

use std::time::{Duration, Instant};

use chrono::{SecondsFormat, Utc};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::ctx::Ctx;
use crate::error::ToolError;
use crate::events_log::EventLog;
use crate::observe::UiSink;
use crate::telemetry::ToolEvent;
use crate::tools;

// Per-call deadline. A slow non-exempt handler replies with an error at the
// deadline instead of letting the caller hang. The exec/push/reset operations
// are exempt because they legitimately run longer (the caller sets the bound).
const HANDLER_DEADLINE: Duration = Duration::from_millis(25_000);

fn is_unlimited(subject: &str) -> bool {
    matches!(
        subject,
        "bench.exec.exec" | "bench.exec.exec_start" | "bench.exec.exec_read" | "bench.fs.ocr" | "bench.git.push" | "bench.pg.reset"
    )
}

/// Outcome of one call.
pub enum Reply {
    /// The tool ran: rendered JSON (pretty on success, {"error"} on failure).
    Done { text: String },
    /// No such operation.
    Unknown(String),
}

/// Run one operation and record it.
pub async fn call(subject: &str, args: Value, ctx: &Ctx, ui: &UiSink, event_log: &EventLog) -> Reply {
    let started = Instant::now();
    let ts = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
    let args_for_event = args.clone();

    let Some(result) = route(subject, args, ctx).await else {
        return Reply::Unknown(err_json(&format!("unknown subject: {subject}")));
    };

    // Render the reply: pretty JSON on success (matching the Bun jsonResult
    // 2-space output), compact {"error": ...} on failure.
    let (reply_text, status, error_msg): (String, &str, Option<String>) = match result {
        Ok(value) => {
            // Wer macht was: Meldungen frisch halten, Schreibzugriffe vermerken, ggf. tafel_hinweis
            let value = crate::tools::tafel::nach_aufruf(subject, &args_for_event, value).await;
            (serde_json::to_string_pretty(&value).unwrap_or_else(|err| err_json(&err.to_string())), "ok", None)
        }
        Err(err) => {
            let message = err.to_string();
            (err_json(&message), "error", Some(message))
        }
    };

    let event = ToolEvent {
        id: Uuid::new_v4().to_string(),
        tool: subject.to_string(),
        args: args_for_event,
        duration_ms: started.elapsed().as_millis() as u64,
        status: status.to_string(),
        error: error_msg,
        result_size: reply_text.len(),
        ts,
    };
    ui.tool(event.clone());
    event_log.log(&event);

    Reply::Done { text: reply_text }
}

// Route a request, applying the deadline. Returns None for an unknown subject
// (the dispatcher renders that as an error without telemetry).
async fn route(subject: &str, args: Value, ctx: &Ctx) -> Option<Result<Value, ToolError>> {
    if let Err(e) = known_fields(subject, &args) {
        return Some(Err(e));
    }
    if is_unlimited(subject) {
        tools::route(subject, args, ctx).await
    } else {
        match tokio::time::timeout(HANDLER_DEADLINE, tools::route(subject, args, ctx)).await {
            Ok(outcome) => outcome,
            Err(_) => Some(Err(ToolError::Msg(format!(
                "handler deadline exceeded after {} ms",
                HANDLER_DEADLINE.as_millis()
            )))),
        }
    }
}

/// Fields the operation does not know are an error (listing the known ones) – a misspelt optional
/// field used to be ignored silently, e.g. handbook.get {key} returned the whole handbook.
fn known_fields(subject: &str, args: &Value) -> Result<(), ToolError> {
    let (Some(allowed), Some(obj)) = (bench_tools::input_fields(subject), args.as_object()) else { return Ok(()) };
    let unknown: Vec<&str> = obj.keys().map(String::as_str).filter(|k| !allowed.contains(k)).collect();
    if unknown.is_empty() {
        return Ok(());
    }
    let allowed = if allowed.is_empty() { "none".to_string() } else { allowed.join(", ") };
    Err(ToolError::Msg(format!("{subject}: unknown field(s) {} – allowed: {allowed}", unknown.join(", "))))
}

fn err_json(message: &str) -> String {
    json!({ "error": message }).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unbekannte_felder() {
        assert!(known_fields("bench.handbook.get", &json!({"repo": "x", "keys": ["a"]})).is_ok());
        let e = known_fields("bench.handbook.get", &json!({"repo": "x", "key": "a"})).unwrap_err().to_string();
        assert!(e.contains("unknown field(s) key") && e.contains("allowed: repo, keys"), "{e}");
        assert!(known_fields("bench.fs.allowed_roots", &json!({})).is_ok());
        assert!(known_fields("bench.fs.allowed_roots", &json!({"x": 1})).unwrap_err().to_string().contains("allowed: none"));
        // unbekannte Operation: das meldet der Dispatcher selbst
        assert!(known_fields("bench.gibts.nicht", &json!({"x": 1})).is_ok());
    }
}
