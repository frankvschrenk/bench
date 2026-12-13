//! SCIM-2.0-Lieferung der IAM-Emulation (D-086 in ephemerline): die Bench liefert ihre Benutzer an
//! beliebig viele Ziele – so wie Entra ID oder Okta es beim Kunden tun. Ersetzt den früheren
//! Ausschnitt der Keycloak-Admin-API (Dienstkonto waki-sync, Anstoß-Datei iam-hooks.txt).
//!
//! Ziele: `<Datenordner>/iam/scim-ziele.json` – Name, Basis-URL (z. B.
//! `http://127.0.0.1:3020/scim/v2`) und Bearer-Token. Die Datei ist nur für den Besitzer lesbar;
//! das Token geht nie ins Log, ins Fenster oder in eine Werkzeug-Antwort.
//!
//! Wann geliefert wird: sofort nach jeder Benutzeränderung (anlegen, ändern, sperren, löschen), beim
//! Start, alle 10 Minuten und auf Knopfdruck bzw. `bench.iam.scim_sync`. Ein Lauf gleicht ab wie
//! Entra:
//!   je Benutzer  GET /Users?filter=userName eq "…"  → fehlt: POST (vorher externalId eq "bench:<id>",
//!                damit eine geänderte E-Mail die Person umbenennt statt eine neue anzulegen);
//!                weicht ab: PUT, nur die Sperre: PATCH active
//!   danach       GET /Users?filter=externalId sw "bench:" → wer hier nicht mehr steht: DELETE
//! Ein Fehler gilt je Ziel (Status mit Meldung); der nächste Versuch kommt nach 30 s, 1, 2, 4 …
//! höchstens 15 Minuten – oder mit der nächsten Änderung.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::PgPool;

use super::store::{self, IamUser};

/// Vorsilbe der externalId: so erkennt der Abgleich, welche Personen am Ziel von hier stammen.
pub const EXT_PREFIX: &str = "bench:";
const SCHEMA_USER: &str = "urn:ietf:params:scim:schemas:core:2.0:User";
const SCHEMA_PATCH: &str = "urn:ietf:params:scim:api:messages:2.0:PatchOp";
const SCIM_JSON: &str = "application/scim+json";
/// regelmäßiger Abgleich (Entra: 40 min)
const PERIODE: Duration = Duration::from_secs(600);
const RUECKSCHLAG_START: Duration = Duration::from_secs(30);
const RUECKSCHLAG_MAX: Duration = Duration::from_secs(900);
const SEITE: usize = 200;

/// Ein Ziel, wie es in der Datei steht (mit Token – nie nach außen geben).
#[derive(Clone, Serialize, Deserialize)]
pub struct Ziel {
    pub name: String,
    pub url: String,
    pub token: String,
}

#[derive(Default, Serialize, Deserialize)]
struct Datei {
    #[serde(default)]
    ziele: Vec<Ziel>,
}

/// Was ein Lauf an einem Ziel getan hat
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Bericht {
    pub benutzer: usize,
    pub angelegt: usize,
    pub geaendert: usize,
    pub gesperrt: usize,
    pub entsperrt: usize,
    pub geloescht: usize,
    pub unveraendert: usize,
}

impl Bericht {
    pub fn kurz(&self) -> String {
        format!(
            "{} Benutzer: {} angelegt, {} geändert, {} gesperrt, {} entsperrt, {} gelöscht",
            self.benutzer, self.angelegt, self.geaendert, self.gesperrt, self.entsperrt, self.geloescht
        )
    }
}

/// Ein Ziel nach außen (ohne Token) mit seinem letzten Stand
#[derive(Clone, Debug, Default, Serialize)]
pub struct ZielInfo {
    pub name: String,
    pub url: String,
    pub token_gesetzt: bool,
    /// None = noch nicht gelaufen
    pub ok: Option<bool>,
    /// Zeit des letzten Laufs (lokal)
    pub zuletzt: Option<String>,
    pub meldung: String,
    pub bericht: Option<Bericht>,
    pub fehlversuche: u32,
    /// Sekunden bis zum nächsten Lauf
    pub naechster_lauf_s: u64,
}

#[derive(Clone)]
struct Stand {
    ok: Option<bool>,
    zuletzt: Option<String>,
    meldung: String,
    bericht: Option<Bericht>,
    fehlversuche: u32,
    faellig: Instant,
}

impl Default for Stand {
    fn default() -> Self {
        Stand { ok: None, zuletzt: None, meldung: String::new(), bericht: None, fehlversuche: 0, faellig: Instant::now() }
    }
}

/// Die Ziele und ihr Stand; ein Hintergrund-Lauf (siehe [`Lieferung::starten`]).
pub struct Lieferung {
    pfad: PathBuf,
    ziele: Mutex<Vec<Ziel>>,
    stand: Mutex<HashMap<String, Stand>>,
    anstoss: tokio::sync::Notify,
    /// nie zwei Läufe gleichzeitig (Anstoß und Knopf)
    lauf: tokio::sync::Mutex<()>,
    http: reqwest::Client,
}

fn jetzt_text() -> String {
    chrono::Local::now().format("%d.%m.%Y %H:%M:%S").to_string()
}

fn rueckschlag(fehlversuche: u32) -> Duration {
    let n = fehlversuche.saturating_sub(1).min(10);
    (RUECKSCHLAG_START * 2u32.pow(n)).min(RUECKSCHLAG_MAX)
}

/// Name: Buchstaben, Ziffern, - _ . (1–60 Zeichen)
fn name_ok(n: &str) -> bool {
    !n.is_empty() && n.chars().count() <= 60 && n.chars().all(|c| c.is_alphanumeric() || "-_.".contains(c))
}

/// Basis-URL ohne abschließenden Schrägstrich; nur http(s)
pub fn url_norm(u: &str) -> Result<String, String> {
    let u = u.trim().trim_end_matches('/');
    if !(u.starts_with("http://") || u.starts_with("https://")) || u.len() < 10 {
        return Err(format!("Basis-URL „{u}“: http(s)://host[:port]/pfad erwartet, z. B. http://127.0.0.1:3020/scim/v2"));
    }
    Ok(u.to_string())
}

impl Lieferung {
    /// Ziele aus der Datei (fehlt sie: keine Ziele)
    pub fn laden(pfad: PathBuf) -> Arc<Self> {
        let ziele = std::fs::read(&pfad)
            .ok()
            .and_then(|b| serde_json::from_slice::<Datei>(&b).ok())
            .map(|d| d.ziele)
            .unwrap_or_default();
        let http = reqwest::Client::builder().timeout(Duration::from_secs(15)).build().unwrap_or_default();
        Arc::new(Lieferung {
            pfad,
            ziele: Mutex::new(ziele),
            stand: Mutex::new(HashMap::new()),
            anstoss: tokio::sync::Notify::new(),
            lauf: tokio::sync::Mutex::new(()),
            http,
        })
    }

    fn speichern(&self, ziele: &[Ziel]) -> Result<(), String> {
        let text = serde_json::to_string_pretty(&Datei { ziele: ziele.to_vec() }).map_err(|e| e.to_string())?;
        write_private(&self.pfad, &text).map_err(|e| format!("{}: {e}", self.pfad.display()))
    }

    /// Ziele ohne Token, mit Stand
    pub fn liste(&self) -> Vec<ZielInfo> {
        let ziele = self.ziele.lock().unwrap().clone();
        let stand = self.stand.lock().unwrap();
        let jetzt = Instant::now();
        ziele
            .into_iter()
            .map(|z| {
                let s = stand.get(&z.name).cloned().unwrap_or_default();
                ZielInfo {
                    token_gesetzt: !z.token.is_empty(),
                    name: z.name,
                    url: z.url,
                    ok: s.ok,
                    zuletzt: s.zuletzt,
                    meldung: s.meldung,
                    bericht: s.bericht,
                    fehlversuche: s.fehlversuche,
                    naechster_lauf_s: s.faellig.saturating_duration_since(jetzt).as_secs(),
                }
            })
            .collect()
    }

    /// Ziel anlegen oder ändern (gleicher Name). Ohne Token bleibt das bisherige. Liefert gleich.
    pub fn setzen(&self, name: &str, url: &str, token: Option<&str>) -> Result<&'static str, String> {
        let name = name.trim();
        if !name_ok(name) {
            return Err(format!("Name „{name}“: 1–60 Zeichen, Buchstaben, Ziffern, - _ ."));
        }
        let url = url_norm(url)?;
        let token = token.map(str::trim).filter(|t| !t.is_empty()).map(str::to_string);
        let mut ziele = self.ziele.lock().unwrap();
        let mut neu = ziele.clone();
        let status = match neu.iter_mut().find(|z| z.name == name) {
            Some(z) => {
                z.url = url;
                if let Some(t) = token {
                    z.token = t;
                }
                "geändert"
            }
            None => {
                let Some(t) = token else { return Err("neues Ziel ohne Token".into()) };
                neu.push(Ziel { name: name.to_string(), url, token: t });
                "angelegt"
            }
        };
        self.speichern(&neu)?;
        *ziele = neu;
        drop(ziele);
        // neuer Stand: gleich liefern
        self.stand.lock().unwrap().insert(name.to_string(), Stand::default());
        self.anstossen();
        Ok(status)
    }

    pub fn entfernen(&self, name: &str) -> Result<(), String> {
        let mut ziele = self.ziele.lock().unwrap();
        let neu: Vec<Ziel> = ziele.iter().filter(|z| z.name != name.trim()).cloned().collect();
        if neu.len() == ziele.len() {
            return Err(format!("kein SCIM-Ziel „{}“", name.trim()));
        }
        self.speichern(&neu)?;
        *ziele = neu;
        self.stand.lock().unwrap().remove(name.trim());
        Ok(())
    }

    /// Benutzer haben sich geändert: alle Ziele gleich beliefern
    pub fn anstossen(&self) {
        self.anstoss.notify_one();
    }

    fn ziel(&self, name: &str) -> Result<Ziel, String> {
        self.ziele.lock().unwrap().iter().find(|z| z.name == name.trim()).cloned().ok_or_else(|| format!("kein SCIM-Ziel „{}“", name.trim()))
    }

    /// Verbindung prüfen: ServiceProviderConfig und eine Benutzer-Abfrage mit dem Token
    pub async fn testen(&self, name: &str) -> Result<String, String> {
        let z = self.ziel(name)?;
        let spc = self.http.get(format!("{}/ServiceProviderConfig", z.url)).bearer_auth(&z.token).header("Accept", SCIM_JSON).send().await.map_err(netz)?;
        let spc = antwort(spc).await.map_err(|e| format!("ServiceProviderConfig: {e}"))?;
        let r = self.http.get(format!("{}/Users", z.url)).query(&[("count", "1")]).bearer_auth(&z.token).header("Accept", SCIM_JSON).send().await.map_err(netz)?;
        let r = antwort(r).await.map_err(|e| format!("Users: {e}"))?;
        let n = r.get("totalResults").and_then(Value::as_u64).unwrap_or(0);
        let patch = spc.pointer("/patch/supported").and_then(Value::as_bool).unwrap_or(false);
        Ok(format!("erreichbar, Token gilt – {n} Personen am Ziel, PATCH {}", if patch { "ja" } else { "nein" }))
    }

    /// Abgleich jetzt: alle Ziele oder nur `nur`. Gibt den neuen Stand zurück.
    pub async fn lauf(&self, pool: &PgPool, nur: Option<&str>) -> Result<Vec<ZielInfo>, String> {
        let ziele: Vec<Ziel> = self.ziele.lock().unwrap().clone();
        let ziele: Vec<Ziel> = match nur.map(str::trim).filter(|n| !n.is_empty()) {
            Some(n) => vec![self.ziel(n)?],
            None => ziele,
        };
        self.liefern(pool, ziele).await;
        let namen: HashSet<String> = match nur.map(str::trim).filter(|n| !n.is_empty()) {
            Some(n) => HashSet::from([n.to_string()]),
            None => self.ziele.lock().unwrap().iter().map(|z| z.name.clone()).collect(),
        };
        Ok(self.liste().into_iter().filter(|z| namen.contains(&z.name)).collect())
    }

    async fn liefern(&self, pool: &PgPool, ziele: Vec<Ziel>) {
        if ziele.is_empty() {
            return;
        }
        let _lauf = self.lauf.lock().await;
        let benutzer = store::list_users(pool).await.map_err(|e| format!("Benutzer lesen: {e}"));
        for z in ziele {
            let r = match &benutzer {
                Ok(b) => abgleichen(&self.http, &z, b).await,
                Err(e) => Err(e.clone()),
            };
            let mut stand = self.stand.lock().unwrap();
            let s = stand.entry(z.name.clone()).or_default();
            s.zuletzt = Some(jetzt_text());
            match r {
                Ok(b) => {
                    eprintln!("[bench/iam] SCIM {}: {}", z.name, b.kurz());
                    s.ok = Some(true);
                    s.meldung = b.kurz();
                    s.bericht = Some(b);
                    s.fehlversuche = 0;
                    s.faellig = Instant::now() + PERIODE;
                }
                Err(e) => {
                    s.fehlversuche += 1;
                    let warte = rueckschlag(s.fehlversuche);
                    eprintln!("[bench/iam] SCIM {}: {e} – nächster Versuch in {} s", z.name, warte.as_secs());
                    s.ok = Some(false);
                    s.meldung = e;
                    s.faellig = Instant::now() + warte;
                }
            }
        }
    }

    /// Hintergrund: beim Start, nach Anstoß (alle Ziele), sonst wenn ein Ziel fällig ist
    pub fn starten(self: Arc<Self>, pool: PgPool) {
        tokio::spawn(async move {
            loop {
                let jetzt = Instant::now();
                let naechst = {
                    let ziele = self.ziele.lock().unwrap();
                    let stand = self.stand.lock().unwrap();
                    ziele.iter().map(|z| stand.get(&z.name).map(|s| s.faellig).unwrap_or(jetzt)).min()
                };
                let warte = naechst.map(|t| t.saturating_duration_since(jetzt)).unwrap_or(PERIODE);
                let alle = tokio::select! {
                    _ = self.anstoss.notified() => true,
                    _ = tokio::time::sleep(warte) => false,
                };
                // mehrere Änderungen kurz hintereinander (Anlegen + Gruppen) = ein Lauf
                tokio::time::sleep(Duration::from_millis(150)).await;
                let jetzt = Instant::now();
                let ziele: Vec<Ziel> = {
                    let ziele = self.ziele.lock().unwrap();
                    let stand = self.stand.lock().unwrap();
                    ziele.iter().filter(|z| alle || stand.get(&z.name).is_none_or(|s| s.faellig <= jetzt)).cloned().collect()
                };
                self.liefern(&pool, ziele).await;
            }
        });
    }
}

// ── ein Abgleich ─────────────────────────────────────────────────────

/// So soll die Person am Ziel aussehen
#[derive(Clone, Debug, PartialEq)]
pub struct Soll {
    pub user_name: String,
    pub external_id: String,
    pub display_name: String,
    pub given: String,
    pub family: String,
    pub active: bool,
}

impl Soll {
    pub fn von(u: &IamUser) -> Soll {
        let email = u.email.trim().to_string();
        let anzeige = u.username.trim();
        let anzeige = if anzeige.is_empty() { email.clone() } else { anzeige.to_string() };
        // Vor- und Nachname nur, wenn der Anzeigename wie ein Name aussieht (Entra: givenName/surname)
        let (given, family) = match anzeige.rsplit_once(' ') {
            Some((v, n)) if !anzeige.contains('@') => (v.trim().to_string(), n.trim().to_string()),
            _ => (String::new(), String::new()),
        };
        Soll { user_name: email, external_id: format!("{EXT_PREFIX}{}", u.id), display_name: anzeige, given, family, active: u.active }
    }

    pub fn ressource(&self) -> Value {
        let mut r = json!({
            "schemas": [SCHEMA_USER],
            "userName": self.user_name,
            "externalId": self.external_id,
            "displayName": self.display_name,
            "emails": [{ "value": self.user_name, "type": "work", "primary": true }],
            "active": self.active,
        });
        if !self.given.is_empty() || !self.family.is_empty() {
            r["name"] = json!({ "givenName": self.given, "familyName": self.family });
        }
        r
    }

    /// (weicht sonst ab, Sperre weicht ab)
    pub fn vergleich(&self, ist: &Value) -> (bool, bool) {
        let s = |p: &str| ist.pointer(p).and_then(Value::as_str).unwrap_or("").to_string();
        let mail = ist
            .get("emails")
            .and_then(Value::as_array)
            .and_then(|v| v.iter().find(|e| e.get("primary").and_then(Value::as_bool) == Some(true)).or_else(|| v.first()))
            .and_then(|e| e.get("value"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let sonst = !s("/userName").eq_ignore_ascii_case(&self.user_name)
            || s("/externalId") != self.external_id
            || s("/displayName") != self.display_name
            || !mail.eq_ignore_ascii_case(&self.user_name)
            || s("/name/givenName") != self.given
            || s("/name/familyName") != self.family;
        let aktiv = ist.get("active").and_then(Value::as_bool).unwrap_or(true);
        (sonst, aktiv != self.active)
    }
}

fn netz(e: reqwest::Error) -> String {
    // reqwest nennt die URL, nie Kopfzeilen – das Token bleibt draußen
    let e = e.without_url();
    if e.is_timeout() {
        "keine Antwort (Zeitgrenze)".into()
    } else if e.is_connect() {
        "nicht erreichbar (läuft der Server?)".into()
    } else {
        e.to_string()
    }
}

/// Antwort lesen: 2xx → JSON (leer bei 204), sonst Fehler mit SCIM-detail
async fn antwort(r: reqwest::Response) -> Result<Value, String> {
    let status = r.status();
    let text = r.text().await.unwrap_or_default();
    if status.is_success() {
        return Ok(if text.trim().is_empty() { Value::Null } else { serde_json::from_str(&text).unwrap_or(Value::Null) });
    }
    let detail = serde_json::from_str::<Value>(&text)
        .ok()
        .and_then(|v| v.get("detail").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_else(|| text.chars().take(200).collect());
    let hinweis = match status.as_u16() {
        401 => " – Token falsch oder widerrufen",
        404 => " – Basis-URL falsch? (…/scim/v2)",
        429 => " – zu viele Anfragen",
        _ => "",
    };
    Err(format!("HTTP {}{hinweis}{}", status.as_u16(), if detail.is_empty() { String::new() } else { format!(": {detail}") }))
}

fn filterwert(v: &str) -> String {
    v.replace('\\', "\\\\").replace('"', "\\\"")
}

async fn suchen(http: &reqwest::Client, z: &Ziel, filter: &str, start: usize) -> Result<(Vec<Value>, usize), String> {
    let r = http
        .get(format!("{}/Users", z.url))
        .query(&[("filter", filter.to_string()), ("startIndex", start.to_string()), ("count", SEITE.to_string())])
        .bearer_auth(&z.token)
        .header("Accept", SCIM_JSON)
        .send()
        .await
        .map_err(netz)?;
    let v = antwort(r).await?;
    let total = v.get("totalResults").and_then(Value::as_u64).unwrap_or(0) as usize;
    Ok((v.get("Resources").and_then(Value::as_array).cloned().unwrap_or_default(), total))
}

async fn schreiben(http: &reqwest::Client, z: &Ziel, methode: reqwest::Method, pfad: &str, body: Option<&Value>) -> Result<Value, String> {
    let mut req = http.request(methode, format!("{}{pfad}", z.url)).bearer_auth(&z.token).header("Accept", SCIM_JSON);
    if let Some(b) = body {
        req = req.header("Content-Type", SCIM_JSON).body(serde_json::to_vec(b).unwrap_or_default());
    }
    antwort(req.send().await.map_err(netz)?).await
}

fn id_von(v: &Value) -> Result<String, String> {
    v.get("id").and_then(Value::as_str).map(str::to_string).ok_or_else(|| "Antwort ohne id".to_string())
}

/// Ein Ziel mit den Benutzern abgleichen. Fehler einzelner Benutzer halten den Lauf nicht an;
/// sie kommen gesammelt als Err zurück (der Rest ist dann schon geliefert).
pub async fn abgleichen(http: &reqwest::Client, z: &Ziel, benutzer: &[IamUser]) -> Result<Bericht, String> {
    if benutzer.is_empty() {
        // leere Liste heißt eher Fehlkonfiguration als „alle gekündigt“
        return Err("IAM hat keine Benutzer – nichts geliefert, nichts gelöscht".into());
    }
    let mut b = Bericht { benutzer: benutzer.len(), ..Default::default() };
    let mut fehler: Vec<String> = Vec::new();
    for u in benutzer {
        let soll = Soll::von(u);
        if let Err(e) = einer(http, z, &soll, &mut b).await {
            // nicht erreichbar / Token falsch: die übrigen scheitern genauso
            if e.contains("nicht erreichbar") || e.contains("HTTP 401") || e.contains("Zeitgrenze") {
                return Err(e);
            }
            fehler.push(format!("{}: {e}", soll.user_name));
        }
    }
    // von hier geliefert, hier nicht mehr vorhanden: löschen
    let hier: HashSet<String> = benutzer.iter().map(|u| u.email.trim().to_lowercase()).collect();
    let mut weg: Vec<(String, String)> = Vec::new();
    let mut start = 1;
    loop {
        let (seite, total) = suchen(http, z, &format!("externalId sw \"{EXT_PREFIX}\""), start).await?;
        let n = seite.len();
        for r in seite {
            let name = r.get("userName").and_then(Value::as_str).unwrap_or("").to_lowercase();
            if !hier.contains(&name) {
                weg.push((id_von(&r)?, name));
            }
        }
        start += n;
        if n == 0 || start > total || start > 100_000 {
            break;
        }
    }
    for (id, name) in weg {
        match schreiben(http, z, reqwest::Method::DELETE, &format!("/Users/{id}"), None).await {
            Ok(_) => b.geloescht += 1,
            Err(e) if e.starts_with("HTTP 404") => {}
            Err(e) => fehler.push(format!("{name} löschen: {e}")),
        }
    }
    if fehler.is_empty() {
        Ok(b)
    } else {
        Err(format!("{} – {} Fehler: {}", b.kurz(), fehler.len(), fehler.join("; ")))
    }
}

async fn einer(http: &reqwest::Client, z: &Ziel, soll: &Soll, b: &mut Bericht) -> Result<(), String> {
    let (mut treffer, _) = suchen(http, z, &format!("userName eq \"{}\"", filterwert(&soll.user_name)), 1).await?;
    if treffer.is_empty() {
        // E-Mail geändert? Dieselbe Person über die externalId finden und umbenennen
        treffer = suchen(http, z, &format!("externalId eq \"{}\"", filterwert(&soll.external_id)), 1).await?.0;
    }
    let Some(ist) = treffer.into_iter().next() else {
        schreiben(http, z, reqwest::Method::POST, "/Users", Some(&soll.ressource())).await?;
        b.angelegt += 1;
        if !soll.active {
            b.gesperrt += 1;
        }
        return Ok(());
    };
    let id = id_von(&ist)?;
    let (sonst, sperre) = soll.vergleich(&ist);
    if sonst {
        schreiben(http, z, reqwest::Method::PUT, &format!("/Users/{id}"), Some(&soll.ressource())).await?;
        b.geaendert += 1;
    } else if sperre {
        let patch = json!({
            "schemas": [SCHEMA_PATCH],
            "Operations": [{ "op": "replace", "path": "active", "value": soll.active }],
        });
        schreiben(http, z, reqwest::Method::PATCH, &format!("/Users/{id}"), Some(&patch)).await?;
    } else {
        b.unveraendert += 1;
    }
    if sperre {
        if soll.active {
            b.entsperrt += 1;
        } else {
            b.gesperrt += 1;
        }
    }
    Ok(())
}

#[cfg(unix)]
fn write_private(path: &Path, s: &str) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.neu");
    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
    f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    f.write_all(s.as_bytes())?;
    f.sync_all()?;
    std::fs::rename(&tmp, path)
}

#[cfg(not(unix))]
fn write_private(path: &Path, s: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, s)
}

#[cfg(test)]
mod tests;
