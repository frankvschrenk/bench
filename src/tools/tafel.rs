//! Wer macht was (bench.tafel.*): eine Anwesenheitstafel für parallel arbeitende Agenten.
//!
//! Drei Quellen (Denkpapier docs/DENKPAPIER-wer-macht-was.md, Frank 20.12.2026):
//! 1. **Meldung** – `bench.tafel.melden {ordner, was}`: ein Agent sagt, in welchem Worktree er
//!    woran arbeitet.
//! 2. **Aufrufe** – jeder bench-Aufruf mit einem Pfad in einem gemeldeten Worktree hält die
//!    Meldung frisch; Schreibzugriffe (fs.write/edit/…, patch) werden je Datei vermerkt, auch in
//!    Ordnern ohne Meldung. Agenten müssen dafür nichts tun – Claude Desktop teilt sich einen
//!    bench-mcp-Prozess über alle Chats, eine Sitzungskennung gibt es deshalb nicht; der Ordner
//!    ist die Kennung (Regel: ein Worktree je Agent).
//! 3. **Git** – alle Worktrees des Repos mit Zweig und nicht committeten Dateien. Das sieht auch
//!    Agenten, die ohne Bench arbeiten.
//!
//! Keine Sperren: Wer in eine Datei schreibt, die gerade woanders geändert wird, bekommt in der
//! Antwort `tafel_hinweis`. Die Tafel lebt im Speicher der Bench (Sicherung `tafel.json` im
//! Datenordner), nicht in oosmem: nach zwei Stunden ohne Aufruf ist eine Meldung nicht mehr wahr.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::ctx::Ctx;
use crate::error::ToolError;

/// Ohne Aufruf in ihrem Ordner fällt eine Meldung nach dieser Zeit von der Tafel. Großzügig, weil
/// Agenten oft länger an anderem sitzen (Doku, Prüfläufe); was uncommittet ist, zeigt Git ohnehin.
const ABLAUF_MIN_STANDARD: i64 = 120;

fn ablauf_s() -> i64 {
    std::env::var("BENCH_TAFEL_ABLAUF_MIN")
        .ok()
        .and_then(|v| v.parse::<i64>().ok())
        .filter(|m| *m > 0)
        .unwrap_or(ABLAUF_MIN_STANDARD)
        * 60
}

fn jetzt() -> i64 {
    chrono::Utc::now().timestamp()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Meldung {
    name: String,
    /// Wurzel des Worktrees
    ordner: String,
    /// Haupt-Repo (bei einem Worktree das Repo, zu dem er gehört)
    repo: String,
    was: String,
    #[serde(default)]
    bereiche: Vec<String>,
    #[serde(default)]
    task_id: Option<i64>,
    seit: i64,
    zuletzt: i64,
    /// geänderte Dateien (relativ zum Ordner) → Zeitpunkt
    #[serde(default)]
    dateien: BTreeMap<String, i64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Ohne {
    repo: String,
    zuletzt: i64,
    dateien: BTreeMap<String, i64>,
}

#[derive(Default, Serialize, Deserialize)]
struct Stand {
    meldungen: Vec<Meldung>,
    /// Ordner, in die geschrieben wurde, ohne dass dort jemand gemeldet ist
    #[serde(default)]
    ohne_meldung: BTreeMap<String, Ohne>,
}

struct Tafel {
    datei: Option<PathBuf>,
    stand: Mutex<Stand>,
}

static TAFEL: OnceLock<Tafel> = OnceLock::new();

/// Beim Start: Tafel aus `tafel.json` im Datenordner laden.
pub fn init(datei: PathBuf) {
    let stand = std::fs::read(&datei).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let _ = TAFEL.set(Tafel { datei: Some(datei), stand: Mutex::new(stand) });
}

fn tafel() -> &'static Tafel {
    TAFEL.get_or_init(|| Tafel { datei: None, stand: Mutex::new(Stand::default()) })
}

// ─── Operationen ──────────────────────────────────────────────

#[derive(Deserialize)]
struct MeldenArgs {
    ordner: String,
    was: String,
    name: Option<String>,
    #[serde(default)]
    bereiche: Vec<String>,
    task_id: Option<i64>,
}

#[derive(Deserialize)]
struct NameArgs {
    name: String,
}

#[derive(Deserialize)]
struct ZeigenArgs {
    repo: Option<String>,
}

pub async fn handle(op: &str, args: Value, ctx: &Ctx) -> Option<Result<Value, ToolError>> {
    let roots = ctx.roots.clone();
    let op = op.to_string();
    let r = tokio::task::spawn_blocking(move || -> Option<Result<Value, ToolError>> {
        Some(match op.as_str() {
            "melden" => (|| {
                let a: MeldenArgs = serde_json::from_value(args)?;
                let pfad = roots.resolve(&tilde(&a.ordner))?;
                if !pfad.is_dir() {
                    return Err(ToolError::Msg(format!("ordner ist kein Ordner: {}", a.ordner)));
                }
                if a.was.trim().is_empty() {
                    return Err(ToolError::Msg("was: ein Satz, woran du arbeitest".into()));
                }
                Ok(tafel().melden(&pfad, a.was.trim(), a.name.as_deref(), a.bereiche, a.task_id))
            })(),
            "abmelden" => (|| {
                let a: NameArgs = serde_json::from_value(args)?;
                let weg = tafel().abmelden(a.name.trim());
                Ok(json!({ "name": a.name, "status": if weg { "abgemeldet" } else { "nicht gemeldet" } }))
            })(),
            "zeigen" => (|| {
                let a: ZeigenArgs = serde_json::from_value(args)?;
                Ok(match a.repo.filter(|r| !r.trim().is_empty()) {
                    Some(r) => tafel().uebersicht(&repo_von(&r)),
                    None => {
                        let repos: Vec<Value> = tafel().repos().iter().map(|r| tafel().uebersicht(r)).collect();
                        json!({ "repos": repos, "ablauf_min": ablauf_s() / 60 })
                    }
                })
            })(),
            _ => return None,
        })
    })
    .await;
    match r {
        Ok(outcome) => outcome,
        Err(join) => Some(Err(ToolError::Msg(format!("tafel task failed: {join}")))),
    }
}

/// Für context.brief: wer gerade in diesem Repo arbeitet. `repo` ist schon normalisiert (Haupt-Repo).
pub async fn fuer_brief(repo: &str) -> Value {
    if !repo.contains('/') {
        return Value::Null;
    }
    let repo = repo.to_string();
    tokio::task::spawn_blocking(move || tafel().uebersicht(&repo)).await.unwrap_or(Value::Null)
}

/// Nach jedem erfolgreichen Aufruf (dispatcher): Meldungen frisch halten, Schreibzugriffe
/// vermerken und – wenn die Datei gerade woanders geändert wird – `tafel_hinweis` anhängen.
pub async fn nach_aufruf(subject: &str, args: &Value, value: Value) -> Value {
    if subject.starts_with("bench.tafel.") || subject.starts_with("bench.context.") {
        return value;
    }
    let beruehrt = pfade(args);
    if beruehrt.is_empty() {
        return value;
    }
    let geschrieben = geschriebene_dateien(subject, args);
    let mut fallback = value.clone();
    match tokio::task::spawn_blocking(move || {
        let t = tafel();
        t.beruehrt(&beruehrt);
        let mut value = value;
        if !geschrieben.is_empty() {
            let hinweise = t.geschrieben(&geschrieben);
            if !hinweise.is_empty() {
                if let Some(o) = value.as_object_mut() {
                    o.insert("tafel_hinweis".into(), json!(hinweise));
                }
            }
        }
        value
    })
    .await
    {
        Ok(v) => v,
        Err(_) => std::mem::take(&mut fallback),
    }
}

// ─── Die Tafel ────────────────────────────────────────────────

impl Tafel {
    #[cfg(test)]
    fn leer() -> Self {
        Tafel { datei: None, stand: Mutex::new(Stand::default()) }
    }

    fn mit<R>(&self, speichern: bool, f: impl FnOnce(&mut Stand) -> R) -> R {
        let mut st = self.stand.lock().unwrap_or_else(|e| e.into_inner());
        aufraeumen(&mut st, jetzt());
        let r = f(&mut st);
        if speichern {
            if let (Some(d), Ok(b)) = (&self.datei, serde_json::to_vec_pretty(&*st)) {
                let _ = std::fs::write(d, b);
            }
        }
        r
    }

    fn melden(&self, ordner: &Path, was: &str, name: Option<&str>, bereiche: Vec<String>, task_id: Option<i64>) -> Value {
        let wurzel = wurzel(ordner).unwrap_or_else(|| ordner.to_path_buf());
        let ordner_s = pfad_text(&wurzel);
        let repo = haupt_repo(&wurzel);
        let jetzt = jetzt();
        let wunsch = name.map(saeubern).filter(|n| !n.is_empty());
        let bereiche: Vec<String> = bereiche.into_iter().map(|b| b.trim().to_string()).filter(|b| !b.is_empty()).collect();
        let (name, mut hinweise) = self.mit(true, |st| {
            let name = wunsch.unwrap_or_else(|| freier_name(st, &letzte(&ordner_s)));
            let vorher = st.ohne_meldung.remove(&ordner_s).map(|o| o.dateien).unwrap_or_default();
            match st.meldungen.iter_mut().find(|m| m.name == name) {
                Some(m) => {
                    if m.ordner != ordner_s {
                        m.dateien.clear();
                        m.seit = jetzt;
                    }
                    m.ordner = ordner_s.clone();
                    m.repo = repo.clone();
                    m.was = was.to_string();
                    m.bereiche = bereiche.clone();
                    m.task_id = task_id;
                    m.zuletzt = jetzt;
                    m.dateien.extend(vorher);
                }
                None => st.meldungen.push(Meldung {
                    name: name.clone(),
                    ordner: ordner_s.clone(),
                    repo: repo.clone(),
                    was: was.to_string(),
                    bereiche: bereiche.clone(),
                    task_id,
                    seit: jetzt,
                    zuletzt: jetzt,
                    dateien: vorher,
                }),
            }
            let mut hinweise = Vec::new();
            let gleich: Vec<&str> =
                st.meldungen.iter().filter(|m| m.ordner == ordner_s && m.name != name).map(|m| m.name.as_str()).collect();
            if !gleich.is_empty() {
                hinweise.push(format!(
                    "In {ordner_s} ist auch gemeldet: {} – zwei Agenten im selben Worktree ändern dieselben Dateien und \
                     denselben Zweig. Besser ein eigener Worktree: git -C {repo} worktree add <pfad> -b <zweig>. \
                     Warst du das selbst vor dem Zusammenfassen, melde dich mit dem alten Namen und melde den neuen ab.",
                    gleich.join(", ")
                ));
            }
            for m in st.meldungen.iter().filter(|m| m.repo == repo && m.name != name) {
                let treffer: Vec<String> = bereiche
                    .iter()
                    .flat_map(|b| m.bereiche.iter().filter(move |b2| bereiche_ueberlappen(b, b2)).map(move |b2| format!("{b} ↔ {b2}")))
                    .collect();
                if !treffer.is_empty() {
                    hinweise.push(format!("Bereiche überschneiden sich mit {} ({}): {}", m.name, m.was, treffer.join(", ")));
                }
            }
            (name, hinweise)
        });
        let uebersicht = self.uebersicht(&repo);
        hinweise.extend(git_fremd_geaendert_hinweis(&repo, &ordner_s));
        json!({
            "name": name,
            "ordner": ordner_s,
            "repo": repo,
            "zweig": zweig(&wurzel),
            "ablauf_min": ablauf_s() / 60,
            "tafel_hinweis": hinweise,
            "gerade_aktiv": uebersicht,
            "hinweis": format!(
                "Gemeldet als „{name}“. Jeder bench-Aufruf mit einem Pfad in {ordner_s} hält die Meldung frisch; nach {} min \
                 ohne Aufruf fällt sie weg. Nach dem Zusammenfassen mit demselben Namen erneut melden; am Ende \
                 bench.tafel.abmelden {{name: \"{name}\"}}.",
                ablauf_s() / 60
            ),
        })
    }

    fn abmelden(&self, name: &str) -> bool {
        self.mit(true, |st| {
            let vorher = st.meldungen.len();
            st.meldungen.retain(|m| m.name != name);
            st.meldungen.len() != vorher
        })
    }

    /// Ein Aufruf hat diese Pfade benutzt: Meldungen in ihren Ordnern sind noch da.
    fn beruehrt(&self, pfade: &[PathBuf]) {
        let ordner: Vec<String> = pfade.iter().filter_map(|p| wurzel(p)).map(|w| pfad_text(&w)).collect();
        if ordner.is_empty() {
            return;
        }
        let jetzt = jetzt();
        self.mit(false, |st| {
            for m in st.meldungen.iter_mut().filter(|m| ordner.contains(&m.ordner)) {
                m.zuletzt = jetzt;
            }
        });
    }

    /// Diese Dateien wurden gerade geschrieben: vermerken, und Hinweise, wenn sie woanders auch
    /// geändert werden (andere Meldung, anderer Ordner ohne Meldung, anderer Worktree uncommittet).
    fn geschrieben(&self, dateien: &[PathBuf]) -> Vec<String> {
        let jetzt = jetzt();
        let mut hinweise: Vec<String> = Vec::new();
        for datei in dateien {
            let Some(w) = wurzel(datei) else { continue };
            let ordner = pfad_text(&w);
            let Ok(rel) = datei.strip_prefix(&w) else { continue };
            let rel = pfad_text(rel);
            if rel.is_empty() || rel.starts_with(".git/") {
                continue;
            }
            let repo = haupt_repo(&w);
            let mut neu = self.mit(true, |st| {
                let mut h = Vec::new();
                for m in st.meldungen.iter().filter(|m| m.repo == repo && m.ordner != ordner) {
                    if let Some(t) = m.dateien.get(&rel) {
                        h.push(format!("{rel} ändert auch {} in {} ({}, zuletzt {})", m.name, m.ordner, m.was, uhrzeit(*t)));
                    } else if m.bereiche.iter().any(|b| im_bereich(b, &rel)) {
                        h.push(format!("{rel} liegt im Bereich von {} ({}, {})", m.name, m.was, m.ordner));
                    }
                }
                for (o, x) in st.ohne_meldung.iter().filter(|(o, x)| x.repo == repo && **o != ordner) {
                    if let Some(t) = x.dateien.get(&rel) {
                        h.push(format!("{rel} wurde auch in {o} geändert (ohne Meldung, {})", uhrzeit(*t)));
                    }
                }
                let gemeldet: Vec<&mut Meldung> = st.meldungen.iter_mut().filter(|m| m.ordner == ordner).collect();
                if gemeldet.is_empty() {
                    let o = st.ohne_meldung.entry(ordner.clone()).or_default();
                    o.repo = repo.clone();
                    o.zuletzt = jetzt;
                    o.dateien.insert(rel.clone(), jetzt);
                } else {
                    for m in gemeldet {
                        m.zuletzt = jetzt;
                        m.dateien.insert(rel.clone(), jetzt);
                    }
                }
                h
            });
            for (anderer, zw) in worktrees(&repo) {
                if pfad_text(&anderer) == ordner {
                    continue;
                }
                if git_text(&anderer, &["status", "--porcelain", "--", &rel]).is_some_and(|s| !s.trim().is_empty()) {
                    neu.push(format!("{rel} ist in {} (Zweig {zw}) uncommittet geändert", pfad_text(&anderer)));
                }
            }
            hinweise.append(&mut neu);
        }
        hinweise.dedup();
        hinweise
    }

    fn repos(&self) -> Vec<String> {
        self.mit(false, |st| {
            let mut r: Vec<String> = st.meldungen.iter().map(|m| m.repo.clone()).chain(st.ohne_meldung.values().map(|o| o.repo.clone())).collect();
            r.sort();
            r.dedup();
            r
        })
    }

    /// Wer gerade in `repo` arbeitet: Meldungen, Schreiben ohne Meldung, Worktrees laut Git.
    fn uebersicht(&self, repo: &str) -> Value {
        let jetzt = jetzt();
        let (meldungen, ohne) = self.mit(false, |st| {
            (
                st.meldungen.iter().filter(|m| m.repo == repo).cloned().collect::<Vec<_>>(),
                st.ohne_meldung.iter().filter(|(_, o)| o.repo == repo).map(|(k, o)| (k.clone(), o.clone())).collect::<Vec<_>>(),
            )
        });
        let agenten: Vec<Value> = meldungen
            .iter()
            .map(|m| {
                json!({
                    "name": m.name,
                    "was": m.was,
                    "ordner": m.ordner,
                    "zweig": zweig(Path::new(&m.ordner)),
                    "bereiche": m.bereiche,
                    "task_id": m.task_id,
                    "seit": uhrzeit(m.seit),
                    "zuletzt_vor_min": (jetzt - m.zuletzt) / 60,
                    "geaenderte_dateien": neueste(&m.dateien, 15),
                })
            })
            .collect();
        let ohne_meldung: Vec<Value> = ohne
            .iter()
            .map(|(o, x)| json!({ "ordner": o, "zuletzt_vor_min": (jetzt - x.zuletzt) / 60, "geaenderte_dateien": neueste(&x.dateien, 15) }))
            .collect();
        let mut baeume = Vec::new();
        for (w, zw) in worktrees(repo) {
            let w_s = pfad_text(&w);
            let offen: Vec<String> = git_text(&w, &["status", "--porcelain"])
                .unwrap_or_default()
                .lines()
                .filter_map(|l| l.get(3..))
                .map(str::to_string)
                .collect();
            let nicht_in_main = if zw == "main" || zw == "master" || zw.is_empty() {
                None
            } else {
                ["main", "master"]
                    .iter()
                    .find_map(|b| git_text(&w, &["rev-list", "--count", &format!("{b}..HEAD")]))
                    .and_then(|s| s.trim().parse::<u64>().ok())
            };
            let gemeldet: Vec<&str> = meldungen.iter().filter(|m| m.ordner == w_s).map(|m| m.name.as_str()).collect();
            baeume.push(json!({
                "ordner": w_s,
                "zweig": zw,
                "gemeldet": gemeldet,
                "uncommittet_anzahl": offen.len(),
                "uncommittet": offen.iter().take(20).collect::<Vec<_>>(),
                "commits_nicht_in_main": nicht_in_main,
            }));
        }
        json!({
            "repo": repo,
            "agenten": agenten,
            "ohne_meldung": ohne_meldung,
            "worktrees": baeume,
        })
    }
}

fn aufraeumen(st: &mut Stand, jetzt: i64) {
    let grenze = jetzt - ablauf_s();
    st.meldungen.retain(|m| m.zuletzt >= grenze);
    st.ohne_meldung.retain(|_, o| o.zuletzt >= grenze);
    for o in st.ohne_meldung.values_mut() {
        o.dateien.retain(|_, t| *t >= grenze);
    }
}

/// Hinweis bei der Meldung: in anderen Worktrees desselben Repos ist etwas uncommittet.
fn git_fremd_geaendert_hinweis(repo: &str, ordner: &str) -> Vec<String> {
    let mut h = Vec::new();
    for (w, zw) in worktrees(repo) {
        if pfad_text(&w) == ordner {
            continue;
        }
        let n = git_text(&w, &["status", "--porcelain"]).map(|s| s.lines().count()).unwrap_or(0);
        if n > 0 {
            h.push(format!("{} (Zweig {zw}) hat {n} uncommittete Datei(en) – siehe gerade_aktiv.worktrees", pfad_text(&w)));
        }
    }
    h
}

// ─── Pfade ────────────────────────────────────────────────────

fn tilde(p: &str) -> String {
    match p.trim().strip_prefix("~/") {
        Some(rest) => format!("{}/{rest}", crate::home_dir()),
        None => p.trim().to_string(),
    }
}

fn repo_von(r: &str) -> String {
    crate::tools::handbook::normalize_repo(r)
}

fn pfad_text(p: &Path) -> String {
    p.to_string_lossy().trim_end_matches('/').to_string()
}

fn letzte(p: &str) -> String {
    p.rsplit('/').next().unwrap_or(p).to_string()
}

/// Wurzel des git-Worktrees, in dem `pfad` liegt (Ordner mit `.git`-Ordner oder -Datei). Der
/// Pfad selbst muss nicht existieren (fs.write legt Dateien neu an).
fn wurzel(pfad: &Path) -> Option<PathBuf> {
    let home = PathBuf::from(crate::home_dir());
    let mut p = Some(pfad);
    while let Some(d) = p {
        if d == home || d.parent().is_none() {
            return None;
        }
        if d.join(".git").exists() {
            return Some(echt(d));
        }
        p = d.parent();
    }
    None
}

fn haupt_repo(wurzel: &Path) -> String {
    let s = pfad_text(wurzel);
    match crate::tools::handbook::main_repo_of_worktree(&s) {
        Some(h) => pfad_text(&echt(Path::new(&h))),
        None => s,
    }
}

/// Ohne Umwege über Symlinks (macOS: /var → /private/var), damit Ordner aus Aufrufen und aus
/// `git worktree list` gleich aussehen.
fn echt(p: &Path) -> PathBuf {
    p.canonicalize().unwrap_or_else(|_| p.to_path_buf())
}

/// Absolute Pfade aus den Argumenten eines Aufrufs (relative wie git.commit paths zählen nicht).
fn pfade(args: &Value) -> Vec<PathBuf> {
    let mut v: Vec<String> = Vec::new();
    for k in ["path", "cwd", "src", "dst", "repo"] {
        if let Some(s) = args.get(k).and_then(Value::as_str) {
            v.push(s.to_string());
        }
    }
    for k in ["edits", "paths"] {
        if let Some(a) = args.get(k).and_then(Value::as_array) {
            for x in a {
                if let Some(s) = x.as_str().or_else(|| x.get("path").and_then(Value::as_str)) {
                    v.push(s.to_string());
                }
            }
        }
    }
    v.into_iter().map(|s| tilde(&s)).filter(|s| s.starts_with('/')).map(PathBuf::from).collect()
}

/// Dateien, die ein Aufruf schreibt (nach Erfolg). exec und git.commit zählen nicht – was exec
/// ändert, sieht die Tafel über `git status` der Worktrees.
fn geschriebene_dateien(subject: &str, args: &Value) -> Vec<PathBuf> {
    let s = |k: &str| args.get(k).and_then(Value::as_str).map(|p| tilde(p));
    if args.get("dry_run").and_then(Value::as_bool) == Some(true) || args.get("check").and_then(Value::as_bool) == Some(true) {
        return Vec::new();
    }
    let mut v: Vec<String> = match subject {
        "bench.fs.write" | "bench.fs.append" | "bench.fs.edit" | "bench.fs.remove" => s("path").into_iter().collect(),
        "bench.fs.move" => s("src").into_iter().chain(s("dst")).collect(),
        "bench.fs.copy" => s("dst").into_iter().collect(),
        "bench.fs.edit_many" => args
            .get("edits")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|e| e.get("path").and_then(Value::as_str)).map(tilde).collect())
            .unwrap_or_default(),
        "bench.patch.apply_patch" => {
            let (Some(cwd), Some(patch)) = (s("cwd"), args.get("patch").and_then(Value::as_str)) else { return Vec::new() };
            let strip = args.get("strip").and_then(Value::as_u64).unwrap_or(1) as usize;
            patch_dateien(patch, strip).into_iter().map(|d| format!("{}/{d}", cwd.trim_end_matches('/'))).collect()
        }
        _ => Vec::new(),
    };
    v.sort();
    v.dedup();
    v.into_iter().filter(|p| p.starts_with('/')).map(PathBuf::from).collect()
}

/// Zieldateien eines unified diff (`+++ b/pfad`), mit `strip` Pfadteilen weniger.
fn patch_dateien(patch: &str, strip: usize) -> Vec<String> {
    patch
        .lines()
        .filter_map(|l| l.strip_prefix("+++ "))
        .map(|l| l.split('\t').next().unwrap_or(l).trim())
        .filter(|p| *p != "/dev/null")
        .filter_map(|p| {
            let teile: Vec<&str> = p.split('/').collect();
            (teile.len() > strip).then(|| teile[strip..].join("/"))
        })
        .collect()
}

fn bereich_kern(b: &str) -> &str {
    b.trim().trim_start_matches("./").trim_end_matches("**").trim_end_matches('*')
}

/// `app/verwalten/**` umfasst `app/verwalten/src/admin.rs`; ein Bereich ohne Stern ist ein Pfad
/// oder Pfadanfang.
fn im_bereich(bereich: &str, rel: &str) -> bool {
    let k = bereich_kern(bereich);
    !k.is_empty() && rel.starts_with(k)
}

fn bereiche_ueberlappen(a: &str, b: &str) -> bool {
    let (a, b) = (bereich_kern(a), bereich_kern(b));
    !a.is_empty() && !b.is_empty() && (a.starts_with(b) || b.starts_with(a))
}

fn saeubern(n: &str) -> String {
    n.trim().chars().filter(|c| !c.is_control()).take(40).collect::<String>().trim().to_string()
}

fn freier_name(st: &Stand, basis: &str) -> String {
    let basis = if basis.is_empty() { "agent" } else { basis };
    if !st.meldungen.iter().any(|m| m.name == basis) {
        return basis.to_string();
    }
    (2..).map(|i| format!("{basis}-{i}")).find(|n| !st.meldungen.iter().any(|m| &m.name == n)).unwrap_or_default()
}

fn neueste(dateien: &BTreeMap<String, i64>, n: usize) -> Vec<String> {
    let mut v: Vec<(&String, &i64)> = dateien.iter().collect();
    v.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
    v.into_iter().take(n).map(|(d, _)| d.clone()).collect()
}

fn uhrzeit(t: i64) -> String {
    use chrono::TimeZone;
    chrono::Local.timestamp_opt(t, 0).single().map(|d| d.format("%H:%M").to_string()).unwrap_or_default()
}

// ─── Git ──────────────────────────────────────────────────────

fn git_text(dir: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git").arg("-C").arg(dir).args(args).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn zweig(dir: &Path) -> String {
    git_text(dir, &["rev-parse", "--abbrev-ref", "HEAD"]).map(|s| s.trim().to_string()).unwrap_or_default()
}

/// Alle Worktrees des Repos mit Zweig (höchstens 12).
fn worktrees(repo: &str) -> Vec<(PathBuf, String)> {
    let Some(text) = git_text(Path::new(repo), &["worktree", "list", "--porcelain"]) else { return Vec::new() };
    let mut v = Vec::new();
    let mut ordner: Option<PathBuf> = None;
    for l in text.lines().chain(std::iter::once("")) {
        if let Some(p) = l.strip_prefix("worktree ") {
            ordner = Some(PathBuf::from(p));
        } else if let Some(b) = l.strip_prefix("branch ") {
            if let Some(o) = ordner.take() {
                v.push((o, b.trim_start_matches("refs/heads/").to_string()));
            }
        } else if l.is_empty() {
            if let Some(o) = ordner.take() {
                v.push((o, "(detached)".to_string()));
            }
        }
    }
    v.retain(|(o, _)| o.is_dir());
    v.truncate(12);
    v.into_iter().map(|(o, z)| (echt(&o), z)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) {
        let ok = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap().status.success();
        assert!(ok, "git {args:?}");
    }

    /// Repo mit einer Datei und einem zweiten Worktree auf Zweig `ui`.
    fn repo() -> (PathBuf, PathBuf) {
        let basis = std::env::temp_dir().join(format!("tafel-{}", uuid::Uuid::new_v4()));
        let haupt = basis.join("app");
        std::fs::create_dir_all(haupt.join("src")).unwrap();
        git(&haupt, &["init", "-q", "-b", "main"]);
        git(&haupt, &["config", "user.email", "t@t"]);
        git(&haupt, &["config", "user.name", "t"]);
        std::fs::write(haupt.join("src/a.rs"), "a\n").unwrap();
        git(&haupt, &["add", "-A"]);
        git(&haupt, &["commit", "-qm", "a"]);
        let zweit = basis.join("app-ui");
        git(&haupt, &["worktree", "add", "-q", zweit.to_str().unwrap(), "-b", "ui"]);
        (haupt.canonicalize().unwrap(), zweit.canonicalize().unwrap())
    }

    #[test]
    fn melden_beruehren_schreiben() {
        let (haupt, zweit) = repo();
        let t = Tafel::leer();
        let r = t.melden(&haupt.join("src"), "Infrastruktur", None, vec!["src/**".into()], Some(7));
        assert_eq!(r["name"], "app");
        assert_eq!(r["ordner"], pfad_text(&haupt));
        assert_eq!(r["zweig"], "main");
        let r2 = t.melden(&zweit, "UI", Some("ui-agent"), vec!["src/a.rs".into()], None);
        assert_eq!(r2["repo"], pfad_text(&haupt), "Worktree gehört zum Haupt-Repo");
        assert!(r2["tafel_hinweis"].to_string().contains("Bereiche überschneiden sich"), "{}", r2["tafel_hinweis"]);

        // Haupt schreibt src/a.rs, danach schreibt der UI-Agent dieselbe Datei: Hinweis
        std::fs::write(haupt.join("src/a.rs"), "b\n").unwrap();
        assert!(t.geschrieben(&[haupt.join("src/a.rs")]).iter().any(|h| h.contains("im Bereich von ui-agent")));
        std::fs::write(zweit.join("src/a.rs"), "c\n").unwrap();
        let h = t.geschrieben(&[zweit.join("src/a.rs")]);
        assert!(h.iter().any(|x| x.contains("ändert auch app")), "{h:?}");
        assert!(h.iter().any(|x| x.contains("uncommittet geändert") && x.contains("Zweig main")), "{h:?}");

        let u = t.uebersicht(&pfad_text(&haupt));
        assert_eq!(u["agenten"].as_array().unwrap().len(), 2);
        let baeume = u["worktrees"].as_array().unwrap();
        assert_eq!(baeume.len(), 2);
        assert!(baeume.iter().all(|b| b["uncommittet_anzahl"] == 1), "{baeume:?}");
        assert!(baeume.iter().any(|b| b["zweig"] == "ui" && b["commits_nicht_in_main"] == 0 && b["gemeldet"][0] == "ui-agent"));

        assert!(t.abmelden("ui-agent"));
        assert!(!t.abmelden("ui-agent"));
        // Schreiben ohne Meldung erscheint unter ohne_meldung
        t.geschrieben(&[zweit.join("src/neu.rs")]);
        let u = t.uebersicht(&pfad_text(&haupt));
        assert_eq!(u["ohne_meldung"][0]["ordner"], pfad_text(&zweit));
        // … und geht in eine spätere Meldung über
        let r3 = t.melden(&zweit, "UI weiter", Some("ui-agent"), vec![], None);
        assert!(r3["gerade_aktiv"]["ohne_meldung"].as_array().unwrap().is_empty());
        let ui = r3["gerade_aktiv"]["agenten"].as_array().unwrap().iter().find(|a| a["name"] == "ui-agent").unwrap().clone();
        assert_eq!(ui["geaenderte_dateien"], json!(["src/neu.rs"]), "die Dateien des abgemeldeten Agenten sind weg");
    }

    #[test]
    fn zweite_meldung_im_selben_ordner() {
        let (haupt, _) = repo();
        let t = Tafel::leer();
        t.melden(&haupt, "eins", None, vec![], None);
        let r = t.melden(&haupt, "zwei", None, vec![], None);
        assert_eq!(r["name"], "app-2");
        assert!(r["tafel_hinweis"].to_string().contains("eigener Worktree"));
        // gleicher Name = dieselbe Meldung
        let r = t.melden(&haupt, "eins neu", Some("app"), vec![], None);
        assert_eq!(r["gerade_aktiv"]["agenten"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn ablauf() {
        let mut st = Stand::default();
        let alt = jetzt() - ablauf_s() - 10;
        st.meldungen.push(Meldung {
            name: "x".into(),
            ordner: "/a".into(),
            repo: "/a".into(),
            was: "w".into(),
            bereiche: vec![],
            task_id: None,
            seit: alt,
            zuletzt: alt,
            dateien: BTreeMap::new(),
        });
        aufraeumen(&mut st, jetzt());
        assert!(st.meldungen.is_empty());
    }

    #[test]
    fn pfade_und_patch() {
        let a = json!({"cwd": "/x/y", "paths": ["rel.rs", "/abs/b.rs"], "repo": "waki"});
        assert_eq!(pfade(&a), vec![PathBuf::from("/x/y"), PathBuf::from("/abs/b.rs")]);
        let p = "--- a/src/x.rs\n+++ b/src/x.rs\n@@\n--- /dev/null\n+++ b/neu.txt\t2026\n";
        assert_eq!(patch_dateien(p, 1), vec!["src/x.rs", "neu.txt"]);
        let g = geschriebene_dateien("bench.patch.apply_patch", &json!({"cwd": "/r", "patch": p}));
        assert_eq!(g, vec![PathBuf::from("/r/neu.txt"), PathBuf::from("/r/src/x.rs")]);
        assert!(geschriebene_dateien("bench.fs.edit", &json!({"path": "/r/a", "dry_run": true})).is_empty());
        assert!(im_bereich("app/verwalten/**", "app/verwalten/src/admin.rs"));
        assert!(!im_bereich("app/verwalten/**", "app/kern/x.rs"));
        assert!(bereiche_ueberlappen("src/**", "src/gateway.rs"));
    }
}
