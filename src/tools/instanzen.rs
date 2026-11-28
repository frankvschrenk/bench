//! bench.instanzen.*: andere Benches, die sich hier gemeldet haben (verbund.rs).
//
// Kopplungsanfragen bestätigt nur Frank im Fenster (Schnittstelle) – das ist der Schutz davor,
// dass sich irgendein Rechner im Netz einhängt. Ein Einmalcode (für Server ohne Bildschirm)
// lässt sich auch hier erzeugen: wer die Bench bedienen darf, darf ohnehin Befehle ausführen.

use serde::Deserialize;
use serde_json::{json, Value};

use crate::ctx::Ctx;
use crate::error::ToolError;

pub async fn handle(op: &str, args: Value, ctx: &Ctx) -> Option<Result<Value, ToolError>> {
    Some(match op {
        "liste" => Ok(crate::verbund::liste_json(&ctx.verbund)),
        "code" => Ok(json!({
            "code": ctx.verbund.code_erzeugen(),
            "gilt_minuten": 10,
            "hinweis": "Beim anderen Rechner: bench --verbinden <URL dieser Bench> --kopplung <code>",
        })),
        "entkoppeln" => entkoppeln(args, ctx),
        _ => return None,
    })
}

#[derive(Deserialize)]
struct Wer {
    name: String,
}

fn entkoppeln(args: Value, ctx: &Ctx) -> Result<Value, ToolError> {
    let a: Wer = serde_json::from_value(args)?;
    let id = ctx.verbund.entkoppeln(a.name.trim()).map_err(ToolError::Msg)?;
    Ok(json!({ "name": a.name, "id": id, "status": "entkoppelt" }))
}
