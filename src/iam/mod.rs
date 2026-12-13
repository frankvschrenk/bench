//! Dev-IdP der Bench (vorher der eigene Dienst services/oosiam).
//
// Ein minimaler OAuth2/OIDC-Server (authorization code + PKCE, RS256, JWKS),
// damit man in der Entwicklung keinen Keycloak braucht. In Firmen gibt es
// einen eigenen IdP – oos, waki & Co. kennen nur die Issuer-URL, deshalb ist
// das hier reines Dev-Werkzeug und gehört in die Bench.
//
// Der Draht-Vertrag ist unverändert, damit nichts umgestellt werden muss:
//   HTTP  http://localhost:5556  /.well-known/openid-configuration, /jwks, /auth, /token
//         (Issuer einstellbar: Einstellungen → Allgemein → „Issuer-URL des Dev-IdP“;
//         anderer Host als localhost = lauscht auf 0.0.0.0, für Testrechner im Netz)
// Benutzer liegen in Postgres (Schema iam in der App-DB aus Settings →
// Database), der Signierschlüssel im Datenordner der Bench.
//
// Benutzer an Anwendungen liefern: SCIM 2.0 (scim.rs) an beliebig viele Ziele, wie Entra ID beim
// Kunden – seit 13.12.2026 statt des Keycloak-Admin-Ausschnitts (Dienstkonto waki-sync), den
// ephemerline bis dahin abfragte.
//
// Die Bench-Oberfläche (Users) spricht über die Funktionen unten direkt
// mit dem Store. Die NATS-Verwaltung (oos.cmd.oosiam.*) und der KV-Eintrag
// oos-iam/user sind seit 14.11.2026 weg – außer der Bench nutzte sie niemand.

mod jwt;
mod keys;
mod pkce;
mod server;
pub mod scim;
pub mod store;

use std::path::PathBuf;
use std::sync::Arc;

use serde::Serialize;
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use tokio::sync::RwLock;

use crate::settings::BenchSettings;

const DEFAULT_ISSUER: &str = "http://localhost:5556";
const DEFAULT_PORT: u16 = 5556;
const TOKEN_TTL_SEC: u64 = 8 * 3600;
const CODE_TTL_SEC: u64 = 300;
/// App-DB, falls in Settings keine eingetragen ist (wie früher oosiam).
const DEFAULT_DB: &str = "onisin";

/// Laufzeit-Zustand für die Users-Ansicht.
#[derive(Default)]
pub struct IamState {
    pool: RwLock<Option<PgPool>>,
    status: RwLock<String>,
    issuer: RwLock<String>,
    /// SCIM-Ziele (None, solange der IdP nicht läuft)
    scim: RwLock<Option<Arc<scim::Lieferung>>>,
}

/// Issuer aus den Einstellungen (ohne abschließenden Schrägstrich), leer = localhost.
pub fn issuer_of(s: &BenchSettings) -> String {
    let i = s.iam_issuer.trim().trim_end_matches('/');
    if i.is_empty() { DEFAULT_ISSUER.into() } else { i.into() }
}

/// Host und Port aus einer Issuer-URL „http(s)://host[:port][/pfad]“. None = keine gültige URL.
pub fn issuer_host_port(issuer: &str) -> Option<(String, u16)> {
    let rest = issuer.strip_prefix("http://").or_else(|| issuer.strip_prefix("https://"))?;
    let authority = rest.split('/').next()?;
    if authority.is_empty() {
        return None;
    }
    // [::1]:5556, host:5556, host
    let (host, port) = if let Some(v6) = authority.strip_prefix('[') {
        let (h, after) = v6.split_once(']')?;
        (format!("[{h}]"), after.strip_prefix(':'))
    } else {
        match authority.rsplit_once(':') {
            Some((h, p)) => (h.to_string(), Some(p)),
            None => (authority.to_string(), None),
        }
    };
    let port = match port {
        Some(p) => p.parse().ok()?,
        None => DEFAULT_PORT,
    };
    (!host.is_empty()).then_some((host, port))
}

/// Lauschadresse: localhost bleibt lokal, jeder andere Host lauscht im Netz.
fn bind_host(host: &str) -> &'static str {
    match host {
        "localhost" | "127.0.0.1" | "[::1]" => "localhost",
        _ => "0.0.0.0",
    }
}

/// Startet den IdP: Postgres, Schema, erster Admin, Schlüssel, HTTP.
/// Läuft einmal beim Hochfahren; Änderungen an den Settings brauchen einen
/// Neustart der Bench. Fehler legen nur den IdP still, nie die Bench.
pub async fn start(settings: BenchSettings, key_path: PathBuf, state: Arc<IamState>) {
    let set_status = |s: String| {
        let state = state.clone();
        async move {
            eprintln!("[bench/iam] {s}");
            *state.status.write().await = s;
        }
    };

    if settings.dsn.trim().is_empty() {
        set_status("aus – kein DSN unter Einstellungen → Datenbank".into()).await;
        return;
    }
    let db = if settings.app_database.trim().is_empty() { DEFAULT_DB } else { settings.app_database.trim() };
    let url = crate::db::rewrite_database(&settings.dsn, db);
    let pool = match PgPoolOptions::new().max_connections(5).connect(&url).await {
        Ok(p) => p,
        Err(e) => return set_status(format!("aus – Postgres nicht erreichbar: {e}")).await,
    };
    if let Err(e) = store::ensure_schema(&pool).await {
        return set_status(format!("aus – Schema iam: {e}")).await;
    }
    match store::seed_admin_if_empty(&pool).await {
        // Passwort nur einmal auf stderr, nie ins Fenster-Log
        Ok(Some((email, password))) => {
            eprintln!("\n[bench/iam] erster Admin: {email} / {password}");
            eprintln!("[bench/iam] Passwort wird nur jetzt angezeigt – anmelden und ändern.\n");
        }
        Ok(None) => {}
        Err(e) => eprintln!("[bench/iam] Admin anlegen fehlgeschlagen: {e}"),
    }
    let key = match keys::load_or_generate(&key_path.to_string_lossy()) {
        Ok(k) => k,
        Err(e) => return set_status(format!("aus – Signierschlüssel {}: {e}", key_path.display())).await,
    };
    let kid = key.kid.clone();
    let issuer = issuer_of(&settings);
    let Some((host, port)) = issuer_host_port(&issuer) else {
        return set_status(format!("aus – Issuer-URL ungültig: {issuer}")).await;
    };
    let bind = bind_host(&host);
    *state.issuer.write().await = issuer.clone();
    *state.pool.write().await = Some(pool.clone());

    // SCIM-Ziele neben dem Schlüssel; liefert gleich beim Start
    let data_dir = key_path.parent().map(|p| p.to_path_buf()).unwrap_or_default();
    let lieferung = scim::Lieferung::laden(data_dir.join("scim-ziele.json"));
    lieferung.clone().starten(pool.clone());
    *state.scim.write().await = Some(lieferung);

    // HTTP (OAuth2 + PKCE)
    {
        let (pool, state, issuer) = (pool.clone(), state.clone(), issuer.clone());
        tokio::spawn(async move {
            if let Err(e) = server::serve(bind.into(), port, pool, key, issuer, TOKEN_TTL_SEC, CODE_TTL_SEC).await {
                let msg = format!("HTTP {bind}:{port} fehlgeschlagen (läuft noch ein alter oosiam?): {e}");
                eprintln!("[bench/iam] {msg}");
                *state.status.write().await = format!("gestört – {msg}");
            }
        });
    }

    set_status(format!("läuft – {issuer} (lauscht {bind}:{port}) · {db} · kid {kid}")).await;
}

// ── Funktionen für die Users-Ansicht ─────────────────────────────────

#[derive(Clone, Debug, Serialize)]
pub struct IamInfo {
    pub issuer: String,
    pub status: String,
    pub running: bool,
}

async fn pool(state: &IamState) -> Result<PgPool, String> {
    state
        .pool
        .read()
        .await
        .clone()
        .ok_or_else(|| format!("IAM läuft nicht: {}", state.status.try_read().map(|s| s.clone()).unwrap_or_default()))
}

fn err(e: anyhow::Error) -> String {
    e.to_string()
}

/// Benutzer geändert: SCIM-Ziele gleich beliefern
async fn geaendert(state: &IamState) {
    if let Some(l) = state.scim.read().await.as_ref() {
        l.anstossen();
    }
}

async fn lieferung(state: &IamState) -> Result<Arc<scim::Lieferung>, String> {
    pool(state).await?;
    state.scim.read().await.clone().ok_or_else(|| "SCIM-Ziele nicht geladen".to_string())
}

pub async fn iam_info(state: &IamState) -> IamInfo {
    IamInfo {
        issuer: state.issuer.read().await.clone(),
        status: state.status.read().await.clone(),
        running: state.pool.read().await.is_some(),
    }
}

pub async fn iam_list(state: &IamState) -> Result<Vec<store::IamUser>, String> {
    store::list_users(&pool(state).await?).await.map_err(err)
}

pub async fn iam_create(
    state: &IamState,
    email: String,
    username: String,
    password: String,
    groups: Vec<String>,
) -> Result<store::IamUser, String> {
    let u = store::create_user(&pool(state).await?, &email, &username, &password, &groups).await.map_err(err)?;
    geaendert(state).await;
    Ok(u)
}

pub async fn iam_update(state: &IamState, id: i32, email: String, username: String) -> Result<store::IamUser, String> {
    let u = store::update_user(&pool(state).await?, id, &email, &username).await.map_err(err)?;
    geaendert(state).await;
    Ok(u)
}

pub async fn iam_set_groups(state: &IamState, id: i32, groups: Vec<String>) -> Result<(), String> {
    // Gruppen gehen nicht per SCIM (D-086: nur Benutzer) – nur im Token
    store::set_groups(&pool(state).await?, id, &groups).await.map_err(err)
}

pub async fn iam_set_password(state: &IamState, id: i32, password: String) -> Result<(), String> {
    store::set_password(&pool(state).await?, id, &password).await.map_err(err)
}

pub async fn iam_delete(state: &IamState, id: i32) -> Result<(), String> {
    store::delete_user(&pool(state).await?, id).await.map_err(err)?;
    geaendert(state).await;
    Ok(())
}

/// Sperren (false) / entsperren (true); SCIM-Ziele erfahren es sofort (active)
pub async fn iam_set_active(state: &IamState, id: i32, active: bool) -> Result<(), String> {
    store::set_active(&pool(state).await?, id, active).await.map_err(err)?;
    geaendert(state).await;
    Ok(())
}

/// Benutzer zur E-Mail (ohne Groß/klein)
pub async fn iam_find(state: &IamState, email: &str) -> Result<store::IamUser, String> {
    let want = email.trim();
    iam_list(state)
        .await?
        .into_iter()
        .find(|u| u.email.eq_ignore_ascii_case(want))
        .ok_or_else(|| format!("kein Benutzer „{want}“"))
}

// ── SCIM-Ziele ───────────────────────────────────────────────────────

pub async fn scim_list(state: &IamState) -> Result<Vec<scim::ZielInfo>, String> {
    Ok(lieferung(state).await?.liste())
}

/// Ziel anlegen/ändern; ohne Token bleibt das bisherige
pub async fn scim_set(state: &IamState, name: String, url: String, token: Option<String>) -> Result<&'static str, String> {
    lieferung(state).await?.setzen(&name, &url, token.as_deref())
}

pub async fn scim_remove(state: &IamState, name: String) -> Result<(), String> {
    lieferung(state).await?.entfernen(&name)
}

pub async fn scim_test(state: &IamState, name: String) -> Result<String, String> {
    lieferung(state).await?.testen(&name).await
}

/// Abgleich jetzt (alle Ziele oder eins)
pub async fn scim_sync(state: &IamState, name: Option<String>) -> Result<Vec<scim::ZielInfo>, String> {
    let l = lieferung(state).await?;
    l.lauf(&pool(state).await?, name.as_deref()).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issuer_zerlegen() {
        assert_eq!(issuer_host_port("http://localhost:5556"), Some(("localhost".into(), 5556)));
        assert_eq!(issuer_host_port("http://192.168.1.71:5556"), Some(("192.168.1.71".into(), 5556)));
        assert_eq!(issuer_host_port("https://idp.example"), Some(("idp.example".into(), DEFAULT_PORT)));
        assert_eq!(issuer_host_port("http://[::1]:7000/realms/x"), Some(("[::1]".into(), 7000)));
        assert_eq!(issuer_host_port("localhost:5556"), None);
        assert_eq!(issuer_host_port("http://host:abc"), None);
        assert_eq!(issuer_host_port("http://"), None);
    }

    #[test]
    fn lauschadresse() {
        assert_eq!(bind_host("localhost"), "localhost");
        assert_eq!(bind_host("[::1]"), "localhost");
        assert_eq!(bind_host("192.168.1.71"), "0.0.0.0");
        let leer = BenchSettings::default();
        assert_eq!(issuer_of(&leer), "http://localhost:5556");
        let s = BenchSettings { iam_issuer: " http://mac.local:5556/ ".into(), ..Default::default() };
        assert_eq!(issuer_of(&s), "http://mac.local:5556");
    }
}
