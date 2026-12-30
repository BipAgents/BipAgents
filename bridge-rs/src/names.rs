//! The app's things by their names in the person's language (Alex, 2026-11-01: at his wife's place, in English, her
//! agents still said « in your Carnet (Notebook) »). The bridge's texts for the models are in English but named the
//! app's parts by their French names (« Carnet », « Boîte », « Tâches de fond »…), and the models repeated them. The
//! names decided on 2026-10-22 for the Carnet: Notebook, Notizbuch, Cuaderno; the others are the apps' own (iOS
//! Localizable.xcstrings, Android values*/strings.xml), so the agent says what the person reads on their screen.
//!
//! `localize` puts them in a text written for the model (the souls' blocks: souls.rs `for_language`; the tools'
//! descriptions and results: agent_tools.rs, card_pay.rs `serve`; the background tasks' instructions: jobs.rs) for an
//! agent writing in another language than French; French texts are left as they are. The tools' own names
//! (`notebook_write`…) are identifiers and stay. A Carnet's page and folder names are the person's data: never renamed
//! (a Carnet takes the place's language when it is made: notebook/mod.rs `WORDS`); the language block tells the agent
//! to say them in the person's language (`RULE`).
//!
//! No Python counterpart.

use std::sync::LazyLock;

use regex::{Captures, Regex};

#[derive(Debug)]
pub struct Names {
    pub lang: &'static str,
    /// « Carnet ».
    pub notebook: &'static str,
    /// « Boîte »: the agents' messages, cards and reports.
    pub inbox: &'static str,
    /// « Tâches de fond ».
    pub background_tasks: &'static str,
    /// « Tâche de fond terminée », « … en pause » (an archive's extraction's pushes, archives/records_fill.rs).
    pub task_done: &'static str,
    pub task_paused: &'static str,
    /// The agent's word in the conversation that asked, for a task waiting long for room (jobs.rs `tell_long_waits`):
    /// `{title}`, the task's.
    pub task_waiting: &'static str,
    pub task_model_wait: &'static str,
    /// A task's failure after 12 h without the model service (jobs.rs `resume_after_model`), shown to the person.
    pub task_model_gave_up: &'static str,
    /// « Rappels » (the phone's reminders).
    pub reminders: &'static str,
    /// « Réglages ».
    pub settings: &'static str,
    /// « Applis et outils » (the ⊞+ button: every tool and connection).
    pub apps_tools: &'static str,
    /// « Coffre » (in « Réglages »).
    pub vault: &'static str,
    /// « Coordonnées » (the vault's contact details).
    pub contact_details: &'static str,
    /// « Documents en ligne » (in « Applis et outils »: Google Drive, OneDrive, Dropbox).
    pub online_documents: &'static str,
    /// « Paiements par tes agents ».
    pub agent_payments: &'static str,
    /// « Archives » (the documents kept for the person: archives/).
    pub archives: &'static str,
    /// « Fiches » (the Carnet's records).
    pub records: &'static str,
    /// « veilleur », « connecteur ».
    pub watcher: &'static str,
    pub connector: &'static str,
    /// « Google Agenda ».
    pub google_calendar: &'static str,
    /// The background task that fills the Carnet (notebook/fill.rs): « Remplir le Carnet ».
    pub fill_notebook: &'static str,
    /// After it, the person's other agents told: « Léa est au courant », « … sont au courant ».
    pub knows: (&'static str, &'static str),
    /// A link to an archived document in a fact: « [[archive:…|voir le document]] ».
    pub see_document: &'static str,
}

pub const NAMES: [Names; 4] = [
    Names {
        lang: "fr",
        notebook: "Carnet",
        inbox: "Boîte",
        background_tasks: "Tâches de fond",
        task_done: "Tâche de fond terminée",
        task_paused: "Tâche de fond en pause",
        task_waiting: "Je n'ai pas encore pu m'y mettre : trop de choses tournent en ce moment. Je m'y mets tout seul dès qu'il y aura de la place.",
        task_model_wait: "Le service ne répond pas pour l’instant. Je reprendrai ta tâche dès qu’il revient.",
        task_model_gave_up: "Le service n’a pas répondu pendant 12 heures, j’ai arrêté cette tâche.",
        reminders: "Rappels",
        settings: "Réglages",
        apps_tools: "Applis et outils",
        vault: "Coffre",
        contact_details: "Coordonnées",
        online_documents: "Documents en ligne",
        agent_payments: "Paiements par tes agents",
        archives: "Archives",
        records: "Fiches",
        watcher: "veilleur",
        connector: "connecteur",
        google_calendar: "Google Agenda",
        fill_notebook: "Remplir le Carnet",
        knows: ("est au courant", "sont au courant"),
        see_document: "voir le document",
    },
    Names {
        lang: "en",
        notebook: "Notebook",
        inbox: "Inbox",
        background_tasks: "Background tasks",
        task_done: "Background task done",
        task_paused: "Background task paused",
        task_waiting: "I couldn't get to it yet: too much is running right now. I'll start by myself as soon as there's room.",
        task_model_wait: "The service isn't answering right now. I'll pick your task back up as soon as it's back.",
        task_model_gave_up: "The service didn't answer for 12 hours, so I stopped this task.",
        reminders: "Reminders",
        settings: "Settings",
        apps_tools: "Apps and tools",
        vault: "Vault",
        contact_details: "Contact details",
        online_documents: "Online documents",
        agent_payments: "Payments by your agents",
        archives: "Archives",
        records: "Records",
        watcher: "watcher",
        connector: "connector",
        google_calendar: "Google Calendar",
        fill_notebook: "Fill the Notebook",
        knows: ("knows", "know"),
        see_document: "see the document",
    },
    Names {
        lang: "de",
        notebook: "Notizbuch",
        inbox: "Eingang",
        background_tasks: "Hintergrundaufgaben",
        task_done: "Hintergrundaufgabe erledigt",
        task_paused: "Hintergrundaufgabe pausiert",
        task_waiting: "Ich bin noch nicht dazu gekommen: Gerade läuft zu viel. Ich fange von selbst an, sobald wieder Platz ist.",
        task_model_wait: "Der Dienst antwortet gerade nicht. Ich setze deine Aufgabe fort, sobald er wieder da ist.",
        task_model_gave_up: "Der Dienst hat 12 Stunden lang nicht geantwortet, ich habe diese Aufgabe beendet.",
        reminders: "Erinnerungen",
        settings: "Einstellungen",
        apps_tools: "Apps und Werkzeuge",
        vault: "Tresor",
        contact_details: "Kontaktdaten",
        online_documents: "Online-Dokumente",
        agent_payments: "Zahlungen durch deine Agenten",
        archives: "Archive",
        records: "Unterlagen",
        watcher: "Wächter",
        connector: "Connector",
        google_calendar: "Google Kalender",
        fill_notebook: "Notizbuch füllen",
        knows: ("weiß Bescheid", "wissen Bescheid"),
        see_document: "Dokument ansehen",
    },
    Names {
        lang: "es",
        notebook: "Cuaderno",
        inbox: "Buzón",
        background_tasks: "Tareas en segundo plano",
        task_done: "Tarea en segundo plano terminada",
        task_paused: "Tarea en segundo plano en pausa",
        task_waiting: "Todavía no he podido ponerme: ahora mismo hay demasiado en marcha. Empezaré yo solo en cuanto haya sitio.",
        task_model_wait: "El servicio no responde ahora mismo. Retomaré tu tarea en cuanto vuelva.",
        task_model_gave_up: "El servicio no respondió durante 12 horas, así que detuve esta tarea.",
        reminders: "Recordatorios",
        settings: "Ajustes",
        apps_tools: "Apps y herramientas",
        vault: "Caja fuerte",
        contact_details: "Datos de contacto",
        online_documents: "Documentos en línea",
        agent_payments: "Pagos por tus agentes",
        archives: "Archivos",
        records: "Registros",
        watcher: "vigilante",
        connector: "conector",
        google_calendar: "Google Calendar",
        fill_notebook: "Rellenar el Cuaderno",
        knows: ("está al tanto", "están al tanto"),
        see_document: "ver el documento",
    },
];

/// The bridge's four languages for what a person reads: « fr », « en », « de » or « es » from any code (« fr-FR »,
/// « Deutsch »…); another language (« nl »…) reads English, as the apps do.
pub fn lang(code: &str) -> &'static str {
    names(code).lang
}

/// The language a person reads the bridge's own words in (cards, states, notices): `agent`'s (its personality's),
/// else the place's (`notebook::known_language`), in `lang`'s four; nobody knows it (no Carnet, no personality, no
/// browser language): French, as these words always were (not validated otherwise, 07/12).
pub fn person_lang(config: &crate::config::Config, agent: Option<&str>) -> &'static str {
    let own = agent
        .and_then(|a| config.agent(Some(a)))
        .and_then(|a| crate::agents_admin::read_soul(config, a).ok())
        .and_then(|soul| crate::souls::split_language(&soul).1);
    match own.or_else(|| crate::notebook::known_language(config)) {
        Some(code) => lang(&code),
        None => "fr",
    }
}

/// The names in `lang` (« fr-FR », « Deutsch »… as `souls::agent_language` reads them); English for another language.
pub fn names(lang: &str) -> &'static Names {
    let code = crate::souls::agent_language(Some(lang));
    NAMES.iter().find(|n| n.lang == code).unwrap_or(&NAMES[1])
}

/// The French names in the bridge's texts for the models, each with its counterpart: the longest first.
fn table(n: &'static Names) -> [(&'static str, &'static str); 13] {
    [
        ("Remplir le Carnet", n.fill_notebook),
        ("|voir le document]]", n.see_document),
        ("Paiements par tes agents", n.agent_payments),
        ("Documents en ligne", n.online_documents),
        ("Applis et outils", n.apps_tools),
        ("Tâches de fond", n.background_tasks),
        ("Google Agenda", n.google_calendar),
        ("Coffre", n.vault),
        ("Coordonnées", n.contact_details),
        ("« Archives »", n.archives),
        ("Réglages", n.settings),
        ("Rappels", n.reminders),
        ("Boîte", n.inbox),
    ]
}

/// The French names `localize` changes, as one pattern (whole words). « Carnet » apart: it is followed by what tells
/// a person's own French or Spanish words (« Carnet de vaccination », « carnet de conducir ») and the phone
/// reminders' mark (« BipAgents · Carnet ^t… », read back by the apps), which stay.
static FRENCH: LazyLock<Regex> = LazyLock::new(|| {
    let words: Vec<String> = table(&NAMES[0])
        .iter()
        .map(|(french, _)| {
            let word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
            let (start, end) = (word(french.chars().next()), word(french.chars().last()));
            format!("{}{}{}", if start { r"\b" } else { "" }, regex::escape(french), if end { r"\b" } else { "" })
        })
        .collect();
    Regex::new(&format!(r"{}|\bCarnet\b(\s+(?:del?\b|d['’])|\s*\^)?", words.join("|"))).expect("valid regex")
});

/// Android's local calendar, also used when the bridge does not know which phone is reading.
pub const PHONE_CALENDAR: [&str; 4] = ["Calendrier du téléphone", "Phone calendar", "Handykalender", "Calendario del teléfono"];

/// The app's buttons and switches a text for the model quotes (« Essayer », « Qui peut écrire à qui »…), as each app
/// shows them (Localizable.xcstrings, values*/strings.xml), in `NAMES`' order: fr, en, de, es (Alex, 2026-11-01: an
/// English agent told of the card « Essayer / Plus tard / Pas pour moi » said it so). Only a whole quote changes:
/// « Santé » the switch, not « Domaines/Santé » a Carnet page.
pub const LABELS: [[&str; 4]; 30] = [
    ["Essayer / Plus tard / Pas pour moi", "Try it / Later / Not for me", "Ausprobieren / Später / Nichts für mich",
        "Probar / Más tarde / No es para mí"],
    ["Essayer", "Try it", "Ausprobieren", "Probar"],
    ["Plus tard", "Later", "Später", "Más tarde"],
    ["Pas pour moi", "Not for me", "Nichts für mich", "No es para mí"],
    // 1.2 (Alex 28/11): « Isoler » in place of « Qui peut écrire à qui », and the family's agent's own switch
    ["Isoler", "Isolate", "Isolieren", "Aislar"],
    ["Parle à tes agents", "Talks to your agents", "Spricht mit deinen Agenten", "Habla con tus agentes"],
    ["Météo", "Weather", "Wetter", "Tiempo"],
    ["Santé", "Health", "Gesundheit", "Salud"],
    ["Envoyer", "Send", "Senden", "Enviar"],
    ["Modifier le mot de passe", "Change the password", "Passwort ändern", "Cambiar la contraseña"],
    ["Payer dans le navigateur de l'agent", "Pay in the agent’s browser", "Im Browser des Agenten bezahlen",
        "Pagar en el navegador del agente"],
    // the tiles and rows the tools' refusals point to (Applis et outils › « Tes boîtes mail »…; Réglages › Coffre › « Paiements par tes agents »)
    ["Mails", "Mail", "Mails", "Correo"],
    ["Tes boîtes mail", "Your mailboxes", "Deine Postfächer", "Tus buzones"],
    ["Calendrier iPhone", "iPhone calendar", "iPhone-Kalender", "Calendario del iPhone"],
    PHONE_CALENDAR,
    ["Contacts", "Contacts", "Kontakte", "Contactos"],
    ["Routines", "Routines", "Routinen", "Rutinas"],
    ["Ajouter des fichiers", "Add files", "Dateien hinzufügen", "Añadir archivos"],
    // the cards' answers (Alex 24/12, his phone in English: « it's waiting for your « Oui » in the app »)
    ["Oui", "Yes", "Ja", "Sí"],
    ["Non", "No", "Nein", "No"],
    ["Oui, payer", "Yes, pay", "Ja, bezahlen", "Sí, pagar"],
    ["Non merci", "No thanks", "Nein danke", "No, gracias"],
    ["Prévoir", "Set it up", "Einplanen", "Programarlo"],
    ["Panier prêt", "Cart ready", "Warenkorb fertig", "Carrito listo"],
    ["Prendre la main", "Take over", "Übernehmen", "Tomar el control"],
    ["Créer un agent", "Create an agent", "Agent erstellen", "Crear un agente"],
    ["Venir d’un autre assistant", "Coming from another assistant", "Von einem anderen Assistenten kommen",
        "Venir de otro asistente"],
    // the Carnet's own page and its summary (notebook/mod.rs `WORDS`), and what a watcher is to the person
    ["Toi", "You", "Du", "Tú"],
    ["En bref", "In brief", "Kurz gesagt", "En resumen"],
    ["un veilleur", "a watcher", "ein Wächter", "un vigilante"],
];

/// A quoted label of `LABELS` (its spaces kept).
static QUOTED: LazyLock<Regex> = LazyLock::new(|| {
    let labels: Vec<String> = LABELS.iter().map(|l| regex::escape(l[0])).collect();
    Regex::new(&format!(r"«([\s\u{{a0}}\u{{202f}}]*)({})([\s\u{{a0}}\u{{202f}}]*)»", labels.join("|")))
        .expect("valid regex")
});

/// Marks a quote of the person's own name for something (an archive « Mails », a routine « Météo »): `localize` never
/// turns it into an app label (09/12 battery: an archive named « Mails » was told to an English agent as « Mail », which
/// then named no archive). Taken out of every text `localize`, `localize_tools` and `localize_result` give back.
const OWN: char = '\u{2063}';

/// The person's own `name` quoted « … » for a text to the model, kept as it is in every language.
pub fn own(name: &str) -> String {
    format!("«{OWN} {name} »")
}

/// `text`, written for a model, with the app's names and quoted labels in `lang` (French: as it is). A quote made by
/// `own` stays as the person wrote it.
pub fn localize(text: &str, lang: &str) -> String {
    let text = translated(text, lang);
    if text.contains(OWN) { text.replace(OWN, "") } else { text }
}

/// `text` with « in the language of their message » named. Left to guess, GLM wrote French to an English person who asked
/// about Lille or Bordeaux (26/12, two answers of five with no French word left in what it reads).
pub fn in_theirs(text: &str, lang: &str) -> String {
    let named = crate::souls::language_name(&crate::souls::agent_language(Some(lang)));
    let named = format!("in {named} (or the language of their message, if it is another)");
    text.replace("in the language of their message", &named)
}

fn translated(text: &str, lang: &str) -> String {
    let (n, text) = (names(lang), in_theirs(text, lang));
    if n.lang == "fr" || !(FRENCH.is_match(&text) || QUOTED.is_match(&text)) {
        return text;
    }
    let column = NAMES.iter().position(|x| x.lang == n.lang).unwrap_or(1);
    let text = QUOTED.replace_all(&text, |c: &Captures| {
        let label = LABELS.iter().find(|l| l[0] == &c[2]).map_or(&c[2], |l| l[column]);
        format!("«{}{label}{}»", &c[1], &c[3])
    });
    FRENCH
        .replace_all(&text, |c: &Captures| {
            let found = &c[0];
            if c.get(1).is_some() {
                return found.to_string(); // « Carnet de … », the reminders' mark
            }
            if found == "Carnet" {
                return n.notebook.to_string();
            }
            match table(n).iter().find(|(french, _)| *french == found) {
                Some(("« Archives »", name)) => format!("« {name} »"),
                Some(("|voir le document]]", name)) => format!("|{name}]]"),
                Some((_, name)) => name.to_string(),
                None => found.to_string(),
            }
        })
        .into_owned()
}

/// Every description of a tool list (`tools/list`), its parameters' too, through `localize`.
pub fn localize_tools(tools: &mut [serde_json::Value], lang: &str) {
    fn walk(value: &mut serde_json::Value, lang: &str) {
        match value {
            serde_json::Value::Object(map) => {
                for (key, v) in map.iter_mut() {
                    match v {
                        serde_json::Value::String(s) if key == "description" => {
                            *s = localize(s, lang);
                        }
                        _ => walk(v, lang),
                    }
                }
            }
            serde_json::Value::Array(items) => items.iter_mut().for_each(|v| walk(v, lang)),
            _ => {}
        }
    }
    tools.iter_mut().for_each(|t| walk(t, lang));   // (French too: `own`'s marks come out)
}

/// A tool's result (`{"content": [{"type": "text", "text"}…]}`): its texts through `localize`.
pub fn localize_result(result: &mut crate::Dict, lang: &str) {
    if let Some(serde_json::Value::Array(items)) = result.get_mut("content") {
        for item in items {
            if let Some(serde_json::Value::String(text)) = item.get_mut("text") {
                *text = localize(text, lang);
            }
        }
    }
}

/// The language block's sentence on names, for an agent writing in another language than French (souls.rs).
pub fn rule(lang: &str) -> Option<String> {
    let n = names(lang);
    (n.lang != "fr").then(|| {
        format!(
            "Call the app's parts by the names your person sees in {}: the {}, the {}, {}, {}, the {}, {}; never by \
             another language's names, even when a tool or a page uses them. Your person's own pages and folders keep \
             their exact names in tool calls; in your words, say them in your person's language.",
            crate::souls::language_name(n.lang),
            n.notebook,
            n.inbox,
            n.background_tasks,
            n.reminders,
            n.vault,
            n.settings
        )
    })
}

/// The agent's language (its personality's language block, else the place's): « fr », « en », « de », « es »…
pub fn agent_language(config: &crate::config::Config, agent: &str) -> String {
    match config.agent(Some(agent)) {
        Some(a) => crate::handback::language_of(config, a),
        None => crate::notebook::language(config),
    }
}

/// « Carnet » as `agent` calls it, for a note that also carries people's words (`localize` would change theirs).
pub fn notebook_of(config: &crate::config::Config, agent: &str) -> &'static str {
    names(&agent_language(config, agent)).notebook
}

#[cfg(test)]
pub(crate) use tests::english_lines;

/// A French word in `text`, the app's French names among them, for a person who reads `lang` (« la », « un »… are Spanish
/// too, « des » German). The apps' strings have their own check (scripts/french-names-check.py).
#[cfg(test)]
pub fn french_said(text: &str, lang: &str) -> Option<String> {
    static WORDS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:je|j'|c'est|d'|mes|ton|ta|tes|toi|les|une|des|du|pour|dans|sur|qui|sont|tous|lundi|quand|avec|oui|payer|cuisine|agenda|maison|le|la|et|un|au|moi|dis|rappelle|ce|cet|cette|prochain|mardi|samedi|demain|noté|perso|courses?|billets?|heure|cartes?|livraison|pointure|taille|carnet|boîte|tâches?|rappels|réglages|coffre|coordonnées|veilleur|fiches|prévoir|panier)\b|[êèçàùœ]").unwrap());
    let theirs: &[&str] = match lang {
        "de" => &["des", "du", "es"],
        "es" => &["la", "un", "carnet", "perso", "agenda", "tu", "les", "des", "es", "au", "sur"],
        _ => &[],
    };
    WORDS.find_iter(text).map(|m| m.as_str().to_string()).find(|w| !theirs.contains(&w.to_lowercase().as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Alex 26/12, his phone in English: « Je relance un comparatif… », « take over (« Prendre la main ») ». A model says
    /// what its texts quote: no English text of the bridge (a tool, a rule, a result, a note) quotes French but the app's
    /// labels, which `localize` puts in the agent's language; and the engine's, the browser helper's and the proxy's,
    /// which don't go through it, quote none.
    /// The lines of the product's source that hold English prose, each with its file.
    pub(crate) fn english_lines() -> Vec<(String, String)> {
        fn sources(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                let (path, name) = (entry.path(), entry.file_name().to_string_lossy().into_owned());
                if name.contains("test") || name.contains("bench") { continue; }
                if path.is_dir() { sources(&path, out) } else if name.ends_with(".rs") { out.push(path) }
            }
        }
        let re = |r: &str| Regex::new(r).unwrap();
        let english = re(r"\b(?:the|your|you|and|with|never|person|their|for|not|this|when|it)\b");
        // the comments out, a text written on several lines on one
        let joins = [(re(r"(?m)^\s*//.*$"), ""), (re(r"(?m)\s// .*$"), ""), (re(r"\\\n\s*"), ""), (re("\",\\n\\s*\""), "")];
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut files = Vec::new();
        sources(&root.join("src"), &mut files);
        assert!(files.len() > 300, "{}", files.len());
        sources(&root.join("egress/src"), &mut files);
        let mut lines = Vec::new();
        for path in files {
            let source = std::fs::read_to_string(&path).unwrap();
            let mut text = source.split("\n#[cfg(test)]\nmod ").next().unwrap().to_string();
            for (what, by) in &joins {
                text = what.replace_all(&text, *by).into_owned();
            }
            let shown = path.strip_prefix(root).unwrap().to_string_lossy().into_owned();
            lines.extend(text.lines().filter(|l| english.find_iter(l).count() > 2).map(|l| (shown.clone(), l.to_string())));
        }
        lines
    }

    #[test]
    fn no_text_for_a_model_quotes_french_to_say() {
        let quote = Regex::new(r"«[^»\n]*»").unwrap();
        let mut left = Vec::new();
        for (shown, line) in english_lines() {
            let as_written = ["src/agent_runtime", "src/browser_mcp.rs", "egress"].iter().any(|p| shown.starts_with(p));
            for said in quote.find_iter(&line).map(|q| q.as_str()).filter(|q| french_said(q, "en").is_some()) {
                let stays = |lang: &str| localize(said, lang) == said;
                if as_written || french_said(&localize(said, "en"), "en").is_some() || ["de", "es"].into_iter().any(stays) {
                    left.push(format!("{shown}: {said}"));
                }
            }
        }
        assert!(left.is_empty(), "{}", left.join("\n"));
    }

    #[test]
    fn a_persons_own_name_stays_as_written() {
        // 09/12 battery: an archive named « Mails » became « Mail » for an English agent (the tile's label)
        let text = format!("From one of their archives ({}, {}). See Applis et outils › « Tes boîtes mail ».", own("Mails"), own("Météo"));
        let en = localize(&text, "en");
        assert!(en.contains("(« Mails », « Météo »)") && en.contains("› « Your mailboxes »"), "{en}");
        assert!(!en.contains(OWN) && !localize(&text, "fr").contains(OWN));
        assert_eq!(localize(&text, "fr"), "From one of their archives (« Mails », « Météo »). See Applis et outils › « Tes boîtes mail ».");
        let mut tools = vec![serde_json::json!({"name": "t", "description": text})];
        localize_tools(&mut tools, "fr");
        assert!(!tools[0]["description"].as_str().unwrap().contains(OWN));
        let mut tools = vec![serde_json::json!({"name": "t", "description": text})];
        localize_tools(&mut tools, "en");
        assert_eq!(tools[0]["description"], en, "once: never the person's own name");
        let mut result = crate::Dict::new();
        result.insert("content".into(), serde_json::json!([{"type": "text", "text": format!("Nothing found in {}.", own("Mails"))}]));
        localize_result(&mut result, "en");
        assert_eq!(result["content"][0]["text"], "Nothing found in « Mails ».");
    }

    #[test]
    fn the_names_in_each_language() {
        assert_eq!(names("en").notebook, "Notebook");
        assert_eq!(names("de-DE").notebook, "Notizbuch");
        assert_eq!(names("Español").notebook, "Cuaderno");
        assert_eq!(names("fr").notebook, "Carnet");
        assert_eq!(names("nl").notebook, "Notebook", "another language: English");
        let text = "Filed in the Carnet. The person turns it on in the app (Réglages › Coffre › « Paiements par tes agents »); \
                    they follow it in « Tâches de fond », in their Boîte, or « Archives ». See Applis et outils › \
                    « Tes boîtes mail », Documents en ligne and Réglages › Coffre › « Coordonnées ». Their Rappels. \
                    [[archive:r1|voir le document]] Google Agenda";
        assert_eq!(
            localize(text, "en"),
            "Filed in the Notebook. The person turns it on in the app (Settings › Vault › « Payments by your agents »); they follow it \
             in « Background tasks », in their Inbox, or « Archives ». See Apps and tools › « Your mailboxes », Online documents \
             and Settings › Vault › « Contact details ». Their Reminders. [[archive:r1|see the \
             document]] Google Calendar"
        );
        assert!(localize(text, "de").contains("in the Notizbuch") && localize(text, "de").contains("« Archive »"));
        assert!(localize(text, "es").contains("« Tareas en segundo plano »"));
        assert!(localize(text, "de").contains("Apps und Werkzeuge › « Deine Postfächer », Online-Dokumente and Einstellungen › Tresor"));
        assert_eq!(localize("ton coffre Obsidian, un Coffret", "en"), "ton coffre Obsidian, un Coffret", "whole words, case kept");
        assert_eq!(localize(text, "fr"), text);
        for lang in ["en", "de", "es"] {
            assert_eq!(french_said(&localize(text, lang), lang), None, "{lang}");
        }
    }

    /// Alex 25/11 (texts lot 2, nt-tache-en-attente B): no « serveur » (wrong at home), a sentence that ends; since 1.2
    /// the agent's own word in its conversation (the task is never shown); since 09/12 no title in quotes (design
    /// « Tâches sans sous-conversation »: the bridge's words are the agent's normal sentences).
    #[test]
    fn a_long_wait_in_plain_words() {
        for lang in ["fr", "en", "de", "es"] {
            let said = names(lang).task_waiting;
            assert!(!said.contains("{title}") && !said.contains('«') && !said.contains("serv") && said.ends_with('.'), "{lang}: {said}");
        }
        assert_eq!(names("fr").task_waiting, "Je n'ai pas encore pu m'y mettre : trop de choses tournent en ce moment. Je m'y mets tout seul dès qu'il y aura de la place.");
    }

    #[test]
    fn the_persons_own_words_stay() {
        for kept in ["Carnet de vaccination", "Carnet del club", "Carnet d'adresses", "BipAgents · Carnet ^t12ab34cd"]
        {
            assert_eq!(localize(kept, "en"), kept);
        }
        assert_eq!(localize("Carnets, Carnet's page, MonCarnet", "en"), "Carnets, Notebook's page, MonCarnet");
    }

    #[test]
    fn the_quoted_labels() {
        let text = "A card « Essayer » / « Plus tard » / « Pas pour moi » waits. Turn « Isoler » off; switch « Météo » or \
                    « Santé » on; it waits for their « Envoyer » (« Modifier le mot de \
                    passe », « Payer dans le navigateur de l'agent »). Their page « Domaines/Santé », « Envoyer \
                    avec… ».";
        assert_eq!(
            localize(text, "en"),
            "A card « Try it » / « Later » / « Not for me » waits. Turn « Isolate » off; switch « Weather » or \
             « Health » on; it waits for their « Send » (« Change the password », « Pay in the agent’s \
             browser »). Their page « Domaines/Santé », « Envoyer avec… »."
        );
        let german = localize(text, "de");
        assert!(german.contains("« Ausprobieren » / « Später » / « Nichts für mich »"), "{german}");
        assert!(german.contains("« Isolieren »"), "{german}");
        assert!(localize(text, "es").contains("« Probar » / « Más tarde » / « No es para mí »"));
        assert_eq!(localize(text, "fr"), text);
        assert_eq!(localize("«\u{a0}Essayer\u{a0}»", "en"), "«\u{a0}Try it\u{a0}»", "its spaces kept");
        assert_eq!(
            localize("A card « Essayer / Plus tard / Pas pour moi » waits.", "es"),
            "A card « Probar / Más tarde / No es para mí » waits."
        );
    }

    #[test]
    fn tool_lists_and_results() {
        let mut tools = vec![serde_json::json!({"name": "notebook_write", "description": "File it in the Carnet.",
            "inputSchema": {"properties": {"page": {"type": "string", "description": "a Carnet page"}}}})];
        localize_tools(&mut tools, "de");
        assert_eq!(tools[0]["description"], "File it in the Notizbuch.");
        assert_eq!(tools[0]["inputSchema"]["properties"]["page"]["description"], "a Notizbuch page");
        assert_eq!(tools[0]["name"], "notebook_write", "an identifier");
        let mut result = crate::tools_knowledge::tool_text("Nothing found in the Carnet.", false);
        localize_result(&mut result, "es");
        assert_eq!(result["content"][0]["text"], "Nothing found in the Cuaderno.");
        let mut french = crate::tools_knowledge::tool_text("Nothing found in the Carnet.", false);
        localize_result(&mut french, "fr");
        assert_eq!(french["content"][0]["text"], "Nothing found in the Carnet.");
    }

    #[test]
    fn the_rule_names_no_french() {
        assert_eq!(rule("fr"), None);
        for lang in ["en", "de", "es", "nl"] {
            let text = rule(lang).unwrap();
            assert_eq!(french_said(&text, lang), None, "{text}");
            assert!(text.contains(names(lang).notebook), "{text}");
        }
    }
}
