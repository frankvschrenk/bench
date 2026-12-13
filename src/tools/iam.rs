//! bench.iam.*: IAM-Emulation ohne Klicken – Benutzer (statt SQL in iam.users) und SCIM-Ziele.
//
// Tokens der SCIM-Ziele gehen nur hinein, nie hinaus: Listen nennen nur `token_gesetzt`.
// Passwörter ebenso (argon2id im Store).

use serde::Deserialize;
use serde_json::{json, Value};

use crate::ctx::Ctx;
use crate::error::ToolError;
use crate::iam;

pub async fn handle(op: &str, args: Value, ctx: &Ctx) -> Option<Result<Value, ToolError>> {
    let s = &ctx.iam;
    Some(match op {
        "user_list" => iam::iam_list(s).await.map(|u| json!({ "users": u })).map_err(ToolError::Msg),
        "user_create" => user_create(args, ctx).await,
        "user_update" => user_update(args, ctx).await,
        "user_set_active" => user_set_active(args, ctx).await,
        "user_delete" => user_delete(args, ctx).await,
        "scim_target_list" => iam::scim_list(s).await.map(|z| json!({ "targets": z })).map_err(ToolError::Msg),
        "scim_target_set" => scim_target_set(args, ctx).await,
        "scim_target_remove" => scim_target_remove(args, ctx).await,
        "scim_target_test" => scim_target_test(args, ctx).await,
        "scim_sync" => scim_sync(args, ctx).await,
        _ => return None,
    })
}

#[derive(Deserialize)]
struct Neu {
    email: String,
    password: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    groups: Option<Vec<String>>,
}

async fn user_create(args: Value, ctx: &Ctx) -> Result<Value, ToolError> {
    let a: Neu = serde_json::from_value(args)?;
    let email = a.email.trim().to_string();
    if email.is_empty() || a.password.is_empty() {
        return Err(ToolError::Msg("email und password nötig".into()));
    }
    let name = a.name.map(|n| n.trim().to_string()).filter(|n| !n.is_empty()).unwrap_or_else(|| email.clone());
    let groups = a.groups.unwrap_or_else(|| vec!["oos-user".into()]);
    let u = iam::iam_create(&ctx.iam, email, name, a.password, groups).await.map_err(ToolError::Msg)?;
    Ok(json!({ "user": u, "status": "angelegt" }))
}

#[derive(Deserialize)]
struct Aendern {
    email: String,
    #[serde(default)]
    new_email: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    groups: Option<Vec<String>>,
    #[serde(default)]
    password: Option<String>,
}

async fn user_update(args: Value, ctx: &Ctx) -> Result<Value, ToolError> {
    let a: Aendern = serde_json::from_value(args)?;
    let u = iam::iam_find(&ctx.iam, &a.email).await.map_err(ToolError::Msg)?;
    if a.new_email.is_some() || a.name.is_some() {
        let email = a.new_email.map(|e| e.trim().to_string()).filter(|e| !e.is_empty()).unwrap_or(u.email.clone());
        let name = a.name.map(|n| n.trim().to_string()).unwrap_or(u.username.clone());
        iam::iam_update(&ctx.iam, u.id, email, name).await.map_err(ToolError::Msg)?;
    }
    if let Some(g) = a.groups {
        iam::iam_set_groups(&ctx.iam, u.id, g).await.map_err(ToolError::Msg)?;
    }
    if let Some(p) = a.password.filter(|p| !p.is_empty()) {
        iam::iam_set_password(&ctx.iam, u.id, p).await.map_err(ToolError::Msg)?;
    }
    let list = iam::iam_list(&ctx.iam).await.map_err(ToolError::Msg)?;
    Ok(json!({ "user": list.into_iter().find(|x| x.id == u.id), "status": "geändert" }))
}

#[derive(Deserialize)]
struct Sperre {
    email: String,
    active: bool,
}

async fn user_set_active(args: Value, ctx: &Ctx) -> Result<Value, ToolError> {
    let a: Sperre = serde_json::from_value(args)?;
    let u = iam::iam_find(&ctx.iam, &a.email).await.map_err(ToolError::Msg)?;
    iam::iam_set_active(&ctx.iam, u.id, a.active).await.map_err(ToolError::Msg)?;
    Ok(json!({ "email": u.email, "active": a.active, "status": if a.active { "entsperrt" } else { "gesperrt" } }))
}

#[derive(Deserialize)]
struct Wer {
    email: String,
}

async fn user_delete(args: Value, ctx: &Ctx) -> Result<Value, ToolError> {
    let a: Wer = serde_json::from_value(args)?;
    let u = iam::iam_find(&ctx.iam, &a.email).await.map_err(ToolError::Msg)?;
    iam::iam_delete(&ctx.iam, u.id).await.map_err(ToolError::Msg)?;
    Ok(json!({ "email": u.email, "status": "gelöscht" }))
}

#[derive(Deserialize)]
struct Ziel {
    name: String,
    url: String,
    #[serde(default)]
    token: Option<String>,
}

async fn scim_target_set(args: Value, ctx: &Ctx) -> Result<Value, ToolError> {
    let a: Ziel = serde_json::from_value(args)?;
    let status = iam::scim_set(&ctx.iam, a.name.clone(), a.url, a.token).await.map_err(ToolError::Msg)?;
    Ok(json!({ "name": a.name.trim(), "status": status, "hinweis": "Abgleich läuft gleich im Hintergrund; Stand mit bench.iam.scim_target_list, sofort mit bench.iam.scim_sync" }))
}

#[derive(Deserialize)]
struct Name {
    name: String,
}

async fn scim_target_remove(args: Value, ctx: &Ctx) -> Result<Value, ToolError> {
    let a: Name = serde_json::from_value(args)?;
    iam::scim_remove(&ctx.iam, a.name.clone()).await.map_err(ToolError::Msg)?;
    Ok(json!({ "name": a.name.trim(), "status": "entfernt", "hinweis": "Am Ziel bleiben die gelieferten Personen, wie sie sind." }))
}

async fn scim_target_test(args: Value, ctx: &Ctx) -> Result<Value, ToolError> {
    let a: Name = serde_json::from_value(args)?;
    let r = iam::scim_test(&ctx.iam, a.name.clone()).await.map_err(ToolError::Msg)?;
    Ok(json!({ "name": a.name.trim(), "ok": true, "meldung": r }))
}

#[derive(Deserialize)]
struct Lauf {
    #[serde(default)]
    name: Option<String>,
}

async fn scim_sync(args: Value, ctx: &Ctx) -> Result<Value, ToolError> {
    let a: Lauf = serde_json::from_value(args)?;
    let z = iam::scim_sync(&ctx.iam, a.name).await.map_err(ToolError::Msg)?;
    Ok(json!({ "targets": z }))
}
