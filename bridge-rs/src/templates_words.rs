//! « Partager comme modèle »'s review in the words of the app that asks (templates.rs `review`): the parts' titles,
//! what never travels, the findings' labels and the tools by the names the apps show in « Applis et outils »
//! (Android values*/strings.xml `tile_*`/`tool_*`, iOS Localizable.xcstrings). Until 05/12 they were French whatever
//! the app's language: an app in English showed « Remove » next to « Sa personnalité et ses consignes », and the
//! tools as Hermes' ids (« terminal, code_execution, image_gen »).
//!
//! The app sends its language (`lang`, the one its own strings are in); an older app sends none and gets the place's.
//! The agent's own content (its personality, its routines' names and times) stays in its language.

/// One language's words for the review.
#[derive(Debug)]
pub struct Words {
    pub lang: &'static str,
    pub look: &'static str,
    pub intro: &'static str,
    pub instructions: &'static str,
    pub tools: &'static str,
    /// `{}`: the skill's name.
    pub skill: &'static str,
    /// `{}`: the routine's name.
    pub routine: &'static str,
    /// `{}`: the connector's name.
    pub connector: &'static str,
    /// A connector's file count: one, several (`{}`: the count).
    pub files: (&'static str, &'static str),
    /// 413: still too big once built.
    pub too_big: &'static str,
    /// What never travels.
    pub never: [&'static str; 6],
    /// The findings: email, phone, iban, address, key, url_token, anything else.
    pub flags: [&'static str; 7],
}

pub const WORDS: [Words; 4] = [
    Words {
        lang: "fr",
        look: "Son apparence et son nom",
        intro: "Le petit mot de présentation",
        instructions: "Sa personnalité et ses consignes",
        tools: "Ses outils",
        skill: "Savoir-faire : {}",
        routine: "Routine : {}",
        connector: "Connecteur : {}",
        files: ("{} fichier", "{} fichiers"),
        too_big: "ce modèle est trop lourd : retire une partie",
        never: [
            "Sa mémoire et son Carnet",
            "Les conversations",
            "Les fichiers, archives et pages",
            "Les mots de passe, le coffre et l'état des connecteurs",
            "Les boîtes mail, l'agenda, les contacts et la santé",
            "Les liens avec ta famille et tes autres agents",
        ],
        flags: [
            "Une adresse e-mail",
            "Un numéro de téléphone",
            "Un IBAN",
            "Une adresse postale",
            "Une clé ou un mot de passe",
            "Un lien avec un jeton",
            "À vérifier",
        ],
    },
    Words {
        lang: "en",
        look: "Its look and name",
        intro: "Its short introduction",
        instructions: "Its personality and instructions",
        tools: "Its tools",
        skill: "Skill: {}",
        routine: "Routine: {}",
        connector: "Connector: {}",
        files: ("{} file", "{} files"),
        too_big: "this model is too big: remove a part",
        never: [
            "Its memory and its Notebook",
            "The conversations",
            "The files, archives and pages",
            "Passwords, the vault and the connectors' state",
            "Mailboxes, calendar, contacts and health",
            "The links with your family and your other agents",
        ],
        flags: [
            "An e-mail address",
            "A phone number",
            "An IBAN",
            "A postal address",
            "A key or a password",
            "A link with a token",
            "To check",
        ],
    },
    Words {
        lang: "de",
        look: "Sein Aussehen und sein Name",
        intro: "Seine kurze Vorstellung",
        instructions: "Seine Persönlichkeit und Anweisungen",
        tools: "Seine Werkzeuge",
        skill: "Fähigkeit: {}",
        routine: "Routine: {}",
        connector: "Connector: {}",
        files: ("{} Datei", "{} Dateien"),
        too_big: "dieses Modell ist zu groß: entferne einen Teil",
        never: [
            "Sein Gedächtnis und sein Notizbuch",
            "Die Unterhaltungen",
            "Die Dateien, Archive und Seiten",
            "Passwörter, der Tresor und der Zustand der Connectoren",
            "Postfächer, Kalender, Kontakte und Gesundheit",
            "Die Verbindungen zu deiner Familie und deinen anderen Agenten",
        ],
        flags: [
            "Eine E-Mail-Adresse",
            "Eine Telefonnummer",
            "Eine IBAN",
            "Eine Postanschrift",
            "Ein Schlüssel oder ein Passwort",
            "Ein Link mit einem Token",
            "Zu prüfen",
        ],
    },
    Words {
        lang: "es",
        look: "Su aspecto y su nombre",
        intro: "Su breve presentación",
        instructions: "Su personalidad y sus instrucciones",
        tools: "Sus herramientas",
        skill: "Habilidad: {}",
        routine: "Rutina: {}",
        connector: "Conector: {}",
        files: ("{} archivo", "{} archivos"),
        too_big: "este modelo es demasiado grande: quita una parte",
        never: [
            "Su memoria y su Cuaderno",
            "Las conversaciones",
            "Los archivos, documentos guardados y páginas",
            "Las contraseñas, la caja fuerte y el estado de los conectores",
            "Los buzones, la agenda, los contactos y la salud",
            "Los vínculos con tu familia y tus otros agentes",
        ],
        flags: [
            "Una dirección de correo",
            "Un número de teléfono",
            "Un IBAN",
            "Una dirección postal",
            "Una clave o una contraseña",
            "Un enlace con un token",
            "Por revisar",
        ],
    },
];

/// The words for `lang` (« fr-FR », « de »…); English for a language the review doesn't speak.
pub fn words(lang: &str) -> &'static Words {
    let code = crate::souls::agent_language(Some(lang));
    WORDS.iter().find(|w| w.lang == code).unwrap_or(&WORDS[1])
}

impl Words {
    pub fn skill(&self, name: &str) -> String {
        self.skill.replace("{}", name)
    }

    pub fn routine(&self, name: &str) -> String {
        self.routine.replace("{}", name)
    }

    pub fn connector(&self, name: &str) -> String {
        self.connector.replace("{}", name)
    }

    pub fn files(&self, count: usize) -> String {
        (if count > 1 { self.files.1 } else { self.files.0 }).replace("{}", &count.to_string())
    }

    /// A finding's label (templates_scrub.rs `scan`'s kinds).
    pub fn flag(&self, kind: &str) -> &'static str {
        let i = ["email", "phone", "iban", "address", "key", "url_token"].iter().position(|k| *k == kind).unwrap_or(6);
        self.flags[i]
    }
}

/// Not a choice for the person (the apps never list it): the app's questions go through it.
pub const HIDDEN_TOOLS: [&str; 1] = ["clarify"];

/// The tools by their names in « Applis et outils » (fr, en, de, es); `notebook` is names.rs'.
const TOOLS: [(&str, [&str; 4]); 16] = [
    ("web", ["Recherche web", "Web search", "Websuche", "Búsqueda web"]),
    ("browser", ["Navigateur", "Browser", "Browser", "Navegador"]),
    ("file", ["Fichiers", "Files", "Dateien", "Archivos"]),
    ("vision", ["Photos", "Photos", "Fotos", "Fotos"]),
    ("image_gen", ["Images", "Images", "Bilder", "Imágenes"]),
    ("memory", ["Mémoire", "Memory", "Gedächtnis", "Memoria"]),
    ("cronjob", ["Routines", "Routines", "Routinen", "Rutinas"]),
    ("weather", ["Météo", "Weather", "Wetter", "Tiempo"]),
    ("terminal", ["Lancer des commandes", "Run commands", "Befehle ausführen", "Ejecutar comandos"]),
    ("code_execution", ["Exécuter du code", "Run code", "Code ausführen", "Ejecutar código"]),
    ("skills", ["Apprendre des savoir-faire", "Learn skills", "Fähigkeiten lernen", "Aprender habilidades"]),
    ("todo", ["Planifier ses tâches", "Plan its tasks", "Seine Aufgaben planen", "Planificar sus tareas"]),
    ("delegation", ["Déléguer des sous-tâches", "Delegate subtasks", "Teilaufgaben abgeben", "Delegar subtareas"]),
    (
        "session_search",
        [
            "Retrouver d’anciennes conversations",
            "Find past conversations",
            "Frühere Gespräche finden",
            "Encontrar conversaciones anteriores",
        ],
    ),
    ("tts", ["Voix", "Voice", "Stimme", "Voz"]),
    ("homeassistant", ["Home Assistant", "Home Assistant", "Home Assistant", "Home Assistant"]),
];

/// A tool's name on the review, in `words`' language: the apps' name, else Hermes' own label without its emoji
/// (« 🏠 Home Assistant » → « Home Assistant »), else its id in words (« some_tool » → « Some tool »). Never an id.
pub fn tool_name(id: &str, hermes_label: &str, words: &Words) -> String {
    if id == "notebook" {
        return crate::names::names(words.lang).notebook.to_string();
    }
    let column = WORDS.iter().position(|w| w.lang == words.lang).unwrap_or(1);
    if let Some((_, names)) = TOOLS.iter().find(|(tool, _)| *tool == id) {
        return names[column].to_string();
    }
    let plain = hermes_label.trim_start_matches(|c: char| !c.is_alphanumeric()).trim();
    if !plain.is_empty() {
        return plain.to_string();
    }
    let spaced = id.replace(['_', '-'], " ");
    let mut chars = spaced.trim().chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

/// The names joined (« Recherche web, Navigateur… »), each whole: past `max` characters the rest is « … ».
pub fn list_line(names: &[String], max: usize) -> String {
    let mut line = String::new();
    for name in names {
        let next = if line.is_empty() { name.clone() } else { format!("{line}, {name}") };
        if next.chars().count() > max {
            return if line.is_empty() { name.chars().take(max).collect() } else { format!("{line}…") };
        }
        line = next;
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Words a reader of another language must never see on this screen (the review's French until 05/12).
    const FRENCH: &str =
        "Sa |Ses |Son |Les |Le petit|Savoir-faire|Connecteur|fichier|Jamais|Une |Un |À vérifier|trop lourd| : ";

    #[test]
    fn every_language_has_its_own_words() {
        for w in &WORDS[1..] {
            let titles = [w.look, w.intro, w.instructions, w.tools, w.skill, w.routine, w.connector, w.too_big];
            let all: Vec<&str> =
                titles.into_iter().chain([w.files.0, w.files.1]).chain(w.never).chain(w.flags).collect();
            for text in all {
                // « Un IBAN » is Spanish too; « Routine » is English and German
                if w.lang == "es" && text.starts_with("Un ") {
                    continue;
                }
                for french in FRENCH.split('|') {
                    assert!(!text.contains(french), "{}: « {text} » reads French ({french})", w.lang);
                }
            }
        }
        assert_eq!(words("fr-FR").lang, "fr");
        assert_eq!(words("German").lang, "de");
        assert_eq!(words("nl").lang, "en");
        assert_eq!(words("").lang, "en");
        assert_eq!(words("de").files(1), "1 Datei");
        assert_eq!(words("fr").files(3), "3 fichiers");
        assert_eq!(words("en").flag("iban"), "An IBAN");
        assert_eq!(words("en").flag("something new"), "To check");
        assert_eq!(words("es").connector("Garmin"), "Conector: Garmin");
    }

    #[test]
    fn tools_read_as_the_apps_name_them_never_as_ids() {
        let ids = "web browser terminal file code_execution vision image_gen skills todo memory cronjob delegation \
                   session_search tts weather notebook";
        for w in &WORDS {
            for id in ids.split_whitespace() {
                let name = tool_name(id, "", w);
                assert!(!name.contains('_') && name != id, "{}: {id} → {name}", w.lang);
            }
        }
        let fr = words("fr");
        assert_eq!(tool_name("code_execution", "⚡ Code Execution", fr), "Exécuter du code");
        assert_eq!(tool_name("terminal", "", fr), "Lancer des commandes");
        assert_eq!(tool_name("image_gen", "", words("en")), "Images");
        assert_eq!(tool_name("notebook", "", words("de")), "Notizbuch");
        // a toolset the apps don't name: Hermes' label, else the id in words
        assert_eq!(tool_name("moa", "🧠 Mixture of Agents", fr), "Mixture of Agents");
        assert_eq!(tool_name("rl_training", "", fr), "Rl training");
    }

    #[test]
    fn a_long_list_is_cut_between_names() {
        let names: Vec<String> = ["Recherche web", "Navigateur", "Lancer des commandes"].map(String::from).to_vec();
        assert_eq!(list_line(&names, 200), "Recherche web, Navigateur, Lancer des commandes");
        assert_eq!(list_line(&names, 30), "Recherche web, Navigateur…");
        assert_eq!(list_line(&names, 5), "Reche");
        assert_eq!(list_line(&[], 5), "");
    }
}
