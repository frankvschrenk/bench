//! SCIM-Client gegen einen kleinen SCIM-Server im Test (axum, im Speicher): genau die Teile, die
//! ephemerline (src/scim.rs) auch kann – Filter eq/sw, POST/PUT/PATCH active/DELETE, 401 ohne Token.

use super::*;
use axum::extract::{Path as AxPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::get;
use axum::{Json, Router};

const TOKEN: &str = "ephscim_testtoken";

#[derive(Default)]
struct Server {
    users: Vec<Value>,
    next: u64,
    /// Methode + Pfad je Aufruf (ohne GET)
    log: Vec<String>,
}

type St = Arc<Mutex<Server>>;

fn erlaubt(h: &HeaderMap) -> bool {
    h.get("authorization").and_then(|v| v.to_str().ok()) == Some(&format!("Bearer {TOKEN}"))
}

fn fehler(s: StatusCode, d: &str) -> (StatusCode, Json<Value>) {
    (s, Json(json!({ "schemas": ["urn:ietf:params:scim:api:messages:2.0:Error"], "status": s.as_u16().to_string(), "detail": d })))
}

fn passt(u: &Value, filter: &str) -> bool {
    let mut it = filter.splitn(3, ' ');
    let (attr, op, wert) = (it.next().unwrap_or(""), it.next().unwrap_or(""), it.next().unwrap_or("").trim_matches('"'));
    let ist = u.get(attr).and_then(Value::as_str).unwrap_or("");
    match (attr, op) {
        ("userName", "eq") => ist.eq_ignore_ascii_case(wert),
        (_, "eq") => ist == wert,
        (_, "sw") => ist.starts_with(wert),
        _ => false,
    }
}

async fn liste(State(st): State<St>, h: HeaderMap, Query(q): Query<HashMap<String, String>>) -> (StatusCode, Json<Value>) {
    if !erlaubt(&h) {
        return fehler(StatusCode::UNAUTHORIZED, "Token fehlt");
    }
    let s = st.lock().unwrap();
    let alle: Vec<Value> = s.users.iter().filter(|u| q.get("filter").is_none_or(|f| passt(u, f))).cloned().collect();
    let start = q.get("startIndex").and_then(|v| v.parse::<usize>().ok()).unwrap_or(1).max(1);
    let count = q.get("count").and_then(|v| v.parse::<usize>().ok()).unwrap_or(100);
    let seite: Vec<Value> = alle.iter().skip(start - 1).take(count).cloned().collect();
    (StatusCode::OK, Json(json!({ "totalResults": alle.len(), "startIndex": start, "itemsPerPage": seite.len(), "Resources": seite })))
}

async fn anlegen(State(st): State<St>, h: HeaderMap, body: String) -> (StatusCode, Json<Value>) {
    if !erlaubt(&h) {
        return fehler(StatusCode::UNAUTHORIZED, "Token fehlt");
    }
    let mut v: Value = serde_json::from_str(&body).unwrap();
    let mut s = st.lock().unwrap();
    s.log.push(format!("POST {}", v["userName"].as_str().unwrap()));
    if s.users.iter().any(|u| u["userName"].as_str().unwrap().eq_ignore_ascii_case(v["userName"].as_str().unwrap())) {
        return fehler(StatusCode::CONFLICT, "gibt es schon");
    }
    s.next += 1;
    v["id"] = json!(s.next.to_string());
    s.users.push(v.clone());
    (StatusCode::CREATED, Json(v))
}

async fn einer(State(st): State<St>, h: HeaderMap, m: axum::http::Method, AxPath(id): AxPath<String>, body: String) -> (StatusCode, Json<Value>) {
    if !erlaubt(&h) {
        return fehler(StatusCode::UNAUTHORIZED, "Token fehlt");
    }
    let mut s = st.lock().unwrap();
    let Some(i) = s.users.iter().position(|u| u["id"] == json!(id)) else { return fehler(StatusCode::NOT_FOUND, "unbekannt") };
    let name = s.users[i]["userName"].as_str().unwrap().to_string();
    match m.as_str() {
        "GET" => (StatusCode::OK, Json(s.users[i].clone())),
        "PUT" => {
            let mut v: Value = serde_json::from_str(&body).unwrap();
            v["id"] = json!(id);
            s.log.push(format!("PUT {name}->{}", v["userName"].as_str().unwrap()));
            s.users[i] = v.clone();
            (StatusCode::OK, Json(v))
        }
        "PATCH" => {
            let v: Value = serde_json::from_str(&body).unwrap();
            let op = &v["Operations"][0];
            assert_eq!(op["path"], "active");
            s.users[i]["active"] = op["value"].clone();
            s.log.push(format!("PATCH {name} active={}", op["value"]));
            (StatusCode::OK, Json(s.users[i].clone()))
        }
        "DELETE" => {
            s.users.remove(i);
            s.log.push(format!("DELETE {name}"));
            (StatusCode::NO_CONTENT, Json(Value::Null))
        }
        _ => fehler(StatusCode::METHOD_NOT_ALLOWED, ""),
    }
}

async fn spc(h: HeaderMap) -> (StatusCode, Json<Value>) {
    if !erlaubt(&h) {
        return fehler(StatusCode::UNAUTHORIZED, "Token fehlt");
    }
    (StatusCode::OK, Json(json!({ "patch": { "supported": true } })))
}

/// Server starten; Basis-URL …/scim/v2
async fn server() -> (String, St) {
    let st: St = Arc::new(Mutex::new(Server::default()));
    let app = Router::new()
        .route("/scim/v2/ServiceProviderConfig", get(spc))
        .route("/scim/v2/Users", get(liste).post(anlegen))
        .route("/scim/v2/Users/{id}", get(einer).put(einer).patch(einer).delete(einer))
        .with_state(st.clone());
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    (format!("http://{addr}/scim/v2"), st)
}

fn u(id: i32, email: &str, name: &str, active: bool) -> IamUser {
    IamUser { id, email: email.into(), username: name.into(), groups: vec![], active }
}

fn log(st: &St) -> Vec<String> {
    std::mem::take(&mut st.lock().unwrap().log)
}

#[tokio::test]
async fn abgleich_wie_entra() {
    let (url, st) = server().await;
    let z = Ziel { name: "t".into(), url, token: TOKEN.into() };
    let http = reqwest::Client::new();
    // eine Person, die nicht von hier stammt (ohne externalId), bleibt unberührt
    st.lock().unwrap().users.push(json!({ "id": "fremd", "userName": "fremd@firma.de", "active": true }));

    let mut leute = vec![u(1, "anna@web.de", "Anna Berg", true), u(2, "bernd@web.de", "bernd@web.de", true)];
    let b = abgleichen(&http, &z, &leute).await.unwrap();
    assert_eq!((b.benutzer, b.angelegt, b.geaendert, b.geloescht), (2, 2, 0, 0));
    assert_eq!(log(&st), vec!["POST anna@web.de", "POST bernd@web.de"]);
    let anna = st.lock().unwrap().users.iter().find(|x| x["userName"] == "anna@web.de").cloned().unwrap();
    assert_eq!(anna["externalId"], "bench:1");
    assert_eq!(anna["name"]["givenName"], "Anna");
    assert_eq!(anna["name"]["familyName"], "Berg");
    assert_eq!(anna["emails"][0]["value"], "anna@web.de");

    // nichts geändert: nur Abfragen
    let b = abgleichen(&http, &z, &leute).await.unwrap();
    assert_eq!(b.unveraendert, 2);
    assert!(log(&st).is_empty());

    // sperren: PATCH active=false (wie Entra), entsperren wieder
    leute[1].active = false;
    let b = abgleichen(&http, &z, &leute).await.unwrap();
    assert_eq!((b.gesperrt, b.geaendert), (1, 0));
    assert_eq!(log(&st), vec!["PATCH bernd@web.de active=false"]);
    leute[1].active = true;
    let b = abgleichen(&http, &z, &leute).await.unwrap();
    assert_eq!(b.entsperrt, 1);
    log(&st);

    // E-Mail geändert: dieselbe Person (externalId), umbenannt per PUT – keine neue
    leute[0].email = "anna.berg@web.de".into();
    let b = abgleichen(&http, &z, &leute).await.unwrap();
    assert_eq!((b.angelegt, b.geaendert, b.geloescht), (0, 1, 0));
    assert_eq!(log(&st), vec!["PUT anna@web.de->anna.berg@web.de"]);

    // gelöscht: DELETE, die fremde Person bleibt
    leute.remove(1);
    let b = abgleichen(&http, &z, &leute).await.unwrap();
    assert_eq!(b.geloescht, 1);
    assert_eq!(log(&st), vec!["DELETE bernd@web.de"]);
    let namen: Vec<String> = st.lock().unwrap().users.iter().map(|x| x["userName"].as_str().unwrap().to_string()).collect();
    assert_eq!(namen, vec!["fremd@firma.de", "anna.berg@web.de"]);

    // leere Benutzerliste: nichts tun
    assert!(abgleichen(&http, &z, &[]).await.is_err());
    assert_eq!(st.lock().unwrap().users.len(), 2);
}

#[tokio::test]
async fn fehler_je_ziel_ohne_token_im_text() {
    let (url, _st) = server().await;
    let http = reqwest::Client::new();
    let falsch = Ziel { name: "t".into(), url: url.clone(), token: "ephscim_GEHEIM_falsch".into() };
    let e = abgleichen(&http, &falsch, &[u(1, "a@web.de", "A", true)]).await.unwrap_err();
    assert!(e.contains("HTTP 401") && e.contains("Token falsch"), "{e}");
    assert!(!e.contains("GEHEIM"));
    let weg = Ziel { name: "t".into(), url: "http://127.0.0.1:9/scim/v2".into(), token: "ephscim_GEHEIM".into() };
    let e = abgleichen(&http, &weg, &[u(1, "a@web.de", "A", true)]).await.unwrap_err();
    assert!(e.contains("nicht erreichbar"), "{e}");
    assert!(!e.contains("GEHEIM"));
}

#[tokio::test]
async fn ziele_datei_liste_test_und_rueckschlag() {
    let (url, _st) = server().await;
    let dir = std::env::temp_dir().join(format!("bench-scim-{}", std::process::id()));
    let pfad = dir.join("scim-ziele.json");
    let _ = std::fs::remove_dir_all(&dir);
    let l = Lieferung::laden(pfad.clone());
    assert!(l.setzen("demo", &url, None).is_err(), "neues Ziel braucht ein Token");
    assert!(l.setzen("a b", &url, Some(TOKEN)).is_err(), "Name ohne Leerzeichen");
    assert!(l.setzen("demo", "ftp://x", Some(TOKEN)).is_err());
    assert_eq!(l.setzen("demo", &format!("{url}/"), Some(TOKEN)).unwrap(), "angelegt");
    // Token nur in der Datei (600), nie in der Liste
    let liste = serde_json::to_string(&l.liste()).unwrap();
    assert!(!liste.contains(TOKEN) && liste.contains("\"token_gesetzt\":true"), "{liste}");
    assert!(liste.contains(&format!("\"url\":\"{url}\"")), "ohne / am Ende");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&pfad).unwrap().permissions().mode() & 0o777, 0o600);
    }
    // URL ändern ohne Token: Token bleibt
    assert_eq!(l.setzen("demo", &url, None).unwrap(), "geändert");
    let wieder = Lieferung::laden(pfad.clone());
    assert_eq!(wieder.ziel("demo").unwrap().token, TOKEN);
    assert!(wieder.testen("demo").await.unwrap().contains("Token gilt"));
    assert!(wieder.testen("gibtsnicht").await.is_err());
    wieder.entfernen("demo").unwrap();
    assert!(wieder.entfernen("demo").is_err());
    assert!(Lieferung::laden(pfad).liste().is_empty());
    let _ = std::fs::remove_dir_all(&dir);

    assert_eq!(rueckschlag(1), Duration::from_secs(30));
    assert_eq!(rueckschlag(2), Duration::from_secs(60));
    assert_eq!(rueckschlag(3), Duration::from_secs(120));
    assert_eq!(rueckschlag(30), RUECKSCHLAG_MAX);
}

#[test]
fn soll_aus_dem_benutzer() {
    let s = Soll::von(&u(7, " katrin@web.de ", "Katrin von Morgenroth", false));
    assert_eq!((s.user_name.as_str(), s.external_id.as_str()), ("katrin@web.de", "bench:7"));
    assert_eq!((s.given.as_str(), s.family.as_str()), ("Katrin von", "Morgenroth"));
    assert!(!s.active);
    let s = Soll::von(&u(8, "leon@web.de", "", true));
    assert_eq!(s.display_name, "leon@web.de");
    assert!(s.ressource().get("name").is_none());
    assert_eq!(s.vergleich(&s.ressource()), (false, false));
    let mut ist = s.ressource();
    ist["active"] = json!(false);
    assert_eq!(s.vergleich(&ist), (false, true));
    ist["displayName"] = json!("Leon");
    assert_eq!(s.vergleich(&ist), (true, true));
}
