# bench

Desktop-App, die Claude Werkzeuge gibt: Dateien, Suche, exec, git, Postgres,
Handbuch/Tasks und das Projektgedächtnis (oosmem). Claude spricht sie über
**MCP** an. Nebenbei bringt sie einen Dev-IdP (OAuth2/PKCE, liefert seine
Benutzer per SCIM 2.0 an Anwendungen) und einen OTLP-Log-Empfänger mit. Die Oberfläche zeigt Tool-Aufrufe, Logs, die
IdP-Benutzer und die Einstellungen.

Portierung der Tauri-Bench aus `onisin/apps/bench` nach **egui 0.37** mit den
Carbon-Widgets aus [`carbon_egui`](https://github.com/frankvschrenk/carbon_egui).
Seit 14.11.2026 ohne NATS: Die Operationen (`bench.fs.read` …) und ihre
JSON-Antworten sind unverändert, nur der Weg dorthin ist HTTP.

## Schnittstelle

Die Bench lauscht auf `127.0.0.1:4320` (Einstellungen → Schnittstelle; Port und
„im Netz erreichbar“ wirken nach einem Neustart):

| Pfad | Zweck | Token |
|---|---|---|
| `/mcp` | MCP über Streamable HTTP: `list_operations`, `set_target`, `send_message` | ja |
| `/call/<operation>` | POST mit JSON-Payload, Antwort = JSON der Operation (für bench-mcp) | ja |
| `/health` | `{ok, instance, version, memory}` | nein |
| `/an/<name>/call/<operation>` | wie `/call`, aber auf einer anderen Bench, die sich hier gemeldet hat | ja |
| `/verbund` | WebSocket: eine andere Bench meldet sich (eigene Kopplung statt Token) | nein |

Das Token (`Authorization: Bearer …`) liegt als `api-token` im Datenordner und
entsteht beim ersten Start. Auf der Seite „Schnittstelle“ stehen die fertigen
Befehle für Claude Code und Claude Desktop.

- **Claude Code:** `claude mcp add --transport http bench http://127.0.0.1:4320/mcp --header "Authorization: Bearer <token>"`
- **Claude Desktop** startet lokale Server nur per stdio. Dafür gibt es
  `bench-mcp` (liegt neben der Bench, in der .app unter `Contents/MacOS`):
  `"bench-mcp": { "command": "<pfad>/bench-mcp" }`. Es liest Token und
  Adresse der lokalen Bench selbst; weitere Instanzen trägt man in
  `~/.config/bench-mcp/targets.json` ein:
  `{ "linux": { "url": "http://192.168.8.135:4320", "token": "…" } }`
  (die Bench dort mit „im Netz erreichbar“). `set_target linux` wählt sie aus.
  Einfacher: die andere Bench meldet sich selbst (nächster Abschnitt) – dann
  braucht es keinen Eintrag; Ziele, die nicht in `targets.json` stehen, gehen
  über die lokale Bench an die gemeldete.

## Andere Rechner melden sich (seit 28.11.2026)

Eine Bench auf einem Testrechner oder Server baut von sich aus eine Leitung zur
Bench auf dem Mac auf – dort muss kein Port offen sein, kein Token abgetippt
werden. Der Mac schickt Aufrufe über diese Leitung, der andere Rechner führt
sie aus.

- **Am anderen Rechner:** Einstellungen → Schnittstelle → „Verbinden mit“
  (z. B. `http://192.168.8.214:4321`), oder ohne Fenster:
  `bench --ohne-oberflaeche --name last --verbinden http://127.0.0.1:4320 --wurzel /home/ephemer`
  (`--hilfe` zeigt alle Optionen; unter Linux ohne Bildschirm startet die Bench
  von selbst ohne Fenster, ohne Dev-IdP und OTLP-Empfang).
- **Koppeln, einmalig:** der andere Rechner zeigt einen vierstelligen Code, am
  Mac erscheint die Anfrage unter Schnittstelle → Andere Rechner → „Koppeln“.
  Für Server ohne Bildschirm am Mac einen Einmalcode erzeugen (Knopf oder
  `bench.instanzen.code`, 10 Minuten) und `--kopplung <code>` mitgeben.
  Danach merken sich beide ein Geheimnis (`verbindung.json` bzw.
  `instanzen.json` im Datenordner; der Mac speichert nur den SHA-256).
- **Im Heimnetz:** am Mac „Andere Rechner im Netz dürfen sich hier melden“ –
  das öffnet nur `/verbund` auf Port 4321, nicht `/call` und `/mcp`. Über das
  Internet (z. B. Google) die Leitung durch einen SSH-Rückwärtstunnel führen
  (`-R 4320:localhost:4320`, dann `--verbinden http://127.0.0.1:4320`); die
  Leitung selbst ist unverschlüsselt.
- **Ansprechen:** `send_message` mit `target: "<name>"`; `bench.instanzen.liste`
  zeigt, wer verbunden ist.

## Wer macht was – Agenten sehen einander (seit 20.12.2026)

Arbeiten mehrere Agenten parallel, zeigt die Bench, wer wo woran arbeitet
(Denkpapier `docs/DENKPAPIER-wer-macht-was.md`). Keine Sperren, kein
Koordinator – nur eine Tafel aus drei Quellen:

1. **Meldung:** `bench.tafel.melden {ordner, was, bereiche?}` – ein Satz, in
   welchem Worktree der Agent woran arbeitet. Regel: ein Worktree je Agent.
2. **Aufrufe:** jeder bench-Aufruf mit einem Pfad in diesem Worktree hält die
   Meldung frisch (nach 120 min ohne Aufruf fällt sie weg,
   `BENCH_TAFEL_ABLAUF_MIN`); was `fs.write/edit/…` und `patch` schreiben, wird je
   Datei vermerkt – auch in Ordnern ohne Meldung. Eine Sitzungskennung gibt es
   nicht (Claude Desktop teilt einen bench-mcp über alle Chats), der Ordner ist
   die Kennung.
3. **Git:** alle Worktrees des Repos mit Zweig, uncommitteten Dateien und
   Commits, die noch nicht in main sind – sieht auch Agenten ohne Bench.

`bench.context.brief` zeigt das unter `gerade_aktiv`, `bench.tafel.zeigen`
jederzeit. Schreibt ein Agent in eine Datei, die gerade ein anderer ändert (oder
die in dessen Bereich liegt, oder die in einem anderen Worktree uncommittet ist),
bekommt die Antwort `tafel_hinweis`. Die Tafel liegt im Speicher, gesichert in
`tafel.json` im Datenordner – nicht im Gedächtnis.

## Workspace

| Crate | Aufgabe | Lizenz |
|---|---|---|
| `.` (bench) | die App | – |
| `crates/oosmem` | Gedächtnis (Handbuch, Notizen, Suche), als Bibliothek in der Bench | BSL-1.1 |
| `crates/bench-tools` | die MCP-Werkzeuge, geteilt von Bench (`/mcp`) und bench-mcp | Apache-2.0 |
| `crates/bench-mcp` | stdio-Brücke für Claude Desktop → HTTP | Apache-2.0 |

oosmem und bench-mcp kamen am 14.11.2026 mit Historie aus `onisin/services`.
oosmem war bis dahin ein eigener Dienst über NATS; jetzt öffnet die Bench den
Speicher selbst (Ordner: Einstellungen → Allgemein → Gedächtnis, Standard ist
der bisherige Ordner, z. B. `~/Library/Application Support/oosmem`). Eine
Sperrdatei verhindert, dass zwei Prozesse denselben Speicher beschreiben.
Zusammenfassungen (`episode.summarize`) laufen über Ollama; das Standardmodell
`gemma4:e4b-mlx` gibt es nur auf dem Mac, sonst `gemma4:e4b`.

## Bauen

`carbon_egui` muss neben diesem Repo liegen (Pfad-Abhängigkeit `../carbon_egui`):

```
~/repro/bench
~/repro/carbon_egui
```

```sh
cargo run              # Debug
cargo build --release --workspace  # target/release/{bench,bench-mcp}(.exe)
cargo test --workspace
./scripts/bundle-macos.sh   # macOS: target/release/bundle/Bench.app (mit bench-mcp)
```

Die .app ist ad-hoc signiert. Installieren: nach `/Applications` kopieren
(`ditto "target/release/bundle/Bench.app" "/Applications/Bench.app"`).
Sie nutzt denselben Datenordner wie die Tauri-Bench – nicht beide gleichzeitig
starten (gleiche Ports 4318/5556, gleiches Gedächtnis).

Rust ≥ 1.95. Unter Linux braucht eframe die Pakete `libxkbcommon-dev
libwayland-dev libgl1-mesa-dev libx11-dev libxcursor-dev libxrandr-dev
libxi-dev libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev`.

## IAM-Emulation: Anmeldung und SCIM (seit 13.12.2026)

Der Dev-IdP (`src/iam/`, Issuer `http://localhost:5556`, Benutzer in Postgres `iam.users`) spielt
für die Entwicklung das IAM einer Firma:

- **Anmeldung:** OIDC Authorization Code + PKCE, RS256, JWKS (`/.well-known/openid-configuration`,
  `/auth`, `/token`, `/jwks`). Gesperrte Benutzer melden sich nicht an.
- **Benutzer liefern:** per **SCIM 2.0** an beliebig viele Ziele – wie Entra ID beim Kunden
  (ephemerline D-086: `<server>/scim/v2`). Sofort nach jeder Änderung (anlegen, ändern, sperren,
  entsperren, löschen), beim Start und alle 10 Minuten. Ein Lauf ist ein Abgleich: je Benutzer
  `GET /Users?filter=userName eq "…"` (sonst über `externalId eq "bench:<id>"` – geänderte E-Mail =
  Umbenennen), dann `POST`, `PUT` oder nur `PATCH active`; danach `GET ?filter=externalId sw "bench:"`
  und `DELETE` für alle, die es hier nicht mehr gibt. Personen ohne `bench:`-externalId fasst die
  Bench nicht an. Gruppen gehen nicht mit (nur im Token). Fehler stehen je Ziel im Status; nächster
  Versuch nach 30 s, 1, 2, 4 … höchstens 15 Minuten oder mit der nächsten Änderung.
- **Ziele** in `iam/scim-ziele.json` im Datenordner (nur für den Besitzer lesbar, mit Token). Das
  Token geht nie ins Log, ins Fenster oder in eine Antwort.
- **Oberfläche:** Benutzer › Ansicht „SCIM-Ziele“ (hinzufügen, Token einfügen, testen, Abgleich
  jetzt, Status je Ziel); beim Benutzer „Sperren“/„Entsperren“.
- **Ohne Klicken (MCP):** `bench.iam.user_list|user_create|user_update|user_set_active|user_delete`,
  `bench.iam.scim_target_set {name, url, token}`, `scim_target_list`, `scim_target_remove {name}`,
  `scim_target_test {name}`, `scim_sync {name?}`. ephemerline richtet das mit
  `tools/scim_bench.sh <server-url> <person>` in einem Schritt ein.
- Den früheren Ausschnitt der Keycloak-Admin-API (Dienstkonto `waki-sync` per `client_credentials`,
  `/admin/realms/{realm}/users`, Anstoß-Datei `iam-hooks.txt`) gibt es nicht mehr; alte Dateien
  `iam/iam-waki-sync.secret` und `iam/iam-hooks.txt` im Datenordner können weg.
- Zweite Instanz für Tests: `BENCH_DATA_DIR=… bench --ohne-oberflaeche --mit-iam --port 4340` mit
  eigener `settings.json` (`iamIssuer` mit anderem Port, `appDatabase` einer eigenen Datenbank,
  eigenes `memoryDir`).

## Daten und Einstellungen

Alles liegt im Datenordner `com.onisin.bench` – derselbe Ordner wie bei der
Tauri-Bench, eine vorhandene Installation wird also übernommen:

| System  | Ordner |
|---------|--------|
| macOS   | `~/Library/Application Support/com.onisin.bench` |
| Linux   | `~/.local/share/com.onisin.bench` |
| Windows | `%APPDATA%\com.onisin.bench` |

Darin `settings.json` (Format von tauri-plugin-store: `{"settings": {...}}`),
`events.db` (SQLite-Protokoll aller Aufrufe), `api-token` und `iam/`
(Signierschlüssel, SCIM-Ziele).

Umgebungsvariablen:

- `BENCH_DATA_DIR=<ordner>` – anderer Datenordner, z. B. für eine Testinstanz
  neben der echten Bench (eigene Settings mit anderem `apiPort`, `otlpPort`
  und `memoryDir`).
- `BENCH_PAGE=<n>` – Startseite (0 Tool-Aufrufe, 1 Logs, 2 Benutzer,
  3 Allgemein, 4 Datenbank, 5 Schnittstelle, 6 Freigegebene Ordner).
- `BENCH_ANSICHT=scim` – auf der Seite Benutzer gleich die SCIM-Ziele zeigen.
- `BENCH_SHOT=<datei.png>` – Bildschirmfoto nach `BENCH_SHOT_DELAY` Sekunden
  (Std. 1) speichern und beenden.

## Aufbau

- `src/main.rs`, `src/boot.rs` – Start: tokio-Runtime, Settings, Gedächtnis,
  Event-Log, IdP, OTLP, Schnittstelle; danach das egui-Fenster.
- `src/api.rs` – HTTP: `/mcp`, `/call`, `/health`, Token.
- `src/observe.rs` – Brücke zum Fenster (`UiSink`, Kanal + `request_repaint`),
  Übernahme gespeicherter Einstellungen, OTLP-Empfänger.
- `src/dispatcher.rs`, `src/tools/` – die `bench.*`-Handler (aus der
  Tauri-Bench übernommen, `exec`/`fs` zusätzlich für Windows);
  `src/tools/tafel.rs` – wer macht was (wird nach jedem Aufruf vom Dispatcher
  gefüttert).
- `src/iam/` – Dev-IdP (IAM-Emulation): `server.rs` OIDC, `store.rs` Benutzer, `scim.rs`
  SCIM-Lieferung; `src/tools/iam.rs` die Operationen `bench.iam.*`.
- `src/app/` – Oberfläche mit carbon-egui: Header + SideNav, `DataTable` für
  Tool-Aufrufe und Logs, Formulare für die Einstellungen, Benutzerverwaltung.

## CI

`.github/workflows/build.yml` baut und testet unter Linux, Windows und macOS
(als .app) und lädt die Programme als Artefakte hoch; ein Tag `v*` erzeugt ein
GitHub-Release mit `bench-linux-x86_64.tar.gz`, `bench-windows-x86_64.zip` und
`bench-macos-arm64.zip`. Da `carbon_egui`
privat ist, braucht das Repo das Secret `CARBON_EGUI_TOKEN` (fine-grained
Token, Contents: read auf `frankvschrenk/carbon_egui`).
