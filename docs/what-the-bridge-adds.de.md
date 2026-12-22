[🇬🇧 English](what-the-bridge-adds.md) · [🇫🇷 Français](what-the-bridge-adds.fr.md) · 🇩🇪 Deutsch · [🇪🇸 Español](what-the-bridge-adds.es.md) · [🇳🇱 Nederlands](what-the-bridge-adds.nl.md)

# Die Engine und die Bridge von BipAgents

Seit Version 1.3 enthält `bipbridge` die eigene [Rust-Engine von BipAgents](../bridge-rs/src/agent_runtime/).
Sie ruft das Modell auf, führt Werkzeuge aus und speichert Erinnerungen und Gespräche. Die Bridge verbindet die
Apps, sendet Benachrichtigungen und fragt nach deiner Zustimmung. Für eine neue Installation brauchst du kein Hermes.

Nutzt du schon [Hermes Agent](https://github.com/NousResearch/hermes-agent), das Open-Source-Projekt von Nous Research?
Du wählst die Profile aus, deren Erinnerungen und Gespräche beide Engines teilen. Deine externen Werkzeuge und
Routinen bleiben bei Hermes. BipAgents kopiert die Routinen nicht und startet dein Gateway nicht neu.
Hast du 1.2 mit deinem eigenen Hermes verbunden, [entscheidest du über den Wechsel](../installer/README.md#if-you-already-have-hermes).

## Werkzeuge und Freigaben

Die Engine prüft den Zugriff auf Werkzeuge (`tools.rs`) und isoliert Befehle, wenn möglich (`sandbox_exec.rs`). Neben Hermes laufen Befehle nur in einer Sandbox. Tresor und Live-Browser setzen Isolation voraus. Die Bridge protokolliert Freigaben in `approvals_log.rs`.

## Das Handy zuerst

- **Stimme.** `live_calls.rs` führt die Live-Gespräche;
  `textproc.rs` zerlegt Markdown in Sätze; `tts.rs` plant die Engines (Pocket TTS auf der CPU oder der
  eigene Stimmserver der Person); `voices.rs` gibt jedem Agenten seine Stimme. Der Text wird für die Sprache
  aufbereitet: `numbers_fr.rs`, `speech_intl.rs` (Englisch, Spanisch, Deutsch, Niederländisch), `durations.rs`,
  `pronounce.rs`, `pronunciations.rs`.
- **Live-Anrufe.** `live_brief.rs` beginnt einen Anruf mit einer kurzen Zusammenfassung des Gesprächs statt mit 100k
  Token Verlauf; `live_calls.rs` schreibt zurück ins Gespräch, was der Anruf getan hat.
- **Benachrichtigungen.** `push.rs` (APNs, `apns.rs`; Android, `fcm.rs`) versiegelt den Namen des Agenten und seine
  Worte für den Schlüssel des Handys (`push_runs/seal.rs`), im Klartext nur eine neutrale Zeile: Apple, Google und das
  Relais sehen sie nie; `relay.rs` und das separate [`relay/`](../relay/) leiten die Pushes aller Installationen
  weiter. `runs.rs` macht aus einer Freigabe, die niemand ansieht, eine Benachrichtigung; `agent_notify.rs` regelt das
  pro Agent; `live_activities.rs` zeigt lange Arbeit auf dem Sperrbildschirm und in der Dynamic Island.
- **Nichts geht verloren.** `outbox.rs` und `cronwatch.rs` legen Agentennachrichten und die Antwort jeder Routine in
  einen Postausgang (`store.rs`), mit fertigem Audio.
- **Nach Hause kommen.** Über Tailscale oder `lan.rs`: eine gepinnte HTTPS-Tür im lokalen Netz, wenn das Internet weg
  ist. `device_keys.rs` gibt jedem Gerät einen eigenen Schlüssel; `guard.rs` zählt falsche Schlüssel.

## Mehrere Agenten pro Person

- `agents_admin.rs` erstellt, ändert und entfernt Agenten aus der App; `agent_pool.rs` hält Reserveprofile bereit,
  damit ein neuer Agent in etwa 2 Sekunden fertig ist; `souls.rs` gibt jeder Art von Agent ihre Anfangspersönlichkeit;
  `guide.rs` und `guide_team.rs` schlagen die ersten Agenten oder ein ganzes Team in einer Karte vor;
  `agent_groups.rs` sortiert sie (Privat, Beruf…).
- `browsers.rs` startet das echte Chrome jedes Agenten in einem eigenen Container; `browser_mcp.rs` startet seine
  Werkzeuge bei Bedarf; `desktop.rs`, `desktop_page.rs` und `desktop_read.rs` zeigen es in der App und lassen die
  Person übernehmen.

## Sicherheit

- **Was hinausgeht.** `send_check.rs` und `send_guard.rs`: Das Web ist frei, ohne Karte zum Bestätigen, aber eine
  schnelle Prüfung (ohne Modellaufruf) lehnt Seiten auf den öffentlichen Phishing- und Betrugslisten ab, ebenso eine
  Kartennummer, einen API-Schlüssel, einen privaten Schlüssel oder einen langen kodierten Block, der in einem Formular
  oder einer Adresse hinausginge; der Agent sagt es in einem Satz. `heavy_work.rs` lässt Agenten vor großen
  Installationen oder Builds auf geteilten Servern fragen; `body_limit.rs` begrenzt Anfragen; `beneath.rs` hält den
  Dateizugriff einer Sandbox in ihrem Ordner.
- **Zahlungen.** `cards.rs`, `card_pay.rs`, `card_fill.rs`: gedeckelte virtuelle Karten, jede Zahlung freigegeben;
  `handover.rs`: « der Agent bereitet vor, du bezahlst »; `link_wallet.rs`: Stripes Link-Wallet in den USA und
  Kanada.

## Gedächtnis, Notizbuch, Räume und Familie

- `notebook/` ist das Notizbuch: Personen, Themen, Aufgaben, Unterlagen und Reisen, von denen die Person ihren
  Agenten erzählt hat, geordnet und lesbar; `archives/` indexiert große Dokumentenstapel; `message_search.rs` sucht in
  allen Gesprächen.
- `rooms.rs`, `rooms_handoff.rs`, `rooms_memory.rs`, `rooms_remote.rs`: Gruppengespräche zwischen Agenten, auch mit
  dem Agenten eines Angehörigen.
- `households.rs` (mit `door_tls.rs`) verbindet zwei Installationen bewusst; `family_agent.rs`, `family_news.rs`,
  `agent_shares.rs`, `meet.rs`: ein gemeinsamer Familienagent, Neuigkeiten erst nach Zustimmung weitergegeben, geteilte
  Agenten, zwei Agenten, die einen Termin finden. `read_shares.rs`, `project_agent.rs`, `friends_cards.rs` (mit `shared_expenses.rs`) und
  `templates.rs` (mit `templates_scrub.rs`) teilen ein Gespräch zum Lesen, den Agenten eines Anlasses oder einen
  Agenten als Vorlage.

## Konnektoren und deine Daten

- Mail: `mailbox.rs` (jedes IMAP-Postfach), `mail_scan.rs`, `mail_tidy.rs`; eine eigene Adresse für einen Agenten:
  `agent_email.rs`, `agent_email_smtp.rs`.
- Handydaten, nur mit ausgewählten Agenten geteilt: `calendar.rs`, `caldav.rs`, `contacts.rs`, `reminders.rs`,
  `health.rs`, `phone_asks.rs`, `phone_rights.rs`.
- Importe: `notes_import.rs`, `whatsapp_import/`, `assistant_import.rs` (ein Agent aus einem anderen Assistenten).
- Dienste: `services.rs` (MCP-Server aus dem Katalog der App), `connections.rs` (Anmeldung mit OAuth 2.1, kein
  Schlüssel zum Einfügen), `connectors.rs` und `connectors_run.rs` (Konnektoren, die ein Agent schreibt, ausgeführt
  in seiner Sandbox), `watchers.rs`.
- Werkzeuge, die jeder Agent über MCP bekommt (`agent_tools.rs`, `mcp_sessions.rs`): Audio und Podcasts,
  `weather.rs`, `routes.rs`, Karten.

## Dateien, Seiten und Karten

- `files.rs` legt ab, was die Person schickt (Teilen-Menü inklusive), wo die Sandbox des Agenten es lesen kann;
  `files_kept.rs` bestimmt, wie lange. `media.rs`, `sent_files.rs`, `give_file.rs`, `made_files.rs` und
  `cited_files.rs` sorgen dafür, dass eine Datei, die der Agent macht oder nennt, wirklich bei der Person ankommt.
- `pages.rs`: Dashboards, Tracker und kleine Werkzeuge, die der Agent als eine HTML-Datei schreibt, vor dem Anzeigen
  durch eine Content-Security-Policy gesperrt (kein Netz, keine Formulare).
- `maps.rs`, `map_tiles.rs`, `map_route.rs`: OpenStreetMap-Karten über die Bridge, interaktive Karten, echte Routen
  über die Straßen; `favicons.rs` holt Seiten-Icons, damit das Handy es nicht muss.

## Selbstständige Arbeit

- `jobs.rs`: Hintergrundaufgaben mit vorher gewähltem Budget, danach angezeigten Token, Pause und Fortsetzen;
  `handback.rs` bringt den Bericht in das Gespräch zurück, aus dem er kam.
- `cronwatch.rs` liefert die Antwort jeder Routine in die App; `autonomous.rs` listet alles, was Agenten unaufgefordert
  tun; `storage_watch.rs` lässt Agenten fragen, was sie behalten sollen; `space_tidy.rs` löscht von selbst, was in ihrem
  Bereich nur vorübergehend ist (alte Entwürfe, der Ordner einer beendeten Aufgabe, alte Downloads, Caches), nie die
  Dateien der Person; `feature_tips.rs` zeigt Funktionen nach und nach.

## Kostenkontrolle

- `model_route.rs` legt bei EUrouter einen Anbieter fest, damit dessen Prompt-Cache greift (Eingabe aus dem Cache zu
  etwa 17,5 % des Preises); `model_choice.rs` lässt Selbsthoster ein Modell pro Agent wählen.

- Sind das Wochenguthaben und das zugekaufte Guthaben aufgebraucht,
  pausiert `credit.rs` automatische Aufgaben. Die Bridge lässt Gespräche weiter zu.

## Ältere Installationen mit Hermes

Der Vergleich und die Patches betreffen Version 1.2 mit Hermes-Gateway. Die Rust-Engine braucht diese Patches nicht.

<details>
<summary>1.2 · Hermes Agent</summary>

## Auf einen Blick

| Bereich | Hermes allein | Hermes + andere Clients | BipAgents-Bridge |
|---|---|---|---|
| Mit ihm sprechen | Terminal, Chat-Gateways, Runs-API | ein Chatfenster (Desktop-App, Telegram…) | Apps für iPhone, iPad und Android, Sprachnachrichten, freihändige Live-Anrufe |
| Stimmen | keine | keine oder die der Plattform | eine Stimme pro Agent, Satz für Satz während die Antwort läuft, Text für die Sprache in 5 Sprachen aufbereitet |
| Außerhalb der App | die Nachrichten des Gateways | die Benachrichtigungen der Plattform | Push, dessen Text für dein Handy versiegelt ist, Freigaben und Fragen vom Sperrbildschirm, Live Activities |
| Mehrere Agenten | Profile, von Hand eingerichtet | meist ein Agent auf einmal | Agenten in 2 s aus der App erstellt, jeder mit eigener Sandbox, eigenem Browser, eigenen Werkzeugen, eigener Stimme und Gedächtnissprache |
| Surfen | ein Browser-Werkzeug | dasselbe | das echte Chrome jedes Agenten, live zu sehen und vom Handy aus zu übernehmen |
| Sicherheit | Freigaben, `approvals.deny`, Docker-Sandbox | dasselbe | Freigaben immer gefragt und klar formuliert, Sandboxen ohne deine Ordner, bekannte gefährliche Seiten und Geheimnis-Lecks gesperrt, Agenten untereinander begrenzt, Tresor nur zum Schreiben, Schleifenbremse |
| Gedächtnis | Gedächtnisdateien, Skills | dasselbe | ein lesbares Notizbuch, Gedächtnis-Editor, gemeinsames Gedächtnis, Gruppengespräche, Familienagenten |
| Deine Daten | was Werkzeuge erreichen | dasselbe | Postfächer, Kalender, Kontakte, Erinnerungen, Gesundheit, Notiz- und WhatsApp-Importe, Konnektoren mit OAuth |
| Ergebnisse | Text und Dateien | Text und Dateien | gesperrte Offline-Seiten, Karten, Podcasts, Dateien, die ankommen, wo auch immer der Agent sie geschrieben hat |
| Selbstständige Arbeit | Cron-Jobs | dasselbe | Hintergrundaufgaben mit Budget, Wächter, die Antwort jeder Routine in der App, eine Liste von allem, was von selbst läuft |
| Kosten | was das Modell kostet | dasselbe | Token-Diät, fester Anbieter für den Cache, Verbrauch pro Aufruf, Guthaben, Budgets, Ruhezustand |
| Installieren und behalten | Installation, dann Konfiguration von Hand | dasselbe | ein Befehl, Updates, Backups, Wiederherstellung, Umzug zwischen Servern |
| Gehostetes Angebot | — | — | ein Platz pro Person auf den Servern von Kerfy Studio: eigenes Zertifikat, eine Tür auf Port 443, Guthaben und Backups |

## Installation, Backups und Umzüge

- Der Installer ([`installer/`](../installer/)) richtet Hermes, die Bridge, Stimmen und Sandboxen mit einem Befehl
  ein und hält sie aktuell. `place_backup.rs` zeigt Backups und ihren Schlüssel; `place_import.rs` holt dein eigenes
  Hermes herein; `place_move.rs` zieht einen Platz auf einen anderen Server um; `ssh_keys.rs` hält die Plätze des
  Angebots für SSH geschlossen.
- `space.rs`: der Speicher eines Platzes, im Ruhezustand verschlüsselt (standardmäßig aus).

## Das Rundum-Angebot

Auf den Servern von Kerfy Studio bekommt jede Person einen **Platz**: eigenes Konto, eigenes Hermes, eigene Bridge.
`cloud_setup.rs` richtet einen neuen Platz auf einem vorbereiteten Server ein; `place_cert.rs` besorgt ihm ein echtes
Let's-Encrypt-Zertifikat unter `<label>.p.bipagents.com`; `proxy_header.rs` lässt jeden Platz hinter einem SNI-Router
auf Port 443 antworten (viele Netze sperren andere Ports); `credit.rs` und `beta_measures.rs` sprechen mit dem
Guichet, dem Konto- und Abrechnungsdienst von Kerfy Studio (ein privates Repository, nicht Teil dieses hier).

## Die Hermes-Patches, die wir mitführen

Einige Änderungen, die die Apps brauchen, sind noch nicht in Hermes. Sie liegen in
[`hermes/patches/`](../hermes/patches/README.md) auf der festgelegten stabilen Version (`BASE`: v0.23.6), und der
Installer wendet sie an.

| Patch | Warum |
|---|---|
| 0005 Tresor füllt nach Browser-Neustart | Logins funktionieren weiter, nachdem der Browser des Agenten geschlossen war |
| 0007 `browser.vault_only` | Agenten mit eigenem sichtbarem Browser behalten den Tresor ohne Hermes' Browser |
| 0008 Zeitzone im Terminal, ohne Neustart übernommen | `date` und Skripte nennen die Zeit der Person; eine neue Zeitzone gilt sofort |
| 0009 Werkzeugsuche `!name`, kompakte Skill-Kategorien | die Token-Diät: manche Werkzeuge bleiben direkt, seltene Skills nur mit Namen |
| 0010 leere Antworten | Werkzeugaufrufe, die ein Modell als Text schreibt, werden echte Aufrufe; Wiederholungen ändern die Anfrage |
| 0011 Titel mit GLM | GLM antwortet auf Aufrufe ohne Denken leer, also fragen Titel nach « low » |
| 0013 MCP-Ergebnisse: Tresor-Passwörter entfernt | ein Passwort kommt nie über ein Werkzeugergebnis zum Modell zurück |
| 0015 Zeitanker | die aktuelle Uhrzeit reist mit jeder Nachricht |
| 0016 ein `message_agent`, der der Bridge | jede Nachricht zwischen Agenten geht durch die Prüfungen der Bridge |
| 0017 Adresseinträge | Tresor-Adressen tragen Name, Telefon und E-Mail |
| 0018 Gast-Runden | die Runde eines Angehörigen bekommt nur die Werkzeuge des Gastes und keine USER.md |
| 0020 Verbrauch pro Aufruf in der Runs-API | echte Kosten pro Modellaufruf, für Budgets |
| 0021 das Hauptgespräch bleibt das der App | das Hauptgespräch jedes Agenten behält Live-Anzeige und Verlauf |
| 0022 Werkzeuge in einer festen Reihenfolge | Agenten und Routinen teilen den Prompt-Cache des Anbieters |
| 0023 ein über Gespräche stabiler System-Prompt | der Prompt-Cache wirkt von einem Gespräch zum nächsten |
| 0024 Werkzeuge für eine Runde gesperrt | im Live-Anruf spricht der Agent, statt Dateien zu machen oder lange Arbeit zu starten |
| 0025 ein Doppelpunkt mitten im Satz hält die Antwort nicht mehr auf | französische Antworten kommen Wort für Wort |
| 0026 `todo.updated` in der Runs-API | die App zeigt die Aufgabenliste des Agenten, während er arbeitet |
| 0027 eine vom Sicherheitsfilter abgelehnte Runde sperrt ihr Gespräch nicht mehr | die nächste Nachricht wird nach einer Ablehnung beantwortet |

**Wie wir sie upstream bringen.** Die Serie ist ein Git-Branch auf Hermes, exportiert mit `scripts/hermes-patches.sh`
(`branch`, `export`, `check`): ein Commit pro Patch, stabile Namen, jedes Mal dieselben Bytes. Der Wechsel auf ein
neueres Hermes ist ein Rebase dieses Branches, dann eine neue `BASE`. Ein Patch fällt weg, sobald Hermes dasselbe
kann: 0001 (Clarify in der Runs-API) und 0004 (Bilder für Folgefragen behalten) gingen, als v0.22.5 eigene Lösungen
brachte; 0006 und 0019 gingen mit v0.23.1, da die Bridge Nachrichten zwischen Agenten und Routinen selbst trägt. 0005
ist upstream vorgeschlagen (NousResearch/hermes-agent#136660), der Fix zur Zeitumstellung ebenso (#146444); kleine,
allgemeine Patches (0027, 0025, 0020, 0026, 0011, 0017, `!name` aus 0009, 0013) sind die nächsten Kandidaten. Details pro Patch:
[`hermes/patches/README.md`](../hermes/patches/README.md).

</details>
