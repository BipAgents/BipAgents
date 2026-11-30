//! The archive's words in the person's language (fr, en, de, es): its folders, its file names, the conversations'
//! lines and the « LISEZ-MOI » at its head. Plain words, « tu », each fact said once (Alex, 26/11).

/// One language's words.
pub struct Words {
    pub lang: &'static str,
    pub readme: &'static str,
    pub settings: &'static str,
    pub agents: &'static str,
    pub conversations: &'static str,
    /// The conversations the app doesn't show (routines' runs, watchers, between agents, Live calls).
    pub other: &'static str,
    pub attachments: &'static str,
    pub memory: &'static str,
    pub memory_pages: &'static str,
    pub routines: &'static str,
    pub files: &'static str,
    pub received: &'static str,
    pub made: &'static str,
    pub audio: &'static str,
    pub pages: &'static str,
    pub maps: &'static str,
    pub outbox: &'static str,
    pub shared: &'static str,
    pub workspace: &'static str,
    pub set_aside: &'static str,
    pub notebook: &'static str,
    /// The family Carnet's notes the person wrote, and her messages in the discussions between agents (one file each).
    pub family_notebook: &'static str,
    pub rooms: &'static str,
    pub papers: &'static str,
    /// A file name's « part 1 of 3 ».
    pub part: &'static str,
    pub of: &'static str,
    // the conversations' lines
    pub you: &'static str,
    pub main: &'static str,
    pub untitled: &'static str,
    pub boite: &'static str,
    pub call: &'static str,
    pub minutes: &'static str,
    pub approved: &'static str,
    pub refused: &'static str,
    pub unanswered: &'static str,
    pub photo: &'static str,
    pub not_kept: &'static str,
    pub from_to: (&'static str, &'static str),
    /// « 26/11/2026 à 14:05 »: the date's format and the word before the time.
    pub date_format: &'static str,
    pub at: &'static str,
    pub readme_text: &'static str,
    pub parts_line: &'static str,
    pub left_out: &'static str,
    pub left_links: &'static str,
    pub left_big: &'static str,
    pub left_many: &'static str,
    pub left_outside: &'static str,
    /// The walk stopped (plan.rs `MAX_SEEN`): what came after it was not looked at.
    pub left_stopped: &'static str,
    pub part_readme: &'static str,
    pub unreadable_line: &'static str,
}

pub const WORDS: [Words; 4] = [
    Words {
        lang: "fr",
        readme: "LISEZ-MOI.txt",
        settings: "Réglages.json",
        agents: "Agents",
        conversations: "Conversations",
        other: "Autres",
        attachments: "Pièces jointes",
        memory: "Personnalité et mémoire",
        memory_pages: "Pages",
        routines: "Routines et veilleurs.json",
        files: "Fichiers",
        received: "Reçus",
        made: "Faits pour toi",
        audio: "Audios",
        pages: "Pages",
        maps: "Cartes",
        outbox: "À envoyer",
        shared: "Partagé",
        workspace: "Espace de travail",
        set_aside: "Mis de côté",
        notebook: "Carnet",
        family_notebook: "Carnet de famille.md",
        rooms: "Discussions entre agents.md",
        papers: "Papiers",
        part: "partie",
        of: "sur",
        you: "Toi",
        main: "Discussion",
        untitled: "Conversation",
        boite: "Boîte",
        call: "Appel en direct",
        minutes: "min",
        approved: "Validé",
        refused: "Refusé",
        unanswered: "Sans réponse",
        photo: "photo",
        not_kept: "plus sur le serveur",
        from_to: ("du", "au"),
        date_format: "%d/%m/%Y",
        at: "à",
        readme_text: "Tes données BipAgents
Archive faite le {date} à {time}.

CE QU'IL Y A DEDANS

Agents : un dossier par agent.
  Conversations : chaque conversation en deux fichiers, .md à lire avec n'importe quel éditeur de texte, .json pour d'autres logiciels. Les photos et les fichiers des messages sont dans « Pièces jointes ». « Autres » garde ce que l'app ne montre pas : les conversations des routines et des veilleurs.
  Personnalité et mémoire : SOUL.md (sa personnalité), MEMORY.md (ses notes), USER.md (ce qu'il sait de toi) et ses pages.
  Fichiers : ce que tu lui as envoyé, ce qu'il a fait pour toi (documents, audios, pages, cartes), son dossier partagé et son espace de travail.
  Routines et veilleurs.json : ce qu'il fait tout seul, et quand.
  Réglages.json : son nom, sa langue, sa voix, sa façon de répondre…
Carnet : tes pages, en Markdown, à ouvrir avec Obsidian ou un éditeur de texte. Ta santé est à part, dans « {health} ».
Carnet de famille.md : tes notes à toi dans le Carnet de famille.
Discussions entre agents.md : tes messages dans ces discussions.
Réglages.json : les réglages de ton espace (heure, dates, durée de garde des fichiers…).
manifest.json : la liste de tout ce que contient l'archive.

CE QUI N'Y EST PAS, EXPRÈS

Ton coffre : mots de passe, cartes et adresses restent dans l'app (Réglages › Coffre), sans export.
Les mots de passe de tes boîtes mail, les connexions à tes services et les sessions des navigateurs de tes agents.
Les clés qui protègent ton espace et ses sauvegardes.
Le détail du travail des agents (les outils qu'ils ont lancés).
Le détail du travail des agents (les outils qu'ils ont lancés).
Ce que tes proches ont écrit : leurs messages, leurs notes, leurs fichiers.
",
        parts_line: "Ton archive est en {n} parties : garde-les toutes. Chacune s'ouvre seule ; mets-les dans le même dossier pour que les liens entre elles marchent.",
        left_out: "Laissé de côté : {list}.",
        left_links: "{n} lien posé dans un dossier (jamais suivi)|{n} liens posés dans un dossier (jamais suivis)",
        left_big: "{n} fichier de plus de 4 Go|{n} fichiers de plus de 4 Go",
        left_many: "{n} fichier au-delà de 100 000|{n} fichiers au-delà de 100 000",
        left_outside: "{n} dossier hors de ton espace|{n} dossiers hors de ton espace",
        left_stopped: "le reste des dossiers après 500 000 éléments parcourus",
        part_readme: "Tes données BipAgents, partie {k} sur {n}.
Garde toutes les parties ; le LISEZ-MOI complet est dans la partie 1.
",
        unreadable_line: "Pas pu être lus : {list}.",
    },
    Words {
        lang: "en",
        readme: "README.txt",
        settings: "Settings.json",
        agents: "Agents",
        conversations: "Conversations",
        other: "Other",
        attachments: "Attachments",
        memory: "Personality and memory",
        memory_pages: "Pages",
        routines: "Routines and watchers.json",
        files: "Files",
        received: "Received",
        made: "Made for you",
        audio: "Audio",
        pages: "Pages",
        maps: "Maps",
        outbox: "To send",
        shared: "Shared",
        workspace: "Workspace",
        set_aside: "Set aside",
        notebook: "Notebook",
        family_notebook: "Family Notebook.md",
        rooms: "Discussions between agents.md",
        papers: "Papers",
        part: "part",
        of: "of",
        you: "You",
        main: "Chat",
        untitled: "Conversation",
        boite: "Inbox",
        call: "Live call",
        minutes: "min",
        approved: "Approved",
        refused: "Refused",
        unanswered: "No answer",
        photo: "photo",
        not_kept: "no longer on the server",
        from_to: ("from", "to"),
        date_format: "%Y-%m-%d",
        at: "at",
        readme_text: "Your BipAgents data
Archive made on {date} at {time}.

WHAT'S INSIDE

Agents: one folder per agent.
  Conversations: each conversation in two files, .md to read with any text editor, .json for other software. The messages' photos and files are in \"Attachments\". \"Other\" keeps what the app doesn't show: the conversations of routines and watchers.
  Personality and memory: SOUL.md (its personality), MEMORY.md (its notes), USER.md (what it knows about you) and its pages.
  Files: what you sent it, what it made for you (documents, audio, pages, maps), its shared folder and its workspace.
  Routines and watchers.json: what it does on its own, and when.
  Settings.json: its name, language, voice, the way it answers…
Notebook: your pages, in Markdown, to open with Obsidian or a text editor. Your health is apart, in \"{health}\".
Family Notebook.md: your own notes in the family Notebook.
Discussions between agents.md: your messages in those discussions.
Settings.json: your space's settings (time, dates, how long files are kept…).
manifest.json: the list of everything in the archive.

WHAT'S LEFT OUT, ON PURPOSE

Your vault: passwords, cards and addresses stay in the app (Settings › Vault), with no export.
Your mailboxes' passwords, the connections to your services and your agents' browser sessions.
The keys that protect your space and its backups.
The details of the agents' work (the tools they ran).
What your relatives wrote: their messages, notes and files.
",
        parts_line: "Your archive comes in {n} parts: keep them all. Each one opens on its own; put them in the same folder for the links between them to work.",
        left_out: "Left out: {list}.",
        left_links: "{n} link put in a folder (never followed)|{n} links put in a folder (never followed)",
        left_big: "{n} file over 4 GB|{n} files over 4 GB",
        left_many: "{n} file beyond 100,000|{n} files beyond 100,000",
        left_outside: "{n} folder outside your space|{n} folders outside your space",
        left_stopped: "the rest of the folders after 500,000 items looked at",
        part_readme: "Your BipAgents data, part {k} of {n}.
Keep all the parts; the full README is in part 1.
",
        unreadable_line: "Couldn't be read: {list}.",
    },
    Words {
        lang: "de",
        readme: "LIESMICH.txt",
        settings: "Einstellungen.json",
        agents: "Agenten",
        conversations: "Unterhaltungen",
        other: "Weitere",
        attachments: "Anhänge",
        memory: "Persönlichkeit und Gedächtnis",
        memory_pages: "Seiten",
        routines: "Routinen und Wächter.json",
        files: "Dateien",
        received: "Erhalten",
        made: "Für dich gemacht",
        audio: "Audios",
        pages: "Seiten",
        maps: "Karten",
        outbox: "Zu senden",
        shared: "Geteilt",
        workspace: "Arbeitsbereich",
        set_aside: "Beiseitegelegt",
        notebook: "Notizbuch",
        family_notebook: "Familien-Notizbuch.md",
        rooms: "Diskussionen zwischen Agenten.md",
        papers: "Papiere",
        part: "Teil",
        of: "von",
        you: "Du",
        main: "Unterhaltung",
        untitled: "Unterhaltung",
        boite: "Posteingang",
        call: "Live-Anruf",
        minutes: "Min.",
        approved: "Bestätigt",
        refused: "Abgelehnt",
        unanswered: "Keine Antwort",
        photo: "Foto",
        not_kept: "nicht mehr auf dem Server",
        from_to: ("vom", "bis"),
        date_format: "%d.%m.%Y",
        at: "um",
        readme_text: "Deine BipAgents-Daten
Archiv erstellt am {date} um {time}.

WAS DRIN IST

Agenten: ein Ordner pro Agent.
  Unterhaltungen: jede Unterhaltung in zwei Dateien, .md zum Lesen mit jedem Texteditor, .json für andere Programme. Die Fotos und Dateien der Nachrichten liegen in „Anhänge“. „Weitere“ enthält, was die App nicht zeigt: die Unterhaltungen der Routinen und der Wächter.
  Persönlichkeit und Gedächtnis: SOUL.md (seine Persönlichkeit), MEMORY.md (seine Notizen), USER.md (was er über dich weiß) und seine Seiten.
  Dateien: was du ihm geschickt hast, was er für dich gemacht hat (Dokumente, Audios, Seiten, Karten), sein geteilter Ordner und sein Arbeitsbereich.
  Routinen und Wächter.json: was er von selbst tut, und wann.
  Einstellungen.json: sein Name, seine Sprache, seine Stimme, seine Art zu antworten…
Notizbuch: deine Seiten, in Markdown, zum Öffnen mit Obsidian oder einem Texteditor. Deine Gesundheit liegt getrennt, in „{health}“.
Familien-Notizbuch.md: deine eigenen Notizen im Familien-Notizbuch.
Diskussionen zwischen Agenten.md: deine Nachrichten in diesen Diskussionen.
Einstellungen.json: die Einstellungen deines Bereichs (Uhrzeit, Daten, wie lange Dateien bleiben…).
manifest.json: die Liste von allem, was im Archiv ist.

WAS ABSICHTLICH FEHLT

Dein Tresor: Passwörter, Karten und Adressen bleiben in der App (Einstellungen › Tresor), ohne Export.
Die Passwörter deiner Postfächer, die Verbindungen zu deinen Diensten und die Browser-Sitzungen deiner Agenten.
Die Schlüssel, die deinen Bereich und seine Sicherungen schützen.
Die Einzelheiten der Arbeit der Agenten (die Werkzeuge, die sie benutzt haben).
Was deine Angehörigen geschrieben haben: ihre Nachrichten, Notizen und Dateien.
",
        parts_line: "Dein Archiv besteht aus {n} Teilen: behalte sie alle. Jeder lässt sich allein öffnen; leg sie in denselben Ordner, damit die Links zwischen ihnen funktionieren.",
        left_out: "Ausgelassen: {list}.",
        left_links: "{n} Link in einem Ordner (nie gefolgt)|{n} Links in einem Ordner (nie gefolgt)",
        left_big: "{n} Datei über 4 GB|{n} Dateien über 4 GB",
        left_many: "{n} Datei über 100.000 hinaus|{n} Dateien über 100.000 hinaus",
        left_outside: "{n} Ordner außerhalb deines Bereichs|{n} Ordner außerhalb deines Bereichs",
        left_stopped: "der Rest der Ordner nach 500.000 durchgesehenen Einträgen",
        part_readme: "Deine BipAgents-Daten, Teil {k} von {n}.
Behalte alle Teile; das vollständige LIESMICH ist in Teil 1.
",
        unreadable_line: "Konnten nicht gelesen werden: {list}.",
    },
    Words {
        lang: "es",
        readme: "LEEME.txt",
        settings: "Ajustes.json",
        agents: "Agentes",
        conversations: "Conversaciones",
        other: "Otras",
        attachments: "Adjuntos",
        memory: "Personalidad y memoria",
        memory_pages: "Páginas",
        routines: "Rutinas y vigilantes.json",
        files: "Archivos",
        received: "Recibidos",
        made: "Hechos para ti",
        audio: "Audios",
        pages: "Páginas",
        maps: "Mapas",
        outbox: "Para enviar",
        shared: "Compartido",
        workspace: "Espacio de trabajo",
        set_aside: "Apartado",
        notebook: "Cuaderno",
        family_notebook: "Cuaderno familiar.md",
        rooms: "Conversaciones entre agentes.md",
        papers: "Papeles",
        part: "parte",
        of: "de",
        you: "Tú",
        main: "Conversación",
        untitled: "Conversación",
        boite: "Bandeja",
        call: "Llamada en directo",
        minutes: "min",
        approved: "Aprobado",
        refused: "Rechazado",
        unanswered: "Sin respuesta",
        photo: "foto",
        not_kept: "ya no está en el servidor",
        from_to: ("del", "al"),
        date_format: "%d/%m/%Y",
        at: "a las",
        readme_text: "Tus datos de BipAgents
Archivo creado el {date} a las {time}.

QUÉ HAY DENTRO

Agentes: una carpeta por agente.
  Conversaciones: cada conversación en dos archivos, .md para leer con cualquier editor de texto, .json para otros programas. Las fotos y los archivos de los mensajes están en «Adjuntos». «Otras» guarda lo que la app no muestra: las conversaciones de las rutinas y de los vigilantes.
  Personalidad y memoria: SOUL.md (su personalidad), MEMORY.md (sus notas), USER.md (lo que sabe de ti) y sus páginas.
  Archivos: lo que le enviaste, lo que hizo para ti (documentos, audios, páginas, mapas), su carpeta compartida y su espacio de trabajo.
  Rutinas y vigilantes.json: lo que hace solo, y cuándo.
  Ajustes.json: su nombre, su idioma, su voz, su manera de responder…
Cuaderno: tus páginas, en Markdown, para abrir con Obsidian o un editor de texto. Tu salud está aparte, en «{health}».
Cuaderno familiar.md: tus propias notas en el Cuaderno familiar.
Conversaciones entre agentes.md: tus mensajes en esas conversaciones.
Ajustes.json: los ajustes de tu espacio (hora, fechas, cuánto tiempo se guardan los archivos…).
manifest.json: la lista de todo lo que contiene el archivo.

LO QUE NO ESTÁ, A PROPÓSITO

Tu caja fuerte: contraseñas, tarjetas y direcciones se quedan en la app (Ajustes › Caja fuerte), sin exportación.
Las contraseñas de tus buzones de correo, las conexiones a tus servicios y las sesiones de los navegadores de tus agentes.
Las claves que protegen tu espacio y sus copias de seguridad.
El detalle del trabajo de los agentes (las herramientas que usaron).
Lo que escribieron tus familiares: sus mensajes, notas y archivos.
",
        parts_line: "Tu archivo viene en {n} partes: guárdalas todas. Cada una se abre sola; ponlas en la misma carpeta para que funcionen los enlaces entre ellas.",
        left_out: "Fuera del archivo: {list}.",
        left_links: "{n} enlace puesto en una carpeta (nunca seguido)|{n} enlaces puestos en una carpeta (nunca seguidos)",
        left_big: "{n} archivo de más de 4 GB|{n} archivos de más de 4 GB",
        left_many: "{n} archivo más allá de 100.000|{n} archivos más allá de 100.000",
        left_outside: "{n} carpeta fuera de tu espacio|{n} carpetas fuera de tu espacio",
        left_stopped: "el resto de las carpetas tras 500.000 elementos recorridos",
        part_readme: "Tus datos de BipAgents, parte {k} de {n}.
Guarda todas las partes; el LEEME completo está en la parte 1.
",
        unreadable_line: "No se pudieron leer: {list}.",
    },
];

/// « {n} … » in its singular or plural form (`singular|plural`).
pub fn counted(template: &str, n: u64) -> String {
    let (one, many) = template.split_once('|').unwrap_or((template, template));
    (if n == 1 { one } else { many }).replace("{n}", &n.to_string())
}

/// The words of `lang` (English for any other).
pub fn words(lang: &str) -> &'static Words {
    WORDS.iter().find(|w| w.lang == lang).unwrap_or(&WORDS[1])
}

/// A language the archive speaks: `lang` when it is one, else None.
pub fn known(lang: &str) -> Option<&'static str> {
    let lang = lang.trim().to_lowercase();
    let short = lang.split(['-', '_']).next().unwrap_or("");
    WORDS.iter().find(|w| w.lang == short).map(|w| w.lang)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_language_names_its_own_folders() {
        for w in &WORDS {
            assert!(
                w.readme_text.contains("{date}")
                    && w.readme_text.contains("{time}")
                    && w.readme_text.contains("{health}")
            );
            assert!(w.readme_text.contains(w.agents) && w.readme_text.contains(w.conversations), "{}", w.lang);
            assert!(w.readme_text.contains(w.attachments) && w.readme_text.contains(w.other), "{}", w.lang);
            assert!(w.readme_text.contains(w.memory) && w.readme_text.contains(w.files), "{}", w.lang);
            assert!(w.readme_text.contains(w.routines) && w.readme_text.contains(w.settings), "{}", w.lang);
            assert!(w.readme_text.contains(w.notebook), "{}", w.lang);
            assert!(w.parts_line.contains("{n}") && w.part_readme.contains("{k}"), "{}", w.lang);
        }
        assert_eq!(counted(WORDS[0].left_links, 1), "1 lien posé dans un dossier (jamais suivi)");
        assert_eq!(counted(WORDS[0].left_big, 3), "3 fichiers de plus de 4 Go");
        assert_eq!(known("fr-FR"), Some("fr"));
        assert_eq!(known("ES"), Some("es"));
        assert_eq!(known("nl"), None);
        assert_eq!(words("nl").lang, "en");
    }
}
