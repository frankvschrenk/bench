//! bench desktop app (egui + carbon-egui).
//
// bench's backend answers tool calls (MCP over HTTP at /mcp, POST /call for
// the bench-mcp bridge). Its tools touch the local filesystem, spawn
// processes, reach Postgres and the in-process memory store (oosmem), so the
// interface boots with the app and answers bench.* for the app's lifetime; the
// window is a status surface fed over a channel, not the data path.
//
// Port of the Tauri bench (onisin/apps/bench): the backend modules are carried
// over unchanged where they never touched Tauri; settings, the window bridge
// and the IdP commands were rewired for egui (see boot.rs and observe.rs).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod api;
mod app;
mod boot;
mod ctx;
mod db;
mod dispatcher;
mod error;
mod events_log;
mod iam;
mod observe;
mod roots;
mod settings;
mod telemetry;
mod tools;
mod verbund;

use std::path::PathBuf;

const TITLE: &str = "Bench";

/// Home directory as a string ("" if unknown). Replaces $HOME, which Windows
/// does not set.
pub(crate) fn home_dir() -> String {
    dirs::home_dir()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Data folder of the bench: settings.json, events.db, iam/. Same place the
/// Tauri bench used (app data dir + identifier com.onisin.bench), so an
/// existing installation keeps its settings and signing key. BENCH_DATA_DIR
/// points a second instance (tests, a demo next to the real bench) elsewhere.
pub(crate) fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("BENCH_DATA_DIR") {
        return PathBuf::from(dir);
    }
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("com.onisin.bench")
}

const HILFE: &str = "\
Bench – Werkzeuge für Claude (Dateien, Befehle, git, Gedächtnis) über MCP.

Aufruf: bench [Optionen]

  --ohne-oberflaeche      ohne Fenster (Server); auch automatisch unter Linux ohne Bildschirm.
                          Ohne Dev-IdP und OTLP-Empfang, Meldungen auf stderr.
  --mit-iam               Dev-IdP (IAM-Emulation, SCIM-Lieferung) auch ohne Fenster starten
  --name NAME             Instanzname (Ziel für bench-mcp, z. B. \"last\")
  --verbinden URL         bei der Bench URL melden (meist der Mac), z. B. http://127.0.0.1:4320
                          über einen SSH-Tunnel oder http://192.168.8.214:4321 im Heimnetz
  --kopplung CODE         Einmalcode vom Mac (Schnittstelle → Code erzeugen) – sonst am Mac bestätigen
  --wurzel PFAD           freigegebener Ordner (mehrfach möglich; ersetzt die bisherigen)
  --port PORT             Port der eigenen Schnittstelle (Standard 4320)
  --version, --hilfe

Name, Verbindung, Ordner und Port werden in settings.json im Datenordner gemerkt
(BENCH_DATA_DIR oder <Datenordner>/com.onisin.bench).
";

/// Was beim Start auf der Kommandozeile stand
#[derive(Default)]
struct Aufruf {
    ohne_oberflaeche: bool,
    mit_iam: bool,
    name: Option<String>,
    verbinden: Option<String>,
    kopplung: Option<String>,
    wurzeln: Vec<String>,
    port: Option<u16>,
}

fn aufruf() -> Aufruf {
    let mut a = Aufruf::default();
    let mut args = std::env::args().skip(1);
    let wert = |args: &mut std::iter::Skip<std::env::Args>, opt: &str| {
        args.next().unwrap_or_else(|| {
            eprintln!("bench: {opt} braucht einen Wert\n\n{HILFE}");
            std::process::exit(2)
        })
    };
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--ohne-oberflaeche" | "--headless" => a.ohne_oberflaeche = true,
            "--mit-iam" => a.mit_iam = true,
            "--name" => a.name = Some(wert(&mut args, &arg)),
            "--verbinden" => a.verbinden = Some(wert(&mut args, &arg)),
            "--kopplung" => a.kopplung = Some(wert(&mut args, &arg)),
            "--wurzel" => a.wurzeln.push(wert(&mut args, &arg)),
            "--port" => {
                let v = wert(&mut args, &arg);
                a.port = Some(v.parse().unwrap_or_else(|_| {
                    eprintln!("bench: --port {v}: keine Portnummer");
                    std::process::exit(2)
                }));
            }
            "--version" | "-V" => {
                println!("bench {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0)
            }
            "--hilfe" | "--help" | "-h" => {
                print!("{HILFE}");
                std::process::exit(0)
            }
            // macOS hängt beim Start aus dem Finder -psn_… an
            other if other.starts_with("-psn_") => {}
            other => {
                eprintln!("bench: unbekannte Option {other}\n\n{HILFE}");
                std::process::exit(2)
            }
        }
    }
    // Linux ohne Bildschirm (Server, SSH): ein Fenster ginge ohnehin nicht auf
    if cfg!(target_os = "linux") && std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
        a.ohne_oberflaeche = true;
    }
    a
}

/// Name, Verbindung, Ordner und Port von der Kommandozeile in settings.json übernehmen
fn uebernehmen(a: &Aufruf) {
    if a.name.is_none() && a.verbinden.is_none() && a.wurzeln.is_empty() && a.port.is_none() {
        return;
    }
    let path = data_dir().join("settings.json");
    let mut s = settings::load(&path);
    if let Some(n) = &a.name {
        s.instance_name = n.trim().to_string();
    }
    if let Some(v) = &a.verbinden {
        s.verbinden_mit = v.trim().to_string();
    }
    if !a.wurzeln.is_empty() {
        s.roots = a.wurzeln.iter().map(|p| settings::AllowedRoot { path: p.clone() }).collect();
    }
    if let Some(p) = a.port {
        s.api_port = p;
    }
    if let Err(e) = settings::save(&path, &s) {
        eprintln!("bench: {}: {e}", path.display());
    }
}

/// Ohne Fenster: nur der Dienst, bis SIGTERM / Strg-C
fn ohne_oberflaeche(runtime: tokio::runtime::Runtime, kopplung: Option<String>, mit_iam: bool) {
    eprintln!("[bench] {} ohne Oberfläche, Datenordner {}", env!("CARGO_PKG_VERSION"), data_dir().display());
    let _backend = boot::start(&runtime, observe::UiSink::protokoll(), false, mit_iam, kopplung);
    runtime.block_on(async {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{signal, SignalKind};
            let mut term = signal(SignalKind::terminate()).expect("SIGTERM");
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = term.recv() => {}
            }
        }
        #[cfg(not(unix))]
        let _ = tokio::signal::ctrl_c().await;
    });
    eprintln!("[bench] beendet");
}

fn main() -> eframe::Result {
    let a = aufruf();
    uebernehmen(&a);

    // The backend runs on its own multi-threaded runtime; the window thread
    // only hands work to it and drains the result channels.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("bench-rt")
        .build()
        .expect("start tokio runtime");

    if a.ohne_oberflaeche {
        ohne_oberflaeche(runtime, a.kopplung, a.mit_iam);
        return Ok(());
    }
    let kopplung = a.kopplung;

    let mut viewport = egui::ViewportBuilder::default()
        .with_title(TITLE)
        .with_app_id("com.onisin.bench")
        .with_inner_size([1100.0, 750.0])
        .with_min_inner_size([800.0, 500.0]);
    if let Ok(icon) = eframe::icon_data::from_png_bytes(include_bytes!("../assets/256x256.png")) {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "com.onisin.bench",
        options,
        Box::new(move |cc| {
            carbon_egui::install(&cc.egui_ctx);
            let (ui, events) = observe::UiSink::new(cc.egui_ctx.clone());
            let backend = boot::start(&runtime, ui, true, true, kopplung);
            Ok(Box::new(app::BenchApp::new(runtime, backend, events)))
        }),
    )
}
