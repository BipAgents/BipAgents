//! A pass's idea is about what the pass read, never about someone or a day it made up (06/12: a pass with nothing in
//! its input offered « un cadeau pour l'anniversaire de Léa le 11 décembre », copied from an example of its
//! instructions; nobody of that name, no such date anywhere).
//!
//! `check` drops a candidate whose label, prompt or topic names a person or another proper noun, or states a calendar
//! date, that is not in what the pass got (`input`: the conversations' turns, the calendar's events, the Carnet's
//! dates, what the agent can use). Deterministic, no model; accents and case ignored when matching.
//!
//! A backstop behind the pass's instructions: a good idea dropped is lost for every person, so it is precision first, a
//! rare made-up name may pass. Never a drop for ordinary words: the first word of a sentence (after « . ! ? : ; », a
//! quote, a dash, an emoji, a new line), weekdays, months and the year's holidays, relative days (« samedi », « demain »:
//! no date), titles, what one calls one's family, the names of services the agents work with, a frequent word of the
//! language, a capitalised word the candidate also writes in lower case, a field written in Title Case, a topic's
//! capitals, an acronym; in German (every noun capitalised) a word is a name only as a genitive before a noun (« Leas
//! Geburtstag ») or after a title (« Frau Weber »), never after « für » or « mit » (« für Gäste », « mit Hund »). A first
//! name of `FIRST_NAMES` (the demos' and each language's most given, none a word of a language) is read everywhere: at a
//! sentence's start, in a topic, in Title Case, in German, beside its lower-case writing (« Léa fête ses 30 ans »).
//! Scores are no dates (« au moins 8/10 »).
//! A date is grounded when the input has the same day (with its year if both give one; « 12/11 » the person
//! wrote read both ways), when it is today or tomorrow, when it falls in the next 7 days on a weekday the data names
//! (« samedi » said, « samedi 12 » offered; « ce week-end » names Saturday and Sunday, « après-demain » its day), when
//! the data says its day of the month alone in the month to come (« le 18 »), or when it is the day of a holiday the
//! data names (« Noël », « le 25 décembre »).

use std::collections::BTreeSet;
use std::sync::LazyLock;

use chrono::{Datelike, NaiveDate, Weekday};
use regex::Regex;
use serde_json::Value;

use super::{DATA_END, DATA_START};
use crate::tools_knowledge as tk;

/// Lower case, no accents, the typographic marks made spaces.
fn fold(text: &str) -> String {
    tk::ascii_fold(&tk::spaced_punctuation(text)).to_lowercase()
}

const MONTHS: &[(&str, u32)] = &[
    ("janvier", 1), ("fevrier", 2), ("mars", 3), ("avril", 4), ("mai", 5), ("juin", 6), ("juillet", 7), ("aout", 8),
    ("septembre", 9), ("octobre", 10), ("novembre", 11), ("decembre", 12),
    ("january", 1), ("february", 2), ("march", 3), ("april", 4), ("may", 5), ("june", 6), ("july", 7), ("august", 8),
    ("september", 9), ("october", 10), ("november", 11), ("december", 12),
    ("januar", 1), ("februar", 2), ("marz", 3), ("maerz", 3), ("juni", 6), ("juli", 7), ("oktober", 10), ("dezember", 12),
    ("enero", 1), ("febrero", 2), ("marzo", 3), ("abril", 4), ("mayo", 5), ("junio", 6), ("julio", 7), ("agosto", 8),
    ("septiembre", 9), ("setiembre", 9), ("octubre", 10), ("noviembre", 11), ("diciembre", 12),
    ("januari", 1), ("februari", 2), ("maart", 3), ("mei", 5), ("augustus", 8),
    ("jan", 1), ("janv", 1), ("feb", 2), ("fev", 2), ("fevr", 2), ("mar", 3), ("apr", 4), ("avr", 4), ("jun", 6),
    ("jul", 7), ("juil", 7), ("aug", 8), ("sep", 9), ("sept", 9), ("oct", 10), ("okt", 10), ("nov", 11), ("dec", 12),
    ("dez", 12), ("dic", 12), ("abr", 4), ("mrt", 3),
];

const WEEKDAYS: &[(&str, Weekday)] = &[
    ("lundi", Weekday::Mon), ("mardi", Weekday::Tue), ("mercredi", Weekday::Wed), ("jeudi", Weekday::Thu),
    ("vendredi", Weekday::Fri), ("samedi", Weekday::Sat), ("dimanche", Weekday::Sun),
    ("monday", Weekday::Mon), ("tuesday", Weekday::Tue), ("wednesday", Weekday::Wed), ("thursday", Weekday::Thu),
    ("friday", Weekday::Fri), ("saturday", Weekday::Sat), ("sunday", Weekday::Sun),
    ("montag", Weekday::Mon), ("dienstag", Weekday::Tue), ("mittwoch", Weekday::Wed), ("donnerstag", Weekday::Thu),
    ("freitag", Weekday::Fri), ("samstag", Weekday::Sat), ("sonnabend", Weekday::Sat), ("sonntag", Weekday::Sun),
    ("lunes", Weekday::Mon), ("martes", Weekday::Tue), ("miercoles", Weekday::Wed), ("jueves", Weekday::Thu),
    ("viernes", Weekday::Fri), ("sabado", Weekday::Sat), ("domingo", Weekday::Sun),
    ("maandag", Weekday::Mon), ("dinsdag", Weekday::Tue), ("woensdag", Weekday::Wed), ("donderdag", Weekday::Thu),
    ("vrijdag", Weekday::Fri), ("zaterdag", Weekday::Sat), ("zondag", Weekday::Sun),
];

/// Capitalised words that are never someone made up: the year's holidays, titles, the services the agents work with,
/// pronouns of politeness, languages (folded).
const ORDINARY: &[&str] = &[
    // holidays and their words
    "noel", "christmas", "xmas", "weihnachten", "navidad", "kerstmis", "kerst", "paques", "easter", "ostern", "pascua",
    "pasen", "pfingsten", "pentecote", "pentecost", "halloween", "toussaint", "thanksgiving", "hanukkah", "hanoucca",
    "ramadan", "aid", "eid", "diwali", "sinterklaas", "nikolaus", "reyes", "epiphanie", "silvester", "nochevieja",
    "nouvel", "new", "year", "years", "eve", "day", "mother", "mothers", "father", "fathers", "saint", "st",
    "saint-valentin", "valentine", "valentines", "black", "cyber", "koningsdag", "carnaval", "karneval", "fasching",
    "fete", "jour", "an", "dia",
    "sylvestre", "reveillon", "heiligabend", "nochebuena", "oudejaarsavond", "oudjaar", "nieuwjaar", "nieuwjaarsdag",
    "neujahr", "rois", "chandeleur", "ascension", "assomption", "armistice", "gras", "meres", "peres", "muttertag",
    "vatertag", "madre", "padre", "moederdag", "vaderdag", "pinksteren", "hemelvaart", "epiphany", "boxing", "hogmanay",
    "juneteenth", "independence", "memorial", "labor", "labour", "veterans", "remembrance", "kwanzaa", "hanukah",
    "chanukah", "hanouka", "kippour", "kippur", "yom", "rosh", "hashanah", "hashana", "hachana", "pessah", "pesach",
    "passover", "purim", "shavuot", "sukkot", "souccot", "shabbat", "sabbat", "carnival", "musique", "nationale",
    // what one calls one's family (« pour Maman » when they wrote « ma mère »)
    "maman", "papa", "mamie", "papi", "papy", "mamy", "tata", "tatie", "tonton", "mom", "mum", "mommy", "mummy", "dad",
    "daddy", "grandma", "grandpa", "granny", "nana", "mama", "mami", "oma", "opa", "mutti", "vati", "abuela", "abuelo",
    "abuelita", "abuelito", "tia", "tio", "mams", "paps",
    // titles (the name after one is read as any)
    "dr", "pr", "prof", "mme", "mmes", "mlle", "mr", "mrs", "ms", "sr", "sra", "srta", "dhr", "mevr", "herr", "frau",
    "doktor",
    // the services and the app's own words
    "google", "gmail", "apple", "icloud", "outlook", "microsoft", "office", "proton", "garmin", "strava", "withings",
    "fitbit", "whatsapp", "telegram", "signal", "instagram", "facebook", "youtube", "spotify", "deezer", "netflix",
    "amazon", "carnet", "bip", "bips", "bipagents", "hermes", "plans", "maps", "waze", "openstreetmap", "wikipedia",
    "doctolib", "sncf", "uber", "airbnb", "booking", "ikea", "meteo-france", "caldav", "internet", "web", "sante",
    "health", "agenda", "calendar", "kalender",
    // English days said with a capital in a possessive (« Today's weather »)
    "today", "tomorrow", "tonight", "yesterday", "this", "next", "week", "weekend", "everyone", "someone",
    // pronouns of politeness, the English « I »
    "i", "sie", "ihr", "ihre", "ihren", "ihrem", "ihrer", "ihres", "ihnen", "usted", "ustedes", "u", "uw",
    // languages, Europe
    "francais", "french", "english", "anglais", "deutsch", "german", "espanol", "spanish", "dutch", "nederlands",
    "europe", "france",
];

/// English words a sentence starts with before « 's » that is no possessive (« Let's », « Here's », « That's »).
const EN_CONTRACTED: &[&str] = &[
    "let", "here", "there", "that", "what", "who", "where", "how", "it", "he", "she", "when", "why", "this", "one",
    "nobody", "somebody", "everybody", "everything", "nothing", "something",
];

/// First names a model may make up (the demos', the examples' and each language's most given), folded: read even at a
/// sentence's start, in a topic, in German anywhere, and never made ordinary by a frequent word or a lower-case
/// writing (« cadeau léa »). Never one that is also a word of fr, en, de, es or nl (« Will », « Rose », « Max »,
/// « Ella », « Ben », « Jade », « Lily », « Nina », « Lisa »): those are read as any other capital.
const FIRST_NAMES: &[&str] = &[
    // the demos' and the fixtures'
    "lea", "marc", "paul", "ines", "tom", "marie", "sam", "zoe", "camille", "claire", "sophie", "lucas", "leon", "martin",
    "alex", "emma", "hugo", "julie", "jules", "margaux", "nadia", "camila",
    // French
    "louis", "gabriel", "raphael", "arthur", "adam", "noah", "nathan", "ethan", "sacha", "theo", "mathis", "antoine",
    "thomas", "nicolas", "julien", "maxime", "alexandre", "victor", "louise", "alice", "chloe", "lina", "mila", "lena",
    "manon", "sarah", "juliette", "clara", "anna", "eva", "lucie", "pauline", "elise", "laura", "mathilde", "agathe",
    "baptiste", "romain", "quentin", "lucile", "louna", "jeanne", "celine", "isabelle", "nathalie",
    "valerie", "sylvie", "francois", "philippe", "olivier", "christophe", "sebastien", "stephane", "frederic",
    // English
    "james", "john", "michael", "david", "daniel", "matthew", "emily", "olivia", "sophia", "isabella", "charlie",
    "oliver", "harry", "george", "jack", "amelia", "ava", "mia", "liam", "jessica", "rachel", "megan",
    // German
    "lukas", "finn", "felix", "jonas", "elias", "emil", "anton", "hannah", "leonie", "johanna", "moritz", "niklas",
    "lara", "julia", "katharina", "stefan", "andreas", "peter", "jurgen", "klaus", "sabine", "petra", "ursula",
    // Spanish
    "lucia", "martina", "maria", "sofia", "paula", "daniela", "valeria", "mateo", "pablo", "alvaro", "alejandro",
    "manuel", "javier", "carlos", "jose", "juan", "pedro", "luis", "ana", "carmen", "marta", "elena", "diego", "sergio",
    // Dutch
    "daan", "sem", "levi", "luuk", "bram", "jesse", "sanne", "tess", "lotte", "anouk", "femke", "thijs", "ruben",
    // Hebrew
    "noa", "yael", "tamar", "avi", "yosef", "moshe", "ariel", "maya",
];

fn first_name(folded: &str) -> bool {
    FIRST_NAMES.contains(&folded)
}

/// A frequent word of `lang` (its 3000 first, `pronounce`'s lists of words of at most 5 letters: fr, de, es) that is no
/// first name of `FIRST_NAMES` (subtitles' lists rank « Paul » 1041, « Sam » 688).
fn frequent(lang: &str, folded: &str) -> bool {
    static FOLDED: LazyLock<std::collections::HashMap<(String, String), u32>> = LazyLock::new(|| {
        let mut out = std::collections::HashMap::new();
        for lang in ["fr", "de", "es"] {
            for (word, rank) in crate::pronounce::common_words(lang) {
                let e = out.entry((lang.to_string(), fold(word))).or_insert(rank);
                *e = (*e).min(rank);
            }
        }
        out
    });
    !first_name(folded) && FOLDED.get(&(lang.to_string(), folded.to_string())).is_some_and(|rank| *rank <= 3000)
}

/// German: after a title, a name (« Frau Weber »).
const DE_TITLES: &[&str] = &["herr", "frau", "dr", "prof", "doktor"];

/// German nouns an offer says often (and the end of a compound: « Geburtstagsgeschenk »).
const DE_NOUNS: &[&str] = &[
    "wetter", "geschenk", "geschenke", "geschenken", "geburtstag", "geburtstage", "essen", "abendessen", "mittagessen",
    "fruhstuck", "termin", "termine", "terminen", "reise", "reisen", "route", "fahrt", "zeit", "tag", "tage", "tagen",
    "woche", "wochen", "wochenende", "monat", "jahr", "abend", "morgen", "mittag", "nachmittag", "vormittag", "nacht",
    "liste", "listen", "seite", "suche", "idee", "ideen", "tipp", "tipps", "einkauf", "einkaufe", "kalender", "familie",
    "kind", "kinder", "kindern", "freund", "freunde", "freunden", "freundin", "arbeit", "schule", "urlaub", "ausflug",
    "party", "feier", "fest", "restaurant", "kino", "konzert", "sport", "training", "arzt", "hause", "haus", "stadt",
    "bahn", "zug", "auto", "bus", "flug", "hotel", "spaziergang", "regen", "sonne", "temperatur", "grad", "uhr",
    "minuten", "stunden", "euro", "preis", "preise", "angebot", "angebote", "mail", "nachricht", "plan", "ticket",
    "tickets", "rezept", "rezepte", "menu", "kuchen",
];

const DE_NOUN_ENDINGS: &[&str] =
    &["ung", "ungen", "heit", "keit", "schaft", "tion", "tionen", "tat", "ment", "nis", "tum", "chen", "ismus", "plan"];

static ISO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(\d{4})-(\d{1,2})-(\d{1,2})\b").expect("valid regex"));
static SLASHED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(\d{1,2})/(\d{1,2})(?:/(\d{2,4}))?\b").expect("valid regex"));
/// « 11.12. » or « 11.12.2026 » (never « 18.5 », a number).
static DOTTED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(\d{1,2})\.(\d{1,2})\.(\d{4})?").expect("valid regex"));
static DAY_MONTH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(\d{1,2})(?:er|e|st|nd|rd|th|\.)?\s+(?:de\s+|of\s+)?([a-z]{3,10})\b\.?(?:,?\s+(?:de\s+)?(\d{4}))?")
        .expect("valid regex")
});
static MONTH_DAY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b([a-z]{3,10})\.?\s+(\d{1,2})(?:st|nd|rd|th)?\b(?:,?\s+(\d{4}))?").expect("valid regex")
});

fn month_of(word: &str) -> Option<u32> {
    MONTHS.iter().find(|(m, _)| *m == word).map(|(_, n)| *n)
}

/// Whether `before` (folded) ends with a word that announces a day (« le », « du », « on », « am », a weekday).
fn after_a_day_word(before: &str) -> bool {
    const DAY_WORDS: &[&str] = &["le", "du", "au", "des", "jusqu", "the", "on", "from", "until", "by", "am", "vom", "bis",
                                 "zum", "el", "del", "hasta", "desde", "op", "tot", "van"];
    before.split(|c: char| !c.is_ascii_alphanumeric()).rfind(|w| !w.is_empty()).is_some_and(|w| {
        DAY_WORDS.contains(&w) || WEEKDAYS.iter().any(|(d, _)| *d == w)
    })
}

/// The calendar dates a text states: (month, day, year when given).
pub fn dates_in(text: &str) -> Vec<(u32, u32, Option<i32>)> {
    dates_of(text, false)
}

/// `dates_in`, and with `both` (what the person wrote) every reading: « 12/11 » both ways (the American month first
/// too), « 8/10 » a day even with no day's word before it.
fn dates_of(text: &str, both: bool) -> Vec<(u32, u32, Option<i32>)> {
    let folded = tk::ascii_fold(&text.to_lowercase());
    let mut out = Vec::new();
    let year = |c: &regex::Captures, i: usize| -> Option<i32> {
        c.get(i).and_then(|y| y.as_str().parse::<i32>().ok()).map(|y| if y < 100 { 2000 + y } else { y })
    };
    let mut push = |m: u32, d: u32, y: Option<i32>| {
        if (1..=12).contains(&m) && (1..=31).contains(&d) {
            out.push((m, d, y));
        }
    };
    for c in ISO.captures_iter(&folded) {
        push(c[2].parse().unwrap_or(0), c[3].parse().unwrap_or(0), c[1].parse().ok());
    }
    let no_iso = ISO.replace_all(&folded, " ");
    for re in [&*SLASHED, &*DOTTED] {
        for c in re.captures_iter(&no_iso) {
            let (a, b): (u32, u32) = (c[1].parse().unwrap_or(0), c[2].parse().unwrap_or(0));
            let y = year(&c, 3);
            // « 1/2 », « 24/7 »: no day (as the Carnet reads them, categories.rs `without_fractions`)
            if y.is_none() && ((c[1].len() == 1 && c[2].len() == 1) || (a, b) == (24, 7)) {
                continue;
            }
            // « notés au moins 8/10 »: a score, unless a day's word is just before (« le 8/10 », « samedi 8/10 »)
            // (in what the person wrote, `both`, any reading counts)
            if !both && re.as_str() == SLASHED.as_str() && y.is_none() && b == 10 && a <= 10 && !after_a_day_word(&no_iso[..c.get(0).map_or(0, |m| m.start())]) {
                continue;
            }
            push(b, a, y);
            // the American month first (« 12/11 »), when it can only be that, or in what the person wrote
            if re.as_str() == SLASHED.as_str() && a <= 12 && (b > 12 || both) {
                push(a, b, y);
            }
        }
    }
    for c in DAY_MONTH.captures_iter(&no_iso) {
        if let Some(m) = month_of(&c[2]) {
            push(m, c[1].parse().unwrap_or(0), year(&c, 3));
        }
    }
    for c in MONTH_DAY.captures_iter(&no_iso) {
        if let Some(m) = month_of(&c[1]) {
            push(m, c[2].parse().unwrap_or(0), year(&c, 3));
        }
    }
    out
}

/// Every word of `text`, folded (and a genitive's « s » off: « Leas » is « lea » too).
fn words_of(text: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for w in fold(text).split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()) {
        if w.len() > 3 {
            if let Some(stem) = w.strip_suffix('s') {
                out.insert(stem.to_string());
            }
        }
        out.insert(w.to_string());
    }
    out
}

/// One word of a field, as `names_in` reads it.
struct Token {
    /// The word itself (elision and possessive off, no punctuation around).
    word: String,
    /// The first of a sentence.
    start: bool,
    /// An English possessive (« Lea's »).
    possessive: bool,
    /// The word before it, folded.
    before: String,
    /// Whether the next word is capitalised.
    next_capital: bool,
    /// Whether the word ends its raw text (no comma, no mark after it: « Leas Geburtstag », not « Snacks, Getränke »).
    joined: bool,
}

const OPENING: [char; 6] = ['«', '"', '“', '„', '¿', '¡'];
const ENDING: [char; 6] = ['.', '!', '?', ':', ';', '…'];
const ELISIONS: [&str; 12] = ["d", "l", "j", "qu", "n", "s", "c", "m", "t", "jusqu", "lorsqu", "puisqu"];

fn capital(word: &str) -> bool {
    word.chars().next().is_some_and(char::is_uppercase)
}

fn tokens(text: &str) -> Vec<Token> {
    let mut out: Vec<Token> = Vec::new();
    for line in text.lines() {
        let mut start = true;
        let mut before = String::new();
        let raw: Vec<&str> = line.split_whitespace().collect();
        for raw_word in raw.iter() {
            let opens = raw_word.starts_with(OPENING) || matches!(*raw_word, "-" | "–" | "—" | "•" | "*");
            let trimmed = raw_word.trim_matches(|c: char| !c.is_alphanumeric() && c != '\'' && c != '’');
            let trimmed = trimmed.trim_matches(|c: char| c == '\'' || c == '’');
            let mut word = trimmed.to_string();
            // « d'Inès », « l’Agenda »: the word after the elision
            if let Some((head, rest)) = word.split_once(['\'', '’']) {
                if ELISIONS.contains(&head.to_lowercase().as_str()) && !rest.is_empty() {
                    word = rest.to_string();
                }
            }
            let mut possessive = false;
            if let Some((head, tail)) = word.split_once(['\'', '’']) {
                possessive = tail.eq_ignore_ascii_case("s");
                // « Lea's », « I'm », « I'll »: the word before the apostrophe
                word = head.to_string();
            }
            // (an emoji or a mark alone, « 🎁 Un cadeau ? », « → Un rappel ? »: what follows starts as it would have)
            let kept_start = word.is_empty() && (start || opens);
            if !word.is_empty() {
                let joined = raw_word.chars().last().is_some_and(char::is_alphanumeric);
                out.push(Token { word: word.clone(), start: start || opens, possessive, before: fold(&before), next_capital: false, joined });
                if let Some(prev) = out.len().checked_sub(2).and_then(|i| out.get_mut(i)) {
                    prev.next_capital = capital(&word);
                }
                before = word;
            }
            start = kept_start || raw_word.ends_with(ENDING) || matches!(*raw_word, "-" | "–" | "—" | "•" | "*" | "«");
            // a closing quote ends nothing; an opening one alone starts what follows
            if matches!(*raw_word, "«" | "\"" | "“" | "„") {
                start = true;
            }
        }
    }
    out
}

/// Whether a field is written in Title Case (« Weather For Saturday's Dinner »): its capitals say nothing.
fn title_case(text: &str) -> bool {
    let words: Vec<&str> = text.split_whitespace().filter(|w| w.chars().filter(|c| c.is_alphabetic()).count() >= 3).collect();
    words.len() >= 3 && words.iter().filter(|w| capital(w.trim_start_matches(|c: char| !c.is_alphanumeric()))).count() * 10 >= words.len() * 7
}

/// A word (or every part of « Saint-Valentin ») among the ordinary ones, the months and the weekdays.
fn ordinary(folded: &str) -> bool {
    let one = |w: &str| ORDINARY.contains(&w) || month_of(w).is_some() || WEEKDAYS.iter().any(|(d, _)| *d == w);
    one(folded) || folded.split('-').all(one)
}

/// An ordinary German word: a noun (`german_noun`), a frequent word, or one with a plural's or a case's ending
/// (« Gäste », « Getränken », « Snacks », « Weihnachtsmärkte »).
fn german_ordinary(folded: &str) -> bool {
    german_noun(folded)
        || frequent("de", folded)
        || ["e", "en", "n", "er", "ern", "s", "es"].iter().any(|end| folded.ends_with(end))
}

/// A German noun: one an offer says often, a compound ending with one, or a noun's ending; with its plural or case
/// ending (« Rezepten », « Geschenken »).
fn german_noun(folded: &str) -> bool {
    ["", "n", "en", "e", "s", "es", "er", "ern"].iter().filter_map(|end| folded.strip_suffix(end)).any(|stem| {
        DE_NOUNS.iter().any(|n| stem == *n || (n.len() >= 4 && stem.ends_with(n)))
            || DE_NOUN_ENDINGS.iter().any(|e| stem.ends_with(e) && stem.len() > e.len() + 2)
    })
}

/// The words of `text` that look like a name (a person, a place, anything proper): capitalised inside a sentence and
/// none of the ordinary ones. `lower`: the words the candidate also writes in lower case (folded).
/// `first_names_only`: a topic's (1 to 3 words, its capitals say little: « Météo Soirée »), only `FIRST_NAMES`.
fn names_in(text: &str, lang: &str, lower: &BTreeSet<String>, first_names_only: bool) -> Vec<String> {
    let mut out = Vec::new();
    for t in tokens(text) {
        if !capital(&t.word) || t.word.chars().any(|c| c.is_ascii_digit()) {
            continue;
        }
        // an acronym (« SNCF », « PDF »), a letter (« un plan B »)
        let letters: Vec<char> = t.word.chars().filter(|c| c.is_alphabetic()).collect();
        if letters.len() < 2 || letters.iter().all(|c| c.is_uppercase()) {
            continue;
        }
        let folded = fold(&t.word).replace(' ', "-");
        if folded.is_empty() || ordinary(&folded) {
            continue;
        }
        // a first name of the list: wherever it is (« Léa fête ses 30 ans : un cadeau ? », « cadeau léa » beside it)
        if first_name(&folded) {
            out.push(folded);
            continue;
        }
        // (German capitalises every noun: its sentences look like Title Case)
        if first_names_only || (lang != "de" && title_case(text)) {
            continue;
        }
        if t.start && (!t.possessive || EN_CONTRACTED.contains(&folded.as_str())) {
            continue;
        }
        if lower.contains(&folded) || frequent(lang, &folded) {
            continue;
        }
        if lang == "de" {
            // every noun has a capital: a name only in a name's places, a genitive before a noun (« Leas
            // Geburtstag ») or after a title (« Frau Weber »); a name of the list anywhere (above). Not after « für »
            // or « mit »: nouns go there bare too (« für Gäste », « für Camping », « mit Hund »), and without a
            // German lexicon a noun can't be told from a name there
            let stem = folded.strip_suffix('s').unwrap_or(&folded);
            let genitive = folded.ends_with('s') && t.next_capital && t.joined && stem.len() >= 2 && !german_ordinary(stem);
            let after_title = DE_TITLES.contains(&t.before.as_str());
            if !(genitive || after_title) {
                continue;
            }
        }
        out.push(folded);
    }
    out
}

/// Whether `word` (folded, a name of the candidate) is in the input's words: whole, or each part of a compound.
fn named_in(word: &str, input: &BTreeSet<String>) -> bool {
    let found = |w: &str| input.contains(w) || (w.len() > 3 && w.ends_with('s') && input.contains(&w[..w.len() - 1]));
    found(&word.replace('-', "")) || word.split('-').filter(|p| !p.is_empty()).all(|p| found(p) || ordinary(p))
}

/// The data part of a pass's input (between its markers): where a weekday said counts.
fn data_part(input: &str) -> &str {
    let from = input.find(DATA_START).map(|i| i + DATA_START.len()).unwrap_or(input.len());
    let to = input.rfind(DATA_END).filter(|&i| i >= from).unwrap_or(input.len());
    &input[from..to]
}

/// A day of the month said alone in the data (« le 18 », « on the 18th », « am 18. », « el 18 »), or after its
/// weekday (« vendredi 18 », « Freitag, 18. »: more than 7 days ahead, the weekday alone grounds nothing; merge into
/// 1.2.1, bench 08/12: « le spectacle est vendredi 18 » said, « du vendredi 18 décembre » offered, dropped).
static BARE_DAY: LazyLock<Regex> = LazyLock::new(|| {
    let weekdays: Vec<&str> = WEEKDAYS.iter().map(|(day, _)| *day).collect();
    Regex::new(&format!(r"\b(?:le|du|au|the|am|el|op|{}),?\s+(\d{{1,2}})(?:er|e|eme|st|nd|rd|th|\.)?\b", weekdays.join("|")))
        .expect("valid regex")
});

/// Words of the data that say days without a date: the weekend (its Saturday and Sunday), the day after tomorrow.
const WEEKEND: &[&str] = &["week-end", "weekend", "week end", "wochenende", "fin de semana", "weekeinde"];
const AFTER_TOMORROW: &[&str] =
    &["apres-demain", "apres demain", "day after tomorrow", "ubermorgen", "uebermorgen", "pasado manana", "overmorgen"];

/// A holiday's words and its fixed days (month, day).
type Holiday = (&'static [&'static str], &'static [(u32, u32)]);

/// The fixed days a holiday named in the data falls on (« pour Noël » said, « le 25 décembre » offered).
const HOLIDAY_DAYS: &[Holiday] = &[
    (&["noel", "christmas", "xmas", "weihnacht", "navidad", "nochebuena", "kerst"], &[(12, 24), (12, 25)]),
    (&["reveillon", "sylvestre", "silvester", "nochevieja", "oudejaar", "oudjaar", "nouvel an", "new year", "neujahr",
       "ano nuevo", "nieuwjaar", "hogmanay"], &[(12, 31), (1, 1)]),
    (&["valentin", "valentine"], &[(2, 14)]),
    (&["halloween"], &[(10, 31)]),
    (&["toussaint"], &[(11, 1)]),
];

fn date_grounded(date: (u32, u32, Option<i32>), known: &[(u32, u32, Option<i32>)], said_days: &BTreeSet<u32>,
                 bare_days: &BTreeSet<u32>, today: NaiveDate) -> bool {
    let (m, d, y) = date;
    if known.iter().any(|&(km, kd, ky)| km == m && kd == d && (y.is_none() || ky.is_none() || y == ky)) {
        return true;
    }
    let next = y
        .and_then(|y| NaiveDate::from_ymd_opt(y, m, d))
        .or_else(|| NaiveDate::from_ymd_opt(today.year(), m, d).filter(|x| *x >= today))
        .or_else(|| NaiveDate::from_ymd_opt(today.year() + 1, m, d));
    let Some(next) = next else { return false };
    let ahead = (next - today).num_days();
    (0..=1).contains(&ahead)
        || ((0..=7).contains(&ahead) && said_days.contains(&next.weekday().num_days_from_monday()))
        || ((0..=31).contains(&ahead) && bare_days.contains(&d))
}

/// Why a pass's candidate is dropped: a name or a date of its label, prompt or topic not in what the pass read
/// (`input`, the pass's whole input, and the agent's name). Never the word itself (a pass keeps numbers only).
pub fn check(candidate: &Value, input: &str, agent: &str, lang: &str, today: NaiveDate) -> Result<(), String> {
    let fields: Vec<(&str, String)> = ["label", "prompt", "topic"]
        .iter()
        .map(|f| (*f, candidate.get(*f).and_then(Value::as_str).unwrap_or("").to_string()))
        .collect();
    let lower: BTreeSet<String> = fields
        .iter()
        .flat_map(|(_, text)| {
            text.split(|c: char| !c.is_alphanumeric() && c != '-').filter(|w| w.chars().next().is_some_and(char::is_lowercase)).map(fold).collect::<Vec<_>>()
        })
        .collect();
    let mut known_words = words_of(input);
    known_words.extend(words_of(agent));
    let mut known_dates = dates_of(input, true);
    let data = fold(data_part(input));
    let mut said_days: BTreeSet<u32> = data
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter_map(|w| WEEKDAYS.iter().find(|(name, _)| *name == w).map(|(_, d)| d.num_days_from_monday()))
        .collect();
    if WEEKEND.iter().any(|w| data.contains(w)) {
        said_days.extend([Weekday::Sat.num_days_from_monday(), Weekday::Sun.num_days_from_monday()]);
    }
    if AFTER_TOMORROW.iter().any(|w| data.contains(w)) {
        said_days.insert((today + chrono::Days::new(2)).weekday().num_days_from_monday());
    }
    for (words, days) in HOLIDAY_DAYS {
        if words.iter().any(|w| data.contains(w)) {
            known_dates.extend(days.iter().map(|&(m, d)| (m, d, None)));
        }
    }
    let bare_days: BTreeSet<u32> =
        BARE_DAY.captures_iter(&data).filter_map(|c| c[1].parse().ok()).filter(|d| (1..=31).contains(d)).collect();
    for (field, text) in &fields {
        if names_in(text, lang, &lower, *field == "topic").iter().any(|w| !named_in(w, &known_words)) {
            return Err(format!("a name not in its input ({field})"));
        }
        if dates_in(text).into_iter().any(|d| !date_grounded(d, &known_dates, &said_days, &bare_days, today)) {
            return Err(format!("a date not in its input ({field})"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// Sunday 6 December 2026, the morning of the bug.
    fn today() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, 6).unwrap()
    }

    /// A pass's input as `offer_ideas::input` writes it.
    fn pass_input(lang: &str, turns: &[&str], events: &[&str], dates: &[&str]) -> String {
        let can_use = vec!["{\"tool\": \"web_search\"} web search".to_string(), "{\"tool\": \"weather\"} the weather".to_string()];
        let conversations = vec![("s1".to_string(), turns.iter().map(|t| (t.to_string(), String::new())).collect::<Vec<_>>())];
        let events: Vec<String> = events.iter().map(|e| e.to_string()).collect();
        let dates: Vec<String> = dates.iter().map(|d| d.to_string()).collect();
        super::super::input("Sunday 2026-12-06 03:10 (Europe/Paris)", lang, &can_use, None, &conversations, &events, &dates, 3500)
    }

    fn idea(label: &str, prompt: &str, topic: &str) -> Value {
        json!({"label": label, "prompt": prompt, "topic": topic, "uses": [{"tool": "web_search"}]})
    }

    fn kept(lang: &str, candidate: &Value, input: &str) -> Result<(), String> {
        check(candidate, input, "vie", lang, today())
    }

    #[test]
    fn the_06_12_case_a_birthday_made_up_from_nothing_is_dropped() {
        let empty = pass_input("fr", &[], &[], &[]);
        let made_up = idea("Un cadeau pour l'anniversaire de Léa le 11 décembre ?",
                           "Cherche 3 idées de cadeau pour l'anniversaire de Léa, le 11 décembre.", "Cadeau Léa");
        assert_eq!(kept("fr", &made_up, &empty), Err("a name not in its input (label)".into()));
        // its date alone, no name: dropped too
        let date_only = idea("Un cadeau pour son anniversaire le 11 décembre ?", "Cherche 3 idées de cadeau.", "Cadeau");
        assert_eq!(kept("fr", &date_only, &empty), Err("a date not in its input (label)".into()));
        // the instructions' old example, word for word
        let example = idea("La météo de samedi pour l'anniversaire de Léa", "Regarde la météo de samedi.", "Météo");
        assert!(kept("fr", &example, &empty).is_err());
    }

    #[test]
    fn a_name_the_person_wrote_is_kept_accents_and_case_aside() {
        let said = pass_input("fr", &["C'est l'anniversaire de Léa dimanche", "Elle adore la céramique"], &[], &[]);
        let gift = idea("Je te cherche 3 idées de cadeau pour Léa ?", "Cherche 3 idées de cadeau pour Léa, autour de 40 €.", "Cadeau Léa");
        assert_eq!(kept("fr", &gift, &said), Ok(()));
        let plain = pass_input("fr", &["c'est l'anniversaire de LEA dimanche"], &[], &[]);
        assert_eq!(kept("fr", &gift, &plain), Ok(()));
        // « d'Inès », « Inès's »: the name after the elision
        let ines = pass_input("fr", &["le dîner chez Ines samedi"], &[], &[]);
        assert_eq!(kept("fr", &idea("La route jusqu'à chez Inès samedi ?", "Calcule la route jusqu'à chez Inès.", "Route"), &ines), Ok(()));
        // the name said, a date not: dropped
        let dated = idea("Un cadeau pour Léa le 11 décembre ?", "Cherche 3 idées de cadeau pour Léa.", "Cadeau Léa");
        assert_eq!(kept("fr", &dated, &said), Err("a date not in its input (label)".into()));
        // another person than the one said
        let other = idea("Je te cherche 3 idées de cadeau pour Marc ?", "Cherche 3 idées de cadeau pour Marc.", "Cadeau");
        assert!(kept("fr", &other, &said).is_err());
    }

    #[test]
    fn a_date_of_the_notebook_or_the_calendar_is_kept_one_absent_is_dropped() {
        let gift = idea("Un cadeau pour l'anniversaire de Léa le 11 décembre ?", "Cherche 3 idées de cadeau pour Léa.", "Cadeau Léa");
        let notebook = pass_input("fr", &[], &[], &["2026-12-11 · Anniversaire de Léa (Léa)"]);
        assert_eq!(kept("fr", &gift, &notebook), Ok(()));
        let calendar = pass_input("fr", &[], &["Fri 2026-12-11 19:00 · Anniversaire Léa"], &[]);
        assert_eq!(kept("fr", &gift, &calendar), Ok(()));
        let another_day = pass_input("fr", &[], &["Sat 2026-12-12 19:00 · Anniversaire Léa"], &[]);
        assert_eq!(kept("fr", &gift, &another_day), Err("a date not in its input (label)".into()));
        // written otherwise in the turn (« 11/12 ») or by the model (« 11/12 », « 2026-12-11 »)
        let said = pass_input("fr", &["Léa fête ses 30 ans le 11/12"], &[], &[]);
        assert_eq!(kept("fr", &gift, &said), Ok(()));
        assert_eq!(kept("fr", &idea("Un cadeau pour Léa le 11/12 ?", "Cherche pour le 2026-12-11.", "Cadeau"), &notebook), Ok(()));
    }

    #[test]
    fn a_day_to_come_said_as_a_weekday_or_today_or_tomorrow_is_never_dropped() {
        let dinner = pass_input("fr", &[], &["Sat 2026-12-12 20:00 · Dîner"], &[]);
        let weather = idea("La météo de samedi pour ton dîner ?", "Regarde la météo de samedi soir pour le dîner.", "Météo dîner");
        assert_eq!(kept("fr", &weather, &dinner), Ok(()));
        assert_eq!(kept("fr", &weather, &pass_input("fr", &[], &[], &[])), Ok(()), "no name, no date: nothing to ground");
        // « samedi » said, « samedi 12 décembre » offered: that Saturday; a Friday never said is not
        let said = pass_input("fr", &["On fait quoi samedi ?"], &[], &[]);
        assert_eq!(kept("fr", &idea("La météo du samedi 12 décembre ?", "Regarde la météo.", "Météo"), &said), Ok(()));
        assert!(kept("fr", &idea("La météo du vendredi 11 décembre ?", "Regarde la météo.", "Météo"), &said).is_err());
        // today and tomorrow, always
        let empty = pass_input("fr", &[], &[], &[]);
        assert_eq!(kept("fr", &idea("La météo de demain, 7 décembre ?", "Regarde la météo.", "Météo"), &empty), Ok(()));
    }

    #[test]
    fn a_day_said_otherwise_than_by_its_date_is_kept() {
        let gift = idea("Un cadeau pour son anniversaire le 11 décembre ?", "Cherche 3 idées de cadeau.", "Cadeau");
        // the weekend, the day after tomorrow: their days in the week to come
        let weekend = pass_input("fr", &["On fait une rando ce week-end"], &[], &[]);
        assert_eq!(kept("fr", &idea("La météo du samedi 12 décembre pour ta rando ?", "Regarde la météo.", "rando"), &weekend), Ok(()));
        assert!(kept("fr", &gift, &weekend).is_err(), "a Friday the weekend does not say");
        let market = pass_input("fr", &["Je vais au marché après-demain"], &[], &[]);
        assert_eq!(kept("fr", &idea("La météo du mardi 8 décembre pour le marché ?", "Regarde la météo.", "marché"), &market), Ok(()));
        // a day of the month said alone, in the month to come
        let dentist = pass_input("fr", &["J'ai le dentiste le 18 à 14 h"], &[], &[]);
        assert_eq!(kept("fr", &idea("Un rappel pour ton dentiste du 18 décembre ?", "Ajoute un rappel.", "dentiste"), &dentist), Ok(()));
        assert!(kept("fr", &gift, &dentist).is_err());
        let en = pass_input("en", &["Dentist on the 18th"], &[], &[]);
        assert_eq!(kept("en", &idea("A reminder for your dentist on December 18?", "Add a reminder.", "dentist"), &en), Ok(()));
        // after its weekday, more than 7 days ahead (bench 08/12: the 18th from the 6th)
        let show = pass_input("fr", &["Le spectacle de Noël de l'école est vendredi 18 à 18 h"], &[], &[]);
        let costumes = idea("Des idées de costumes ?", "Cherche des costumes pour le spectacle du vendredi 18 décembre.", "costumes");
        assert_eq!(kept("fr", &costumes, &show), Ok(()));
        let thursday = idea("Des idées de costumes ?", "Cherche des costumes pour le jeudi 17 décembre.", "costumes");
        assert!(kept("fr", &thursday, &show).is_err(), "the 17th, never said");
        let de = pass_input("de", &["Die Weihnachtsfeier ist am Freitag, 18. um 17 Uhr"], &[], &[]);
        assert_eq!(kept("de", &idea("Ideen für die Feier am 18. Dezember?", "Suche drei Ideen.", "Feier"), &de), Ok(()));
        // a holiday named, its day
        let christmas = pass_input("fr", &["Je dois trouver les cadeaux de Noël"], &[], &[]);
        assert_eq!(kept("fr", &idea("Des idées de cadeaux pour Noël, le 25 décembre ?", "Cherche des idées.", "cadeaux"), &christmas), Ok(()));
        assert!(kept("fr", &gift, &christmas).is_err());
        // « 12/11 » the person wrote, the American way: « December 11 » offered
        let us = pass_input("en", &["Nora's party is on 12/11, I need a gift"], &[], &[]);
        assert_eq!(kept("en", &idea("Gift ideas for Nora's party on December 11?", "Look for 3 gift ideas for Nora.", "gift"), &us), Ok(()));
        // the year's end: « samedi 2 janvier » from the 30th of December
        let end = NaiveDate::from_ymd_opt(2026, 12, 30).unwrap();
        let brunch = |turns: &[&str], events: &[&str]| {
            let conversations = vec![("s1".to_string(), turns.iter().map(|t| (t.to_string(), String::new())).collect::<Vec<_>>())];
            let events: Vec<String> = events.iter().map(|e| e.to_string()).collect();
            super::super::input("Wednesday 2026-12-30 09:00 (Europe/Paris)", "fr", &[], None, &conversations, &events, &[], 3500)
        };
        let saturday = idea("La météo du samedi 2 janvier pour le brunch ?", "Regarde la météo.", "brunch");
        assert_eq!(check(&saturday, &brunch(&[], &["Sat 2027-01-02 12:00 · Brunch"]), "vie", "fr", end), Ok(()));
        assert_eq!(check(&saturday, &brunch(&["brunch samedi"], &[]), "vie", "fr", end), Ok(()));
        assert_eq!(check(&idea("La météo du 1er janvier ?", "Regarde la météo.", "météo"), &brunch(&["on fête le nouvel an chez nous"], &[]), "vie", "fr", end), Ok(()));
    }

    #[test]
    fn ordinary_capitals_are_never_names() {
        let empty = pass_input("fr", &[], &[], &[]);
        for (label, prompt) in [
            ("Des idées de cadeaux pour Noël ?", "Cherche des idées de cadeaux pour Noël sur le web, sans rien acheter."),
            ("Je regarde la météo de Samedi ?", "Regarde la météo de samedi. Ensuite, dis-moi s'il pleut."),
            ("Je te fais la liste des courses ?", "Fais une page avec la liste. « Courses de la semaine » en titre."),
            ("Un rappel dans ton Agenda Google ?", "Ajoute le rappel à ton agenda Google."),
            ("La météo de Saint-Valentin ?", "Regarde la météo du 14/2… SNCF ou TGV : regarde aussi."),
            ("Tes Courses De La Semaine ?", "Fais la liste des courses."),
            // (bench 06/12, DeepSeek: « un plan B »)
            ("La météo de samedi pour le pique-nique ?", "Dis s'il faut prévoir des couvertures ou un plan B."),
        ] {
            let candidate = idea(label, prompt, "Courses");
            // (« 14/2 »: a date not said, the only reason it may be dropped)
            let got = kept("fr", &candidate, &empty);
            assert!(got.is_ok() || got == Err("a date not in its input (prompt)".into()), "{label}: {got:?}");
        }
        assert_eq!(kept("fr", &idea("Idées Cadeaux ?", "Cherche des idées de cadeaux.", "Idées Cadeaux"), &empty), Ok(()));
    }

    #[test]
    fn a_title_is_no_name_the_name_after_it_is_read() {
        let falcon = pass_input("fr", &["rdv chez le docteur Falcon mardi à 9 h"], &[], &[]);
        let route = idea("Le trajet jusqu'au cabinet du Dr Falcon mardi ?", "Calcule le trajet jusqu'au cabinet du docteur Falcon.", "trajet");
        assert_eq!(kept("fr", &route, &falcon), Ok(()));
        let ortiz = pass_input("fr", &["réunion avec madame Ortiz jeudi"], &[], &[]);
        assert_eq!(kept("fr", &idea("Je te prépare la réunion avec Mme Ortiz jeudi ?", "Fais une page de notes.", "réunion"), &ortiz), Ok(()));
        let weber = pass_input("de", &["Termin mit Frau Weber am Dienstag"], &[], &[]);
        assert_eq!(kept("de", &idea("Notizen für das Treffen mit Frau Weber?", "Mach eine Seite.", "Treffen"), &weber), Ok(()));
        // a doctor nobody named
        let dentist = pass_input("fr", &["rdv chez le dentiste mardi"], &[], &[]);
        assert!(kept("fr", &route, &dentist).is_err());
        assert!(kept("de", &idea("Notizen für das Treffen mit Frau Weber?", "Mach eine Seite.", "Treffen"), &pass_input("de", &[], &[], &[])).is_err());
    }

    #[test]
    fn the_year_s_holidays_are_no_names() {
        let party = pass_input("fr", &["On reçoit pour le 31"], &[], &[]);
        for label in ["Des idées de menu pour la Saint-Sylvestre ?", "Des idées pour le Réveillon ?"] {
            assert_eq!(kept("fr", &idea(label, "Cherche des idées de menu.", "menu"), &party), Ok(()), "{label}");
        }
        let es = pass_input("es", &["Cenamos en casa de mis padres el 24"], &[], &[]);
        assert_eq!(kept("es", &idea("¿Ideas de postre para Nochebuena?", "Busca tres postres.", "postre"), &es), Ok(()));
    }

    #[test]
    fn a_first_name_made_up_is_read_even_at_a_sentence_start_or_beside_its_lower_case() {
        let empty = pass_input("fr", &[], &[], &[]);
        let start = idea("Léa fête ses 30 ans : un cadeau ?", "Cherche des idées de cadeau pour son anniversaire.", "Léa");
        assert!(kept("fr", &start, &empty).is_err());
        let lower = idea("Un cadeau pour Léa ?", "Cherche des idées de cadeau.", "cadeau léa");
        assert!(kept("fr", &lower, &empty).is_err());
        assert!(kept("en", &idea("Gift Ideas For Lea's Birthday", "Look for gift ideas.", "gift"), &empty).is_err());
        // said: kept
        let said = pass_input("fr", &["c'est l'anniversaire de léa jeudi"], &[], &[]);
        assert_eq!(kept("fr", &start, &said), Ok(()));
        assert_eq!(kept("fr", &lower, &said), Ok(()));
        // a topic's capitals say little (« Météo Soirée »), its first name is read
        let dinner = pass_input("fr", &["On dîne dehors samedi soir"], &[], &[]);
        assert_eq!(kept("fr", &idea("La météo de samedi pour ton dîner ?", "Regarde la météo de samedi soir.", "Météo Soirée"), &dinner), Ok(()));
        assert!(kept("fr", &idea("La météo de samedi pour ton dîner ?", "Regarde la météo de samedi soir.", "Dîner Margaux"), &dinner).is_err());
        // what one calls one's family
        let mother = pass_input("en", &["My mother's birthday is Thursday"], &[], &[]);
        assert_eq!(kept("en", &idea("Gift ideas for Mom's birthday on Thursday?", "Look for gift ideas.", "gift"), &mother), Ok(()));
    }

    #[test]
    fn a_score_is_no_date() {
        let resto = pass_input("fr", &["Dîner samedi, on cherche un resto"], &[], &[]);
        assert_eq!(kept("fr", &idea("Des restos pour samedi ?", "Cherche des restaurants notés au moins 8/10.", "resto"), &resto), Ok(()));
        assert!(kept("fr", &idea("Des restos pour le 8/10 ?", "Cherche des restaurants.", "resto"), &resto).is_err());
        // what the person wrote « 8/10 » is a day
        let said = pass_input("fr", &["rdv chez le garagiste 8/10"], &[], &[]);
        assert_eq!(kept("fr", &idea("Un rappel pour le garagiste le 8 octobre ?", "Ajoute un rappel.", "garage"), &said), Ok(()));
    }

    #[test]
    fn english() {
        let empty = pass_input("en", &[], &[], &[]);
        let gift = idea("A gift for Lea's birthday on December 11?", "Look for 3 gift ideas for Lea's birthday.", "Lea gift");
        assert!(kept("en", &gift, &empty).is_err());
        let said = pass_input("en", &["It's Lea's birthday on Dec 11th"], &[], &[]);
        assert_eq!(kept("en", &gift, &said), Ok(()));
        let weather = idea("Saturday's weather for your dinner?", "Look up Saturday's weather. I'll tell you in a line.", "Weather");
        assert_eq!(kept("en", &weather, &empty), Ok(()));
        assert_eq!(kept("en", &idea("Weather For Your Saturday Dinner", "Look it up.", "Weather"), &empty), Ok(()));
        // « Let's », « Here's »: no one's name at a sentence's start; a name after them is still read
        let picnic = pass_input("en", &["Picnic in the park on Saturday"], &[], &[]);
        for label in ["Let's check the weather for your Saturday picnic?", "Here's Saturday's forecast for your picnic",
                      "That's your picnic day: want the forecast?"] {
            assert_eq!(kept("en", &idea(label, "Look up Saturday's forecast for the park.", "picnic weather"), &picnic), Ok(()), "{label}");
        }
        assert!(kept("en", &idea("Let's find a gift for Lea?", "Look for gift ideas for Lea.", "gift"), &picnic).is_err());
    }

    #[test]
    fn german() {
        let empty = pass_input("de", &[], &[], &[]);
        let gift = idea("Ein Geschenk für Lea zum Geburtstag am 11. Dezember?", "Suche 3 Geschenkideen für Lea.", "Geschenk Lea");
        assert!(kept("de", &gift, &empty).is_err());
        let genitive = idea("Ein Geschenk zu Leas Geburtstag?", "Suche 3 Geschenkideen.", "Geschenk");
        assert!(kept("de", &genitive, &empty).is_err());
        let said = pass_input("de", &["Lea hat am 11. Dezember Geburtstag"], &[], &[]);
        assert_eq!(kept("de", &gift, &said), Ok(()));
        assert_eq!(kept("de", &genitive, &said), Ok(()));
        // every noun capitalised: none is a name
        let weather = idea("Das Wetter am Samstag für dein Abendessen?", "Schau dir das Wetter für Samstag an und sag mir die Temperatur.",
                           "Wetter Abendessen");
        assert_eq!(kept("de", &weather, &empty), Ok(()));
        let list = idea("Eine Einkaufsliste für die Woche?", "Mach eine Seite mit der Einkaufsliste und Rezepten für Montag.", "Einkauf");
        assert_eq!(kept("de", &list, &empty), Ok(()));
        // ordinary German, a noun after a preposition (review 06/12): never a name
        let grill = pass_input("de", &["Samstag kommen Freunde zum Grillen"], &[], &[]);
        for (label, prompt) in [
            ("Eine Einkaufsliste mit Snacks und Getränken für Samstag?", "Mach eine Seite mit der Einkaufsliste."),
            ("Wie lange zu Fuß zum Restaurant am Samstag?", "Berechne den Weg zum Restaurant."),
            ("Rezeptideen für Gäste am Samstag?", "Suche drei Rezepte."),
            ("Tipps für Weihnachtsmärkte am Samstag?", "Suche Weihnachtsmärkte in der Nähe."),
            ("Snacks, Getränke und Deko für Samstag?", "Mach eine Liste mit Brot, Milch und Obst für Gäste."),
            ("Das Wetter am Samstag bei Wind und Regen?", "Schau, ob es bei Wind und Sonnenschein mit Fahrrad geht."),
            ("Tipps für Camping und Yoga am Samstag?", "Suche Orte für Picknick mit Hund."),
        ] {
            assert_eq!(kept("de", &idea(label, prompt, "Einkauf"), &grill), Ok(()), "{label}");
        }
        // a name made up: after « für » or a title, as a genitive, a first name at a sentence's start
        for label in ["Ein Geschenk für Ines?", "Ein Treffen mit Frau Weber?", "Zu Ines' Feier: ein Geschenk?",
                      "Ein Geschenk für Lea?",
                      "Lea wird 30: ein Geschenk?", "Zu Margots Geburtstag ein Geschenk?"] {
            assert!(kept("de", &idea(label, "Suche drei Geschenkideen.", "Geschenk"), &empty).is_err(), "{label}");
        }
    }

    #[test]
    fn spanish() {
        let empty = pass_input("es", &[], &[], &[]);
        let gift = idea("¿Un regalo para el cumpleaños de Lea el 11 de diciembre?", "Busca 3 ideas de regalo para Lea.", "Regalo Lea");
        assert!(kept("es", &gift, &empty).is_err());
        let said = pass_input("es", &["El 11 de diciembre es el cumpleaños de Lea"], &[], &[]);
        assert_eq!(kept("es", &gift, &said), Ok(()));
        let weather = idea("¿El tiempo del sábado para tu cena?", "Mira el tiempo del sábado. ¿Llueve? Dímelo.", "Tiempo");
        assert_eq!(kept("es", &weather, &empty), Ok(()));
    }

    #[test]
    fn dutch() {
        let empty = pass_input("nl", &[], &[], &[]);
        let gift = idea("Een cadeau voor de verjaardag van Lea op 11 december?", "Zoek 3 cadeau-ideeën voor Lea.", "Cadeau Lea");
        assert!(kept("nl", &gift, &empty).is_err());
        let said = pass_input("nl", &["Lea is op 11 december jarig"], &[], &[]);
        assert_eq!(kept("nl", &gift, &said), Ok(()));
        let weather = idea("Het weer van zaterdag voor je etentje?", "Kijk het weer van zaterdag na. Met Kerstmis ook.", "Weer");
        assert_eq!(kept("nl", &weather, &empty), Ok(()));
    }

    #[test]
    fn an_emoji_or_a_mark_before_the_first_word_keeps_it_a_sentence_start() {
        let picnic = pass_input("fr", &["Pique-nique samedi au parc"], &[], &[]);
        let weather = idea("🌦️ Météo de samedi pour ton pique-nique ?", "Regarde le temps qu'il fera samedi.", "pique-nique");
        assert_eq!(kept("fr", &weather, &picnic), Ok(()));
        assert_eq!(kept("fr", &idea("→ Un rappel pour samedi ?", "Ajoute un rappel.", "rappel"), &picnic), Ok(()));
        // a name made up after it: still dropped
        assert!(kept("fr", &idea("🎁 Un cadeau pour Léa ?", "Cherche 3 idées de cadeau pour Léa.", "cadeau"), &picnic).is_err());
    }

    #[test]
    fn the_dates_a_text_states() {
        assert_eq!(dates_in("le 11 décembre"), vec![(12, 11, None)]);
        assert_eq!(dates_in("le 1er mai 2027"), vec![(5, 1, Some(2027))]);
        assert_eq!(dates_in("December 11th, 2026"), vec![(12, 11, Some(2026))]);
        assert_eq!(dates_in("am 11. Dezember"), vec![(12, 11, None)]);
        assert_eq!(dates_in("el 11 de diciembre"), vec![(12, 11, None)]);
        assert_eq!(dates_in("op 11 december"), vec![(12, 11, None)]);
        assert_eq!(dates_in("2026-12-11 · x"), vec![(12, 11, Some(2026))]);
        // never a day: a temperature, an hour, a fraction, 24/7, a decimal
        assert!(dates_in("18 °C, à 18 h 30, 1/2 litre, 24/7, 18.5 km, 3 idées").is_empty());
    }
}
