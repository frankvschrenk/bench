//! Verbund der Benches: andere Rechner melden sich von sich aus bei der Bench auf dem Mac
//! (Denkpapier docs/DENKPAPIER-testrechner-meldet-sich.md, gebaut 28.11.2026).
//
// Bis dahin rief bench-mcp auf dem Mac jede andere Bench direkt an (targets.json mit Adresse und
// Token, Port und Firewall am anderen Rechner). Jetzt baut die andere Bench eine WebSocket-Leitung
// zur Mac-Bench auf (`GET /verbund`, ausgehend – am anderen Rechner muss kein Port offen sein).
// Über diese Leitung schickt der Mac Aufrufe (Ruf), die andere Bench führt sie bei sich aus und
// antwortet (Antwort). bench-mcp erreicht sie über die Mac-Bench: POST /an/<name>/call/<operation>.
//
// Kopplung einmalig, wie bei Bluetooth:
//   - Normalfall: die andere Bench zeigt einen vierstelligen Code; am Mac erscheint „Rechner …
//     möchte sich koppeln, Code …“ und Frank bestätigt im Fenster (Schnittstelle).
//   - Für eingerichtete Server ohne Bildschirm: am Mac einen Einmalcode erzeugen (Fenster oder
//     bench.instanzen.code, 10 Minuten gültig) und beim Start mitgeben (--kopplung).
//   Danach bekommt die andere Bench ein Geheimnis; der Mac speichert nur dessen SHA-256
//   (instanzen.json im Datenordner). Entkoppeln löscht den Eintrag.
//
// Nachrichten: JSON-Textrahmen mit Feld „art“ (siehe `Nachricht`).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::ws::{Message as WsMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, State};
use axum::response::Response;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, oneshot};

use crate::observe::UiSink;
use crate::telemetry::ServerStatus;

/// Pfad der Leitung auf der Mac-Bench
pub const PFAD: &str = "/verbund";
const PROTOKOLL: u32 = 1;
/// So lange gilt ein Einmalcode
const CODE_GILT: Duration = Duration::from_secs(10 * 60);
/// So lange wartet eine Kopplungsanfrage auf Franks Bestätigung
const ANFRAGE_WARTET: Duration = Duration::from_secs(10 * 60);
/// Höchstens so viele offene Anfragen (sonst könnte jeder im Netz die Liste fluten)
const ANFRAGEN_MAX: usize = 5;
/// Lebenszeichen auf der Leitung (beide Seiten)
const TAKT: Duration = Duration::from_secs(20);

#[derive(Serialize, Deserialize, Debug)]
#[serde(tag = "art", rename_all = "lowercase")]
enum Nachricht {
    /// andere Bench → Mac, als Erstes
    Hallo {
        id: String,
        name: String,
        version: String,
        protokoll: u32,
        /// Anzeigecode (vierstellig) für die Bestätigung am Mac
        code: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        geheimnis: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kopplung: Option<String>,
    },
    /// Mac → andere Bench: Kopplung muss am Mac bestätigt werden
    Warten { text: String },
    /// Mac → andere Bench: verbunden; `geheimnis` nur beim ersten Mal
    Willkommen {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        geheimnis: Option<String>,
    },
    /// Mac → andere Bench: nicht verbunden (Grund)
    Abgelehnt { text: String },
    /// Mac → andere Bench: eine Operation ausführen
    Ruf { nr: u64, subject: String, payload: Value },
    /// andere Bench → Mac
    Antwort { nr: u64, text: String },
}

fn text(n: &Nachricht) -> String {
    serde_json::to_string(n).unwrap_or_default()
}

fn jetzt_iso() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// ISO-Zeitpunkt für die Anzeige: Ortszeit, „28.11. 12:24“
fn anzeige(iso: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(iso)
        .map(|t| t.with_timezone(&chrono::Local).format("%d.%m. %H:%M").to_string())
        .unwrap_or_else(|_| iso.to_string())
}

fn sha256_hex(s: &str) -> String {
    data_encoding::HEXLOWER.encode(&Sha256::digest(s.as_bytes()))
}

fn zufall_hex(bytes: usize) -> String {
    let mut b = vec![0u8; bytes];
    rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut b);
    data_encoding::HEXLOWER.encode(&b)
}

fn zufall_ziffern(n: usize) -> String {
    use rand::Rng;
    let mut r = rand::rngs::OsRng;
    (0..n).map(|_| char::from(b'0' + r.gen_range(0..10u8))).collect()
}

/// Konstante Laufzeit beim Vergleich von Geheimnissen
fn gleich(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

// ─── Zentrale (Mac) ─────────────────────────────────────────────

/// Gekoppelte Bench (dauerhaft in instanzen.json)
#[derive(Clone, Serialize, Deserialize)]
struct Gekoppelt {
    id: String,
    name: String,
    geheimnis_sha256: String,
    seit: String,
}

/// Laufende Leitung zu einer anderen Bench
struct Leitung {
    /// unterscheidet eine neue Leitung derselben Bench von der alten
    nr: u64,
    name: String,
    version: String,
    adresse: String,
    seit: String,
    tx: mpsc::UnboundedSender<Nachricht>,
    offen: Arc<Mutex<HashMap<u64, oneshot::Sender<String>>>>,
}

struct Anfrage {
    id: String,
    name: String,
    code: String,
    version: String,
    adresse: String,
    seit: Instant,
    antwort: Option<oneshot::Sender<bool>>,
}

#[derive(Default)]
struct Stand {
    gekoppelt: Vec<Gekoppelt>,
    /// id → Leitung
    verbunden: HashMap<String, Leitung>,
    anfragen: Vec<Anfrage>,
    codes: Vec<(String, Instant)>,
}

/// Eine Zeile für Fenster und bench.instanzen.liste
#[derive(Clone, Serialize)]
pub struct Instanz {
    pub name: String,
    pub id: String,
    pub gekoppelt: bool,
    pub verbunden: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub version: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub adresse: String,
    /// „verbunden seit 28.11. 12:24“, „gekoppelt seit …“ oder „wartet seit 5 s“
    pub seit: String,
    /// wartet auf Bestätigung am Mac – mit diesem Code
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anfrage_code: Option<String>,
}

pub struct Zentrale {
    datei: PathBuf,
    stand: Mutex<Stand>,
    ui: UiSink,
    zaehler: AtomicU64,
}

impl Zentrale {
    pub fn new(datei: PathBuf, ui: UiSink) -> Arc<Self> {
        let gekoppelt = std::fs::read(&datei).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Arc::new(Self { datei, stand: Mutex::new(Stand { gekoppelt, ..Default::default() }), ui, zaehler: AtomicU64::new(1) })
    }

    fn speichern(&self, gekoppelt: &[Gekoppelt]) {
        let text = serde_json::to_string_pretty(gekoppelt).unwrap_or_default();
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let r = opts.open(&self.datei).and_then(|mut f| std::io::Write::write_all(&mut f, text.as_bytes()));
        if let Err(e) = r {
            eprintln!("[bench] {}: {e}", self.datei.display());
        }
    }

    /// Fenster auffrischen und Kurzstand zeigen
    fn melden(&self) {
        let (n, a) = {
            let s = self.stand.lock().unwrap();
            (s.verbunden.len(), s.anfragen.len())
        };
        let mut url = format!("{n} verbunden");
        if a > 0 {
            url.push_str(&format!(", {a} möchte(n) sich koppeln – Schnittstelle"));
        }
        self.ui.status(ServerStatus { name: "Andere Rechner".into(), url, connected: a == 0 });
    }

    /// Alle bekannten Benches: verbunden, gekoppelt, wartend
    pub fn liste(&self) -> Vec<Instanz> {
        let s = self.stand.lock().unwrap();
        let mut out: Vec<Instanz> = Vec::new();
        for g in &s.gekoppelt {
            let l = s.verbunden.get(&g.id);
            out.push(Instanz {
                name: l.map(|l| l.name.clone()).unwrap_or_else(|| g.name.clone()),
                id: g.id.clone(),
                gekoppelt: true,
                verbunden: l.is_some(),
                version: l.map(|l| l.version.clone()).unwrap_or_default(),
                adresse: l.map(|l| l.adresse.clone()).unwrap_or_default(),
                seit: match l {
                    Some(l) => format!("verbunden seit {}", anzeige(&l.seit)),
                    None => format!("gekoppelt seit {}", anzeige(&g.seit)),
                },
                anfrage_code: None,
            });
        }
        for a in s.anfragen.iter().filter(|a| a.seit.elapsed() < ANFRAGE_WARTET) {
            out.push(Instanz {
                name: a.name.clone(),
                id: a.id.clone(),
                gekoppelt: false,
                verbunden: false,
                version: a.version.clone(),
                adresse: a.adresse.clone(),
                seit: format!("wartet seit {} s", a.seit.elapsed().as_secs()),
                anfrage_code: Some(a.code.clone()),
            });
        }
        out.sort_by(|a, b| (!a.verbunden, &a.name).cmp(&(!b.verbunden, &b.name)));
        out
    }

    /// Kopplungsanfrage beantworten (nur im Fenster – Franks Bestätigung)
    pub fn beantworten(&self, id: &str, annehmen: bool) {
        let mut s = self.stand.lock().unwrap();
        if let Some(i) = s.anfragen.iter().position(|a| a.id == id) {
            let mut a = s.anfragen.remove(i);
            if let Some(tx) = a.antwort.take() {
                let _ = tx.send(annehmen);
            }
        }
        drop(s);
        self.melden();
    }

    /// Einmalcode für einen Rechner ohne Bildschirm (10 Minuten gültig)
    pub fn code_erzeugen(&self) -> String {
        let code = zufall_ziffern(8);
        let mut s = self.stand.lock().unwrap();
        s.codes.retain(|(_, t)| t.elapsed() < CODE_GILT);
        s.codes.push((code.clone(), Instant::now()));
        code
    }

    /// Kopplung lösen (Name oder id); eine laufende Leitung wird getrennt
    pub fn entkoppeln(&self, wer: &str) -> Result<String, String> {
        let mut s = self.stand.lock().unwrap();
        let id = s
            .gekoppelt
            .iter()
            .find(|g| g.id == wer || g.name == wer)
            .map(|g| g.id.clone())
            .or_else(|| s.verbunden.iter().find(|(_, l)| l.name == wer).map(|(id, _)| id.clone()))
            .ok_or_else(|| format!("keine gekoppelte Bench „{wer}“"))?;
        s.gekoppelt.retain(|g| g.id != id);
        let gekoppelt = s.gekoppelt.clone();
        if let Some(l) = s.verbunden.remove(&id) {
            let _ = l.tx.send(Nachricht::Abgelehnt { text: "am Mac entkoppelt".into() });
        }
        drop(s);
        self.speichern(&gekoppelt);
        self.melden();
        Ok(id)
    }

    /// Eine Operation auf der Bench `name` ausführen (über ihre Leitung)
    pub async fn ruf(&self, name: &str, subject: &str, payload: Value, frist: Duration) -> Result<String, String> {
        let nr = self.zaehler.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        {
            let s = self.stand.lock().unwrap();
            let Some(l) = s.verbunden.values().find(|l| l.name == name) else {
                let verbunden: Vec<&str> = s.verbunden.values().map(|l| l.name.as_str()).collect();
                let getrennt: Vec<&str> = s.gekoppelt.iter().filter(|g| !s.verbunden.contains_key(&g.id)).map(|g| g.name.as_str()).collect();
                return Err(format!(
                    "Bench „{name}“ ist nicht verbunden – verbunden: {verbunden:?}, gekoppelt aber getrennt: {getrennt:?} (Ziele aus targets.json gehen direkt)"
                ));
            };
            l.offen.lock().unwrap().insert(nr, tx);
            if l.tx.send(Nachricht::Ruf { nr, subject: subject.to_string(), payload }).is_err() {
                return Err(format!("Leitung zu „{name}“ ist gerade abgerissen – nicht gesendet"));
            }
        }
        match tokio::time::timeout(frist, rx).await {
            Ok(Ok(text)) => Ok(text),
            Ok(Err(_)) => Err(format!(
                "Leitung zu „{name}“ abgerissen, bevor die Antwort kam – der Aufruf wurde gesendet und womöglich ausgeführt; vor dem Wiederholen prüfen"
            )),
            Err(_) => Err(format!(
                "keine Antwort von „{name}“ binnen {} s – der Aufruf läuft dort womöglich weiter; vor dem Wiederholen prüfen",
                frist.as_secs()
            )),
        }
    }
}

/// `GET /verbund` – eine andere Bench meldet sich
pub async fn leitung(
    State(z): State<Arc<Zentrale>>,
    ConnectInfo(adresse): ConnectInfo<std::net::SocketAddr>,
    ws: WebSocketUpgrade,
) -> Response {
    ws.on_upgrade(move |socket| async move { annehmen(z, socket, adresse.to_string()).await })
}

async fn senden(ws: &mut WebSocket, n: &Nachricht) -> bool {
    ws.send(WsMessage::Text(text(n).into())).await.is_ok()
}

async fn annehmen(z: Arc<Zentrale>, mut ws: WebSocket, adresse: String) {
    // 1. Hallo (binnen 15 s)
    let hallo = match tokio::time::timeout(Duration::from_secs(15), ws.next()).await {
        Ok(Some(Ok(WsMessage::Text(t)))) => serde_json::from_str::<Nachricht>(t.as_str()).ok(),
        _ => None,
    };
    let Some(Nachricht::Hallo { id, name, version, protokoll, code, geheimnis, kopplung }) = hallo else {
        let _ = senden(&mut ws, &Nachricht::Abgelehnt { text: "erst Hallo schicken".into() }).await;
        return;
    };
    let name = name.trim().to_string();
    if protokoll != PROTOKOLL || id.len() < 8 || name.is_empty() || name.len() > 60 {
        let _ = senden(&mut ws, &Nachricht::Abgelehnt { text: format!("Protokoll {PROTOKOLL} erwartet, Name 1–60 Zeichen") }).await;
        return;
    }

    // 2. Kopplung: Geheimnis, Einmalcode oder Bestätigung am Mac
    enum Weg {
        Bekannt,
        Neu,
        Fragen(oneshot::Receiver<bool>),
        Nein(String),
    }
    let weg = {
        let mut s = z.stand.lock().unwrap();
        let bekannt = s.gekoppelt.iter().find(|g| g.id == id).cloned();
        let name_vergeben = s.verbunden.iter().any(|(i, l)| *i != id && l.name == name)
            || s.gekoppelt.iter().any(|g| g.id != id && g.name == name && s.verbunden.contains_key(&g.id));
        if name_vergeben {
            Weg::Nein(format!("Name „{name}“ ist schon verbunden – anderen Instanznamen wählen"))
        } else if let (Some(g), Some(geh)) = (&bekannt, &geheimnis) {
            if gleich(&g.geheimnis_sha256, &sha256_hex(geh)) {
                Weg::Bekannt
            } else {
                Weg::Nein("Geheimnis passt nicht – am Mac entkoppeln und neu koppeln".into())
            }
        } else if let Some(k) = kopplung.as_deref().filter(|k| !k.is_empty()) {
            s.codes.retain(|(_, t)| t.elapsed() < CODE_GILT);
            match s.codes.iter().position(|(c, _)| gleich(c, k)) {
                Some(i) => {
                    s.codes.remove(i);
                    Weg::Neu
                }
                None => Weg::Nein("Kopplungscode unbekannt oder abgelaufen".into()),
            }
        } else {
            s.anfragen.retain(|a| a.seit.elapsed() < ANFRAGE_WARTET && a.id != id);
            if s.anfragen.len() >= ANFRAGEN_MAX {
                Weg::Nein("zu viele offene Kopplungsanfragen – später noch einmal".into())
            } else {
                let (tx, rx) = oneshot::channel();
                s.anfragen.push(Anfrage {
                    id: id.clone(),
                    name: name.clone(),
                    code: code.clone(),
                    version: version.clone(),
                    adresse: adresse.clone(),
                    seit: Instant::now(),
                    antwort: Some(tx),
                });
                Weg::Fragen(rx)
            }
        }
    };
    let neu = match weg {
        Weg::Bekannt => false,
        Weg::Neu => true,
        Weg::Nein(text) => {
            eprintln!("[bench] Verbund: {name} ({adresse}) abgelehnt: {text}");
            let _ = senden(&mut ws, &Nachricht::Abgelehnt { text }).await;
            return;
        }
        Weg::Fragen(rx) => {
            z.melden();
            eprintln!("[bench] Verbund: {name} ({adresse}) möchte sich koppeln, Code {code}");
            if !senden(&mut ws, &Nachricht::Warten { text: format!("am Mac bestätigen (Schnittstelle), Code {code}") }).await {
                z.beantworten(&id, false);
                return;
            }
            // warten, bis Frank entscheidet; bricht die Leitung vorher ab, verfällt die Anfrage
            let entscheidung = tokio::select! {
                r = tokio::time::timeout(ANFRAGE_WARTET, rx) => matches!(r, Ok(Ok(true))),
                _ = async { while let Some(Ok(m)) = ws.next().await { if matches!(m, WsMessage::Close(_)) { break } } } => false,
            };
            z.beantworten(&id, false); // falls noch offen (abgebrochen / abgelaufen)
            if !entscheidung {
                let _ = senden(&mut ws, &Nachricht::Abgelehnt { text: "am Mac nicht bestätigt".into() }).await;
                return;
            }
            true
        }
    };
    let geheimnis_neu = neu.then(|| zufall_hex(32));
    if let Some(geh) = &geheimnis_neu {
        let gekoppelt = {
            let mut s = z.stand.lock().unwrap();
            s.gekoppelt.retain(|g| g.id != id);
            s.gekoppelt.push(Gekoppelt { id: id.clone(), name: name.clone(), geheimnis_sha256: sha256_hex(geh), seit: jetzt_iso() });
            s.gekoppelt.clone()
        };
        z.speichern(&gekoppelt);
        eprintln!("[bench] Verbund: {name} gekoppelt");
    }
    if !senden(&mut ws, &Nachricht::Willkommen { geheimnis: geheimnis_neu }).await {
        return;
    }

    // 3. Leitung eintragen (eine ältere derselben Bench ersetzen) und betreiben
    let (tx, mut rx) = mpsc::unbounded_channel::<Nachricht>();
    let offen: Arc<Mutex<HashMap<u64, oneshot::Sender<String>>>> = Default::default();
    let nr = z.zaehler.fetch_add(1, Ordering::Relaxed);
    {
        let mut s = z.stand.lock().unwrap();
        if let Some(g) = s.gekoppelt.iter_mut().find(|g| g.id == id) {
            g.name = name.clone();
        }
        s.verbunden.insert(
            id.clone(),
            Leitung { nr, name: name.clone(), version, adresse: adresse.clone(), seit: jetzt_iso(), tx, offen: offen.clone() },
        );
    }
    eprintln!("[bench] Verbund: {name} verbunden ({adresse})");
    z.melden();

    let (mut schreiben, mut lesen) = ws.split();
    let schreiber = tokio::spawn(async move {
        let mut takt = tokio::time::interval(TAKT);
        takt.tick().await;
        loop {
            tokio::select! {
                n = rx.recv() => {
                    let Some(n) = n else { break };
                    let ende = matches!(n, Nachricht::Abgelehnt { .. });
                    if schreiben.send(WsMessage::Text(text(&n).into())).await.is_err() || ende {
                        break;
                    }
                }
                _ = takt.tick() => {
                    if schreiben.send(WsMessage::Ping(Vec::new().into())).await.is_err() {
                        break;
                    }
                }
            }
        }
        let _ = schreiben.close().await;
    });
    // ohne Lebenszeichen in 3 Takten gilt die Leitung als tot
    loop {
        match tokio::time::timeout(TAKT * 3, lesen.next()).await {
            Ok(Some(Ok(WsMessage::Text(t)))) => {
                if let Ok(Nachricht::Antwort { nr, text }) = serde_json::from_str::<Nachricht>(t.as_str()) {
                    if let Some(tx) = offen.lock().unwrap().remove(&nr) {
                        let _ = tx.send(text);
                    }
                }
            }
            Ok(Some(Ok(WsMessage::Close(_)))) | Ok(Some(Err(_))) | Ok(None) | Err(_) => break,
            Ok(Some(Ok(_))) => {} // Ping/Pong/Binär
        }
    }
    schreiber.abort();
    {
        let mut s = z.stand.lock().unwrap();
        if s.verbunden.get(&id).is_some_and(|l| l.nr == nr) {
            s.verbunden.remove(&id);
        }
    }
    // offene Aufrufe enden mit „abgerissen“ (Sender fallen weg)
    offen.lock().unwrap().clear();
    eprintln!("[bench] Verbund: {name} getrennt");
    z.melden();
}

// ─── Melden (andere Rechner) ────────────────────────────────────

/// Was eine Bench über ihre Leitung zur Zentrale weiß (verbindung.json im Datenordner)
#[derive(Default, Serialize, Deserialize)]
struct Gedaechtnis {
    id: String,
    #[serde(default)]
    geheimnis: Option<String>,
    /// für welche Zentrale das Geheimnis gilt
    #[serde(default)]
    url: String,
}

fn ws_url(url: &str) -> String {
    let u = url.trim().trim_end_matches('/');
    let u = if let Some(r) = u.strip_prefix("https://") {
        format!("wss://{r}")
    } else if let Some(r) = u.strip_prefix("http://") {
        format!("ws://{r}")
    } else if u.starts_with("ws://") || u.starts_with("wss://") {
        u.to_string()
    } else {
        format!("ws://{u}")
    };
    format!("{u}{PFAD}")
}

/// Bei der Zentrale `url` melden und Aufrufe von dort ausführen – für die Lebensdauer der Bench.
/// Bricht die Leitung ab, wird neu verbunden (1 s … 30 s).
pub async fn melden(
    url: String,
    name: String,
    kopplung: Option<String>,
    datei: PathBuf,
    api: Arc<crate::api::Api>,
    ui: UiSink,
) {
    let mut g: Gedaechtnis = std::fs::read(&datei).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    if g.id.len() < 8 {
        g.id = uuid::Uuid::new_v4().to_string();
    }
    if g.url != url {
        // andere Zentrale: das alte Geheimnis gilt dort nicht
        g.geheimnis = None;
        g.url = url.clone();
    }
    merken(&datei, &g);
    let code = zufall_ziffern(4);
    let mut kopplung = kopplung.filter(|k| !k.trim().is_empty());
    let status = |text: String, ok: bool| ui.status(ServerStatus { name: "Verbund".into(), url: text, connected: ok });
    let mut pause = Duration::from_secs(1);
    loop {
        let ziel = ws_url(&url);
        let r = einmal(&ziel, &url, &name, &code, &mut g, &mut kopplung, &datei, &api, &status).await;
        let warte = match r {
            Ende::Getrennt => {
                pause = Duration::from_secs(1);
                pause
            }
            Ende::Fehler(text) => {
                status(format!("{url}: {text} – neuer Versuch in {} s", pause.as_secs()), false);
                let p = pause;
                pause = (pause * 2).min(Duration::from_secs(30));
                p
            }
            Ende::Abgelehnt(text) => {
                status(format!("{url} lehnt ab: {text} – neuer Versuch in 60 s"), false);
                Duration::from_secs(60)
            }
        };
        tokio::time::sleep(warte).await;
    }
}

fn merken(datei: &PathBuf, g: &Gedaechtnis) {
    let text = serde_json::to_string_pretty(g).unwrap_or_default();
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    if let Err(e) = opts.open(datei).and_then(|mut f| std::io::Write::write_all(&mut f, text.as_bytes())) {
        eprintln!("[bench] {}: {e}", datei.display());
    }
}

enum Ende {
    /// war verbunden, Leitung weg
    Getrennt,
    Fehler(String),
    Abgelehnt(String),
}

#[allow(clippy::too_many_arguments)]
async fn einmal(
    ziel: &str,
    url_anzeige: &str,
    name: &str,
    code: &str,
    g: &mut Gedaechtnis,
    kopplung: &mut Option<String>,
    datei: &PathBuf,
    api: &Arc<crate::api::Api>,
    status: &impl Fn(String, bool),
) -> Ende {
    use tokio_tungstenite::tungstenite::Message;
    let (ws, _) = match tokio::time::timeout(Duration::from_secs(15), tokio_tungstenite::connect_async(ziel)).await {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => return Ende::Fehler(format!("nicht erreichbar ({e})")),
        Err(_) => return Ende::Fehler("keine Antwort beim Verbinden".into()),
    };
    let (mut schreiben, mut lesen) = ws.split();
    let hallo = Nachricht::Hallo {
        id: g.id.clone(),
        name: name.to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        protokoll: PROTOKOLL,
        code: code.to_string(),
        geheimnis: g.geheimnis.clone(),
        kopplung: kopplung.clone(),
    };
    if schreiben.send(Message::Text(text(&hallo).into())).await.is_err() {
        return Ende::Fehler("Hallo nicht gesendet".into());
    }
    // bis „willkommen“: warten auf Bestätigung am Mac (bis 10 Minuten)
    loop {
        let m = match tokio::time::timeout(ANFRAGE_WARTET + Duration::from_secs(30), lesen.next()).await {
            Ok(Some(Ok(Message::Text(t)))) => serde_json::from_str::<Nachricht>(t.as_str()).ok(),
            Ok(Some(Ok(_))) => continue,
            _ => return Ende::Fehler("Leitung beim Anmelden abgebrochen".into()),
        };
        match m {
            Some(Nachricht::Warten { text }) => {
                status(format!("wartet auf Kopplung: {text}"), false);
            }
            Some(Nachricht::Willkommen { geheimnis }) => {
                if let Some(geh) = geheimnis {
                    g.geheimnis = Some(geh);
                    merken(datei, g);
                    eprintln!("[bench] Verbund: gekoppelt");
                }
                *kopplung = None;
                break;
            }
            Some(Nachricht::Abgelehnt { text }) => {
                if text.contains("Geheimnis passt nicht") || text.contains("entkoppelt") {
                    // am Mac entkoppelt: beim nächsten Mal als neue Anfrage
                    g.geheimnis = None;
                    merken(datei, g);
                }
                return Ende::Abgelehnt(text);
            }
            _ => return Ende::Fehler("unerwartete Antwort beim Anmelden".into()),
        }
    }
    status(format!("verbunden mit {url_anzeige} als „{name}“"), true);

    // Aufrufe ausführen; Antworten und Lebenszeichen über einen Schreiber
    let (tx, mut rx) = mpsc::unbounded_channel::<Message>();
    let schreiber = tokio::spawn(async move {
        let mut takt = tokio::time::interval(TAKT);
        takt.tick().await;
        loop {
            tokio::select! {
                m = rx.recv() => {
                    let Some(m) = m else { break };
                    if schreiben.send(m).await.is_err() { break }
                }
                _ = takt.tick() => {
                    if schreiben.send(Message::Ping(Vec::new().into())).await.is_err() { break }
                }
            }
        }
    });
    let ende = loop {
        match tokio::time::timeout(TAKT * 3, lesen.next()).await {
            Ok(Some(Ok(Message::Text(t)))) => match serde_json::from_str::<Nachricht>(t.as_str()) {
                Ok(Nachricht::Ruf { nr, subject, payload }) => {
                    let (api, tx) = (api.clone(), tx.clone());
                    tokio::spawn(async move {
                        let text = match api.call(&subject, payload).await {
                            crate::dispatcher::Reply::Done { text } | crate::dispatcher::Reply::Unknown(text) => text,
                        };
                        let _ = tx.send(Message::Text(self::text(&Nachricht::Antwort { nr, text }).into()));
                    });
                }
                Ok(Nachricht::Abgelehnt { text }) => {
                    g.geheimnis = None;
                    merken(datei, g);
                    break Ende::Abgelehnt(text);
                }
                _ => {}
            },
            Ok(Some(Ok(Message::Close(_)))) | Ok(Some(Err(_))) | Ok(None) | Err(_) => break Ende::Getrennt,
            Ok(Some(Ok(_))) => {}
        }
    };
    schreiber.abort();
    if matches!(ende, Ende::Getrennt) {
        status(format!("Leitung zu {url_anzeige} getrennt – verbinde neu"), false);
    }
    ende
}

/// Antwort für bench.instanzen.* (Werkzeuge)
pub fn liste_json(z: &Zentrale) -> Value {
    json!({ "instanzen": z.liste() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adressen() {
        assert_eq!(ws_url("http://127.0.0.1:4320"), "ws://127.0.0.1:4320/verbund");
        assert_eq!(ws_url("https://mac.example/"), "wss://mac.example/verbund");
        assert_eq!(ws_url("192.168.8.214:4321"), "ws://192.168.8.214:4321/verbund");
    }

    #[test]
    fn nachrichten() {
        let t = text(&Nachricht::Ruf { nr: 7, subject: "bench.fs.stat".into(), payload: json!({"path": "/"}) });
        assert!(t.contains("\"art\":\"ruf\""), "{t}");
        let h: Nachricht = serde_json::from_str(r#"{"art":"hallo","id":"12345678","name":"x","version":"1","protokoll":1,"code":"1234"}"#).unwrap();
        assert!(matches!(h, Nachricht::Hallo { geheimnis: None, kopplung: None, .. }));
        assert_eq!(zufall_ziffern(8).len(), 8);
        assert!(gleich("ab", "ab") && !gleich("ab", "ac") && !gleich("ab", "abc"));
    }
}
