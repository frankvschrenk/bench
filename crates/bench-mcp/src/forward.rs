//! Forwarding tool calls to a bench over HTTP.
//
// Targets: ~/.config/bench-mcp/targets.json maps instance names to a bench:
//
//   { "macos": { "url": "http://127.0.0.1:4320" },
//     "linux": { "url": "http://192.168.8.135:4320", "token": "…" } }
//
// Without a token the local bench's token file is used (same user, same
// machine). The empty target "" is the local bench: BENCH_URL (default
// http://127.0.0.1:4320) with BENCH_TOKEN or the token file. The active
// target persists in ~/.config/bench-mcp/session.json. Files still in the old
// ~/.config/bench-nats (name until 14.11.2026) are read as a fallback.
//
// Since 28.11.2026 other benches can report in to the local bench themselves (verbund.rs in the
// bench): a target that is not in targets.json goes to the local bench, which forwards it over
// that bench's connection (POST /an/<name>/call/<operation>). No address, token or open port on
// the other machine.

use std::collections::BTreeMap;
use std::path::PathBuf;

use bench_tools::{reply_timeout, BoxFuture, Forward};
use serde::Deserialize;

const DEFAULT_URL: &str = "http://127.0.0.1:4320";

#[derive(Clone, Debug, Default, Deserialize)]
struct Target {
    url: String,
    #[serde(default)]
    token: Option<String>,
}

pub struct HttpForward {
    http: reqwest::Client,
}

impl HttpForward {
    pub fn new() -> Self {
        Self { http: reqwest::Client::new() }
    }
}

fn config_dir() -> PathBuf {
    // Deliberately ~/.config on every platform (not Application Support).
    dirs::home_dir().unwrap_or_default().join(".config").join("bench-mcp")
}

/// A config file, falling back to the old ~/.config/bench-nats.
async fn read_config(name: &str) -> Option<Vec<u8>> {
    if let Ok(b) = tokio::fs::read(config_dir().join(name)).await {
        return Some(b);
    }
    let old = dirs::home_dir()?.join(".config").join("bench-nats").join(name);
    tokio::fs::read(old).await.ok()
}

/// Token of the bench on this machine: BENCH_TOKEN, else the bench's token
/// file (BENCH_DATA_DIR or the platform data folder + com.onisin.bench).
fn local_token() -> Option<String> {
    if let Ok(t) = std::env::var("BENCH_TOKEN") {
        return Some(t.trim().to_string());
    }
    let dir = std::env::var_os("BENCH_DATA_DIR")
        .map(PathBuf::from)
        .or_else(|| dirs::data_dir().map(|d| d.join("com.onisin.bench")))?;
    std::fs::read_to_string(dir.join("api-token")).ok().map(|t| t.trim().to_string())
}

async fn load_targets() -> BTreeMap<String, Target> {
    read_config("targets.json")
        .await
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

async fn load_active() -> String {
    match read_config("session.json").await {
        Some(bytes) => serde_json::from_slice::<serde_json::Value>(&bytes)
            .ok()
            .and_then(|v| v.get("target").and_then(|t| t.as_str()).map(str::to_string))
            .unwrap_or_default(),
        None => std::env::var("BENCH_DEFAULT_TARGET").unwrap_or_default(),
    }
}

async fn save_active(target: &str) -> std::io::Result<()> {
    let dir = config_dir();
    tokio::fs::create_dir_all(&dir).await?;
    let body = serde_json::json!({ "target": target });
    tokio::fs::write(dir.join("session.json"), body.to_string()).await
}

/// Where a call for a target goes
struct Ziel {
    /// bench URL to post to
    url: String,
    token: Option<String>,
    /// Some(name): over the local bench to a bench that reported in there
    ueber: Option<String>,
}

fn local_url() -> String {
    std::env::var("BENCH_URL").unwrap_or_else(|_| DEFAULT_URL.to_string()).trim_end_matches('/').to_string()
}

/// Resolve a target name: targets.json, the local bench (""), else a bench that reported in to the
/// local one.
async fn resolve(name: &str) -> Ziel {
    let targets = load_targets().await;
    if let Some(t) = targets.get(name) {
        let token = t.token.clone().or_else(local_token);
        return Ziel { url: t.url.trim_end_matches('/').to_string(), token, ueber: None };
    }
    Ziel { url: local_url(), token: local_token(), ueber: (!name.is_empty()).then(|| name.to_string()) }
}

/// Transport error, telling apart "not sent" (safe to retry) from "sent, reply lost" (the call may
/// have run – check before retrying). Until 28.11.2026 everything read "not reachable".
fn transportfehler(url: &str, e: &reqwest::Error, frist: std::time::Duration) -> String {
    if e.is_connect() {
        format!("bench at {url} not reachable – not sent: {e}")
    } else if e.is_timeout() {
        format!(
            "no reply from {url} within {} s – the call was sent and may still be running there; check before retrying",
            frist.as_secs()
        )
    } else {
        format!("reply from {url} lost ({e}) – the call was sent and may have run; check before retrying")
    }
}

/// Names of the benches that reported in to the local bench
async fn gemeldet(http: &reqwest::Client) -> Result<Vec<(String, bool)>, String> {
    let url = local_url();
    let mut req = http.post(format!("{url}/call/bench.instanzen.liste")).timeout(std::time::Duration::from_secs(10)).json(&serde_json::json!({}));
    if let Some(t) = local_token() {
        req = req.bearer_auth(t);
    }
    let v: serde_json::Value = req
        .send()
        .await
        .map_err(|e| format!("bench at {url} not reachable: {e}"))?
        .json()
        .await
        .map_err(|e| format!("bench at {url}: {e}"))?;
    Ok(v.get("instanzen")
        .and_then(|i| i.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|i| Some((i.get("name")?.as_str()?.to_string(), i.get("verbunden")?.as_bool()?)))
                .collect()
        })
        .unwrap_or_default())
}

impl Forward for HttpForward {
    fn send(&self, target: Option<String>, subject: String, payload: serde_json::Value) -> BoxFuture<Result<String, String>> {
        let http = self.http.clone();
        Box::pin(async move {
            let name = match target {
                Some(t) => t,
                None => load_active().await,
            };
            let ziel = resolve(&name).await;
            let url = ziel.url;
            // over the local bench: a little longer, so its own (clearer) timeout message wins
            let frist = reply_timeout(&subject, &payload) + if ziel.ueber.is_some() { std::time::Duration::from_secs(5) } else { Default::default() };
            let pfad = match &ziel.ueber {
                Some(n) => format!("{url}/an/{n}/call/{subject}"),
                None => format!("{url}/call/{subject}"),
            };
            let mut req = http.post(pfad).timeout(frist).json(&payload);
            if let Some(token) = ziel.token {
                req = req.bearer_auth(token);
            }
            let resp = req.send().await.map_err(|e| transportfehler(&url, &e, frist))?;
            let status = resp.status();
            let text = resp.text().await.map_err(|e| transportfehler(&url, &e, frist))?;
            match status.as_u16() {
                401 => Err(format!("bench at {url} rejected the token (Einstellungen → Schnittstelle)")),
                // the local bench could not reach the other one: {"error": …}
                502 => Err(serde_json::from_str::<serde_json::Value>(&text)
                    .ok()
                    .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_string))
                    .unwrap_or(text)),
                // 200 = result, 404/422 = the bench's own {"error": …} reply.
                _ => Ok(text),
            }
        })
    }

    fn set_target(&self, target: String) -> BoxFuture<Result<String, String>> {
        let http = self.http.clone();
        Box::pin(async move {
            if resolve(&target).await.ueber.is_some() {
                let benches = gemeldet(&http).await?;
                if !benches.iter().any(|(n, _)| *n == target) {
                    let known: Vec<String> = load_targets().await.into_keys().collect();
                    return Err(format!(
                        "unknown target \"{target}\" – targets.json: {known:?}, reported in to the local bench: {benches:?} (configure in {})",
                        config_dir().join("targets.json").display()
                    ));
                }
            }
            save_active(&target).await.map_err(|e| format!("cannot persist session: {e}"))?;
            Ok(if target.is_empty() {
                "Subsequent calls go to the default bench.".to_string()
            } else {
                format!("Subsequent calls go to the \"{target}\" bench instance.")
            })
        })
    }
}
