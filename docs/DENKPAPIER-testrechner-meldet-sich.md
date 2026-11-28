# Denkpapier: Der Testrechner meldet sich beim Mac (statt umgekehrt)

Stand 21.11.2026 · Anlass: Einrichtung des Windows-Testrechners (ThinkPad X1) · **gebaut 28.11.2026**
(Frank: „Ja lass uns das machen“) – `src/verbund.rs`, Start ohne Oberfläche, Beschreibung im README
(„Andere Rechner melden sich“). Abweichungen vom Entwurf: WebSocket; zusätzlich Einmalcode für Server
ohne Bildschirm; im Heimnetz öffnet der Mac nur `/verbund` auf Port 4321.

## Beobachtung (Frank)

> „Das haben wir nicht gut gemacht – das war mit NATS ein Kinderspiel.“

Mit NATS hat sich jede Bench **von sich aus** mit dem Mac verbunden (ausgehende Verbindung). Seit dem
Umbau auf HTTP (14.11.2026) ist es umgekehrt: `bench-mcp` auf dem Mac ruft die Bench auf dem
Testrechner an. Damit das geht, muss am Testrechner alles stimmen:

1. Haken „Im Netz erreichbar“ (`apiNetwork`) – wirkt erst nach Neustart; am X1 war er nach dem
   Setzen trotzdem `false` in `settings.json` (nicht gespeichert oder Speichern nicht bemerkt).
2. Windows-Netzprofil „Privat“ (nach frischer Installation „Öffentlich“) – Umstellen per Befehl
   braucht Administrator.
3. Firewall-Freigabe für Port 4320.
4. IP und 64-stelliger Token müssen von Hand auf den Mac in `~/.config/bench-mcp/targets.json`.
5. Claude Desktop neu starten.

Jeder Schritt einzeln ist klein, zusammen hat es über eine Stunde gekostet. Ausgehende Verbindungen
lässt Windows dagegen ohne Rückfrage zu (Profil „Öffentlich“ hin oder her) – deshalb war NATS einfach.

## Idee

Die Richtung wieder umdrehen, ohne NATS zurückzuholen:

- Die Bench auf dem Testrechner bekommt eine Einstellung **„Verbinden mit“** (Adresse der Mac-Bench,
  z. B. `http://192.168.8.214:4320`) und baut von sich aus eine dauerhafte Verbindung auf
  (WebSocket oder lang laufendes HTTP). Über diese Leitung schickt der Mac Aufrufe, der Testrechner
  antwortet.
- Die Mac-Bench führt die verbundenen Instanzen als Liste; `bench-mcp` fragt sie dort ab – keine
  `targets.json`, kein Token-Abtippen.
- **Kopplung** einmalig wie bei Bluetooth: Der Testrechner zeigt beim ersten Verbinden einen kurzen
  Code, der Mac fragt „Instanz *windows* koppeln? Code 4711“ – danach tauschen beide einen
  Schlüssel aus und merken ihn sich.
- Am Testrechner muss dann **kein Port offen** sein; nur der Mac lauscht (das tut er ohnehin).

## Kleiner Schritt vorab (falls der Umbau warten soll)

1. Haken „Im Netz erreichbar“ wirkt sofort (neu binden statt Neustart) und wird beim Umschalten
   gespeichert (kein separates „Speichern“ übersehen).
2. Unter Windows prüft die Bench beim Einschalten das Netzprofil und legt die Firewall-Regel mit einer
   einzigen Windows-Abfrage (UAC) selbst an.
3. Seite „Schnittstelle“ zeigt den fertigen `targets.json`-Eintrag (IP + Token) zum Kopieren und einen
   Knopf „Erreichbarkeit prüfen“.

## Offene Fragen

- Mac im Heimnetz hat eine feste Adresse? (Sonst mDNS-Name `Mac-mini-von-Frank.local`.)
- Verbindung verschlüsseln (Heimnetz: Schlüssel aus der Kopplung reicht für Signatur/Auth; TLS erst,
  wenn es über das Heimnetz hinausgeht).

## Nachtrag 28.11.2026: Bench auf den Google-Servern (Frank: „würde die Bench auf den Servern helfen?“)

Anlass: Google-Test des ephemerline-Verbunds (P-047). Alles lief per SSH vom Mac über den Hotspot:
ein SSH-Aufruf je Schritt, verlorene Verbindungsaufbauten (Bau abgebrochen, Ausgabe weg; Anhalte-Probe
unvollständig; `git fetch` gescheitert), `bench.exec.exec` bricht nach ~140 s ab, Anführungszeichen
über SSH, `pkill -f` trifft die eigene Shell, Messungen mit der Laufzeit des Hotspots.

Idee:

- **Nur auf der VM „last“** (ggf. „bau“), nicht auf den Knoten – die bleiben wie in Produktion
  (dort keine Shell-Bench). „last“ erreicht alle Knoten intern.
- **Ohne Oberfläche**: Die Werkzeuge liegen schon in `crates/bench-tools`, die Schnittstelle in
  `src/api.rs`; es fehlt ein Start ohne eframe (`bench --ohne-oberflaeche` oder eigenes Programm
  `bench-dienst`), unter Linux ohne Bildschirm. Das ist dieselbe Entkopplung, die für mehrere Rechner
  ohnehin nötig ist.
- **Verbindung** wie oben: Die Server-Bench meldet sich beim Mac. Direkt geht das nicht (Mac hinter dem
  Hotspot), aber der SSH-Rückwärtstunnel zum Bench-IdP läuft schon – ein zweites `-R 4320:localhost:4320`
  und die Server-Bench wählt `localhost:4320`, das am Mac endet. In Google kein zusätzlicher Port.
- **Gewinn**: Befehle laufen in Google weiter, auch wenn die Leitung kurz weg ist; lange Läufe als
  Sitzung (exec_start/exec_read); Protokolle direkt lesen; Messungen aus dem Rechenzentrum statt
  über den Hotspot.
- **Sicherheit**: Bench = Shell. Nur auf Test-/Entwicklungsrechnern, nie auf Produktionsknoten;
  Kopplungsschlüssel wie oben; Wurzeln auf das Arbeitsverzeichnis beschränken.
- Einrichten per OpenTofu/`gcp-verbund.sh` (Linux-Programm aus der Bau-VM), nicht von Hand.
