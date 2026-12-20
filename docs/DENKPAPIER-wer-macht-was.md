# Denkpapier: Wer macht was – Agenten sehen einander

Stand 20.12.2026 · Anlass: Frank lässt mehrere Agenten parallel an ephemerline arbeiten (Infrastruktur, UI,
Betriebshandbuch) · **gebaut 20.12.2026** (Bench 0.13.0, `src/tools/tafel.rs`, README „Wer macht was“).
Frank 20.12.: Namen egal, keine Liste im Fenster („nicht die Muße“), Ablauf schwer zu sagen – Agenten
arbeiten manchmal länger, meist aber nicht am Code.

Abweichungen vom Entwurf:
- **Keine Sitzungskennung.** Claude Desktop startet bench-mcp einmal für alle Chats, eine Kennung je
  Prozess unterscheidet die Agenten also nicht. Stattdessen ist der **Worktree** die Kennung: Aufrufe mit
  Pfaden darin gehören zur Meldung dieses Ordners. Deshalb ist „ein Worktree je Agent“ Pflicht.
- **Ablauf 120 statt 30 Minuten** (`BENCH_TAFEL_ABLAUF_MIN`): was uncommittet ist, zeigt Git unabhängig davon.
- **Bereiche** als Pfadanfänge (`app/verwalten/**`); Überschneidungen werden schon beim Melden gemeldet.
- Keine Liste im Bench-Fenster.

## Franks Worte

> „Wir brauchen eigentlich eine Möglichkeit, dass alle anderen Agenten immer wissen, was die anderen
> Agenten machen und an welchem Code sie gerade arbeiten. oosmem ist wohl der falsche Ort. So etwas wie
> Gas Town ist zu viel.“

## Heute

Der Handbuch-Eintrag `agenten-laufend` wird von Hand gepflegt. Er veraltet, sobald ein zweiter Agent
loslegt, und er gehört nicht ins Handbuch: Das Handbuch ist für Wissen, das bleibt. Wer gerade woran
arbeitet, ist nach einer halben Stunde nicht mehr wahr und soll dann von selbst verschwinden.

Gas Town (github.com/gastownhall/gastown) löst ein größeres Problem: Koordinator-Agent, Aufseher,
Postfächer, eigene Aufgabenverwaltung, Merge-Schlange. Davon brauchen wir nichts. Wir brauchen nur eine
Anwesenheitstafel.

## Vorschlag: drei Quellen, eine Tafel

**1. Automatisch über die Bench (keine neue Gewohnheit nötig).**
Jeder `bench-mcp`-Prozess bekommt beim Start eine Sitzungskennung (Zufallswert + `clientInfo.name` aus
MCP `initialize`) und schickt sie bei jedem Aufruf mit. Die Bench merkt sich je Sitzung: zuletzt gesehen,
benutzte Repos (aus `cwd`/`path`) und geänderte Dateien (`fs.write`, `fs.edit`, `fs.edit_many`,
`patch.apply_patch`, `git.commit`). Das steht heute schon fast im `bench_events`-Log – es fehlt nur die
Sitzung. Nach 30 Minuten ohne Aufruf fällt die Sitzung von der Tafel.

**2. Git sieht alles, auch Agenten ohne Bench.**
Für das Repo: `git worktree list`, je Worktree Zweig, nicht committete Dateien, Commits vor `main`, letzte
Änderung. Das erfasst auch Claude Code oder opencode, die direkt auf der Platte arbeiten. Regel dazu, die
wir schon leben: **ein Worktree je Agent**.

**3. Ein Satz vom Agenten.**
`bench.tafel.melden {repo, was, bereiche?, task_id?}` – „was“ ist ein Satz („P-067 Teil C: Apps
Berechtigungen/Verzeichnis“), `bereiche` optional Pfadmuster (`app/verwalten/**`). Gilt, solange die
Sitzung lebt. `bench.tafel.abmelden` am Ende; vergisst der Agent es, läuft die Meldung ab.

### Wo es zu sehen ist

- `bench.context.brief` bekommt einen Block **„Gerade aktiv“** – jeder Agent sieht ihn beim Start und nach
  dem Zusammenfassen ohnehin (Franks Regel).
- `bench.tafel.zeigen {repo?}` jederzeit.
- Optional eine kleine Liste im Bench-Fenster, damit Frank es auch sieht.

### Warnen statt sperren

Schreibt ein Agent in eine Datei, die eine andere lebende Sitzung in den letzten 30 Minuten geändert hat
oder die in einem anderen Worktree uncommittet ist, bekommt die Antwort ein Feld `hinweis`
(„Achtung: Sitzung ›UI‹ ändert seit 11:40 auch app/verwalten/src/admin.rs, Worktree ephemerline-ui“).
Keine Sperren: Sperren, die hängen bleiben, sind schlimmer als ein Hinweis.

## Was nicht

- Kein Koordinator-Agent, keine Postfächer zwischen Agenten, keine Merge-Schlange, keine Rollen.
- Nicht in oosmem: Die Tafel lebt im Speicher der Bench (plus `bench_events`), ohne Einbettungen und ohne
  Verlauf. Dauerhaftes (Entscheidungen, Fallen) bleibt im Handbuch, Fortschritt an den Tasks.
- Der Eintrag `agenten-laufend` wird danach kürzer (nur noch, was nach dem Ende der Sitzung gilt:
  Stand Pre-Prod, Demo, Neustart-Befehle) oder fällt weg.

## Aufwand

Überschaubar: Sitzungskennung in `bench-mcp`, Tafel im Speicher der Bench, Git-Abfrage je Repo,
Block im Brief, Hinweis bei Schreibzugriffen, drei Operationen. Etwa ein Arbeitstag mit Tests.

## Offen für Frank

1. Name der Operationen: `bench.tafel.*` oder lieber `bench.agenten.*`?
2. Liste auch im Bench-Fenster?
3. 30 Minuten als Ablaufzeit passend?
