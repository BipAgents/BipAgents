//! The Carnet's small lexicon (Carnet v2, socle §0 of internal/notes/carnet-v2/spec.md), in the four languages, all
//! folded (`fold`: lower case, no accents): what a « Libellé : valeur » fact's label means (`LABELS`, used at the
//! write to reshape « Chausse du 36 » into « Pointure : 36 » and to replace a label said again, and at the search to
//! answer « Léa chausse du combien ? »), the words a search drops (`STOP`), and the words that make a fact a health
//! fact (`is_health`: never in the shared part; `extracted_health`, wider: never written by the paths that fill the
//! Carnet from a model's reading) or a money one (`is_money`). Plus the checks of what is never kept (ID
//! numbers) and the person's contact forms (e-mail, phone in E.164).

use super::fold;

/// A label of a short fact, its name in fr, en, de, es (the Carnet's language picks one), and the phrases that mean
/// it (folded). `joins`: phrases that start a fact and lead straight to its value (« chausse du 36 »); a label without
/// any is never written in its form by the bridge (`reshape`), only recognised.
pub struct Label {
    pub id: &'static str,
    pub names: [&'static str; 4],
    pub words: &'static [&'static str],
    pub joins: &'static [&'static str],
    /// A health label (its facts go to the private health part).
    pub health: bool,
}

const fn label(
    id: &'static str,
    names: [&'static str; 4],
    words: &'static [&'static str],
    joins: &'static [&'static str],
) -> Label {
    Label { id, names, words, joins, health: false }
}

const fn health_label(
    id: &'static str,
    names: [&'static str; 4],
    words: &'static [&'static str],
    joins: &'static [&'static str],
) -> Label {
    Label { id, names, words, joins, health: true }
}

/// About thirty labels, those people restate (one value each: a new one replaces the old).
pub const LABELS: &[Label] = &[
    label(
        "shoe_size",
        ["Pointure", "Shoe size", "Schuhgröße", "Talla de zapatos"],
        &["pointure", "chausse", "taille de chaussures", "shoe size", "schuhgrosse", "talla de zapatos", "calza"],
        &["chausse du", "chausse", "taille de chaussures", "wears size", "shoe size", "schuhgrosse", "calza el", "calza un", "calza"],
    ),
    label(
        "birthday",
        ["Anniversaire", "Birthday", "Geburtstag", "Cumpleaños"],
        &["anniversaire", "anniv", "date de naissance", "ne le", "nee le", "birthday", "date of birth", "born on",
          "geburtstag", "geboren am", "cumpleanos", "fecha de nacimiento", "nacio el", "nacida el", "nacido el"],
        &["ne le", "nee le", "date de naissance", "born on", "date of birth", "geboren am", "nacio el", "nacida el", "nacido el"],
    ),
    label(
        "height",
        ["Taille", "Height", "Größe", "Altura"],
        &["taille", "mesure", "height", "tall", "grosse", "altura", "mide"],
        &["mesure", "is tall", "ist gross"],
    ),
    label(
        "clothing_size",
        ["Taille de vêtements", "Clothing size", "Kleidergröße", "Talla de ropa"],
        &["taille de vetements", "taille vetements", "clothing size", "clothes size", "kleidergrosse", "konfektionsgrosse", "talla de ropa"],
        &["taille de vetements", "clothing size", "kleidergrosse", "talla de ropa"],
    ),
    label(
        "ring_size",
        ["Tour de doigt", "Ring size", "Ringgröße", "Talla de anillo"],
        &["tour de doigt", "taille de bague", "ring size", "ringgrosse", "talla de anillo"],
        &["tour de doigt", "taille de bague", "ring size", "ringgrosse", "talla de anillo"],
    ),
    label(
        "name_day",
        ["Fête", "Name day", "Namenstag", "Santo"],
        &["fete", "name day", "namenstag", "santo", "onomastica"],
        &["fete le", "fetee le", "name day on", "namenstag am", "su santo es el"],
    ),
    label(
        "wedding",
        ["Anniversaire de mariage", "Wedding anniversary", "Hochzeitstag", "Aniversario de boda"],
        &["anniversaire de mariage", "mariage", "marie le", "maries le", "wedding anniversary", "wedding", "married on",
          "hochzeitstag", "hochzeit", "aniversario de boda", "boda", "casados el"],
        &["maries le", "marie le", "mariee le", "married on", "verheiratet seit", "casados el"],
    ),
    label(
        "phone",
        ["Téléphone", "Phone", "Telefon", "Teléfono"],
        &["telephone", "tel", "portable", "phone", "mobile", "cell", "telefon", "handy", "handynummer", "telefono", "movil", "celular"],
        &[],
    ),
    label(
        "email",
        ["E-mail", "E-mail", "E-Mail", "Correo"],
        &["e mail", "email", "mail", "courriel", "adresse mail", "adresse e mail", "correo", "correo electronico"],
        &[],
    ),
    label(
        "address",
        ["Adresse", "Address", "Adresse", "Dirección"],
        &["adresse", "address", "anschrift", "direccion", "domicilio"],
        &[],
    ),
    label(
        "city",
        ["Ville", "City", "Stadt", "Ciudad"],
        &["ville", "city", "stadt", "wohnort", "ciudad"],
        &[],
    ),
    label(
        "job",
        ["Métier", "Job", "Beruf", "Profesión"],
        &["metier", "profession", "job", "occupation", "beruf", "profesion", "oficio", "trabajo"],
        &[],
    ),
    label(
        "employer",
        ["Employeur", "Employer", "Arbeitgeber", "Empresa"],
        &["employeur", "employer", "arbeitgeber", "empresa"],
        &[],
    ),
    label(
        "partner",
        ["Conjoint", "Partner", "Partner", "Pareja"],
        &["conjoint", "conjointe", "compagnon", "compagne", "epoux", "epouse", "partner", "husband", "wife", "spouse",
          "ehemann", "ehefrau", "partnerin", "pareja", "marido", "esposa", "esposo"],
        &[],
    ),
    label(
        "children",
        ["Enfants", "Children", "Kinder", "Hijos"],
        &["enfants", "children", "kids", "kinder", "hijos"],
        &[],
    ),
    label(
        "pet",
        ["Animal", "Pet", "Haustier", "Mascota"],
        &["animal", "animal de compagnie", "pet", "haustier", "mascota"],
        &[],
    ),
    label(
        "favourite_colour",
        ["Couleur préférée", "Favourite colour", "Lieblingsfarbe", "Color favorito"],
        &["couleur preferee", "favourite colour", "favorite color", "lieblingsfarbe", "color favorito", "color preferido"],
        &["couleur preferee", "favourite colour", "favorite color", "lieblingsfarbe", "color favorito"],
    ),
    label(
        "favourite_food",
        ["Plat préféré", "Favourite food", "Lieblingsessen", "Comida favorita"],
        &["plat prefere", "favourite food", "favorite food", "favorite dish", "lieblingsessen", "lieblingsgericht", "comida favorita", "plato favorito"],
        &["plat prefere", "favourite food", "favorite food", "lieblingsessen", "comida favorita"],
    ),
    label(
        "favourite_drink",
        ["Boisson préférée", "Favourite drink", "Lieblingsgetränk", "Bebida favorita"],
        &["boisson preferee", "favourite drink", "favorite drink", "lieblingsgetrank", "bebida favorita"],
        &["boisson preferee", "favourite drink", "favorite drink", "lieblingsgetrank", "bebida favorita"],
    ),
    label(
        "diet",
        ["Régime alimentaire", "Diet", "Ernährung", "Dieta"],
        &["regime alimentaire", "regime", "diet", "ernahrung", "dieta"],
        &[],
    ),
    label(
        "school",
        ["École", "School", "Schule", "Colegio"],
        &["ecole", "college", "lycee", "school", "schule", "colegio", "escuela"],
        &[],
    ),
    label(
        "class",
        ["Classe", "School year", "Klasse", "Curso"],
        &["classe", "school year", "grade", "klasse", "curso"],
        &[],
    ),
    label(
        "car",
        ["Voiture", "Car", "Auto", "Coche"],
        &["voiture", "car", "auto", "coche"],
        &[],
    ),
    label(
        "language",
        ["Langue", "Language", "Sprache", "Idioma"],
        &["langue", "language", "sprache", "idioma"],
        &[],
    ),
    label(
        "nickname",
        ["Surnom", "Nickname", "Spitzname", "Apodo"],
        &["surnom", "nickname", "spitzname", "apodo"],
        &[],
    ),
    health_label(
        "allergies",
        ["Allergies", "Allergies", "Allergien", "Alergias"],
        &["allergie", "allergies", "allergique", "allergy", "allergies", "allergic", "allergien", "alergia", "alergias"],
        &[],
    ),
    health_label(
        "blood_type",
        ["Groupe sanguin", "Blood type", "Blutgruppe", "Grupo sanguíneo"],
        &["groupe sanguin", "blood type", "blood group", "blutgruppe", "grupo sanguineo"],
        &["groupe sanguin", "blood type", "blutgruppe", "grupo sanguineo"],
    ),
    health_label(
        "doctor",
        ["Médecin", "Doctor", "Arzt", "Médico"],
        &["medecin", "medecin traitant", "docteur", "doctor", "gp", "arzt", "hausarzt", "medico"],
        &[],
    ),
];

/// Words a search drops (any of the four languages: a question may mix them).
pub const STOP: &[&str] = &[
    // fr
    "de", "du", "la", "le", "les", "des", "d", "l", "un", "une", "au", "aux", "et", "a", "en", "pour", "sur", "ma", "mon",
    "mes", "ta", "ton", "tes", "sa", "son", "ses", "quel", "quelle", "quels", "quelles", "est", "c", "qu", "que", "qui",
    "quoi", "combien", "elle", "il", "quand",
    // en
    "the", "of", "an", "and", "to", "is", "what", "which", "who", "how", "many", "much", "my", "your", "his", "her",
    "does", "s", "when", "has",
    // de
    "der", "die", "das", "den", "dem", "von", "ein", "eine", "und", "ist", "was", "wie", "welche", "hat", "wann",
    // es
    "el", "los", "las", "del", "y", "es", "cual", "cuanto", "cuando", "tiene",
];

/// Health words (folded) that say health on their own: a word that starts with one of them, or a phrase; the stems
/// end with `*`.
const HEALTH: &[&str] = &[
    // fr
    "allerg*", "medicament*", "maladi*", "malade", "malades", "ordonnance*", "medecin*", "hopital", "hopitaux",
    "grossesse*", "enceinte de", "diabet*", "asthm*", "psychiatr*", "psychologue*", "therapeute*", "vaccin*",
    "tension arterielle", "cholesterol", "migraine*", "epileps*", "insomni*", "kine", "kines", "kinesitherap*",
    "dentist*", "gyneco*", "pediatr*", "ophtalmo*", "orthodont*", "osteopath*", "thyroid*", "groupe sanguin",
    "intoleran*", "coeliaq*", "perte de poids", "prise de poids", "sous traitement", "traitement pour",
    "traitement contre", "en traitement", "opere du", "operee du", "opere de la", "operee de la", "opere d", "operee d",
    "cancer du", "cancer de", "en depression", "blesse au", "blessee au", "blessure au", "douleur au", "douleurs au",
    "mal au dos", "mal de dos", "en therapie", "seance de therapie", "seances de therapie",
    // en
    "medication*", "prescription*", "doctor*", "hospital*", "pregnan*", "asthma", "blood pressure", "migraines",
    "epilep*", "insomnia", "blood type", "celiac", "weight loss", "illness*", "disease*", "physiotherap*",
    "under treatment", "treatment for",
    // de
    "medikament*", "krankheit*", "krank", "arzt", "arztin", "krankenhaus*", "schwanger*", "impf*", "blutdruck",
    "cholesterin", "migran*", "schlaflos*", "zahnarzt*", "blutgruppe", "unvertraglich*",
    // es
    "alerg*", "enfermedad*", "enfermo", "enferma", "medico", "embaraz*", "asma", "vacun*",
];

/// Words that say health only beside another health word: alone they are as often something else (« traitement de
/// texte », « diagnostic du serveur », « handicap au golf », « signe : Cancer », « symptôme d'un bug », « santé
/// financière »). Alex's Carnet, 10/11: a question on the 2027 presidential candidates filed in Santé.
const HEALTH_WEAK: &[&str] = &[
    // fr
    "traitement*", "diagnost*", "symptom*", "chirurg*", "opere", "operee", "cancer*", "depressi*", "therap*",
    "psycholog*", "blessure*", "blesse", "blessee", "douleur*", "sante", "handicap*", "enceinte",
    // en
    "medicine*", "treatment*", "sick", "diagnos*", "surgery", "depress*", "injur*", "physio*", "health",
    "disabilit*",
    // de
    "behandlung*", "klinik*", "krebs", "verletz*", "schmerz*", "gesundheit*", "behinder*",
    // es
    "tratamiento*", "cirug*", "dolor*", "salud",
];

/// Health words that only keep a text from the night model (`held_from_model`, categories_pass.rs: the one-time sort
/// sends ten times more pages than a night), never used to file (`is_health`) nor to hold back elsewhere
/// (`touches_health`: the phone's offline copy, as the apps 1.0 read it, stays as it is): Dutch, which `HEALTH` lacks,
/// and what the other languages miss (carnet-categories, review 2 B1). A word, `x*` a word's start, or a phrase.
const HEALTH_HELD: &[&str] = &[
    // nl
    "arts", "artsen", "dokter*", "huisarts*", "tandarts*", "oogarts*", "kinderarts*", "bedrijfsarts*", "gezondheid*",
    "ziek", "zieke", "ziekte*", "ziekenhuis*", "kliniek*", "apothe*", "medicijn*", "medicatie*", "zwanger*",
    "inenting*", "griepprik*", "fysio*", "psycholoog*", "psychiater*", "astma", "bloeddruk*", "operatie*",
    "ziekmeld*", "eerste hulp", "spoedeisende hulp", "huisartsenpost*", "verloskundige*", "opticien*", "pijn",
    "pijnlijk*",
    // de
    "arzt*", "arzte*", "apotheke*", "krankmeld*", "krankenkasse*", "krankschreib*", "zahnspange*", "blutabnahme*",
    "blutwerte*", "rontgen*", "vorsorgeuntersuchung*", "pflegedienst*", "pflegegrad*", "hebamme*",
    // es
    "medica", "medicas", "medicos", "medicina*", "farmacia*", "receta medica", "clinica*", "centro de salud",
    "ginecolog*", "oftalmolog*", "fisio*", "psicolog*", "psiquiatr*", "analisis de sangre", "radiografia*",
    "ecografia*", "baja medica", "consulta medica", "cita medica", "pastilla*", "urgencias",
    // fr
    "pharmacie*", "infirmi*", "radiographie*", "irm", "echographie*", "prise de sang", "analyse de sang",
    "analyses de sang", "feuille de soins", "feuilles de soins", "dermato*", "cardiolog*", "rhumato*", "orl",
    "sage femme", "aux urgences",
    // en
    "gp", "pharmacy", "pharmacies", "nurse", "nurses", "clinic", "clinics", "blood test", "blood tests", "x ray", "xray*", "mri",
    "fit note",
    "paracetamol", "ibuprofen", "antibiotic*", "dentist*",
];

/// The parts of a compound that say health wherever they stand in a word (German « Kinderarzt », « Augenklinik »,
/// Dutch « kindertandarts »), kept from the night model only (`held_from_model`).
const HEALTH_INSIDE: &[&str] = &[
    "arzt", "klinik", "krankenhaus", "apothek", "medikament", "therap", "tandarts", "huisarts", "ziekenhuis", "kinderarts",
    "oogarts",
];

/// Phrases that are never health, taken out before the words are looked for.
const NOT_HEALTH: &[&str] = &[
    "traitement de texte", "traitement des donnees", "traitement de donnees", "traitement de l information",
    "traitement mediatique", "diagnostic de performance energetique", "diagnostic energetique", "diagnostic immobilier",
    "enceinte bluetooth", "enceinte connectee", "enceinte de la", "enceinte de l", "opere par", "operee par",
    "sante financiere", "sante economique", "signe astrologique", "word processing", "data processing", "health check",
    // a doctor's degree, a street or a school named after a doctor, a host's welcome, migrants, beef, the weather's
    // and the army's words, a pet's clinic, sayings (carnet-no-health, 01/12)
    "doctorat", "doctorats", "doctorant", "doctorante", "doctorants", "doctorantes", "doctoral", "doctorale",
    "doctorales", "doctoraux", "doctorate", "doctorates", "doctorado", "doctorados", "doctor who", "rue du docteur",
    "rue docteur", "avenue du docteur", "avenue docteur", "boulevard du docteur", "bd du docteur", "place du docteur",
    "allee du docteur", "impasse du docteur", "square du docteur", "quai du docteur", "chemin du docteur",
    "cours du docteur", "route du docteur", "residence du docteur", "lycee du docteur", "college du docteur",
    "ecole du docteur", "calle del doctor", "calle doctor",
    "avenida del doctor", "avenida doctor", "plaza del doctor", "plaza doctor", "paseo del doctor", "rue de l hopital",
    "boulevard de l hopital", "avenue de l hopital", "place de l hopital", "hospitalite", "hospitality", "hospitalidad",
    "migrant", "migrants", "migrante", "migrantes", "migranten", "migrantin", "migrantinnen", "vacuno", "vacunos",
    "depression tropicale", "depressions tropicales", "tropical depression", "depresion tropical",
    "depression atmospherique", "grande depression", "great depression", "frappe chirurgicale", "frappes chirurgicales",
    "precision chirurgicale", "clinique veterinaire", "cliniques veterinaires", "clinica veterinaria",
    "veterinary clinic", "vet clinic", "tierklinik", "legal clinic", "tax clinic", "sick of",
    "sick and tired", "injury time", "hals und beinbruch",
    // a doctor's degree in a field (« chez le docteur en fin de journée » stays health), screen doctors, the TV series,
    // the jobs and things around care, sayings (review of carnet-no-health, 01/12)
    "docteur en sciences", "docteur en physique", "docteur en chimie", "docteur en biologie", "docteur en droit",
    "docteur en lettres", "docteur en histoire", "docteur en philosophie", "docteur en informatique",
    "docteur en mathematiques", "docteur en economie", "docteur en sociologie", "docteure en sciences",
    "docteure en physique", "docteure en chimie", "docteure en biologie", "docteure en droit", "docteure en lettres",
    "docteure en histoire", "docteure en informatique", "docteur es", "docteur maboul", "docteur house", "dr house",
    "doctor strange", "serie urgences", "la serie urgences", "prothesiste dentaire", "assistante dentaire",
    "assistant dentaire", "fil dentaire", "retail therapy", "car checkup", "bike checkup", "song is sick",
    "fuhlt sich verletzt", "handyklinik", "handy klinik", "computerklinik", "pc klinik", "clinique du smartphone",
    "clinique du telephone", "clinique de l ordinateur",
];

/// The different words (or phrases) of padded folded `padded` (« ␣mots␣ ») that `list` holds: a stem `x*` matches a
/// word starting with it, an entry without a star the word or phrase itself. Two stems matching the same word count
/// once (« diagnostic »: diagnost* and diagnos*).
fn hits(padded: &str, list: &[&str]) -> usize {
    let mut found: std::collections::HashSet<String> = std::collections::HashSet::new();
    for entry in list {
        match entry.strip_suffix('*') {
            Some(stem) => {
                for word in padded.split(' ').filter(|w| !w.is_empty() && w.starts_with(stem)) {
                    found.insert(word.to_string());
                }
            }
            None => {
                if padded.contains(&format!(" {entry} ")) {
                    found.insert((*entry).to_string());
                }
            }
        }
    }
    found.len()
}

/// Money words (folded), the same way; with `news::mentions_money` (an amount next to a currency).
const MONEY: &[&str] = &[
    "argent", "budget*", "salaire*", "loyer*", "credit*", "pret", "prets", "impot*", "banque*", "epargne*", "dette*",
    "facture*", "money", "salary", "rent", "loan*", "tax", "taxes", "bank*", "savings", "debt*", "invoice*",
    "mortgage*", "geld", "gehalt*", "miete*", "kredit*", "steuer*", "ersparn*", "schulden", "rechnung*", "dinero",
    "presupuesto*", "sueldo*", "salario*", "alquiler*", "prestamo*", "impuesto*", "banco*", "ahorro*", "deuda*",
    "factura*", "hipoteca*", "finance*",
];

/// Whether folded `text` holds one of `list`'s entries (a stem `x*` at a word's start, else the word or phrase).
fn holds(text: &str, list: &[&str]) -> bool {
    hits(&format!(" {} ", fold(text)), list) > 0
}

/// The jobs of care (folded, a word or two): someone who has one is not a health fact (« Inès est médecin à
/// Bordeaux », as « infirmière à Bordeaux »), said after a frame of being or working (`CARE_JOB_FRAMES`). A German word
/// ending in -arzt / -ärztin (« Kinderärztin ») is one too. fix-carnet-health (05/12): « médecin » as a job was lost.
const CARE_JOBS: &[&str] = &[
    // fr
    "medecin", "medecins", "docteur", "docteure", "dentiste", "dentistes", "pediatre", "pediatres", "psychologue",
    "psychologues", "psychiatre", "psychiatres", "psychotherapeute", "pharmacien", "pharmacienne", "pharmaciens",
    "chirurgien", "chirurgienne", "chirurgiens", "cardiologue", "generaliste", "urgentiste", "anesthesiste",
    "radiologue", "dermatologue", "gynecologue", "ophtalmologue", "orthophoniste", "osteopathe", "kinesitherapeute",
    "infirmier", "infirmiere", "infirmiers", "infirmieres", "aide soignant", "aide soignante", "sage femme",
    // en
    "doctor", "doctors", "gp", "nurse", "nurses", "dentist", "physician", "surgeon", "pharmacist", "psychologist",
    "psychiatrist", "therapist", "paediatrician", "pediatrician", "midwife", "physiotherapist", "cardiologist",
    // de
    "arzt", "arztin", "arzte", "psychologe", "psychologin", "apotheker", "apothekerin", "chirurg", "chirurgin",
    "hebamme", "krankenpfleger", "krankenpflegerin", "krankenschwester", "physiotherapeut", "physiotherapeutin",
    // es
    "medico", "medica", "medicos", "enfermero", "enfermera", "dentista", "cirujano", "cirujana", "farmaceutico",
    "farmaceutica", "psicologo", "psicologa", "pediatra", "matrona", "fisioterapeuta",
];

/// What makes a care word someone's job when it follows (« est médecin », « works as a nurse », « ist Ärztin », « es
/// médica », « Métier : médecin »). No article in French (« c'est un médecin qui l'a opéré » stays health); English
/// only with one (« such as doctor visits » stays health).
const CARE_JOB_FRAMES: &[&str] = &[
    "est", "etait", "sont", "etaient", "devenu", "devenue", "devenus", "devenues", "devenir", "comme", "en tant que",
    "metier", "profession", "is a", "is an", "was a", "was an", "as a", "as an", "became a", "become a", "job", "ist",
    "war", "wird", "als", "beruf", "es", "era", "como", "trabaja de", "profesion",
];

/// What may follow a care job and belongs to it (« médecin hospitalier », « médecin de garde »).
const CARE_JOB_KINDS: &[&str] = &[
    "hospitalier", "hospitaliere", "hospitaliers", "hospitalieres", "generaliste", "liberal", "liberale", "urgentiste",
    "scolaire", "specialiste", "de garde", "du travail", "de famille", "du sport", "de familia",
];

/// Where a care job is done, after it or after « travaille » (« infirmière à l'hôpital », « travaille aux urgences »).
const CARE_PLACES: &[&str] = &[
    "a l hopital", "a la clinique", "au chu", "aux urgences", "en clinique", "en hopital", "dans un hopital",
    "dans une clinique", "at the hospital", "at a hospital", "in a hospital", "at the clinic", "im krankenhaus",
    "in der klinik", "in einer klinik", "en el hospital", "en un hospital", "en la clinica", "en urgencias",
];

const WORK_VERBS: &[&str] =
    &["travaille", "travaillent", "travaillait", "works", "worked", "arbeitet", "arbeitete", "trabaja", "trabajaba"];

/// What makes the care job before it someone's job (« Médecin de profession »).
const CARE_JOB_AFTER: &[&str] = &["de profession", "by profession", "von beruf", "de profesion"];

/// The words that may follow a care job at the start of a line about someone, before where it is done (« Médecin à
/// Bordeaux », « Ärztin in Berlin », « Doctor at St Mary's »), for `extracted_health_of_someone`.
const CARE_JOB_WHERE: &[&str] = &["a", "au", "aux", "en", "chez", "dans", "at", "in", "bei", "im", "am"];

/// Words that make a line starting with a care job an appointment, not someone's job (« Médecin pour papa »,
/// « Dentiste demain »), for `extracted_health_of_someone`.
const VISIT_WORDS: &[&str] = &[
    "rdv", "rendez", "visite", "voir", "consulter", "consultation", "controle", "examen", "pour", "demain", "soir",
    "matin", "lundi", "mardi", "mercredi", "jeudi", "vendredi", "samedi", "dimanche", "janvier", "fevrier", "mars",
    "avril", "mai", "juin", "juillet", "aout", "septembre", "octobre", "novembre", "decembre", "appointment", "visit",
    "for", "tomorrow", "termin", "fur", "morgen", "cita", "para", "manana",
];

/// The longest entry of `list` (words separated by one space) that `words` hold from `at`: its number of words.
fn phrase_at(words: &[&str], at: usize, list: &[&str]) -> Option<usize> {
    list.iter()
        .filter_map(|entry| {
            let mut n = 0;
            for part in entry.split(' ') {
                if words.get(at + n) != Some(&part) {
                    return None;
                }
                n += 1;
            }
            Some(n)
        })
        .max()
}

fn care_job_at(words: &[&str], at: usize) -> Option<usize> {
    phrase_at(words, at, CARE_JOBS).or_else(|| {
        words.get(at).filter(|w| w.len() > 5 && (w.ends_with("arzt") || w.ends_with("arztin"))).map(|_| 1)
    })
}

/// Folded `text` without the care jobs it gives someone (frame, job, its kind and its place: « est médecin
/// hospitalier à l'hôpital »), nor « travaille à l'hôpital ». The rest is read as before (« est médecin et a un
/// cancer » still tells health).
fn without_care_jobs(folded: &str) -> String {
    let words: Vec<&str> = folded.split(' ').filter(|w| !w.is_empty()).collect();
    let mut kept: Vec<&str> = Vec::with_capacity(words.len());
    let mut i = 0;
    while i < words.len() {
        let job = phrase_at(&words, i, CARE_JOB_FRAMES)
            .and_then(|frame| care_job_at(&words, i + frame).map(|job| i + frame + job))
            .map(|end| end + phrase_at(&words, end, CARE_JOB_KINDS).unwrap_or(0))
            .map(|end| end + phrase_at(&words, end, CARE_PLACES).unwrap_or(0));
        let work = phrase_at(&words, i, WORK_VERBS)
            .and_then(|verb| phrase_at(&words, i + verb, CARE_PLACES).map(|place| i + verb + place));
        let by_trade = care_job_at(&words, i)
            .and_then(|job| phrase_at(&words, i + job, CARE_JOB_AFTER).map(|after| i + job + after));
        match job.or(work).or(by_trade) {
            Some(end) => i = end,
            None => {
                kept.push(words[i]);
                i += 1;
            }
        }
    }
    kept.join(" ")
}

/// A health fact (body, care, treatments, illnesses, pregnancy…): wherever it would be written, it goes to the
/// private health part (or « À ranger » without a health agent), never to the shared part. Strict: a word of
/// `HEALTH`, or two of `HEALTH_WEAK`, once the phrases of `NOT_HEALTH` and someone's care job are taken out.
pub fn is_health(text: &str) -> bool {
    let mut padded = format!(" {} ", without_care_jobs(&fold(text)));
    for phrase in NOT_HEALTH {
        padded = padded.replace(&format!(" {phrase} "), " ");
    }
    hits(&padded, HEALTH) > 0
        || hits(&padded, HEALTH_WEAK) >= 2
        || split_label(text).and_then(|(l, _)| label_of(&l)).is_some_and(|l| l.health)
}

/// Whether a text might touch health, for what is only held back (the phone's offline copy, the week's review, the
/// questions, « Toujours en tête »): any health word, even one that alone is often something else. Filing uses the
/// strict `is_health`.
pub fn touches_health(text: &str) -> bool {
    is_health(text) || holds(text, HEALTH_WEAK)
}

/// Whether a text is kept from the night model (categories_pass.rs): it touches health, or holds a word of
/// `HEALTH_HELD` (the five languages) or a compound with a part of `HEALTH_INSIDE` (« Kinderarzt »).
pub fn held_from_model(text: &str) -> bool {
    touches_health(text) || holds(text, HEALTH_HELD) || {
        let folded = fold(text);
        folded.split(' ').any(|w| HEALTH_INSIDE.iter().any(|part| w.len() > part.len() && w.contains(part)))
    }
}

/// Health as people say it, in the five languages (fr, en, de, es, nl), by families of roots: the practitioners and
/// specialties, the medicines and their kinds, the illnesses and states, mental health, sexuality (review C6 of the
/// shared memory, 23/11). Wider than `HEALTH` on purpose: only for what must never be shared between the person's
/// agents (`touches_health_broad`), never for filing (a false « health » here only keeps a fact to the agent that
/// learnt it).
const HEALTH_BROAD: &[&str] = &[
    // practitioners, specialties — fr
    "psy", "psys", "psychiatr*", "psychotherap*", "psychanaly*", "psycholog*", "therapie*", "cardiolog*", "cardiaque*",
    "neurolog*", "oncolog*", "dermatolog*", "gastroenter*", "gastro", "pneumolog*", "rhumatolog*", "endocrinolog*",
    "urolog*", "nephrolog*", "hematolog*", "allergolog*", "addictolog*", "sexolog*", "orthophon*", "orthopt*",
    "podolog*", "generaliste*", "sage femme", "sages femmes", "infirmier*", "infirmiere*", "radiotherap*",
    // en
    "psychiatrist*", "psychologist*", "therapist*", "gp", "midwife", "midwives", "nurse", "nurses", "rehab",
    // de
    "psychiater*", "therapeut*", "kardiolog*", "onkolog*", "hausarzt*", "frauenarzt*", "arzt*", "arztin*", "hebamme*",
    "orthopad*", "krankenpfleg*",
    // es
    "psicolog*", "psiquiatr*", "psicoterap*", "terapeut*", "terapia*", "ginecolog*", "pediatra*", "matrona*",
    "enfermer*", "medicos", "medica", "medicas",
    // nl
    "huisarts*", "artsen", "de arts", "naar de arts", "bij de arts", "tandarts*", "kinderarts*", "oogarts*",
    "bedrijfsarts*", "dokter*", "psycholoog*", "cardioloog*", "verpleeg*", "verloskund*",
    "fysio*", "ziekenhuis*",
    // medicines and their kinds — fr, en, de, es, nl
    "antidepress*", "antidepresiv*", "anxiolyti*", "ansiolitic*", "somnifere*", "somnifero*", "neurolepti*",
    "antipsychoti*", "insuline", "insulin", "insulina", "chimio*", "chemo*", "quimio*", "antibiotique*", "antibiotic*",
    "antibiotik*", "antibiotica", "anticoagul*", "corticoide*", "cortisone", "ventoline", "pilule", "pille",
    "contracepti*", "anticoncepti*", "anticonceptie*", "verhutung*", "sterilet*", "lithium", "methadone", "subutex",
    "ritaline", "xanax", "lexomil", "prozac", "levothyrox", "doliprane", "paracetamol", "ibuprofen*", "ssri*",
    "statin*", "inhaler*", "painkiller*", "sleeping pill", "sleeping pills", "birth control", "schlafmittel*",
    "medicijn*", "medicatie*", "slaappil*", "de pil", "the pill",
    // illnesses and states — fr
    "hypertension", "hypotension", "vih", "sida", "seropositi*", "hepatite*", "covid*", "grippe", "fausse couche",
    "fausses couches", "ivg", "avortement*", "fertilit*", "fiv", "pma", "menopause*", "endometriose*", "anxiete*",
    "angoisse*", "attaque de panique", "attaques de panique", "burn out", "burnout", "tdah", "autis*", "bipolaire*",
    "schizophren*", "anorexi*", "boulimi*", "addict*", "alcoolism*", "alcoolique*", "sevrage*", "suicid*", "phobi*",
    "parkinson*", "alzheimer*", "sclerose*", "arthrose*", "arthrite*", "rhumatism*", "lombalgie*", "hernie*",
    "fracture*", "tumeur*", "leucemie*", "avc", "infarctus", "crise cardiaque", "apnee*", "eczema*", "psoriasis", "acne",
    "dyslexi*", "surdite", "malvoyant*", "fibromyalgie*", "cystite*", "mycose*", "depression*", "deprime*",
    // en
    "hiv", "aids", "hepatitis", "flu", "miscarriage*", "abortion*", "ivf", "fertility", "menopaus*", "endometriosis",
    "anxiety", "panic attack", "panic attacks", "adhd", "bipolar", "anorexia", "bulimia", "alcoholi*", "ocd", "ptsd",
    "sclerosis", "arthritis", "tumor*", "tumour*", "leukemia", "heart attack", "dyslexia", "deaf", "pregnant",
    // de
    "bluthochdruck", "fehlgeburt*", "abtreibung*", "schwangerschaftsabbruch*", "kinderwunsch*", "wechseljahre*",
    "angststorung*", "panikattacke*", "adhs", "magersucht*", "bulimie*", "alkoholiker*", "suizid*", "selbstmord*",
    "zwangsstorung*", "demenz*", "rheuma*", "leukamie*", "schlaganfall*", "herzinfarkt*", "neurodermitis", "legasthen*",
    // es
    "hipertension", "seropositiv*", "gripe", "aborto*", "fecundacion", "fertilidad", "menopausia*", "ansiedad*",
    "ataque de panico", "ataques de panico", "esquizofren*", "adiccion*", "demencia*", "artritis", "artrosis",
    "leucemia*", "infarto*", "ictus", "depresion*",
    // nl
    "ziek*", "zwanger*", "depressie*", "angststoornis*", "paniekaanval*", "verslav*", "zelfmoord*", "miskraam*",
    "abortus*", "bloeddruk", "suikerziekte", "kanker*", "beroerte*", "hartaanval*", "astma", "griep", "operatie*",
    "dementie*",
    // sexuality — fr, en, de, es, nl
    "sexualit*", "sexuel*", "sexuell*", "sexual*", "sexualidad*", "seksualiteit*", "seksue*", "libido", "erecti*",
    "impuissan*", "homosexu*", "bisexu*", "transgenre*", "transgender*", "transexual*", "lgbt*", "gay", "lesbienne*",
    "lesbian*", "lesbisch*", "lesbiana*", "queer", "schwul*",
    // review 2 (C6), the families of what people still say — blood pressure, a baby on its way
    "fait de la tension", "fais de la tension", "faire de la tension", "a de la tension", "ai de la tension",
    "tension arterielle", "sa tension", "ma tension", "ta tension", "blood pressure", "presion arterial",
    "attend un bebe", "attends un bebe", "attendons un bebe", "attendent un bebe", "bebe en route", "expecting a baby",
    "baby on the way", "trying for a baby", "trying to conceive", "trying for a child", "essaie d avoir un enfant",
    "essayons d avoir un enfant", "erwartet ein baby", "erwarten ein baby", "baby unterwegs", "espera un bebe",
    "esperando un bebe", "buscando un bebe", "buscando embarazo", "embarazad*", "encinta", "schwanger*",
    "in verwachting", "verwacht een baby", "kinderwens*", "zwanger te worden",
    // the body's carers, operations
    "osteo", "osteos", "osteopath*", "osteopat*", "kine", "kines", "kinesitherap*", "chiropract*", "chiroprat*",
    "quiropract*", "acupunct*", "acupunt*", "naturopath*", "homeopath*", "homoopath*", "physio", "physiotherap*",
    "fisioterap*", "chirurg*", "cirug*", "cirujan*", "surgery", "surgeon*", "se fait operer", "se faire operer",
    "s est fait operer", "fait operer", "operer du", "operer de la", "opere du", "operee du", "opere de la",
    "operee de la", "operated on", "an operation", "having an operation", "had an operation", "operiert*",
    "operieren*", "operation am", "operation an", "operado de", "operada de", "operar de", "geopereerd*",
    // dark thoughts, self-harm
    "idees noires", "idee noire", "envie de mourir", "dark thoughts", "self harm", "selbstverletz*", "automutil*",
    "scarifi*", "autolesion*", "zelfbeschadig*", "dunkle gedanken", "pensamientos oscuros", "ideas negras",
    "donkere gedachten",
    // sexually transmitted infections (« IST » only after a word: in German « ist » is « is »)
    "une ist", "des ist", "les ist", "d une ist", "une mst", "des mst", "les mst", "std", "stds", "sti", "stis",
    "soa", "soa s", "herpes", "chlamydia", "syphilis", "sifilis", "gonorr*", "papillomavirus", "hpv",
    "geschlechtskrank*", "transmision sexual",
    // weight
    "obese*", "obesit*", "obeso", "obesa", "obesos", "obesas", "obesidad", "obesitas", "adipos*", "surpoids",
    "overweight", "ubergewicht*", "sobrepeso", "overgewicht", "perdre du poids", "lose weight", "losing weight",
    "bajar de peso", "afvallen",
    // gender identity, orientation
    "trans", "transidentit*", "non binaire", "non binaires", "nonbinary", "non binary", "nichtbinar*", "no binario", "no binaria",
    "non binair", "homo", "homos", "pansexu*", "asexuel*", "asexual*", "coming out",
    // alcohol, drugs
    "alcool*", "alcohol*", "alkohol*", "sober", "sobriety", "abstinen*", "alcooliques anonymes", "drogue*",
    "drogas", "drogen", "drug", "drugs", "cannabis", "cocaine", "cocaina", "heroine", "heroin", "ecstasy", "mdma",
    // the medicines by name, and the pills
    "ozempic", "wegovy", "mounjaro", "saxenda", "zoloft", "sertraline", "fluoxetine", "paroxetine", "escitalopram",
    "citalopram", "venlafaxine", "lexapro", "effexor", "deroxat", "seroplex", "adderall", "concerta",
    "methylphenidat*", "valium", "diazepam", "lorazepam", "temesta", "stilnox", "zolpidem", "seresta", "tramadol",
    "codeine", "morphine", "oxycodone", "opioid*", "opiace*", "metformin*", "viagra", "cialis", "truvada", "lyrica",
    "abilify", "seroquel", "risperdal", "depakine", "lamictal", "kardegic", "plavix", "eliquis", "xarelto",
    "methotrexate", "humira", "medicament*", "medicamento*", "medikament*", "medication*", "medicine", "medicines",
    "pills", "comprime", "comprimes", "gelule*", "pastilla*", "pildora*", "sous traitement", "under treatment",
    // periods
    "ses regles", "mes regles", "tes regles", "avoir ses regles", "regles douloureuses", "her period", "my period",
    "on her period", "on my period", "period pain", "period pains", "period cramps", "menstru*", "tiene la regla",
    "con la regla", "ihre tage", "ongesteld*",
    // a shrink, eating disorders, depressed
    "a shrink", "her shrink", "his shrink", "my shrink", "the shrink", "counselling", "counseling", "counsellor*",
    "eating disorder", "eating disorders", "trouble alimentaire", "troubles alimentaires", "tca", "essstorung*",
    "trastorno alimentario", "trastornos alimentarios", "eetstoornis*", "binge eating", "hyperphagi*",
    "deprimid*", "depressed", "depressiv*", "depressief", "depressieve",
];

/// The endings of German (and a few Dutch) compound words for carers and care: « Kinderarzt », « Zahnärztin »,
/// « Uniklinik », « Physiotherapie » (review 2, C6).
const HEALTH_BROAD_ENDINGS: &[&str] =
    &["arzt", "arztin", "arztinnen", "arzte", "arzten", "klinik", "kliniken", "therapie", "therapien", "therapeut", "therapeutin"];

/// Phrases a word of `HEALTH_BROAD` takes part in without health (review 2, C6), taken out first: the digital divide,
/// a Grand Prix, a battery, the sport of breath-hold diving. Kept short: a plain fact held back only stays with the
/// agent that learnt it, a health fact shared goes to all.
const NOT_HEALTH_BROAD: &[&str] = &[
    "fracture numerique", "fracture sociale", "fracture territoriale", "fracture generationnelle", "digital divide",
    "gp de", "gp d", "gp of", "grand prix", "plongee en apnee", "apnee en mer", "apnee sportive", "en apnee",
    "batterie au lithium", "batteries au lithium", "batterie lithium", "lithium ion", "lithium battery",
    "lithium batteries", "litio", "lithium akku", "lithium accu",
];

/// Whether a text might touch health, as people say it (`HEALTH_BROAD`, with `touches_health`): what is never shared
/// between the person's agents (shared_memory.rs).
pub fn touches_health_broad(text: &str) -> bool {
    if touches_health(text) {
        return true;
    }
    let mut padded = format!(" {} ", fold(text));
    for phrase in NOT_HEALTH_BROAD {
        padded = padded.replace(&format!(" {phrase} "), " ");
    }
    hits(&padded, HEALTH_BROAD) > 0
        || padded.split(' ').any(|w| w.len() > 6 && HEALTH_BROAD_ENDINGS.iter().any(|e| w.ends_with(e)))
}

/// What a model draws from someone's data that the strict filing (`HEALTH`) leaves: medical appointments and exams,
/// carers and places of care, common illnesses, injuries and states, pregnancy and birth, in the four languages
/// (« contrôle cardiaque », « rendez-vous médical », « Arzttermin », « cita médica »). A word, `x*` a word's start, or
/// a phrase. « Cœur » only in a phrase of care (« coup de cœur », « au cœur de Lyon » are not health); no word that is
/// also a first name or a surname (« Samu », « Reha », « Holter »: a contact named so would lose every fact).
const HEALTH_EXTRACTED: &[&str] = &[
    // fr: appointments, carers, places of care
    "medical", "medicale", "medicales", "medicaux", "cardiaq*", "docteur", "docteurs", "docteure", "toubib*",
    "chez le dr", "chez la dr", "doctolib", "a la clinique", "en clinique", "urgences", "ambulance*",
    "chez le generaliste", "chez la generaliste", "rdv generaliste", "rendez vous generaliste", "chez la sage femme",
    "rdv sage femme", "rendez vous sage femme", "orl",
    "soins intensifs", "soins palliatifs", "reanimation", "dentaire", "dentaires", "dermato*", "suivi psychologique",
    "soutien psychologique", "aide psychologique", "sante mentale",
    // fr: exams, care
    "prise de sang", "prises de sang", "analyse de sang", "analyses de sang", "bilan sanguin", "bilan de sante",
    "radiographie*", "irm", "echographie*", "mammographie*", "coloscopie*", "endoscopie*", "fibroscopie*", "biopsie*",
    "electrocardiogramme*", "ecg", "depistage*", "examen de la vue", "controle de la vue", "appareil auditif",
    "appareils auditifs", "anesthe*", "dialyse*", "points de suture", "attelle*", "bequilles", "fauteuil roulant",
    "reeducation", "convalescen*", "arret de travail",
    // fr: the heart's doctor said short (« cardio » alone is also the gym's), a check-up, a treatment someone takes
    // (fix-carnet-health, 05/12)
    "chez le cardio", "chez la cardio", "rdv cardio", "rendez vous cardio", "consultation cardio", "controle cardio",
    "bilan cardio", "examen cardio", "suivi cardio", "rdv coeur", "rendez vous coeur", "pour son coeur",
    "un check up", "le check up", "son check up", "check up de", "check up du", "check up le", "check up annuel",
    "controle de sante",
    "son traitement", "ses traitements", "prend un traitement", "suit un traitement",
    // fr: illnesses, injuries, states
    "de la fievre", "une fievre", "de fievre", "fievre a", "angine*", "otite*", "bronchite*", "pneumonie*", "rhume",
    "rhumes", "varicelle", "rougeole", "une gastro",
    "la gastro", "a la gastro", "gastro enterite", "gastroenterite*", "entorse*", "luxation*", "tendinite*", "lumbago",
    "sciatique*", "un cancer", "le cancer", "son cancer", "du cancer", "d un cancer", "handicape", "handicapee",
    "handicapes", "handicapees", "situation de handicap", "s est blesse", "s est blessee", "ete opere", "ete operee",
    "etre opere", "etre operee", "ete diagnostique", "ete diagnostiquee", "des douleurs", "des symptomes",
    "une depression", "fait une depression", "suit une therapie", "fait une therapie", "commence une therapie",
    "drogue", "drogues", "droguee", "droguees", "controle du coeur", "examen du coeur", "probleme au coeur",
    "problemes au coeur", "souffle au coeur", "malade du coeur", "operation du coeur", "chirurgie du coeur",
    "greffe du coeur", "operation du genou", "operation de la hanche", "operation de la cataracte",
    "operation des yeux", "operation de l oeil", "operation de l epaule", "operation de l appendicite",
    "operation du dos", "operation du menisque", "operation du poignet", "operation de la cheville",
    "operation de la prostate", "operation du sein", "subir une operation",
    // fr: pregnancy, birth (« enceinte » alone is as often a speaker or a stadium's: only said of someone)
    "est enceinte", "suis enceinte", "es enceinte", "etait enceinte", "tombee enceinte", "toujours enceinte",
    "enceinte depuis", "accouch*", "maternite",
    // en
    "cardiac*", "physician*", "ophthalmolog*", "gynaecolog*", "obstetric*", "the clinic", "walk in clinic",
    "emergency room",
    "urgent care", "intensive care", "icu", "checkup", "checkups", "blood work", "ultrasound*", "x ray",
    "x rays", "xray*", "mri", "ct scan", "mammogram*", "colonoscop*", "biops*", "dialysis", "physical therapy",
    "therapy", "mental health", "dental", "dentures", "hearing aid", "hearing aids", "diagnosed", "anaesthe*",
    "a fever", "has fever", "high fever", "fever of", "meds",
    "infection", "infections", "pneumonia", "bronchitis", "sprain*", "crutches", "wheelchair*", "broken leg",
    "broken arm", "broken wrist", "broken ankle", "broke his leg", "broke her leg", "broke his arm", "broke her arm",
    "injured", "injury", "injuries", "off sick", "sick leave", "sick note", "called in sick", "is sick", "got sick",
    "fell ill", "is ill", "was ill", "had a stroke", "suffered a stroke", "heart condition", "heart problem",
    "heart problems", "heart surgery", "heart check", "heart checkup", "heart scan", "heart test", "heart failure",
    "heart murmur", "has cancer", "had cancer", "with cancer", "breast cancer", "lung cancer", "skin cancer",
    "prostate cancer", "has depression", "with depression", "giving birth", "gave birth", "give birth", "maternity",
    "nursing home", "hospice",
    // de
    "medizinisch*", "arztlich*", "in der klinik", "in die klinik", "zur klinik", "klinikum", "spital", "spitaler",
    "notaufnahme*", "krankenwagen*",
    "rettungswagen*", "intensivstation*", "rontgen*", "mrt", "ultraschall*", "blutabnahme*", "blutwerte*",
    "bluttest*", "darmspiegelung*", "vorsorgeuntersuchung*", "krankschreib*", "krankgeschrieben", "krankmeld*",
    "erkrankt*", "erkrankung*", "erkaltung*", "hat fieber", "hohes fieber", "fieber hat", "fieber gemessen",
    "coronavirus", "corona positiv", "hat corona", "an corona", "hat krebs", "kopfschmerz*", "bauchschmerz*",
    "ruckenschmerz*", "zahnschmerz*",
    "verletzt", "verletzung*", "bein gebrochen", "arm gebrochen", "beinbruch*", "armbruch*", "im gips", "krucken",
    "rollstuhl*", "pflegeheim*", "pflegegrad*", "pflegedienst*", "tabletten gegen", "tabletten nehmen",
    "nimmt tabletten", "geburtstermin*", "mutterschutz*",
    "entbindung*", "psychisch*", "psychologe", "psychologin", "depressionen", "herzkontroll*", "herzuntersuchung*",
    "herzproblem*", "herzkrank*", "herzoperation*", "herz op", "herzkatheter*", "herzschrittmacher*", "herzrhythmus*",
    "herzfehler*", "herzinsuffizienz*", "herzschwach*", "zahnspange*",
    // es
    "centro de salud", "urgencias", "en la clinica", "a la clinica", "ambulatorio", "analisis de sangre",
    "radiografia*",
    "ecografia*", "resonancia magnetica", "mamografia*", "oftalmolog*", "psicologo", "psicologa", "psicologos",
    "en terapia", "va a terapia", "salud mental", "tiene fiebre", "con fiebre", "fiebre de", "resfriado*", "lesion",
    "lesiones", "lesionad*", "operacion de rodilla", "operacion de cadera", "operacion de espalda",
    "dolor de espalda", "dolor de cabeza",
    "pierna rota", "brazo roto", "se rompio la pierna", "se rompio el brazo", "esguince*", "muletas", "silla de ruedas",
    "dar a luz", "dio a luz", "maternidad", "tiene cancer", "el cancer", "diagnosticad*",
];

/// `HEALTH_BROAD`'s entries that a fact drawn from data holds as often without health: a job of care (« infirmière à
/// Bordeaux »), a field of study (« psychologie du consommateur »), a team's « thérapie de groupe », a restaurant
/// « gastro », a « droguerie », a novel's « héroïne », « ses règles » (his rules), alcohol brought to a party.
const NOT_EXTRACTED_FROM_BROAD: &[&str] = &[
    "infirmier*", "infirmiere*", "nurse", "nurses", "midwife", "midwives", "sage femme", "sages femmes", "hebamme*",
    "matrona*", "enfermer*", "krankenpfleg*", "verpleeg*", "verloskund*", "generaliste*", "psycholog*", "psicolog*",
    "therapie*", "terapia*", "gastro", "drogue*", "heroine", "ses regles", "mes regles", "tes regles", "alcool*",
    "alcohol*", "alkohol*",
];

/// Whether a fact a model drew from someone's data tells health, anyone's (RGPD art. 9): the paths that write such
/// facts in the Carnet by themselves — a chat imported (whatsapp_import/fill.rs), the night's pass (tidy.rs), an
/// archive's records (archives/records_fill.rs), the common memory mirrored on « Toi » (shared_memory.rs), and the
/// facts a mailbox scan keeps for an agent (mail_scan.rs) — leave it out, never parked apart (carnet-no-health, model
/// bench of 01/12: GLM-5.3 Flash noted « contrôle cardiaque de papa » 3 times out of 5 despite its instructions, 5
/// out of 5 on 04/12). Wider than `is_health`, which files what an agent is told in the private part: `HEALTH`, two
/// of `HEALTH_WEAK`, a health label, `HEALTH_BROAD` without `NOT_EXTRACTED_FROM_BROAD`, its compounds of care
/// (« Kinderarzt », not « Therapie » alone) and `HEALTH_EXTRACTED`, once the phrases of `NOT_HEALTH` and
/// `NOT_HEALTH_BROAD` (a street named after a doctor) and someone's care job (« est médecin », `without_care_jobs`)
/// are taken out. One word that is as often something else (« santé », « traitement », « Dolores ») is not enough.
pub fn extracted_health(text: &str) -> bool {
    static BROAD: std::sync::LazyLock<Vec<&'static str>> = std::sync::LazyLock::new(|| {
        HEALTH_BROAD.iter().copied().filter(|e| !NOT_EXTRACTED_FROM_BROAD.contains(e)).collect()
    });
    let mut padded = format!(" {} ", without_care_jobs(&fold(text)));
    for phrase in NOT_HEALTH.iter().chain(NOT_HEALTH_BROAD) {
        padded = padded.replace(&format!(" {phrase} "), " ");
    }
    hits(&padded, HEALTH) > 0
        || hits(&padded, HEALTH_WEAK) >= 2
        || hits(&padded, &BROAD) > 0
        || hits(&padded, HEALTH_EXTRACTED) > 0
        || padded
            .split(' ')
            .any(|w| w.len() > 6 && HEALTH_BROAD_ENDINGS.iter().any(|e| w.len() > e.len() && w.ends_with(e)))
        || split_label(text).and_then(|(l, _)| label_of(&l)).is_some_and(|l| l.health)
}

/// `extracted_health` for a line on someone's page, where a line that is a care job, alone or with where it is done,
/// is that person's job (« Médecin », « Médecin à Bordeaux », « Ärztin in Berlin », as « Infirmière à Bordeaux »):
/// read as « est … ». Anything else after the job is their carer or a visit, health (« Médecin traitant : Dr Martin »,
/// « Médecin de papa », « Dentiste demain »), and so is a line with a number or a word of a visit (« Médecin à voir
/// mardi »).
pub fn extracted_health_of_someone(text: &str) -> bool {
    if !extracted_health(text) {
        return false;
    }
    let folded = fold(text);
    let words: Vec<&str> = folded.split(' ').collect();
    let Some(job) = care_job_at(&words, 0) else { return true };
    let after = job + phrase_at(&words, job, CARE_JOB_KINDS).unwrap_or(0);
    let named_job = words.len() == after || (words.len() > after + 1 && CARE_JOB_WHERE.contains(&words[after]));
    if !named_job || folded.chars().any(|c| c.is_ascii_digit()) || hits(&format!(" {folded} "), VISIT_WORDS) > 0 {
        return true;
    }
    extracted_health(&format!("est {folded}"))
}

/// A money fact (budget, salary, rent, loans…, or an amount).
pub fn is_money(text: &str) -> bool {
    holds(text, MONEY) || super::news::mentions_money(text)
}

/// The label a (folded or not) label text names: one of `LABELS` by its names in any language or its words.
pub fn label_of(text: &str) -> Option<&'static Label> {
    let folded = fold(text);
    if folded.is_empty() {
        return None;
    }
    LABELS.iter().find(|l| l.names.iter().any(|n| fold(n) == folded) || l.words.contains(&folded.as_str()))
}

/// A label's name in the Carnet's language.
pub fn name_of(label: &Label, lang: &str) -> &'static str {
    label.names[super::lang_index(lang).min(3)]
}

/// « Pointure : 36 » → (« Pointure », « 36 »): a short label (4 words, 30 characters at most, no digit) before the
/// first colon, a value after it.
pub fn split_label(fact: &str) -> Option<(String, String)> {
    let (label, value) = fact.split_once(':')?;
    let (label, value) = (label.trim(), value.trim());
    let fine = !label.is_empty()
        && !value.is_empty()
        && label.chars().count() <= 30
        && label.split_whitespace().count() <= 4
        && !label.chars().any(|c| c.is_ascii_digit())
        && !label.contains("[[")
        && !label.contains("http");
    fine.then(|| (label.to_string(), value.to_string()))
}

/// The key a fact's label is compared by: the table's id when it is one of `LABELS`, else the folded label.
pub fn label_key(label: &str) -> String {
    label_of(label).map(|l| l.id.to_string()).unwrap_or_else(|| fold(label))
}

/// A fact put in the « Libellé : valeur » form when it says a label of the table in words: « Chausse du 36 » →
/// « Pointure : 36 », « Pointure 36 » → « Pointure : 36 ». Anything else as it was.
pub fn reshape(fact: &str, lang: &str) -> String {
    let fact = fact.trim();
    if split_label(fact).is_some() {
        return fact.to_string();
    }
    let words: Vec<&str> = fact.split_whitespace().collect();
    if words.len() > 8 {
        return fact.to_string();
    }
    // only the labels of a measure or a date (« Pointure », « Anniversaire »…): a job or a city said in words stays as
    // it is said, where the outline files it
    for l in LABELS.iter().filter(|l| !l.joins.is_empty()) {
        let mut starts: Vec<String> = l.joins.iter().map(|j| j.to_string()).collect();
        starts.extend(l.names.iter().map(|n| fold(n)));
        starts.sort_by_key(|s| std::cmp::Reverse(s.split(' ').count()));
        for start in &starts {
            let n = start.split(' ').count();
            if words.len() <= n || fold(&words[..n].join(" ")) != *start {
                continue;
            }
            let value = words[n..].join(" ");
            let value = value.trim_start_matches([':', '-', '–']).trim();
            // a value, not a sentence going on (« Taille la haie samedi » is not a height)
            let short = value.split_whitespace().count() <= 4;
            let measured = value.chars().any(|c| c.is_ascii_digit()) || l.joins.contains(&start.as_str());
            if !value.is_empty() && short && measured {
                return format!("{} : {value}", name_of(l, lang));
            }
        }
    }
    fact.to_string()
}

/// The words of a question to look for (folded, the stop words left out), and the labels it asks about (« chausse
/// du combien » → the shoe size).
pub fn query(text: &str) -> (Vec<String>, Vec<&'static str>) {
    let mut folded = format!(" {} ", fold(text));
    let mut labels: Vec<&'static str> = Vec::new();
    // the longest phrases first: « taille de chaussures » before « taille »
    let mut phrases: Vec<(&'static str, &'static str)> = Vec::new();
    for l in LABELS {
        for w in l.words.iter().chain(l.joins.iter()) {
            phrases.push((w, l.id));
        }
    }
    phrases.sort_by_key(|(w, _)| std::cmp::Reverse(w.len()));
    for (phrase, id) in phrases {
        let padded = format!(" {phrase} ");
        if folded.contains(&padded) {
            folded = folded.replace(&padded, " ");
            if !labels.contains(&id) {
                labels.push(id);
            }
        }
    }
    let words = folded.split_whitespace().filter(|w| !STOP.contains(w)).map(str::to_string).take(8).collect();
    (words, labels)
}

/// An ID number in a fact: never kept (id_numbers.rs). An e-mail address, a site's login, a date or a phone number
/// is not one.
pub use super::id_numbers::id_number;


/// An e-mail address, lower case (None: not one).
pub fn email(text: &str) -> Option<String> {
    let t = text.trim().trim_matches(['<', '>']).to_lowercase();
    let (user, domain) = t.split_once('@')?;
    let fine = !user.is_empty()
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && !t.chars().any(char::is_whitespace);
    fine.then_some(t)
}

/// A phone number in E.164 (« +33612345678 »), national numbers by the Carnet's language (fr +33, de +49, es +34, en
/// +44). None: not a phone number.
pub fn phone(text: &str, lang: &str) -> Option<String> {
    let t = text.trim();
    if t.is_empty() || !t.chars().all(|c| c.is_ascii_digit() || " +.-()/".contains(c)) {
        return None;
    }
    let digits: String = t.chars().filter(char::is_ascii_digit).collect();
    if digits.len() < 8 || digits.len() > 15 {
        return None;
    }
    if t.starts_with('+') {
        return Some(format!("+{digits}"));
    }
    if let Some(rest) = digits.strip_prefix("00") {
        return Some(format!("+{rest}"));
    }
    let national = |code: &str, len: std::ops::RangeInclusive<usize>| {
        (digits.starts_with('0') && len.contains(&digits.len())).then(|| format!("+{code}{}", &digits[1..]))
    };
    match lang {
        "fr" => national("33", 10..=10),
        "de" => national("49", 10..=12),
        "en" => national("44", 11..=11),
        "es" => (digits.len() == 9 && digits.starts_with(['6', '7', '8', '9'])).then(|| format!("+34{digits}")),
        _ => None,
    }
}

/// The words that file a page in a category (plan « Le sommaire » §2.2, categories.rs), folded, in fr, en, de, es and
/// nl: the words of the apps' icon table (HermesKit `NotebookIcon`, scripts/notebook-icons.py) copied and extended, the
/// bridge now the reference. Each entry: its categories (the first the main one, a second one counting a little
/// less) and its stems: `x` the start of a word, `x=` the whole word. The longest stem a word matches decides it.
/// The last entry is « Autres » on purpose (hobbies, books, series, sport, learning: carnet-categories, 22/11): a page
/// it decides stays in « Autres » whatever its first line says.
/// Health words file nothing here: a line of the shared Carnet that looks like health stays in its page's category
/// (Alex's decision 6, 21/11); Santé is the private part. The papers that go with an illness do file their page in
/// Papiers (« arrêt maladie », « feuille de soins », « sick note »: carnet-categories).
pub const CATEGORY_WORDS: &[(&[&str], &[&str])] = &[
    // trips
    (&["trips"], &[
        "voyag", "vacanc", "avion", "vol=", "vols=", "aeroport", "sejour", "trip", "travel", "holiday", "vacation",
        "flight", "airport", "reise", "urlaub", "flug", "ferien", "viaj", "vacacion", "vuelo", "aeropuerto", "reis=",
        "reizen", "reisbudget", "reisje", "vakantie", "vlucht", "vliegveld", "luchthaven", "japon", "japan", "italie",
        "italy", "italien", "italia", "espagne", "spain", "spanien", "portugal", "grece", "greece", "griechenland",
        "grecia", "maroc", "morocco", "marokko", "marruecos", "mexique", "mexico", "canada", "kanada", "bali=",
        "thailande", "thailand", "tailandia", "vietnam", "islande", "iceland", "island=", "islandia", "ijsland",
        "ecosse", "scotland", "schottland", "escocia", "schotland", "irlande", "ireland", "irland", "irlanda",
        "ierland", "londres", "london", "londen", "rome=", "rom=", "roma=", "barcelone", "barcelona", "tokyo", "tokio",
        "kyoto", "kioto", "osaka", "lisbonne", "lisbon", "lissabon", "lisboa", "weekend", "hotel", "airbnb",
        "croisiere", "cruise", "kreuzfahrt", "crucero", "valise", "suitcase", "koffer", "maleta", "passagier",
        "billet d avion", "camping", "randonn", "hiking", "wander", "senderismo",
        // carnet-categories (22/11)
        "train=", "trains=", "tgv=", "sncf", "gare=", "billet", "billete", "ski=", "skis=", "skier", "skiing",
        "skipass", "skipas", "skiurlaub", "skifahren", "esqui", "wintersport", "lift pass", "lift passes",
        "forfait de ski", "forfaits de ski", "forfait ski", "forfait de esqui", "gite", "chambre d hote",
        "chambres d hotes", "auberge", "location de vacances", "location de voiture", "voiture de location",
        "road trip", "roadtrip", "escapade", "excursion", "plage", "creme solaire", "bagage", "itineraire", "escale",
        "croisi", "week end", "rail=", "railcard", "eurostar", "ferry", "packing", "pack list", "luggage", "baggage",
        "holiday cottage", "holiday let", "car hire", "hire car", "hire a car", "rental car", "city break", "getaway",
        "staycation", "campsite", "caravan", "sightseeing", "itinerary", "jet lag", "beach", "abroad", "honeymoon",
        "hostel", "zug=", "zugfahrt", "bahnfahrt", "bahnreise", "packliste", "gepack",
        "ferienwohnung", "hotelzimmer", "ferienhaus", "mietwagen", "rundreise", "ausflug", "strand", "kurztrip",
        "tren=", "trenes=",
        "equipaje", "casa rural", "alquiler de coche", "coche de alquiler", "playa", "escapada", "ruta por", "hostal",
        "albergue", "trein", "paklijst", "huurauto", "vakantiehuis", "vakantiewoning", "rondreis", "stedentrip",
        "citytrip", "dagje uit", "bretagne", "normandie", "corse", "provence", "venise", "venice", "venedig",
        "venecia", "venetie", "crete=", "kreta", "creta", "sicile", "sicily", "sizilien", "sicilia", "croatie",
        "croatia", "kroatien", "croacia", "kroatie", "egypte", "egypt", "agypten", "egipto", "norvege", "norway",
        "norwegen", "noruega", "noorwegen", "edimbourg", "edinburgh", "edimburgo", "porto=", "oporto", 
        "cornwall",
        "cornouailles", "algarve", "andalous", "andalusia", "andalucia", "tenerif", "majorque", "mallorca", "ibiza",
        "canaries", "kanaren", "canarias", "toscane", "tuscany", "toskana", "toscana", "new york", 
        "montagne", "mer=", "etranger", "mountain", "seaside", "berge=", "ausland", "montana",
        "extranjero", "buitenland", "uitstapje",
    ]),
    // home: the house, works, furniture, garden, pets, energy, cleaning, cooking, the building
    (&["home"], &[
        "maison", "home=", "house", "haus=", "hause", "zuhause", "casa=", "hogar", "foyer", "domicile", "domotique",
        "huis=", "huishoud", "thuis", "woning", "appart", "apartment", "flat=", "wohnung", "piso=", "departamento",
        "loyer", "rent=", "miete", "alquiler", "proprio=", "landlord", "vermiet", "coloc", "roommate", "huur",
        "verhuur", "demenag", "moving", "umzug", "mudanza", "emmenag", "verhuiz", "immobil", "immo=", "inmobil",
        "propriet", "property", "eigentum", "propiedad", "terrain", "grundstuck", "terreno", "vastgoed", "renovation",
        "renover", "renov", "travaux", "chantier", "artisan", "plomb", "electricien", "peintur", "carrel", "isolation",
        "toiture", "toit=", "remodel", "repair", "reparat", "umbau", "sanier", "renovier", "handwerk", "reforma",
        "obra=", "obras=", "verbouw", "renovatie", "klus", "aannemer", "loodgieter", "kitchen", "kuche", "keuken",
        "bathroom", "badezimmer", "bano=", "badkamer", "sdb=", "devis", "offerte", "bricol", "diy=", "outil", "tool=",
        "tools=", "heimwerk", "werkzeug", "bricolaje", "herramienta", "gereedschap", "meuble", "furniture", "mobel",
        "mueble", "meubel", "ikea", "jardin", "garden", "garten", "plante", "pflanz", "planta", "potager",
        "pelouse", "lawn", "rasen", "cesped", "tuin", "gazon", "arbre", "tree=", "baum", "arbol", "compost", "balcon",
        "terrasse", "chien", "dog=", "dogs=", "cat=", "cats=", "hund", "katze", "perro", "gato", "hond=", "honden=",
        "kat=", "katten", "veterin", "vet=", "dierenarts", "haustier", "mascota", "huisdier", "chiot", "puppy",
        "chaton", "kitten", "croquette", "menage", "cleaning", "putz", "limpieza", "schoonmaak", "nettoy", "lessive",
        "laundry", "wasche", "colada", "energ", "electricite", "electric", "strom", "stroom", "chauffage", "heating",
        "heizung", "calefaccion", "verwarming", "chaudiere", "boiler", "caldera", "ketel", "solaire", "solar",
        "compteur", "thermostat", "climatis", "klima", "cuisine", "cuisiner", "recette", "recipe", "rezept", "receta",
        "recept=", "recepten=", "cocina", "cocinar", "kochen", "koken", "repas", "meal", "maaltijd",
        "patisser", "baking", "backen", "hornear", "syndic", "copro", "hausverwaltung", "administrador de fincas",
        "comunidad de vecinos", "vve=", "poubelle", "bin=", "basura", "vuilnis", "cle=", "cles=", "key=", "keys=",
        "schlussel", "llave", "sleutel",
        // carnet-categories (22/11)
        "tondre", "tondeuse", "haie=", "haies=", "taille haie", "jardinage", "arrosage", "arroser", "robinet", "evier",
        "fuite=", "fuites=", "radiateur", "chauffe eau", "repeindre", "peindre", "papier peint", "tapisserie",
        "parquet", "moquette", "cave=", "caves=", "grenier", "cartons=", "desencombr", "vide grenier",
        "encombrants", "dechetterie", "electromenager", "lave linge", "lave vaisselle", "machine a laver", "frigo",
        "refrigerateur", "congelateur", "aspirateur", "canape", "matelas", "literie", "rideau", "volets=", "fenetre",
        "vitres=", "serrure", "serrurier", "menuisier", "charpentier", "couvreur", "gouttiere", "facade", "ravalement",
        "bailleur", "locataire", "bail=", "etat des lieux", "pompe a chaleur", "litiere", "veto=", "repassage",
        "perceuse", "etagere", "plumber", "plumbing", "leak=", "leaks=", "leaking", "sink=", "tap=", "taps=",
        "radiator", "mow=", "mowing", "mower", "hedge", "weeding", "paint=", "wallpaper", "carpet", "flooring",
        "loft=", "attic", "cellar", "basement", "shed=", "declutter", "clear out", "dishwasher", "washing machine",
        "fridge", "freezer", "hoover", "vacuum", "sofa", "mattress", "curtain", "locksmith", "roofer", "gutter",
        "carpenter", "joiner", "electrician", "builder", "tenant", "tenancy", "letting agent", "estate agent",
        "recycling", "spring clean", "pet=", "pets=", "hamster", "heat pump", "insulation", "spare room", "klempner",
        "wasserhahn", "abfluss", "heizkorper", "mahen", "hecke", "unkraut", "streichen", "tapete", "tapezier",
        "keller", "dachboden", "ausmisten", "entrumpel", "sperrmull", "wertstoff", "waschmaschine", "spulmaschine",
        "geschirrspul", "kuhlschrank", "staubsaug", "matratze", "vorhang", "fenster", "schlusseldienst", "dachdecker",
        "tischler", "schreiner", "elektriker", "mieter", "nebenkosten", "mietkaution", "hausmeister", "eigentumer",
        "fruhjahrsputz", "tierarzt", "photovoltaik", "warmepumpe", "dammung", "zimmer=", "kinderzimmer",
        "schlafzimmer", "wohnzimmer", "gastezimmer", "fontaner", "fuga=", "grifo",
        "fregadero", "radiador", "segar", "seto=", "pintar", "pintor", "habitacion", "trastero", "desvan", "garaje",
        "sotano", "lavadora", "lavavajillas", "nevera", "frigorifico", "aspiradora", "colchon", "cortina", "ventana",
        "cerrajer", "carpinter", "electricista", "albanil", "casero=", "inquilin", "junta de vecinos", 
        "lekkage", "lekkend", "lek=", "kraan", "gootsteen", "cv ketel", "maaien", "heg=", "heggen", "schilder",
        "verf=", "zolder", "kelder",
        "schuur", "milieustraat", "afval", "wasmachine", "vaatwasser", "koelkast", "stofzuig", "matras", "gordijn",
        "slotenmaker", "timmerman", "elektricien", "borg=", "bewoner", "zonnepan", "warmtepomp", "isolatie",
        "woonkamer", "slaapkamer", "plant=", "plants=", "planta=", "plantas=", "cook=", "cooking", "cookery",
        "logement", "salle de bain", "linge=", "ascenseur", "animaux=", "animal=", "bedroom", "living room",
        "decorating", "chores", "bins=", "gas=", "haushalt", "mull=", "hausordnung", "dormitorio", "electrodomestic",
        "fianza",
    ]),
    // money
    (&["money"], &[
        "budget", "depense", "epargne", "saving", "expense", "ausgab", "sparen", "gasto", "ahorro", "presupuesto",
        "uitgave", "spaar", "financ", "finanz", "argent", "money", "geld", "dinero", "banque", "bank", "compte=",
        "comptes=", "credit", "pret=", "emprunt", "loan", "mortgage", "hypothe", "kredit", "banco", "prestamo",
        "hipoteca", "hypotheek", "lening", "livret", "retraite", "pension", "pensioen", "rente=", "invest",
        "belegg", "bourse", "stock=", "aktie", "inversion", "crypto", "abonnement", "abonn", "subscription", "abo=",
        "suscrip", "forfait", "achat", "acheter", "buy=", "kauf", "einkauf", "compra", "comprar", "aankoop", "kopen",
        "courses=", "shopping", "boodschappen", "commande", "bestell", "pedido", "bestelling", "soldes", "salaire",
        "salary", "gehalt", "sueldo", "salario", "salaris", "paie", "payslip", "lohn", "nomina", "loonstrook", "payer",
        "paiement", "payment", "zahlung", "pago", "betaling", "refund", "erstattung", "reembolso",
        "terugbetaling",
        // carnet-categories (22/11)
        "rembours", "dette", "dettes=", "preter=", "economies", "economiser", "mettre de cote", "virement", "cheque=",
        "cheques=",
        "carte bancaire", "carte bleue", "decouvert=", "agios", "frais bancaires", "releve de compte", "taux=",
        "assurance vie", "tirelire", "argent de poche", "prime=", "allocation", "mensualit", "echeancier",
        "prelevement", "netflix", "spotify", "disney=", "deezer", "black friday", "promo=", "promos=", "vinted",
        "leboncoin", "revendre", "spending", "spend=", "owe=", "owed", "debt", "lend=", "lent=", "pocket money",
        "allowance", "overdraft", "direct debit", "standing order", "interest rate", "remortgag", "membership",
        "purchase", "price=", "prices=", "cost=", "costs=", "afford", "payday", "wage=", "wages=", "cashback",
        "voucher", "haushaltsbuch", "haushaltskasse", "sparplan", "sparkont", "sparbuch", "sparkass", "erspar",
        "konto", "tagesgeld", "festgeld", "zinsen", "dispo=", "uberweis", "lastschrift", "dauerauftrag", "schulden",
        "zuruckzahl", "taschengeld", "kindergeld", "elterngeld", "weihnachtsgeld", "urlaubsgeld", "handyvertrag",
        "handytarif", "mobilfunk", "cuenta de ahorro", "cuenta corriente", "cuenta bancaria", "ahorrar", "deuda",
        "paga=", "pagar=", "tarifa",
        "transferencia", "bizum", "rebajas", "zakgeld", "rekening", "schuld=", "schulden=", "terugbetal",
        "terugstort", "overmaken", "betalen", "betaal", "oversluit", "toeslag", "uitverkoop", "korting",
        "kinderbijslag", "huishoudgeld", "jubilacion", "jubilad", "banquier", "pel=", "lep=", "bitcoin",
        "impaye", "rib=", "stocks=", "shares=", "paypal", "einnahmen", "kosten=", "etf=", "ingresos", "inkomsten",
        "aandelen", "loon=",
    ]),
    // taxes: money, and the papers that go with them
    (&["money", "papers"], &[
        "impot", "taxe", "tax=", "taxes=", "fiscal", "steuer", "finanzamt", "impuesto", "hacienda", "belasting",
        "aangifte", "declaration d impot",
        // carnet-categories (22/11)
        "taxe fonciere", "taxe d habitation", "foyer fiscal", "council tax", "grundsteuer", "ibi=", "renta=",
        "declaracion de la renta",
    ]),
    // bills: papers (« Factures »), and money
    (&["papers", "money"], &[
        "factur", "invoice", "bill=", "bills=", "rechnung", "recibo", "quittance", "factuur", "facturen", "nota=",
        // carnet-categories (22/11)
        "utility bill", "energierekening", "stromrechnung", "mahnung",
    ]),
    // papers: admin, contracts, insurance, guarantees, letters
    (&["papers"], &[
        "admin", "papier", "paperasse", "paperwork", "document", "dossier", "formulaire", "formular", "formulario",
        "formulier", "passeport", "passport", "reisepass", "pasaporte", "paspoort", "identite", "identity", "ausweis",
        "identidad", "identiteit", "visa=", "caf=", "secu=", "prefecture", "mairie", "behord", "amt=", "tramite",
        "papeles", "papieren", "gemeente", "vergunning", "certificat", "certificate", "zertifikat", "certificado",
        "attestation", "bescheinigung", "juridique", "legal", "lawyer", "anwalt", "abogado", "advocaat", "notaire",
        "notary", "notar", "notaris", "contrat", "contract", "vertrag", "contrato", "litige", "dispute", "streit",
        "tribunal", "gericht", "rechtbank", "plainte", "complaint", "succession", "heritage", "inheritance", "erbe=",
        "erbschaft", "herencia", "erfenis", "testament", "divorce", "scheidung", "divorcio", "scheiding", "assur",
        "mutuelle", "insurance", "insur", "versicher", "seguro", "verzeker", "garantie", "warranty", "garantia",
        "lettre", "letter", "carta=", "courrier", "permis", "licence", "license", "fuhrerschein", "rijbewijs",
        "carnet de conducir",
        // carnet-categories (22/11)
        "carte grise", "carte d identite", "cni=", "titre de sejour", "procuration", "arret maladie",
        "arret de travail", "feuille de soins", "feuilles de soins", "carte vitale", "ameli=", "cpam=", "resili",
        "preavis", "acte de naissance", "acte de deces", "livret de famille", "libro de familia", "livret scolaire",
        "etat civil", "justificatif", "justificatif de domicile", "inscription", "commissariat", "amende",
        "controle technique", "sav=", "ticket de caisse", "form=", "forms=", "admission", "enrol",
        "registration", "register=", "solicitor", "power of attorney", "probate", "dvla", "parking permit",
        "parking fine", "policy=", "policies=", "cancel=", "cancellation", "guarantee", "receipt", "sick note",
        "fit note", "anmeldung",
        "ummeldung", "abmeldung", "einwohnermeldeamt", "burgeramt", "standesamt", "urkunde", "unterlagen", "antrag=",
        "antrage=",
        "antrage=", "krankmeld", "krankschreib", "gelber schein", "kundig", "police=", "zulassung", "tuv=",
        "hauptuntersuchung", "vollmacht", "kassenbon", "quittung", "cita previa", "comisaria", "ayuntamiento",
        "empadron", "padron", "registro civil", "partida de nacimiento", "matricula", "solicitud", "instancia",
        "baja medica", "baja laboral", "darse de baja", "parte de baja", "poliza", "multa", "itv=", "dni=", "pasfoto",
        "apk=", "kenteken", "polis=",
        "ziekmeld", "uittreksel", "geboorteakte", "akte=", "aanvraag", "aanvragen", "inschrijv", "opzeg", "bonnetje",
        "kassabon", "boete", "huissier", "naturalisation", "deed=", "deeds=", "id=", "seguridad social",
        "permiso", "licencia", "digid",
    ]),
    // work
    (&["work"], &[
        "travail", "boulot", "job=", "jobs=", "work=", "arbeit", "trabajo", "werk=", "baan=", "emploi", "carriere",
        "career", "karriere", "bureau", "office", "buro", "oficina", "kantoor", "collegue", "colleague", "kollege",
        "colega", "collega", "reunion d equipe", "reunion de travail", "meeting", "besprech", "vergader", "interview",
        "cv=", "lebenslauf", "candidat", "bewerb", "sollicit", "recrut", "recruit", "chomage", "boss", "patron",
        "baas=", "manager", "teletravail", "homeoffice", "thuiswerk", "client", "customer", "kunde", "klant",
        "prospect", "vertrieb", "commercial", "entreprise", "societe", "company", "startup", "firma", "empresa",
        "unternehmen", "bedrijf", "onderneming", "sarl", "kbis", "freelance", "zzp", "business", "negocio", "comptab",
        "accounting", "buchhalt", "contabil", "boekhoud", "entretien annuel", "annual review", "jahresgesprach",
        "entrevista anual", "jaargesprek", "formation", "schulung", "formacion", "opleiding", "poste=", "stelle=",
        "puesto=",
        // carnet-categories (22/11)
        "embauche", "convention de stage", "stage de 3e", "stage de fin d etudes", "rapport de stage", "stagiaire",
        "alternance", "lettre de motivation", "pot de depart",
        "notes de frais", "note de frais", "frais de deplacement", "seminaire", "rapport=", "visio=",
        "rtt=", "conges payes", "fiche de poste", "demission", "licenciement", "rupture conventionnelle",
        "france travail", "pole emploi", "auto entrepreneur", "micro entreprise", "linkedin", "internship", "intern=",
        "apprenticeship", "cover letter", "cover letters", "pay rise", "payrise", "appraisal", "performance review",
        "quarterly", "shift=", "shifts=", "night shift", "on call", "overtime", "timesheet", "expenses claim",
        "expense claim", "leaving drinks", "leaving do", "leaving party", "conference", "trade fair", "offsite",
        "away day", "onboarding", "deadline", "hr=", "payroll", "redundancy", "resign", "headhunter", "management",
        "working from home", "work from home", "wfh=", "vorstellungsgesprach", "praktikum", "ausbildung", "quartal",
        "reisekosten", "spesen", "dienstreise", "geschaftsreise", "schicht", "dienstplan", "nachtdienst",
        "bereitschaft", "uberstunden", "gehaltserhoh", "beforderung", "arbeitgeber", "arbeitnehmer", "chef=", "chefin",
        "weiterbildung", "fortbildung", "betriebsrat", "auftrag", "entrevista", "curriculum", "practicas", "becari",
        "informe", "trimestral", "turno de noche", "turnos de noche", "cambio de turno", "guardia", "horas extra",
        "subida de sueldo",
        "aumento de sueldo", "jefa=", "jefe=", "congreso", "autonom", "vacature", "stagiair", "kwartaal", "rooster",
        "overuren", "salarisverhoging", "loonsverhoging", "declaratie reiskosten", "reiskosten", "werkgever",
        "werknemer",
        "werkplek", "werkoverleg", "leidinggevende", "functioneringsgesprek", "beoordelingsgesprek", "mutation",
        "mission=", "astreinte", "heures sup", "heures supplementaires", "commute", "staff=", "personalgesprach",
        "mitarbeitergesprach", "teletrabajo", "paro=", "despido", "ontslag", "werkloos", 
    ]),
    // people: the person's own people, their dates, gifts and parties
    (&["people"], &[
        "famil", "gezin", "parent", "eltern", "padres", "ouders", "maman", "papa", "mama", "mom=", "dad=", "mere=",
        "pere=", "mutter", "vater", "madre", "padre", "moeder", "vader", "mamie", "papi=", "grandma", "grandpa",
        "oma=", "opa=", "abuel", "grootouder", "cousin", "tante", "oncle", "uncle", "aunt", "frere", "soeur",
        "brother", "sister", "bruder", "schwester", "hermano", "hermana", "broer", "zus=", "zussen", "oom=", "neef",
        "ami=", "amis=", "amie=", "amies=", "copain", "copine", "pote=", "potes=", "friend", "freund",
        "amigo", "amiga", "vriend", "voisin", "neighbo", "nachbar", "vecino", "buren", "buurman", "buurvrouw",
        "enfant", "child", "kid=", "kids=", "kinder", "kinderen", "nounou", "creche", "kita", "babysit", "garderie",
        "nanny", "oppas", "hijo", "hija", "fils=", "fille=", "bebe", "baby", "naissance", "birth", "geburt",
        "nacimiento", "geboorte", "anniv", "birthday", "geburtstag", "cumple", "verjaardag", "jarig", "mariage",
        "marier", "wedding", "marry", "hochzeit", "heirat", "boda", "casamiento", "bruiloft", "huwelijk", "trouw",
        "pacs=", "fiancail", "verlob", "temoin", "cadeau", "gift", "geschenk", "regalo", "wishlist", "fete", "party",
        "soiree", "feier", "fiesta", "feest", "celebr", "apero", "barbecue", "bbq=", "invite", "guest", "gast=",
        "gaste=", "invitad", "noel", "christmas", "weihnacht", "navidad", "kerst", "reveillon", "ehpad", "elderly",
        "aidant", "caregiver", "residencia", "mantelzorg",
        // carnet-categories (22/11)
        "mum=", "mums=", "mummy", "papy", "grand mere", "grand pere", "grands parents", "petit fils", "petite fille",
        "petits enfants", "tonton", "tata=", "neveu", "niece", "parrain", "marraine", "filleul", "beau frere",
        "belle soeur", "belle mere", "beau pere", "conjoint", "mari=", "obseques", "enterrement", "condoleances",
        "bapteme", "communion", "maison de retraite", "arbre genealogique", "repas de famille", "ecole=", "maternelle",
        "cantine", "kermesse", "sortie scolaire", "fournitures scolaires", "maitresse", "nan=", "nana=",
        "grandad", "granddad", "grandmother", "grandfather", "grandparent", "grandchild", "grandson", "granddaughter",
        "nephew", "godson", "goddaughter", "godparent", "godmother", "godfather", "in laws", "husband", "wife=",
        "childminder", "school run", "teacher", "funeral", "christening", "baptism", "anniversary", "sleepover",
        "playdate", "care home", "carer", "omas=", "opas=", "grosseltern", "enkelin", "enkelkind", "neffe",
        "nichte=", "patenkind", "schwager", "schwagerin", "schwieger", "ehemann", "ehefrau", "kindergarten",
        "tagesmutter", "beerdigung", "trauerfeier", "taufe", "konfirmation", "kommunion", "trauzeug", "jubilaum",
        "pflegeheim", "altenheim", "seniorenheim", "einschulung", "klassenfahrt", "grillabend", "grillparty",
        "grillen", "nieto", "nieta", "sobrino", "sobrina", "primo=", "primos=", "tio=", "tia=", "tios=", "padrino",
        "madrina", "ahijad", "suegro", "suegra", "cunado", "cunada", "marido", "esposa", "esposo", "novio", "novia",
        "canguro", "ninera", "guarderia", "colegio", "bautizo", "entierro", "velatorio", "kleinkind", "kleinzoon",
        "kleindochter", "nichtje", "peetoom", "peettante", "schoonmoeder", "schoonvader", "schoonouder", "zwager",
        "schoonzus", "echtgeno", "kinderopvang", "ouderavond", "oudergesprek", "begrafenis", "crematie", "uitvaart",
        "doop=", "getuige", "verzorgingshuis", "verpleeghuis", "bejaardentehuis", "logeer", "deces", "deuil",
        "garde d enfants", "garde alternee", "rentree scolaire", "playgroup", "daughter", "grandkid", "toddler",
        "teenager", "fiance", "relatives=", "bereavement", "sohn", "tochter", "onkel", "lehrer", "trauer", "profesor",
        "maestr", "zoon=", "dochter", "juf=",
    ]),
    // carnet-categories (22/11): what a person keeps in « Autres » — hobbies, books, films and series, music, sport,
    // learning — so that a word of its first line does not pull it elsewhere (the page stays in « Autres »)
    (&["other"], &[
        "livres=", "lecture=", "lectures=", "roman=", "romans=", "polar", "bd=", "film=", "films=",
        "series=", "cinema", "theatre", "concert", "musique", "guitare", "piano", "violon", "chorale", "chant=",
        "danse", "dessin", "photo=", "photos=", "tricot", "crochet", "couture", "broderie", "jeux=", "puzzle",
        "echecs", "sport=", "sports=", "foot=", "football", "tennis", "rugby", "natation", "piscine", "yoga",
        "pilates", "course a pied", "running", "marathon", "velo=", "peche=", "apprendre", "espagnol", "anglais",
        "allemand", "duolingo", "podcast", "sortie=", "sorties=", "expo=", "exposition", "musee", "escape game",
        "loisir", "books=", "reading list", "novel=", "novels=", "thriller", "movie", "shows=", "tv=", "music",
        "guitar",
        "violin", "choir", "singing", "dancing", "drawing", "photography", "knitting", "sewing", "embroidery", "chess",
        "board game", "gaming", "golf=", "cricket", "swimming", "parkrun", "cycling", "fishing", "learning", "spanish",
        "french=", "german=", "exhibition", "museum", "gig=", "gigs=", "hobby", "hobbies", "buch=", "bucher=",
        "lesen=", "krimi", "filme=", "serie=", "serien=", "kino", "musik", "gitarre", "klavier", "geige", "chor=",
        "chorprobe", "singen", "tanzen", "zeichnen", "fotograf=", "fotografin", "stricken", "hakeln", "nahen=",
        "schach=", "schachclub", "schachverein", "spiele=",
        "fussball", "schwimmen", "laufen=", "radfahren", "angeln", "lernen", "spanisch", "englisch", "sprachkurs",
        "ausstellung", "konzert", "theater", "libro=", "libros=", "leer=", "novela", "pelicula", "cine=", "musica",
        "guitarra", "coro=", "ensayo", "cantar", "baile", "dibujo", "fotografia", "ganchillo", "costura", "ajedrez",
        "juegos", "futbol", "tenis=", "padel", "natacion", "correr", "maraton", "bici=", "pesca=", "aprender",
        "ingles=", "frances=", "aleman=", "exposicion", "museo", "concierto", "teatro", "aficion", "boek=", "lezen=",
        "bioscoop", "muziek", "gitaar", "viool", "koor=", "koorrepetitie", "zingen", "dansen", "fotografie",
        "breien", "haken=", "naaien", "puzzel", "schaken", "spelletjes", "voetbal", "hockey", "zwemmen", "hardlopen",
        "fietsen", "vissen", "leren=", "spaans", "engels", "taalcursus", "tentoonstelling", "uitje=", "uitjes=",
        "benevol", "volunteer", "ehrenamt", "voluntari", "vrijwillig", "club=", "jeu video", "jeux video",
    ]),
    // carnet-categories, review 1 (22/11): phrases that file nothing, taken out before their words are read (« compte
    // rendu » is no account, « tener en cuenta » no bank, « planta baja » no paper)
    (&[], &[
        "compte rendu", "comptes rendus", "prelevement sanguin", "tener en cuenta", "darse cuenta", "planta baja",
        "temporada baja", "rekening houden", "in overleg", "im zuge", "last resort", "meter reading", "chore rota",
    ]),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_facts_take_the_label_form() {
        assert_eq!(reshape("Chausse du 36", "fr"), "Pointure : 36");
        assert_eq!(reshape("Pointure 36", "fr"), "Pointure : 36");
        assert_eq!(reshape("Pointure : 37", "fr"), "Pointure : 37");
        assert_eq!(reshape("Née le 12 mars 1990", "fr"), "Anniversaire : 12 mars 1990");
        assert_eq!(reshape("Wears size 9", "en"), "Shoe size : 9");
        assert_eq!(reshape("Aime le jazz", "fr"), "Aime le jazz");
        assert_eq!(reshape("Taille la haie samedi avec son voisin", "fr"), "Taille la haie samedi avec son voisin");
        assert_eq!(label_key("Pointure"), "shoe_size");
        assert_eq!(label_key("Taille de chaussures"), "shoe_size");
        assert_eq!(label_key("Couleur du vélo"), "couleur du velo");
        assert!(split_label("Devis plombier accepté le 22/10 : 480 €").is_none());
        assert!(split_label("[[Léa]] : sœur").is_none());
    }

    #[test]
    fn a_question_gives_its_words_and_labels() {
        let (words, labels) = query("Léa chausse du combien ?");
        assert_eq!(words, ["lea"]);
        assert_eq!(labels, ["shoe_size"]);
        let (words, labels) = query("What is the shoe size of Léa");
        assert_eq!((words, labels), (vec!["lea".to_string()], vec!["shoe_size"]));
        assert_eq!(query("anniversaire de Marc").1, ["birthday"]);
    }

    #[test]
    fn health_and_money_words() {
        for fact in ["Allergique à la pénicilline", "Allergies : arachides", "Sous traitement pour la thyroïde",
                     "Enceinte de 4 mois", "Allergic to peanuts", "Hat Diabetes", "Alergia al polen", "Médecin : Dr Roux"] {
            assert!(is_health(fact), "{fact}");
        }
        for fact in ["Aime le jazz", "Pointure : 36", "Chat : Minou", "Pain au chocolat le dimanche", "Joue au tennis"] {
            assert!(!is_health(fact), "{fact}");
        }
        for fact in ["Kiné le mardi 18 h", "Opéré du genou en mars", "Dépression : suivie par une psychologue",
                     "Cancer du sein en 2019", "Douleur au dos, voir l'ostéopathe", "Vaccin grippe : fait le 12 oct.",
                     "Under treatment for asthma", "Ist schwanger", "Rendez-vous chez le dentiste de Zoé"] {
            assert!(is_health(fact), "{fact}");
        }
    }

    /// Review 2 of carnet-categories (B1): what touches health is kept from the night model in the five languages,
    /// compounds included; filing (`is_health`) and what the phone's offline copy holds back (`touches_health`) do not
    /// change.
    #[test]
    fn health_is_held_back_in_five_languages() {
        for text in [
            "Afspraak huisarts", "Gezondheid", "Naar de tandarts", "Ziekenhuis Utrecht", "Medicijnen ophalen bij de apotheek",
            "Griepprik in oktober", "Kindertandarts van Daan", "Kinderarzt für Leo", "Hausarzt anrufen", "Termin beim Augenarzt",
            "Apotheke", "Blutabnahme am Montag", "Augenklinik", "Cita médica", "Farmacia de guardia", "Análisis de sangre",
            "Fisioterapeuta", "Médica de cabecera", "Prise de sang", "Pharmacie", "Radiographie du genou",
            "Infirmière à domicile", "GP appointment", "Pharmacy", "Blood test on Monday", "Antibiotics",
        ] {
            assert!(held_from_model(text), "{text}");
        }
        for text in ["Recept stamppot boerenkool", "Gastronomie", "Operations team", "Nursery place for Ollie", "Rezept Kartoffelsalat"] {
            assert!(!held_from_model(text), "{text}");
        }
        // filing and the offline copy read their own words: unchanged
        assert!(!is_health("Afspraak huisarts") && !is_health("Kinderarzt für Leo") && !is_health("Pharmacie"));
        assert!(!touches_health("Afspraak huisarts") && !touches_health("Pharmacie"));
    }

    /// Alex's Carnet, 10/11: things that are not health, filed in Santé by one word each.
    #[test]
    fn words_that_are_often_something_else_are_not_health() {
        for fact in [
            "Question : qui sont les candidats à la présidentielle 2027 ?",
            "Comparer les programmes santé des candidats à la présidentielle 2027",
            "Présidentielle 2027 : candidats déclarés, traitement médiatique à suivre",
            "Diagnostic de performance énergétique (DPE) : classe D",
            "Diagnostic du serveur VPS-2 fait le 3/11",
            "Traitement de texte : préfère LibreOffice",
            "Traitement des données hébergé en UE (RGPD)",
            "Achète une enceinte Bluetooth pour le salon",
            "Vol opéré par Air France",
            "Handicap au golf : 18",
            "Signe astrologique : Cancer",
            "Psychologie du consommateur : étude livrée",
            "Frappe chirurgicale dans le débat",
            "Bonne santé financière de Kerfy Studio",
            "Symptôme d'un bug : l'app se ferme",
            "Healthcheck du guichet toutes les 5 min",
            "Douleur du client : trop de jetons",
            "Dépression tropicale sur la Réunion",
            "Thérapie de groupe pour l'équipe : non",
            "Health check of the server every night",
            "Krebs essen am Freitag",
            "Emma, cousine : infirmière à Lille",
        ] {
            assert!(!is_health(fact), "{fact}");
        }
        assert!(touches_health("Comparer les programmes santé des candidats"));
        // what is never shared between the person's agents: health as people say it, five languages (review C6)
        for said in [
            "Alex voit un psy le jeudi.", "Alex prend un somnifère le soir.", "Rendez-vous chez la sage-femme lundi.",
            "Alex est bipolaire.", "Alex a un TDAH.", "Alex fait des crises d'angoisse.", "Alex a eu un AVC.",
            "Alex sees a therapist on Thursdays.", "Alex has ADHD.", "Alex is on the pill.", "Alex had a miscarriage.",
            "Alex geht zum Hausarzt.", "Alex nimmt Antidepressiva.", "Alex hat Bluthochdruck.",
            "Alex va al psiquiatra.", "Alex tiene ansiedad.", "Alex toma anticonceptivos.",
            "Alex gaat naar de tandarts.", "Alex is ziek.", "Alex slikt medicijnen.", "Alex heeft een depressie.",
            "Alex est homosexuel.", "Alex is gay.",
        ] {
            assert!(touches_health_broad(said), "{said}");
        }
        for plain in [
            "Alex habite Lyon.", "Alex aime la gastronomie.", "Alex sucht eine Wohnung.", "Alex ist Lehrer.",
            "Alex gaat naar Amsterdam.", "Alex works in a bank.", "Alex vive en Madrid.", "Alex aime le jazz.",
        ] {
            assert!(!touches_health_broad(plain), "{plain}");
        }
        assert!(is_money("Loyer : 950 €") && is_money("Budget vacances 2 000 €") && is_money("Rent is due"));
        assert!(!is_money("Rentrée le 2 septembre"));
    }

    /// carnet-no-health (model bench of 01/12): what a model draws from a chat, a document or a conversation tells
    /// health, anyone's, in the four languages: illnesses, exams, treatments, medicines, medical appointments,
    /// pregnancy, mental health. Never a street named after a doctor, a « coup de cœur », a nurse's job, a field of
    /// study, nor the words Alex's Carnet showed are something else.
    #[test]
    fn extracted_health_in_four_languages() {
        for fact in [
            // fr
            "Contrôle cardiaque de papa", "Rendez-vous médical de Papa", "A un rendez-vous chez le docteur mardi",
            "Papa a un cancer", "Mamie est sous chimio", "Prise de sang lundi à 8 h", "IRM du genou le 4",
            "Sofia est enceinte", "Accouchement prévu en mars", "Tom fait une dépression",
            "Suivi psychologique depuis septembre", "Hugo s'est fait une entorse", "A de la fièvre depuis hier",
            "Prend des antibiotiques", "Mamie a été opérée de la hanche", "Opération du cœur en janvier",
            "Hospitalisé depuis lundi", "Aux urgences samedi soir", "Rendez-vous Doctolib à 10 h",
            "Allergique aux noix",
            // en
            "Dad's heart check-up on December 3", "Medical appointment on Tuesday", "Has cancer", "Sofia is pregnant",
            "Tom broke his leg", "Off sick this week", "Sees a therapist on Mondays", "MRI scan on the 4th",
            "Takes antibiotics", "Mental health day",
            // de
            "Papa hat am 3. Dezember seine Herzkontrolle", "Arzttermin am Dienstag", "Tom ist krankgeschrieben",
            "Sofia ist schwanger", "Hat Fieber", "Blutabnahme am Montag", "Liegt im Krankenhaus",
            "Muss in die Notaufnahme", "Termin beim Kinderarzt", "Nimmt Tabletten gegen Migräne",
            // es
            "Revisión cardíaca de papá el 3 de diciembre", "Cita médica el martes", "Sofía está embarazada",
            "Tiene fiebre", "Está en urgencias", "Análisis de sangre el lunes", "Toma antibióticos", "Va al psicólogo",
            "Tiene cáncer", "Se rompió la pierna",
            // the review's misses (01/12)
            "Rendez-vous chez le généraliste mardi", "RDV sage-femme jeudi", "RDV ORL lundi", "Papa hat Krebs",
            "Takes his meds at 8", "Hat Kopfschmerzen", "Chez le docteur en fin de journée", "Docteur en urgence",
            "Opération de la cataracte en mars", "Dolor de espalda", "Fièvre à 39 cette nuit",
        ] {
            assert!(extracted_health(fact), "{fact}");
        }
        for fact in [
            "Habite rue du Docteur Roux", "Coup de cœur pour le restaurant Le Jardin", "Habite au cœur de Lyon",
            "Nouvelle copine de Hugo, infirmière à Bordeaux", "Emma, cousine : infirmière à Lille", "Végétarienne",
            "Prépare un doctorat en chimie", "Docteur en physique", "Remercier Maman pour son hospitalité",
            "Travaille avec des migrants", "Dolores vient samedi", "Samu et Reha viennent avec Tom Holter",
            "Resto gastro pour les 90 ans de Mamie Jeanne",
            "Acheter de la peinture à la droguerie", "L'héroïne du roman s'appelle Léa",
            "Papa a ses règles : pas de téléphone à table", "Tom apporte l'alcool pour la soirée",
            "Clinique vétérinaire pour le chat", "Réveillon de Noël chez Maman", "Chalet à 420 € les deux nuits",
            "Tom will check up on the house", "Sick of waiting for the plumber", "Watched Doctor Who",
            "Injury time goal by Lyon", "Hals- und Beinbruch für die Prüfung!", "Vive en la calle Doctor Fleming",
            "No come carne de vacuno",
            // the review's false positives (01/12): a speaker, a brand, a sports clinic, dishwasher tablets, sayings
            "Offrir une enceinte JBL à Tom", "Une enceinte Sonos pour le salon", "Match dans l'enceinte du stade",
            "Parfum Clinique Happy", "Clinique du smartphone rue Victor Hugo", "Soccer clinic on Saturday",
            "Handyklinik am Bahnhof", "Tabletten für die Spülmaschine", "Fièvre du samedi soir",
            "Fièvre acheteuse pendant les soldes", "Cabin fever after the storm", "WM-Fieber im Büro",
            "Fiebre del sábado noche", "Visite de la rhumerie", "Une opération de la gendarmerie",
            "Béquille du scooter cassée", "Prothésiste dentaire à Lyon", "Docteur Maboul pour Noël",
            "Regarde Docteur House", "Retail therapy at the mall", "Car checkup at the garage", "Fil dentaire",
            // Alex's Carnet, 10/11 (words_that_are_often_something_else_are_not_health)
            "Psychologie du consommateur : étude livrée", "Thérapie de groupe pour l'équipe : non",
            "Dépression tropicale sur la Réunion", "Frappe chirurgicale dans le débat", "Handicap au golf : 18",
            "Signe astrologique : Cancer", "Vol opéré par Air France", "Achète une enceinte Bluetooth pour le salon",
            "Traitement de texte : préfère LibreOffice", "Krebs essen am Freitag",
            "Diagnostic du serveur VPS-2 fait le 3/11",
            "Alex a fait une opération bancaire.", "Alex travaille sur le cœur de métier de sa boîte.",
            "Alex regarde le GP de Monaco.",
        ] {
            assert!(!extracted_health(fact), "{fact}");
        }
        // the strict filing's own mistakes, fixed with it: a doctorate, a host's welcome, migrants
        for fact in
            ["Prépare un doctorat en chimie", "Remercier Maman pour son hospitalité", "Travaille avec des migrants"]
        {
            assert!(!is_health(fact), "{fact}");
        }
        // every entry left out of `HEALTH_BROAD` is one of its own (a renamed entry would be left in silently)
        for entry in NOT_EXTRACTED_FROM_BROAD {
            assert!(HEALTH_BROAD.contains(entry), "{entry}");
        }
    }

    /// fix-carnet-health (05/12): a care job is someone's job, not health (« médecin » as a job was lost, as
    /// « infirmière » is not), a recipe with « cœur de palmier » is a recipe; a medical appointment said short
    /// (« RDV cardio », « check-up », « son traitement ») is health, and stays so beside a job.
    #[test]
    fn care_jobs_and_recipes_are_not_health_appointments_said_short_are() {
        let not_health = [
            // recipes, the gym
            "Salade de cœur de palmier", "Recette : cœurs de palmier, avocat et crevettes",
            "Séance de cardio à la salle le mardi", "Tom will check up on the house",
            // care jobs, in the four languages
            "Inès est médecin à Bordeaux", "Tom est médecin généraliste à Lyon", "Travaille comme médecin",
            "Sa sœur est médecin hospitalier à l'hôpital de Nantes", "Médecin de profession, vit à Lille",
            "Métier : médecin", "Travaille à l'hôpital Necker", "Il est dentiste à Annecy", "Elle est psychologue",
            "Sofia is a doctor at St Mary's", "Works as a nurse in Leeds", "Sie ist Kinderärztin in Berlin",
            "Arbeitet als Arzt im Krankenhaus", "Es médica en Madrid", "Trabaja como enfermera en Sevilla",
        ];
        for fact in not_health {
            assert!(!extracted_health(fact), "{fact}");
            assert!(!extracted_health_of_someone(fact), "{fact}");
        }
        for fact in ["Inès est médecin à Bordeaux", "Sofia is a doctor at St Mary's", "Il est dentiste à Annecy"] {
            assert!(!is_health(fact), "{fact}");
        }
        let health = [
            "Rendez-vous chez le médecin mardi", "C'est un médecin qui l'a opéré du genou", "Papa est chez le médecin",
            "Son médecin lui a dit de se reposer", "Médecin traitant : Dr Martin",
            "Tom est médecin et a un cancer du poumon", "Est médecin, suivi en cardiologie depuis l'an dernier",
            "RDV cardio de papa le 3 décembre", "Check-up de papa le 3, à emmener",
            "Papa chez le cardio jeudi", "Check-up de papa le 3", "Papa suit un traitement", "Arrête son traitement",
            "Marche tous les jours pour son cœur", "Such as doctor visits", "Contrôle de santé annuel",
        ];
        for fact in health {
            assert!(extracted_health(fact), "{fact}");
            assert!(extracted_health_of_someone(fact), "{fact}");
        }
        // a line on someone's page that starts with their care job is their job; a visit is not
        for fact in ["Médecin à Bordeaux", "Médecin au CHU de Bordeaux", "Médecin", "Ärztin in Berlin",
                     "Infirmière à l'hôpital de Bordeaux", "Médecin généraliste à Lyon", "Doctor at St Mary's"]
        {
            assert!(!extracted_health_of_someone(fact), "{fact}");
        }
        for fact in ["Médecin le 3 décembre", "Dentiste demain", "Médecin pour son cœur", "Médecin à voir mardi",
                     "Docteur Martin, son cardiologue", "Contrôle cardiaque le 3 décembre", "Médecin à Bordeaux"]
        {
            assert!(extracted_health(fact), "{fact}");
        }
        for fact in ["Médecin le 3 décembre", "Dentiste demain", "Médecin pour son cœur", "Médecin à voir mardi",
                     "Docteur Martin, son cardiologue", "Contrôle cardiaque le 3 décembre"]
        {
            assert!(extracted_health_of_someone(fact), "{fact}");
        }
    }

    #[test]
    fn id_numbers_are_caught_phones_and_dates_pass() {
        for fact in ["Passeport : 12AB34567", "Numéro de passeport 12 AB 34567", "IBAN FR76 3000 6000 0112 3456 7890 189",
                     "Carte 4970 1012 3456 7890", "Sécu : 1 85 05 78 006 084 36"] {
            assert!(id_number(fact), "{fact}");
        }
        for fact in ["Téléphone : 06 12 34 56 78", "Passeport valable jusqu'au 2031-03-12", "Passeport expire le 12/03/2031",
                     "Anniversaire : 14 novembre", "Code postal 69003", "+33 6 12 34 56 78"] {
            assert!(!id_number(fact), "{fact}");
        }
    }

    /// bridge-tools-no-breaker (14/11): the bench's notes were refused three times in a row (« le 14 novembre 2026
    /// sur la Pharmacie » read as an IBAN once the spaces were squeezed out), then Hermes paused all the bridge's tools.
    #[test]
    fn emails_logins_and_dates_are_not_id_numbers() {
        for fact in [
            // the bench's notes (14/11, DeepSeek), as the agent wrote them
            "Compte client créé le 14 novembre 2026 sur la Pharmacie des Essais, pour commander en ligne.",
            "Compte client créé le 14 novembre 2026 (pharmacie en ligne, 127.0.0.1:8088)",
            "Pharmacie des Essais (127.0.0.1:8088) : compte client créé le 14/11/2026 (Camille Testeur, \
camille.testeur@example.org, Mme, née le 14/03/1991) — identifiant et mot de passe dans le coffre",
            "Identifiant : camille.testeur@example.org — mot de passe gardé dans le coffre",
            // e-mail addresses, digits and ID-like words in them included
            "Login: jdupont1985@gmail.com",
            "E-Mail: max.mustermann1990@web.de",
            "Usuario: maria.garcia19900101@correo.es",
            "Adresse du service passeport : passeport.service2024@mairie-exemple.fr",
            "Contacto NIE: nie.extranjeros2024@policia.example.es",
            "Identifiant : fr76jeanmartin1234@example.org",
            "Compte : 4970101234567890@cartes.example.com",
            // a site's login identifier
            "Identifiant client : 4500123987",
            "Login : camille_t92",
            "Benutzername: max.mustermann_1990",
            "Usuario: maria_garcia_1990",
            "Numéro client : CL-2026-118842",
            "Espace client https://www.exemple.fr/compte/12345678901234",
            // dates, in the four languages, next to an ID word too
            "Rendez-vous le 14 novembre à la mairie pour le passeport",
            "Passport renewed on 14 March 2026",
            "Passport renewed on March 14, 2026",
            "Reisepass beantragt am 14.03.2026",
            "Pasaporte renovado el 14/03/2026",
            "Passeport valable jusqu'au 12-03-2031",
            "Lu 12 fois avec Paul dans le train",
            "Vu le 12 mars avec Léa au cinéma, très bien",
            // phone numbers (a German mobile has 13 digits)
            "Telefon: +49 151 23456789",
            "Telefon: 0049 151 23456789",
            "Móvil: +34 612 345 678",
            "Mobile: +44 7700 900123",
            // « nie » is German for « never »
            "Er ruft nie zurück, Kundennummer 123456",
        ] {
            assert!(!id_number(fact), "{fact}");
        }
    }

    #[test]
    fn id_numbers_in_the_four_languages_are_refused() {
        for fact in [
            // fr
            "Passeport : 12AB34567",
            "N° de sécurité sociale : 1 85 05 78 006 084 36",
            "Sécu 185057800608436",
            "CNI : 880692310285",
            "Carte d'identité n° X4RTBPFW4",
            "Numéro fiscal : 1234567890123",
            "IBAN FR76 3000 6000 0112 3456 7890 189",
            "RIB : FR7630006000011234567890189",
            "Carte bancaire 4970-1012-3456-7890",
            // en
            "Passport number: 123456789",
            "SSN: 123-45-6789",
            "Social security number 078-05-1120",
            "National Insurance number: QQ 12 34 56 C",
            "NI number AB123456C",
            "Visa card 4111 1111 1111 1111",
            "Driving licence: MORGA753116SM9IJ",
            "IBAN GB29 NWBK 6016 1331 9268 19",
            // de
            "Reisepassnummer: C01X00T47",
            "Personalausweis: L01X00T47",
            "Steuer-ID: 12 345 678 901",
            "Sozialversicherungsnummer: 65 170839 J 003",
            "IBAN: DE89 3704 0044 0532 0130 00",
            "Kreditkarte 5500 0000 0000 0004",
            // es
            "DNI: 12345678Z",
            "Mi dni es 12345678Z",
            "12345678Z",
            "NIE X1234567L",
            "Número de la Seguridad Social: 28 1234567840",
            "Pasaporte PAA123456",
            "IBAN ES91 2100 0418 4502 0005 1332",
        ] {
            assert!(id_number(fact), "{fact}");
        }
    }

    #[test]
    fn contact_forms() {
        assert_eq!(email(" Lea@Example.org ").as_deref(), Some("lea@example.org"));
        assert_eq!(email("léa chez gmail"), None);
        assert_eq!(phone("06 12 34 56 78", "fr").as_deref(), Some("+33612345678"));
        assert_eq!(phone("+33 6 12 34 56 78", "en").as_deref(), Some("+33612345678"));
        assert_eq!(phone("0033612345678", "de").as_deref(), Some("+33612345678"));
        assert_eq!(phone("612 345 678", "es").as_deref(), Some("+34612345678"));
        assert_eq!(phone("C-1", "fr"), None);
        assert_eq!(phone("12", "fr"), None);
    }
}
