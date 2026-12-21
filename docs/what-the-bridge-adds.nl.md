[🇬🇧 English](what-the-bridge-adds.md) · [🇫🇷 Français](what-the-bridge-adds.fr.md) · [🇩🇪 Deutsch](what-the-bridge-adds.de.md) · [🇪🇸 Español](what-the-bridge-adds.es.md) · 🇳🇱 Nederlands

# De motor en de bridge van BipAgents

Sinds versie 1.3 bevat `bipbridge` de [eigen Rust-motor van BipAgents](../bridge-rs/src/agent_runtime/).
De motor roept het model aan, gebruikt hulpmiddelen en bewaart herinneringen en gesprekken. De bridge verbindt
de apps, stuurt meldingen en vraagt je toestemming. Een nieuwe installatie werkt zonder Hermes.

Gebruik je al [Hermes Agent](https://github.com/NousResearch/hermes-agent), het opensourceproject van Nous Research?
Kies de profielen waarvan beide motoren het geheugen en de gesprekken delen. Je externe hulpmiddelen en routines
blijven bij Hermes. BipAgents kopieert de routines niet en herstart je gateway niet. Had je 1.2 met je eigen Hermes
verbonden, dan [kies je zelf wanneer je overstapt](../installer/README.md#if-you-already-have-hermes).

## Hulpmiddelen en toestemming

De motor controleert de toegang tot hulpmiddelen (`tools.rs`) en isoleert opdrachten waar mogelijk (`sandbox_exec.rs`). Naast Hermes werken opdrachten alleen in een sandbox. De kluis en de livebrowser vereisen isolatie. De bridge bewaart je keuzes in `approvals_log.rs`.

## De telefoon eerst

- **Stem.** `live_calls.rs` voert de Live-gesprekken; `textproc.rs` knipt
  markdown in zinnen; `tts.rs` plant de engines (Pocket TTS op de CPU, of de eigen stemserver van de
  persoon); `voices.rs` geeft elke agent zijn stem. De tekst wordt op spraak voorbereid: `numbers_fr.rs`,
  `speech_intl.rs` (Engels, Spaans, Duits, Nederlands), `durations.rs`, `pronounce.rs`, `pronunciations.rs`.
- **Live-gesprekken.** `live_brief.rs` begint een gesprek met een korte samenvatting van de conversatie in plaats van
  100k tokens geschiedenis; `live_calls.rs` zet terug in de conversatie wat het gesprek heeft gedaan.
- **Meldingen.** `push.rs` (APNs, `apns.rs`; Android, `fcm.rs`) verzegelt de naam van de agent en zijn woorden voor de
  sleutel van de telefoon (`push_runs/seal.rs`), met alleen een neutrale regel leesbaar: Apple, Google en de relay
  zien ze nooit; `relay.rs` en de aparte [`relay/`](../relay/) sturen de meldingen van elke installatie door.
  `runs.rs` maakt van een goedkeuring waar niemand naar kijkt een melding; `agent_notify.rs` stelt dat per agent in;
  `live_activities.rs` toont lang werk op het vergrendelscherm en in het Dynamic Island.
- **Niets kwijt.** `outbox.rs` en `cronwatch.rs` zetten berichten van agents en het antwoord van elke routine in een
  outbox (`store.rs`), met de audio klaar.
- **Thuis bereiken.** Via Tailscale, of `lan.rs`: een vastgepinde HTTPS-deur op het lokale netwerk als internet
  wegvalt. `device_keys.rs` geeft elk apparaat een eigen sleutel; `guard.rs` telt foute sleutels.

## Meerdere agents per persoon

- `agents_admin.rs` maakt, wijzigt en verwijdert agents vanuit de app; `agent_pool.rs` houdt reserveprofielen klaar
  zodat een nieuwe agent in ongeveer 2 seconden klaarstaat; `souls.rs` geeft elk soort agent zijn
  startpersoonlijkheid; `guide.rs` en `guide_team.rs` stellen de eerste agents of een heel team voor in één kaart;
  `agent_groups.rs` deelt ze in (Privé, Werk…).
- `browsers.rs` draait de echte Chrome van elke agent in een eigen container; `browser_mcp.rs` start de tools pas
  bij gebruik; `desktop.rs`, `desktop_page.rs` en `desktop_read.rs` tonen hem in de app en laten de persoon het
  overnemen.

## Veiligheid

- **Wat naar buiten gaat.** `send_check.rs` en `send_guard.rs`: het web is vrij, zonder kaart om goed te keuren, maar
  een snelle controle (zonder modelaanroep) weigert een site op de openbare phishing- en oplichtingslijsten, en ook een
  kaartnummer, een API-sleutel, een privésleutel of een lang gecodeerd blok dat in een formulier of een adres naar
  buiten zou gaan; de agent zegt het in één zin. `heavy_work.rs` laat agents vragen voor grote installaties of builds op
  gedeelde servers; `body_limit.rs` begrenst verzoeken; `beneath.rs` houdt de bestandstoegang van een sandbox binnen
  zijn map.
- **Betalingen.** `cards.rs`, `card_pay.rs`, `card_fill.rs`: begrensde virtuele kaarten, elke betaling goedgekeurd;
  `handover.rs`: « de agent bereidt voor, jij betaalt »; `link_wallet.rs`: de Link-wallet van Stripe in de VS en
  Canada.

## Geheugen, Notitieboek, kamers en gezin

- `notebook/` is het Notitieboek: mensen, onderwerpen, taken, dossiers en reizen waarover de persoon zijn agents
  vertelde, geordend en leesbaar; `archives/` indexeert grote stapels documenten; `message_search.rs` zoekt in alle
  gesprekken.
- `rooms.rs`, `rooms_handoff.rs`, `rooms_memory.rs`, `rooms_remote.rs`: groepsgesprekken tussen agents, ook met de
  agent van een familielid.
- `households.rs` (met `door_tls.rs`) koppelt bewust twee installaties; `family_agent.rs`, `family_news.rs`,
  `agent_shares.rs`, `meet.rs`: een gezamenlijke gezinsagent, nieuws pas na toestemming doorgegeven, gedeelde agents,
  twee agents die een datum vinden. `read_shares.rs`, `project_agent.rs`, `friends_cards.rs` (met `shared_expenses.rs`) en `templates.rs` (met
  `templates_scrub.rs`) delen een gesprek alleen-lezen, de agent van een gelegenheid of een agent als sjabloon.

## Connectors en jouw gegevens

- Mail: `mailbox.rs` (elke IMAP-mailbox), `mail_scan.rs`, `mail_tidy.rs`; een eigen adres voor een agent:
  `agent_email.rs`, `agent_email_smtp.rs`.
- Telefoongegevens, alleen gedeeld met gekozen agents: `calendar.rs`, `caldav.rs`, `contacts.rs`, `reminders.rs`,
  `health.rs`, `phone_asks.rs`, `phone_rights.rs`.
- Importeren: `notes_import.rs`, `whatsapp_import/`, `assistant_import.rs` (een agent uit een andere assistent).
- Diensten: `services.rs` (MCP-servers uit de catalogus van de app), `connections.rs` (inloggen met OAuth 2.1, geen
  sleutel te plakken), `connectors.rs` en `connectors_run.rs` (connectors die een agent schrijft, uitgevoerd in zijn
  sandbox), `watchers.rs`.
- Tools die elke agent via MCP krijgt (`agent_tools.rs`, `mcp_sessions.rs`): audio en podcasts, `weather.rs`,
  `routes.rs`, kaarten.

## Bestanden, pagina's en kaarten

- `files.rs` zet wat de persoon stuurt (ook via het deelmenu) waar de sandbox van de agent het kan lezen;
  `files_kept.rs` bepaalt hoelang. `media.rs`, `sent_files.rs`, `give_file.rs`, `made_files.rs` en `cited_files.rs`
  zorgen dat een bestand dat de agent maakt of noemt echt bij de persoon aankomt.
- `pages.rs`: dashboards, trackers en kleine tools die de agent als één HTML-bestand schrijft, vóór het tonen
  vergrendeld met een Content-Security-Policy (geen netwerk, geen formulieren).
- `maps.rs`, `map_tiles.rs`, `map_route.rs`: OpenStreetMap-kaarten via de bridge, interactieve kaarten, echte routes
  over de straten; `favicons.rs` haalt site-iconen op zodat de telefoon dat niet hoeft.

## Zelfstandig werk

- `jobs.rs`: achtergrondtaken met een vooraf gekozen budget, de tokens achteraf getoond, pauzeren en hervatten;
  `handback.rs` brengt het verslag terug naar het gesprek waar het vandaan kwam.
- `cronwatch.rs` levert het antwoord van elke routine in de app; `autonomous.rs` toont alles wat agents doen zonder dat
  het gevraagd is; `storage_watch.rs` laat agents vragen wat ze moeten bewaren; `space_tidy.rs` ruimt vanzelf op wat
  tijdelijk is in hun ruimte (oude concepten, de map van een afgeronde taak, oude downloads, caches), nooit de bestanden
  van de persoon; `feature_tips.rs` laat functies geleidelijk ontdekken.

## Kostenbeheersing

- `model_route.rs` legt één aanbieder vast bij EUrouter zodat diens promptcache werkt (invoer uit de cache tegen
  ongeveer 17,5 % van de prijs); `model_choice.rs` laat zelfhosters per agent een model kiezen.

- Als het weektegoed en het bijgekochte tegoed op zijn, pauzeert `credit.rs`
  automatische taken. De bridge laat gesprekken nog steeds door.

## Oudere installaties met Hermes

De vergelijking en de patches gaan over versie 1.2 met de Hermes-gateway. De Rust-motor heeft deze patches niet nodig.

<details>
<summary>1.2 · Hermes Agent</summary>

## In één oogopslag

| Gebied | Alleen Hermes | Hermes + andere clients | BipAgents-bridge |
|---|---|---|---|
| Ermee praten | terminal, chatgateways, Runs-API | een chatvenster (desktop-app, Telegram…) | apps voor iPhone, iPad en Android, spraakberichten, handsfree Live-gesprekken |
| Stemmen | geen | geen, of die van het platform | een stem per agent, zin voor zin terwijl het antwoord binnenkomt, tekst voorbereid op spraak in 5 talen |
| Buiten de app | de berichten van de gateway | de meldingen van het platform | pushmeldingen waarvan de tekst verzegeld is voor je telefoon, goedkeuringen en vragen vanaf het vergrendelscherm, Live Activities |
| Meerdere agents | profielen, met de hand ingesteld | meestal één agent tegelijk | agents in 2 s gemaakt vanuit de app, elk met een eigen sandbox, browser, tools, stem en geheugentaal |
| Browsen | een browsertool | hetzelfde | de echte Chrome van elke agent, live te volgen en over te nemen vanaf de telefoon |
| Veiligheid | goedkeuringen, `approvals.deny`, docker-sandbox | hetzelfde | goedkeuringen altijd gevraagd en helder verwoord, sandboxen zonder jouw mappen, bekende gevaarlijke sites en lekkende geheimen geblokkeerd, agents onderling beperkt, kluis die alleen schrijft, lusrem |
| Geheugen | geheugenbestanden, skills | hetzelfde | een leesbaar Notitieboek, geheugeneditor, gedeeld geheugen, groepsgesprekken, gezinsagents |
| Jouw gegevens | wat tools bereiken | hetzelfde | mailboxen, agenda's, contacten, herinneringen, gezondheid, import van notities en WhatsApp, connectors met OAuth |
| Resultaten | tekst en bestanden | tekst en bestanden | vergrendelde offline pagina's, kaarten, podcasts, bestanden afgeleverd waar de agent ze ook schreef |
| Zelfstandig werk | cronjobs | hetzelfde | achtergrondtaken met budget, wachters, het antwoord van elke routine in de app, één lijst van alles wat vanzelf loopt |
| Kosten | wat het model kost | hetzelfde | tokendieet, vaste aanbieder voor de cache, verbruik per aanroep, tegoed, budgetten, slaapstand |
| Installeren en bewaren | installatie, daarna met de hand instellen | hetzelfde | één commando, updates, back-ups, herstel, verhuizen tussen servers |
| Gehost aanbod | — | — | een plek per persoon op de servers van Kerfy Studio: eigen certificaat, een deur op poort 443, tegoed en back-ups |

## Installatie, back-ups en verhuizen

- De installer ([`installer/`](../installer/)) zet Hermes, de bridge, stemmen en sandboxen met één commando op en
  houdt ze bij. `place_backup.rs` toont back-ups en hun sleutel; `place_import.rs` haalt je eigen Hermes binnen;
  `place_move.rs` verhuist een plek naar een andere server; `ssh_keys.rs` houdt de plekken van het aanbod
  dicht voor SSH.
- `space.rs`: de opslag van een plek versleuteld in rust (standaard uit).

## Het alles-in-één-aanbod

Op de servers van Kerfy Studio krijgt elke persoon een **plek**: een eigen account, Hermes en bridge.
`cloud_setup.rs` richt een nieuwe plek in op een voorbereide server; `place_cert.rs` haalt er een echt
Let's Encrypt-certificaat voor onder `<label>.p.bipagents.com`; `proxy_header.rs` laat elke plek antwoorden op poort
443 achter een SNI-router (veel netwerken blokkeren andere poorten); `credit.rs` en `beta_measures.rs` praten met de
guichet, de account- en factuurdienst van Kerfy Studio (een privé-repository, geen deel van deze).

## De Hermes-patches die we meedragen

Een paar wijzigingen die de apps nodig hebben, zitten nog niet in Hermes. Ze staan in
[`hermes/patches/`](../hermes/patches/README.md), bovenop de vastgezette stabiele versie (`BASE`: v0.23.6), en de
installer past ze toe.

| Patch | Waarom |
|---|---|
| 0005 kluis vult in na herstart van de browser | logins blijven werken nadat de browser van de agent dicht was |
| 0007 `browser.vault_only` | agents met een eigen zichtbare browser houden de kluis zonder de browser van Hermes |
| 0008 tijdzone in de terminal, gevolgd zonder herstart | `date` en scripts geven de tijd van de persoon; een nieuwe tijdzone geldt meteen |
| 0009 toolzoeken `!naam`, compacte skillcategorieën | het tokendieet: sommige tools direct, zeldzame skills alleen bij naam |
| 0010 lege antwoorden | toolaanroepen die een model als tekst schrijft worden echte aanroepen; nieuwe pogingen veranderen het verzoek |
| 0011 titels met GLM | GLM antwoordt leeg op aanroepen zonder denken, dus titels vragen om « low » denken |
| 0013 MCP-resultaten: kluiswachtwoorden gewist | een wachtwoord komt nooit via een toolresultaat terug bij het model |
| 0015 tijdanker | de huidige tijd reist mee met elk bericht |
| 0016 één `message_agent`, die van de bridge | elk bericht tussen agents gaat langs de controles van de bridge |
| 0017 adresitems | kluisadressen hebben een naam, telefoon en e-mail |
| 0018 gastbeurten | de beurt van een familielid krijgt alleen de tools van de gast en geen USER.md |
| 0020 verbruik per aanroep in de Runs-API | de echte kosten per modelaanroep, voor budgetten |
| 0021 het hoofdgesprek blijft dat van de app | het hoofdgesprek van elke agent houdt live antwoorden en zijn geschiedenis |
| 0022 tools in één vaste volgorde | agents en routines delen de promptcache van de provider |
| 0023 een systeemprompt die stabiel blijft tussen gesprekken | de promptcache werkt van het ene gesprek naar het volgende |
| 0024 tools geweigerd voor één beurt | in een Live-gesprek praat de agent in plaats van bestanden te maken of lang werk te starten |
| 0025 een dubbele punt midden in een zin houdt het antwoord niet meer op | Franse antwoorden komen woord voor woord |
| 0026 `todo.updated` in de Runs-API | de app toont de takenlijst van de agent terwijl hij werkt |
| 0027 een beurt die het veiligheidsfilter weigert, blokkeert zijn gesprek niet meer | het volgende bericht krijgt na een weigering antwoord |

**Hoe we ze upstream brengen.** De reeks is een git-branch op Hermes, geëxporteerd met `scripts/hermes-patches.sh`
(`branch`, `export`, `check`): één commit per patch, vaste namen, elke keer dezelfde bytes. Naar een nieuwere Hermes
gaan is een rebase van die branch en daarna een nieuwe `BASE`. Een patch verdwijnt zodra Hermes hetzelfde kan: 0001
(clarify in de Runs-API) en 0004 (afbeeldingen bewaard voor vervolgvragen) vielen weg toen v0.22.5 eigen versies
kreeg; 0006 en 0019 vielen weg met v0.23.1, omdat de bridge berichten tussen agents en routines zelf draagt. 0005 is
upstream voorgesteld (NousResearch/hermes-agent#136660), de fix voor de klokwissel ook (#146444); kleine, algemene
patches (0027, 0025, 0020, 0026, 0011, 0017, `!naam` uit 0009, 0013) zijn de volgende kandidaten. Details per patch:
[`hermes/patches/README.md`](../hermes/patches/README.md).

</details>
