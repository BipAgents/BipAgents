//! The frame of what the agents do on their own (proactive agents, part 4: passation-pro
//! briefs/design-agents-proactifs.md §4; contracts/task-frame/cases.json; Alex 22/11: Q6 A, Q7 A, Q8 A). Every routine
//! (routines.rs), watcher (watchers.rs, connectors.rs) and trigger (triggers.rs) has:
//!
//! - an owner: the agent that does it, the person it is for (« you », or the family member who asked for it);
//! - an end: a date, a number of runs, its plan's end, « once » (a one-time routine; a watcher that stops once it told
//!   its person), or « until you stop it ». What its agent sets up on its own (not in a turn of the person's own
//!   conversation) with no end given has a default end `DEFAULT_END_DAYS` after; `KEEP_ASK_DAYS` before, a card
//!   « Garder ? » (`KEEP`: « … tourne depuis 3 mois. La garder ? Sans réponse, elle continue. »). It never ends there
//!   without its person (Alex 24/11, B2; its words, textes lot 2, 25/11): « L'arrêter le {date} » makes the end hers; unanswered at its date, it goes on and the card is asked once more, pushed
//!   (`REMIND_DAYS` later); unanswered again, it goes on « until you stop it ». An end its person gave (a date, a
//!   number of runs) is reached quietly: one Boîte line, not pushed, for what ran more than a week;
//! - a place where it answers: the conversation it was made in, the Boîte, or silently on its page (`deliver`).
//!
//! A « Oui » to a one-time thing is one time; a repeat asks its own « Oui », its card saying its rhythm and its end
//! (routines.rs `repeat_sentence`). The agent's routines run « vers » their time: a stable shift of −10 to +10 minutes
//! drawn from their id (`approx_seconds`); the person's stay exact.
//!
//! A scheduled routine may retry a safe first failure after `RETRY_SECONDS`.
//! Further failures are reported. At `FAILURES_MAX`, pause with a quiet line.
//! When the agent's AI is unreachable, its paused routines share one agent card.
//! Existing routine repair cards from older bridges remain answerable.
//! Watchers still ask before a repair and warn before stopping on timeout.
//!
//! Kept with each one, in today's files: `routines.json` (each routine's `frame`, `approx`), `connectors.json` (a
//! watcher's `watch.until`, `watch.once`, `watch.default_end` and its connector's `frame`), `triggers.json` (`ends`).
//! A mailbox's replies-due watch (a trigger of the bridge) keeps its end and its « Garder ? » in plans-sources.json
//! (plans/sources.rs `keep_due`): the same card, kind `replies`, a watcher's words.
//! The clock: `tick`, from the routines' scheduler.
//!
//! No Python counterpart.

use chrono::TimeZone;
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::app::AppState;
use crate::config::{AgentConfig, Config};
use crate::connectors;
use crate::routines::{self, Routine};
use crate::web::{self, ApiResult, HttpError};
use crate::{py, Dict};

/// The card « Réparer / Arrêter » or « Garder ? » (`/v1/approvals`, `/v1/approve`).
pub const RUN_PREFIX: &str = "bip-fix-";
/// Its kind (approval_level.rs: critical at every level).
pub const KIND: &str = "task_fix";
pub const REPAIR: &str = "repair";
pub const KEEP: &str = "keep";
/// `bip_fix.kind` of a mailbox's replies-due watch's « Garder ? » (plans/sources.rs `keep_due`; its words a watcher's).
pub const REPLIES_KIND: &str = "replies";
/// The one card of an agent whose AI doesn't answer (Alex 24/11, tf-carte-commune-ia-eteinte B): its routines stopped
/// by it share it, one card for the agent instead of one per routine.
pub const AI: &str = "ai";
/// What its agent sets up on its own with no end given: « Garder ? » asked at this age, never ended without its person
/// (Alex 24/11, tf-fin-par-defaut-de-lui-meme B2; was: ended after this, Q6 A).
pub const DEFAULT_END_DAYS: f64 = 90.0;
/// « Garder ? » unanswered at its date: it goes on, the card asked once more (pushed), its date this much later; still
/// unanswered then, it goes on « until you stop it », the card gone, nothing pushed again (B2: never more than one
/// reminder).
pub const REMIND_DAYS: f64 = 14.0;
/// A watcher's « Réparer / Arrêter » unanswered: its card again, pushed, saying the day it stops, this long before
/// `NO_ANSWER_DAYS` (Alex 24/11, tf-ligne-panne-veilleur-remplacee: « prévenir avant de l'arrêter »).
pub const WARN_DAYS: f64 = 3.0;
/// « Garder »: its end this much later.
pub const KEEP_DAYS_MORE: f64 = 90.0;
/// « Garder ? » this long before a default end.
pub const KEEP_ASK_DAYS: f64 = 3.0;
/// A card « Réparer / Arrêter » nobody answers: gone after this, the task paused.
pub const NO_ANSWER_DAYS: f64 = 7.0;
/// An end reached tells it (one line) only for what ran longer than this.
pub const ENDED_LINE_DAYS: f64 = 7.0;
/// A scheduled run that fails a first time is tried again this much later, in silence.
pub const RETRY_SECONDS: f64 = 900.0;
/// Failed runs in a row before the card.
pub const FAILURES_MAX: u32 = 3;
pub const DAY: f64 = 86_400.0;

/// What a frame belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Task {
    Routine,
    Watcher,
}

impl Task {
    pub fn key(self) -> &'static str {
        match self {
            Task::Routine => "routine",
            Task::Watcher => "watcher",
        }
    }
}

/// How it ends.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum End {
    /// Its last moment (Unix seconds).
    Date(f64),
    /// The runs left.
    Count(u32),
    /// With its plan (plans.rs).
    Plan,
    Once,
    /// Until its person stops it.
    Never,
}

impl End {
    pub fn kind(&self) -> &'static str {
        match self {
            End::Date(_) => "date",
            End::Count(_) => "count",
            End::Plan => "plan",
            End::Once => "once",
            End::Never => "never",
        }
    }
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

fn is_none_f(n: &f64) -> bool {
    *n <= 0.0
}

/// A routine's or a watcher's frame, kept with it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Frame {
    /// Its end (a routine's; a watcher's is in its `watch`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub until: Option<f64>,
    /// `until` set by default (its agent's own idea, no end given): « Garder ? » before it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub default_end: bool,
    /// « Garder ? » asked for this end.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub keep_asked: bool,
    /// A card waiting: « Réparer / Arrêter » or « Garder ? ».
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<Fix>,
    /// Failed runs in a row (a routine's; a watcher's are in its runtime), since when, the last one's reason.
    #[serde(skip_serializing_if = "is_zero")]
    pub failures: u32,
    #[serde(skip_serializing_if = "is_none_f")]
    pub failing_since: f64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub reason: String,
    /// Its first failure's retry, in silence.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_at: Option<f64>,
    /// The number of runs it was given (a count end: « 10 fois » said when it ends; 0: none given here, as a job
    /// moved from Hermes, which stays « terminée » at its end as before).
    #[serde(skip_serializing_if = "is_zero")]
    pub count: u32,
    /// « Réparer » answered: its agent's proposal turns it back on with the person's « Oui ».
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub repairing: bool,
    /// « Garder ? » asked again at its default end (`REMIND_DAYS`): once, never more.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub reminded: bool,
}

impl Frame {
    pub fn is_empty(&self) -> bool {
        *self == Frame::default()
    }
}

/// The card waiting.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Fix {
    pub id: String,
    /// Shared AI card: the journal id still owed, reserved in the same edit as the pause.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alert_id: Option<String>,
    pub at: f64,
    /// `repair` or `keep`.
    pub variant: String,
    /// Its first failure in a row.
    pub since: f64,
    pub failures: u32,
    /// `looping`, `too_long`, `failed`, `not_started` (a routine's run), `timeout`, `secret`, `check` (a watcher's),
    /// `ai` (its agent's AI doesn't answer: `AI`).
    pub reason: String,
    /// A watcher's « Réparer / Arrêter » asked again, saying the day it stops (`WARN_DAYS`): when.
    #[serde(skip_serializing_if = "is_none_f")]
    pub warned_at: f64,
}

/// A run that failed because its agent's AI doesn't answer (its model's server off, out of reach, overloaded: the
/// Spark switched off at home), as reported by the native runtime or Hermes.
pub fn ai_silent(error: &str) -> bool {
    let error = error.trim_start();
    // A provider can quote a timeout or a token count of 503 in a rejected request.
    // Read the status before looking at any free text.
    for prefix in ["model HTTP ", "anthropic HTTP ", "openai responses HTTP ", "Error code: "] {
        if let Some(response) = error.strip_prefix(prefix) {
            let status = response.split([':', ' ']).next();
            // 529: Anthropic's « overloaded » (a person's own key), the same outage as a 503.
            return matches!(status, Some("502" | "503" | "504" | "529"));
        }
    }
    // reqwest usually hides the DNS, TLS, connect or timeout cause. Match its generic
    // wording only in the native model transport, never in tool or JSON parser errors.
    static SILENT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"(?i)^(model|anthropic|openai responses) request failed: (error sending request|dns error|tls handshake failed)\b|",
            r"^(model stream read failed|anthropic stream read error|responses stream read error): error decoding response body\b|",
            r"connection (error|refused|reset|aborted)|connecterror|apiconnectionerror|apitimeouterror|timed out|",
            r"\btimeout\b|unreachable|name or service not known|no route to host|failed to connect|could ?n[o']t connect|",
            r"server disconnected|service unavailable|bad gateway|gateway time-?out|\b50[234]\b|overloaded",
        ))
        .expect("valid regex")
    });
    SILENT.is_match(error)
}

/// « vers »: whole minutes, −10 to +10, stable for one id (the same digest as a plan's habits, plans.rs).
pub fn approx_seconds(id: &str) -> f64 {
    crate::plans::approx_shift(id) as f64 * 60.0
}

/// What a failed run leads to.
#[derive(Debug, Clone, PartialEq)]
pub enum After {
    /// Tried again then, in silence.
    Retry(f64),
    /// Today's notice.
    Tell,
    /// Paused after repeated failures.
    Pause,
    /// Create the shared outage card or alert its first audible owner.
    AiAlert(String),
    /// Another routine on the same pending card.
    JoinedAi,
}

/// A run failed at `now` (`scheduled`: by its clock, not « Lancer maintenant » nor its retry; `next`: its next run):
/// counted, and what follows.
pub fn after_failure(frame: &mut Frame, now: f64, scheduled: bool, next: Option<f64>) -> After {
    frame.failures += 1;
    if frame.failing_since <= 0.0 {
        frame.failing_since = now;
    }
    frame.retry_at = None;
    if frame.failures == FAILURES_MAX && frame.fix.as_ref().is_none_or(|f| f.variant == KEEP) {
        return After::Pause;
    }
    let retry = now + RETRY_SECONDS;
    if scheduled && frame.failures == 1 && next.is_none_or(|n| retry < n) {
        frame.retry_at = Some(retry);
        return After::Retry(retry);
    }
    After::Tell
}

/// A run that worked: the count starts again; true when a card « Réparer / Arrêter » waited (gone now).
pub fn after_success(frame: &mut Frame) -> bool {
    frame.failures = 0;
    frame.failing_since = 0.0;
    frame.reason.clear();
    frame.retry_at = None;
    frame.repairing = false;
    match &frame.fix {
        Some(f) if f.variant == REPAIR => {
            frame.fix = None;
            true
        }
        _ => false,
    }
}

/// A run that worked while paused with its card (« Lancer maintenant », its agent's `run`): the count starts again, but
/// the card stays, and « Réparer » answered too: only the person's answer takes it (review C4).
pub fn after_success_paused(frame: &mut Frame) {
    frame.failures = 0;
    frame.failing_since = 0.0;
    frame.retry_at = None;
}

/// A flag as a model may write it (review C12): true, « true », « yes », « oui », 1; false, « false », « no », « 0 »,
/// empty.
pub fn flag(value: &Value) -> bool {
    match value {
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|n| n != 0.0),
        Value::String(s) => matches!(s.trim().to_lowercase().as_str(), "true" | "yes" | "oui" | "1" | "on"),
        _ => false,
    }
}

/// What its agent sets up on its own: its end at most `DEFAULT_END_DAYS` from `now` (review C9), set by default when
/// none is given; `(until, default_end)`. Asked by the person: as given.
pub fn own_end(given: Option<f64>, asked: bool, now: f64) -> (Option<f64>, bool) {
    if asked {
        return (given, false);
    }
    let cap = now + DEFAULT_END_DAYS * DAY;
    (Some(given.map_or(cap, |g| g.min(cap))), true)
}

/// Back on after a pause: a default end passed (or near) meanwhile gives it `KEEP_ASK_DAYS` more, never gone at once
/// (review B1).
pub fn back_on_end(until: Option<f64>, default_end: bool, now: f64) -> Option<f64> {
    match until {
        Some(u) if default_end && u < now + KEEP_ASK_DAYS * DAY => Some(now + KEEP_ASK_DAYS * DAY),
        other => other,
    }
}

/// The person turned it back on: a card « Réparer / Arrêter » goes (its id; the common card `AI` too, which other
/// routines may still hold: `release`), the count starts again.
pub fn resumed(frame: &mut Frame) -> Option<String> {
    let id = frame.fix.as_ref().filter(|f| f.variant == REPAIR || f.variant == AI).map(|f| f.id.clone());
    if id.is_some() {
        frame.fix = None;
    }
    frame.failures = 0;
    frame.failing_since = 0.0;
    frame.retry_at = None;
    frame.repairing = false;
    id
}

// -- words --------------------------------------------------------------------------------------------------------------

/// fr, en, de, es; another: English.
pub fn lang_of(lang: &str) -> &'static str {
    match lang {
        "fr" => "fr",
        "de" => "de",
        "es" => "es",
        _ => "en",
    }
}

/// The agent's language (names.rs).
pub fn lang_of_agent(config: &Config, agent: &str) -> &'static str {
    lang_of(crate::names::names(&crate::names::agent_language(config, agent)).lang)
}

/// « vers 8 h », « around 8 AM », « gegen 8 Uhr », « hacia las 8 » (with minutes: « vers 7 h 30 », « around 7:30 AM »…).
pub fn clock(lang: &str, h: u32, m: u32) -> String {
    match (lang_of(lang), m) {
        ("fr", 0) => format!("vers {h} h"),
        ("fr", _) => format!("vers {h} h {m:02}"),
        ("de", 0) => format!("gegen {h} Uhr"),
        ("de", _) => format!("gegen {h}:{m:02} Uhr"),
        ("es", 0) => format!("hacia las {h}"),
        ("es", _) => format!("hacia las {h}:{m:02}"),
        (_, m) => {
            let (h12, half) = (if h.is_multiple_of(12) { 12 } else { h % 12 }, if h < 12 { "AM" } else { "PM" });
            if m == 0 {
                format!("around {h12} {half}")
            } else {
                format!("around {h12}:{m:02} {half}")
            }
        }
    }
}

/// A day: « 30/11 », « Nov 30 », « 30.11. », « 30/11 »; with its year when it is not this year (review C9:
/// « 30/11/2027 », « Nov 30, 2027 », « 30.11.2027 »).
pub fn day_words(lang: &str, at: f64, zone: Tz) -> String {
    let Some(d) = zone.timestamp_opt(at as i64, 0).single() else { return String::new() };
    let this_year = zone.timestamp_opt(py::time_time() as i64, 0).single().is_some_and(|now| {
        use chrono::Datelike;
        now.year() == d.year()
    });
    match (lang_of(lang), this_year) {
        ("en", true) => d.format("%b %-d").to_string(),
        ("en", false) => d.format("%b %-d, %Y").to_string(),
        ("de", true) => d.format("%-d.%-m.").to_string(),
        ("de", false) => d.format("%-d.%-m.%Y").to_string(),
        (_, true) => d.format("%-d/%-m").to_string(),
        (_, false) => d.format("%-d/%-m/%Y").to_string(),
    }
}

/// « Depuis le 21/11 », « Since Nov 21 », « Seit dem 21.11. », « Desde el 21/11 »: the words after « Depuis ».
pub fn since_words(lang: &str, at: f64, zone: Tz) -> String {
    let day = day_words(lang, at, zone);
    match lang_of(lang) {
        "fr" => format!("le {day}"),
        "de" => format!("dem {day}"),
        "es" => format!("el {day}"),
        _ => day,
    }
}

/// How it ends, in words (texts.<lang>.ends).
pub fn end_words(lang: &str, task: Task, end: &End, zone: Tz) -> String {
    let watcher = task == Task::Watcher;
    let lang = lang_of(lang);
    match (end, lang) {
        (End::Date(at), "fr") => format!("jusqu'au {}", day_words(lang, *at, zone)),
        (End::Date(at), "de") => format!("bis {}", day_words(lang, *at, zone)),
        (End::Date(at), "es") => format!("hasta el {}", day_words(lang, *at, zone)),
        (End::Date(at), _) => format!("until {}", day_words(lang, *at, zone)),
        (End::Count(n), "fr") => format!("{n} fois"),
        (End::Count(n), "de") => format!("{n}-mal"),
        (End::Count(1), "es") => "1 vez".into(),
        (End::Count(n), "es") => format!("{n} veces"),
        (End::Count(1), _) => "1 time".into(),
        (End::Count(n), _) => format!("{n} times"),
        (End::Plan, "fr") => "jusqu'à la fin du plan".into(),
        (End::Plan, "de") => "bis zum Ende des Plans".into(),
        (End::Plan, "es") => "hasta que acabe el plan".into(),
        (End::Plan, _) => "until the plan ends".into(),
        (End::Once, "fr") if watcher => "une seule fois, puis il s'arrête".into(),
        (End::Once, "fr") => "une seule fois, puis elle s'arrête".into(),
        (End::Once, "de") if watcher => "einmal, dann stoppt er".into(),
        (End::Once, "de") => "einmal, dann stoppt sie".into(),
        (End::Once, "es") => "una vez y se detiene".into(),
        (End::Once, _) => "once, then it stops".into(),
        (End::Never, "fr") => "jusqu'à ce que tu l'arrêtes".into(),
        (End::Never, "de") if watcher => "bis du ihn stoppst".into(),
        (End::Never, "de") => "bis du sie stoppst".into(),
        (End::Never, "es") if watcher => "hasta que lo detengas".into(),
        (End::Never, "es") => "hasta que la detengas".into(),
        (End::Never, _) => "until you stop it".into(),
    }
}

/// `ends` as the apps read it: {kind, at?, count?, text}.
pub fn ends_view(lang: &str, task: Task, end: &End, zone: Tz) -> Value {
    let text = end_words(lang, task, end, zone);
    match end {
        End::Date(at) => json!({"kind": end.kind(), "at": at, "text": text}),
        End::Count(n) => json!({"kind": end.kind(), "count": n, "text": text}),
        _ => json!({"kind": end.kind(), "text": text}),
    }
}

/// The end said on a card: a date or a number of runs (none: today's sentence).
pub fn card_end(lang: &str, task: Task, end: &End, zone: Tz) -> Option<String> {
    matches!(end, End::Date(_) | End::Count(_)).then(|| end_words(lang, task, end, zone))
}

/// « Te répond dans » (texts.<lang>.deliver).
pub fn deliver_words(lang: &str, kind: &str) -> &'static str {
    match (lang_of(lang), kind) {
        ("fr", "conversation") => "cette conversation",
        ("fr", "silent") => "en silence, sur sa page",
        ("fr", _) => "sa conversation",
        ("de", "conversation") => "diesem Chat",
        ("de", "silent") => "still, auf seiner Seite",
        ("de", _) => "seinem Chat",
        ("es", "conversation") => "esta conversación",
        ("es", "silent") => "en silencio, en su página",
        ("es", _) => "su conversación",
        (_, "conversation") => "this conversation",
        (_, "silent") => "silently, on its page",
        _ => "its conversation",
    }
}

/// The card's top line (§7.5).
pub fn fix_title(lang: &str, task: Task, who: &str, name: &str) -> String {
    match (lang_of(lang), task) {
        ("fr", Task::Watcher) => format!("{who} · le veilleur « {name} » ne marche plus"),
        ("fr", Task::Routine) => format!("{who} · la routine « {name} » a échoué 3 fois de suite"),
        ("de", Task::Watcher) => format!("{who} · der Wächter „{name}“ funktioniert nicht mehr"),
        ("de", Task::Routine) => format!("{who} · die Routine „{name}“ ist dreimal hintereinander fehlgeschlagen"),
        ("es", Task::Watcher) => format!("{who} · el vigilante «{name}» ya no funciona"),
        ("es", Task::Routine) => format!("{who} · la rutina «{name}» ha fallado 3 veces seguidas"),
        (_, Task::Watcher) => format!("{who} · the watcher “{name}” stopped working"),
        (_, Task::Routine) => format!("{who} · the routine “{name}” failed 3 times in a row"),
    }
}

/// « Depuis {since} : {reason}. »
pub fn fix_since_line(lang: &str, since: &str, reason: &str) -> String {
    match lang_of(lang) {
        "fr" => format!("Depuis {since} : {reason}."),
        "de" => format!("Seit {since}: {reason}."),
        "es" => format!("Desde {since}: {reason}."),
        _ => format!("Since {since}: {reason}."),
    }
}

/// Why, in plain words (texts.<lang>.reasons).
pub fn reason_words(lang: &str, reason: &str) -> &'static str {
    match (lang_of(lang), reason) {
        ("fr", "looping") => "elle tournait en rond",
        ("fr", "too_long") => "elle prenait trop de temps",
        ("fr", "not_started") => "elle n'a pas pu démarrer",
        ("fr", "timeout") => "le site ne répond pas à temps",
        ("fr", "secret") => "il lui manque un mot de passe",
        ("fr", "check") => "sa vérification ne marche plus",
        ("fr", _) => "un problème l'a arrêtée",
        ("de", "looping") => "Sie hat sich im Kreis gedreht",
        ("de", "too_long") => "Sie hat zu lange gedauert",
        ("de", "not_started") => "Sie konnte nicht starten",
        ("de", "timeout") => "Die Seite antwortet nicht rechtzeitig",
        ("de", "secret") => "Ihm fehlt ein Passwort",
        ("de", "check") => "Seine Prüfung funktioniert nicht mehr",
        ("de", _) => "Ein Problem hat sie gestoppt",
        ("es", "looping") => "estaba dando vueltas en círculo",
        ("es", "too_long") => "estaba tardando demasiado",
        ("es", "not_started") => "no ha podido empezar",
        ("es", "timeout") => "el sitio no responde a tiempo",
        ("es", "secret") => "le falta una contraseña",
        ("es", "check") => "su comprobación ya no funciona",
        ("es", _) => "un problema la detuvo",
        (_, "looping") => "it was going round in circles",
        (_, "too_long") => "it was taking too long",
        (_, "not_started") => "it couldn't start",
        (_, "timeout") => "the site doesn't answer in time",
        (_, "secret") => "it is missing a password",
        (_, "check") => "its check doesn't work any more",
        _ => "something stopped it",
    }
}

pub fn fix_buttons(lang: &str) -> [&'static str; 2] {
    match lang_of(lang) {
        "fr" => ["Réparer", "Arrêter"],
        "de" => ["Reparieren", "Stoppen"],
        "es" => ["Reparar", "Detener"],
        _ => ["Repair", "Stop"],
    }
}

/// Under « i » (§7.5).
pub fn fix_under_i(lang: &str, task: Task, who: &str) -> String {
    match (lang_of(lang), task) {
        ("fr", Task::Watcher) => format!(
            "Réparer : {who} le corrige une fois ; tu valideras le changement. Arrêter : il ne tourne plus et reste sur sa page."
        ),
        ("fr", Task::Routine) => format!(
            "Réparer : {who} la corrige une fois ; tu valideras le changement. Arrêter : elle ne tourne plus et reste sur sa page."
        ),
        ("de", Task::Watcher) => format!(
            "Reparieren: {who} korrigiert ihn einmal; du bestätigst die Änderung. Stoppen: Er läuft nicht mehr und bleibt auf seiner Seite."
        ),
        ("de", Task::Routine) => format!(
            "Reparieren: {who} korrigiert sie einmal; du bestätigst die Änderung. Stoppen: Sie läuft nicht mehr und bleibt auf ihrer Seite."
        ),
        ("es", Task::Watcher) => format!(
            "Reparar: {who} lo corrige una vez; tú aprobarás el cambio. Detener: deja de funcionar y se queda en su página."
        ),
        ("es", Task::Routine) => format!(
            "Reparar: {who} la corrige una vez; tú aprobarás el cambio. Detener: deja de funcionar y se queda en su página."
        ),
        _ => format!("Repair: {who} fixes it once; you'll approve the change. Stop: it no longer runs and stays on its page."),
    }
}

/// The app 1.0's whole card (`bip_summary`): « Oui » repairs, « Non » stops.
pub fn fix_summary(lang: &str, task: Task, who: &str, name: &str) -> String {
    match (lang_of(lang), task) {
        ("fr", Task::Watcher) => format!("Le veilleur « {name} » de {who} ne marche plus. Le faire réparer ? (Non : il s'arrête.)"),
        ("fr", Task::Routine) => {
            format!("La routine « {name} » de {who} a échoué 3 fois de suite. La faire réparer ? (Non : elle s'arrête.)")
        }
        ("de", Task::Watcher) => {
            format!("{who}s Wächter „{name}“ funktioniert nicht mehr. Reparieren lassen? (Nein: Er stoppt.)")
        }
        ("de", Task::Routine) => format!(
            "{who}s Routine „{name}“ ist dreimal hintereinander fehlgeschlagen. Reparieren lassen? (Nein: Sie stoppt.)"
        ),
        ("es", Task::Watcher) => {
            format!("El vigilante «{name}» de {who} ya no funciona. ¿Hacer que lo repare? (No: se detiene.)")
        }
        ("es", Task::Routine) => {
            format!("La rutina «{name}» de {who} ha fallado 3 veces seguidas. ¿Hacer que la repare? (No: se detiene.)")
        }
        (_, Task::Watcher) => format!("{who}'s watcher “{name}” stopped working. Have it repaired? (No: it stops.)"),
        (_, Task::Routine) => format!("{who}'s routine “{name}” failed 3 times in a row. Have it repaired? (No: it stops.)"),
    }
}

/// A card unanswered for `NO_ANSWER_DAYS`: the line.
pub fn stopped_line(lang: &str, task: Task, name: &str) -> String {
    match (lang_of(lang), task) {
        ("fr", Task::Watcher) => format!("« {name} » est arrêté : il ne marchait plus depuis 7 jours. Il reste sur sa page."),
        ("fr", Task::Routine) => {
            format!("« {name} » est arrêtée : elle ne marchait plus depuis 7 jours. Elle reste sur sa page.")
        }
        ("de", Task::Watcher) => {
            format!("„{name}“ ist gestoppt: Er hat 7 Tage lang nicht funktioniert. Er bleibt auf seiner Seite.")
        }
        ("de", Task::Routine) => {
            format!("„{name}“ ist gestoppt: Sie hat 7 Tage lang nicht funktioniert. Sie bleibt auf ihrer Seite.")
        }
        ("es", Task::Watcher) => format!("«{name}» está detenido: llevaba 7 días sin funcionar. Se queda en su página."),
        ("es", Task::Routine) => format!("«{name}» está detenida: llevaba 7 días sin funcionar. Se queda en su página."),
        _ => format!("“{name}” is stopped: it hadn't worked for 7 days. It stays on its page."),
    }
}

/// « Réparer » that could not run or said nothing (review C5): the line, then the card again.
pub fn repair_failed_line(lang: &str, task: Task, name: &str) -> String {
    match (lang_of(lang), task) {
        ("fr", Task::Watcher) => format!("Le veilleur « {name} » n'a pas pu être réparé pour l'instant."),
        ("fr", Task::Routine) => format!("La routine « {name} » n'a pas pu être réparée pour l'instant : elle reste en pause."),
        ("de", Task::Watcher) => format!("Der Wächter „{name}“ konnte vorerst nicht repariert werden."),
        ("de", Task::Routine) => format!("Die Routine „{name}“ konnte vorerst nicht repariert werden: Sie bleibt pausiert."),
        ("es", Task::Watcher) => format!("El vigilante «{name}» no se ha podido reparar por ahora."),
        ("es", Task::Routine) => format!("La rutina «{name}» no se ha podido reparar por ahora: sigue en pausa."),
        (_, Task::Watcher) => format!("The watcher “{name}” couldn't be repaired for now."),
        (_, Task::Routine) => format!("The routine “{name}” couldn't be repaired for now: it stays paused."),
    }
}

/// An end reached, for what ran more than a week: the line.
pub fn ended_line(lang: &str, task: Task, name: &str, end: &str) -> String {
    match (lang_of(lang), task) {
        ("fr", Task::Watcher) => format!("Le veilleur « {name} » s'est arrêté comme prévu ({end})."),
        ("fr", Task::Routine) => format!("La routine « {name} » s'est arrêtée comme prévu ({end})."),
        ("de", Task::Watcher) => format!("Der Wächter „{name}“ hat wie geplant aufgehört ({end})."),
        ("de", Task::Routine) => format!("Die Routine „{name}“ hat wie geplant aufgehört ({end})."),
        ("es", Task::Watcher) => format!("El vigilante «{name}» se ha detenido como estaba previsto ({end})."),
        ("es", Task::Routine) => format!("La rutina «{name}» se ha detenido como estaba previsto ({end})."),
        (_, Task::Watcher) => format!("The watcher “{name}” stopped as planned ({end})."),
        (_, Task::Routine) => format!("The routine “{name}” stopped as planned ({end})."),
    }
}

/// « Garder ? » at a default end (§7.4; Alex 25/11, textes lot 2 tf2-garder-nuance B and rd-nuance-b2 B: nothing stops
/// without its person, so the card says it goes on with no answer; a mailbox's replies-due watch takes the watcher's
/// words). `lang`: fr, de, es, nl (`keep_lang`); another: English.
pub fn keep_sentence(lang: &str, task: Task, name: &str, months: u32) -> String {
    let d = keep_duration(lang, months);
    match (keep_of(lang), task) {
        ("fr", Task::Watcher) => format!("Le veilleur « {name} » tourne depuis {d}. Le garder ? Sans réponse, il continue."),
        ("fr", Task::Routine) => format!("La routine « {name} » tourne depuis {d}. La garder ? Sans réponse, elle continue."),
        ("de", Task::Watcher) => format!("Der Wächter „{name}“ läuft seit {d}. Behalten? Ohne Antwort läuft er weiter."),
        ("de", Task::Routine) => format!("Die Routine „{name}“ läuft seit {d}. Behalten? Ohne Antwort läuft sie weiter."),
        ("es", Task::Watcher) => format!("El vigilante «{name}» lleva {d} funcionando. ¿Mantenerlo? Si no respondes, sigue."),
        ("es", Task::Routine) => format!("La rutina «{name}» lleva {d} funcionando. ¿Mantenerla? Si no respondes, sigue."),
        ("nl", Task::Watcher) => format!("De bewaker „{name}” draait al {d}. Houden? Als je niet antwoordt, blijft hij lopen."),
        ("nl", Task::Routine) => format!("De routine „{name}” draait al {d}. Houden? Als je niet antwoordt, blijft hij lopen."),
        (_, Task::Watcher) => format!("The watcher “{name}” has been running for {d}. Keep it? If you don't answer, it keeps running."),
        (_, Task::Routine) => format!("The routine “{name}” has been running for {d}. Keep it? If you don't answer, it keeps running."),
    }
}

/// How long it has run, in whole months (at least 1), then years: « 3 mois », « 1 an », « 1 an et 3 mois »,
/// « 2 ans » (25/11: the card never says « 3 mois » after a « Garder »).
pub fn keep_duration(lang: &str, months: u32) -> String {
    let (y, m) = (months.max(1) / 12, months.max(1) % 12);
    let (years, months) = match keep_of(lang) {
        "fr" => (if y == 1 { "1 an".to_string() } else { format!("{y} ans") }, format!("{m} mois")),
        "de" => (if y == 1 { "1 Jahr".to_string() } else { format!("{y} Jahren") },
                 if m == 1 { "1 Monat".to_string() } else { format!("{m} Monaten") }),
        "es" => (if y == 1 { "1 año".to_string() } else { format!("{y} años") },
                 if m == 1 { "1 mes".to_string() } else { format!("{m} meses") }),
        "nl" => (format!("{y} jaar"), if m == 1 { "1 maand".to_string() } else { format!("{m} maanden") }),
        _ => (if y == 1 { "1 year".to_string() } else { format!("{y} years") },
              if m == 1 { "1 month".to_string() } else { format!("{m} months") }),
    };
    let and = match keep_of(lang) {
        "fr" => "et",
        "de" => "und",
        "es" => "y",
        "nl" => "en",
        _ => "and",
    };
    match (y, m) {
        (0, _) => months,
        (_, 0) => years,
        _ => format!("{years} {and} {months}"),
    }
}

/// Whole months from `since` (its start; 0: not known, its default end's 3 months) to `at` (the card).
pub fn months_since(since: f64, at: f64) -> u32 {
    if since <= 0.0 || at <= since {
        return (DEFAULT_END_DAYS / 30.0).round() as u32;
    }
    (((at - since) / (365.25 / 12.0 * DAY)).round() as u32).max(1)
}

/// « Garder » · « L'arrêter le {date} » (its end: it stops there, never at once).
pub fn keep_buttons(lang: &str, task: Task, date: &str) -> [String; 2] {
    let (keep, stop) = match (keep_of(lang), task) {
        ("fr", _) => ("Garder", format!("L'arrêter le {date}")),
        ("de", _) => ("Behalten", format!("Am {date} stoppen")),
        ("es", Task::Watcher) => ("Mantener", format!("Detenerlo el {date}")),
        ("es", Task::Routine) => ("Mantener", format!("Detenerla el {date}")),
        ("nl", _) => ("Houden", format!("Stoppen op {date}")),
        _ => ("Keep", format!("Stop it on {date}")),
    };
    [keep.to_string(), stop]
}

/// fr, de, es, nl; another: English (the « Garder ? » card has Dutch words, the rest of the frame not yet).
fn keep_of(lang: &str) -> &'static str {
    match lang {
        "nl" => "nl",
        other => lang_of(other),
    }
}

/// The agent's language for its « Garder ? » card: `lang_of_agent`, or nl.
pub fn keep_lang(config: &Config, agent: &str) -> &'static str {
    keep_of(crate::names::names(&crate::names::agent_language(config, agent)).lang)
}

/// The day on a « Garder ? » card: `day_words`, Dutch « 30-11 » (« 30-11-2027 » another year).
pub fn keep_day(lang: &str, at: f64, zone: Tz) -> String {
    if keep_of(lang) != "nl" {
        return day_words(lang, at, zone);
    }
    day_words("fr", at, zone).replace('/', "-")
}

/// A watcher's « Réparer / Arrêter » asked again before it stops (`WARN_DAYS`; Alex 24/11: « prévenir avant de
/// l'arrêter »). To be validated by Alex.
pub fn warn_sentence(lang: &str, date: &str) -> String {
    match lang_of(lang) {
        "fr" => format!("Sans réponse, il s'arrête le {date}."),
        "de" => format!("Ohne Antwort stoppt er am {date}."),
        "es" => format!("Sin respuesta, se detiene el {date}."),
        _ => format!("With no answer, it stops on {date}."),
    }
}

/// The one card of an agent whose AI doesn't answer (`AI`), its top line. To be validated by Alex.
pub fn ai_title(lang: &str, who: &str) -> String {
    match lang_of(lang) {
        "fr" => format!("{who} · son IA ne répond pas"),
        "de" => format!("{who} · seine KI antwortet nicht"),
        "es" => format!("{who} · su IA no responde"),
        _ => format!("{who} · its AI isn't answering"),
    }
}

/// « Depuis {since} : ses routines n'ont pas pu tourner ({names}). »
pub fn ai_since_line(lang: &str, since: &str, names: &str) -> String {
    match lang_of(lang) {
        "fr" => format!("Depuis {since} : ses routines n'ont pas pu tourner ({names})."),
        "de" => format!("Seit {since}: Seine Routinen konnten nicht laufen ({names})."),
        "es" => format!("Desde {since}: sus rutinas no han podido funcionar ({names})."),
        _ => format!("Since {since}: its routines couldn't run ({names})."),
    }
}

pub fn ai_buttons(lang: &str) -> [&'static str; 2] {
    match lang_of(lang) {
        "fr" => ["Réessayer", "Arrêter"],
        "de" => ["Erneut versuchen", "Stoppen"],
        "es" => ["Reintentar", "Detener"],
        _ => ["Try again", "Stop"],
    }
}

/// What the card says once answered (`bip_fix.after`, the `once` answer's words then the `deny` one's; Alex 25/11,
/// tf2-carte-ia-apres B: a repair card's « Réparation demandée » / « Arrêté, sur sa page » are a single routine's).
pub fn ai_after(lang: &str) -> [&'static str; 2] {
    match lang_of(lang) {
        "fr" => ["Ses routines reprennent", "Arrêtées, sur leur page"],
        "de" => ["Seine Routinen laufen wieder", "Gestoppt, auf ihrer Seite"],
        "es" => ["Sus rutinas vuelven a funcionar", "Detenidas, en su página"],
        _ => ["Its routines start again", "Stopped, on their page"],
    }
}

pub fn ai_under_i(lang: &str) -> &'static str {
    match lang_of(lang) {
        "fr" => "Réessayer : ses routines reprennent ; allume son IA avant si elle est éteinte. Arrêter : elles ne tournent plus et restent sur leur page.",
        "de" => "Erneut versuchen: Seine Routinen laufen wieder; schalte seine KI vorher ein, falls sie aus ist. Stoppen: Sie laufen nicht mehr und bleiben auf ihrer Seite.",
        "es" => "Reintentar: sus rutinas vuelven a funcionar; enciende antes su IA si está apagada. Detener: dejan de funcionar y se quedan en su página.",
        _ => "Try again: its routines start again; switch its AI on first if it's off. Stop: they no longer run and stay on their page.",
    }
}

/// The app 1.0's whole card (`bip_summary`): « Oui » tries again, « Non » stops them.
pub fn ai_summary(lang: &str, who: &str, names: &str) -> String {
    match lang_of(lang) {
        "fr" => format!("L'IA de {who} ne répond pas : ses routines n'ont pas pu tourner ({names}). Réessayer ? (Non : elles s'arrêtent.)"),
        "de" => format!("Die KI von {who} antwortet nicht: Seine Routinen konnten nicht laufen ({names}). Erneut versuchen? (Nein: Sie stoppen.)"),
        "es" => format!("La IA de {who} no responde: sus rutinas no han podido funcionar ({names}). ¿Reintentar? (No: se detienen.)"),
        _ => format!("{who}'s AI isn't answering: its routines couldn't run ({names}). Try again? (No: they stop.)"),
    }
}

/// « you », or the shown name of the family member who asked for it.
pub fn owner(config: &Config, agent: &str, by: Option<&str>) -> Value {
    let person = match by {
        Some(household) if !household.is_empty() => crate::agent_shares::shown_household(config, household),
        _ => "you".to_string(),
    };
    json!({"agent": agent, "person": person})
}

// -- the card -----------------------------------------------------------------------------------------------------------

/// What a card is about.
pub struct About<'a> {
    pub task: Task,
    /// `bip_fix.kind` when it is not the task's own (`REPLIES_KIND`).
    pub kind: Option<&'a str>,
    pub agent: &'a str,
    /// The routine's or the watcher's id.
    pub id: &'a str,
    pub name: &'a str,
    pub fix: &'a Fix,
    /// Its end (a « Garder ? »'s).
    pub ends_at: Option<f64>,
    /// When it started (its first « Oui »; 0: not known): a « Garder ? » says how long it has run.
    pub since: f64,
}

/// The card in `/v1/approvals`' shape (contracts/task-frame `cards.fix`, `cards.keep`).
pub fn card_item(config: &Config, about: &About) -> Dict {
    let lang = lang_of_agent(config, about.agent);
    let zone = routines::zone(config);
    let who = routines::flat(&routines::shown_agent(config, about.agent), routines::NAME_MAX);
    let name = routines::flat(about.name, routines::NAME_MAX);
    let (fix, task) = (about.fix, about.task);
    let keep = fix.variant == KEEP;
    let (summary, detail, bip) = if keep {
        let lang = keep_lang(config, about.agent);
        let sentence = keep_sentence(lang, task, &name, months_since(about.since, fix.at));
        let buttons = keep_buttons(lang, task, &keep_day(lang, about.ends_at.unwrap_or(fix.at), zone));
        let bip = json!({"kind": about.kind.unwrap_or(task.key()), "ref": about.id, "name": name, "variant": KEEP,
                         "ends_at": about.ends_at, "title": who, "text": sentence, "buttons": buttons});
        (sentence.clone(), sentence, bip)
    } else {
        let since = if fix.since > 0.0 { fix.since } else { fix.at };
        let mut text = fix_since_line(lang, &since_words(lang, since, zone), reason_words(lang, &fix.reason));
        let mut summary = fix_summary(lang, task, &who, &name);
        // a watcher's card asked again before it stops: the day it stops, said (Alex 24/11)
        let stops_at = (task == Task::Watcher && fix.warned_at > 0.0).then(|| stops_at(fix));
        if let Some(at) = stops_at {
            let warn = warn_sentence(lang, &day_words(lang, at, zone));
            text = format!("{text} {warn}");
            summary = format!("{summary} {warn}");
        }
        let mut bip = json!({"kind": task.key(), "ref": about.id, "name": name, "variant": REPAIR, "since": since,
                             "failures": fix.failures, "reason": fix.reason, "title": fix_title(lang, task, &who, &name),
                             "text": text, "buttons": fix_buttons(lang)});
        if let Some(at) = stops_at {
            bip["stops_at"] = json!(at);
        }
        (summary, fix_under_i(lang, task, &who), bip)
    };
    let item = json!({
        "agent": about.agent, "run_id": format!("{RUN_PREFIX}{}", fix.id), "request_id": fix.id,
        "command": format!("{KIND} · {name}"), "description": summary, "choices": ["once", "deny"],
        "bip_choices": if keep { [KEEP, "stop"] } else { [REPAIR, "stop"] },
        "created_at": fix.at, "session_id": null, "bip_summary": summary, "bip_detail": detail, "bip_fix": bip,
    });
    item.as_object().cloned().unwrap_or_default()
}

/// When a watcher's warned card stops it with no answer: `NO_ANSWER_DAYS` after the card, `WARN_DAYS` after the
/// warning at the earliest (a bridge down meanwhile never takes the days the warning said).
pub fn stops_at(fix: &Fix) -> f64 {
    (fix.at + NO_ANSWER_DAYS * DAY).max(fix.warned_at + WARN_DAYS * DAY)
}

/// The one card of `agent` whose AI doesn't answer (`AI`), for its routines `names` (in `/v1/approvals`' shape; an
/// app 1.0 shows its generic card: « Oui » tries again, « Non » stops them).
pub fn ai_card_item(config: &Config, agent: &str, fix: &Fix, names: &[String]) -> Dict {
    let lang = lang_of_agent(config, agent);
    let zone = routines::zone(config);
    let who = routines::flat(&routines::shown_agent(config, agent), routines::NAME_MAX);
    let names: Vec<String> = names.iter().map(|n| routines::flat(n, routines::NAME_MAX)).collect();
    let shown = names.iter().map(|n| quoted(lang, n)).collect::<Vec<_>>().join(", ");
    let since = if fix.since > 0.0 { fix.since } else { fix.at };
    let summary = ai_summary(lang, &who, &shown);
    let bip = json!({"kind": "agent_ai", "ref": agent, "name": who, "variant": AI, "since": since, "routines": names,
                     "failures": fix.failures, "reason": AI, "title": ai_title(lang, &who),
                     "text": ai_since_line(lang, &since_words(lang, since, zone), &shown), "buttons": ai_buttons(lang),
                     "after": ai_after(lang)});
    let item = json!({
        "agent": agent, "run_id": format!("{RUN_PREFIX}{}", fix.id), "request_id": fix.id,
        "command": format!("{KIND} · {who}"), "description": summary, "choices": ["once", "deny"],
        "bip_choices": [REPAIR, "stop"], "created_at": fix.at, "session_id": null, "bip_summary": summary,
        "bip_detail": ai_under_i(lang), "bip_fix": bip,
    });
    item.as_object().cloned().unwrap_or_default()
}

/// A routine's name in quotes, as the cards write it.
fn quoted(lang: &str, name: &str) -> String {
    match lang_of(lang) {
        "fr" => format!("« {name} »"),
        "de" => format!("„{name}“"),
        "es" => format!("«{name}»"),
        _ => format!("“{name}”"),
    }
}

/// The routines' cards: one per routine, and one per common card `AI` (its routines named, oldest first).
pub fn routine_items(config: &Config, list: &[Routine]) -> Vec<(f64, Dict)> {
    let mut items: Vec<(f64, Dict)> = Vec::new();
    let mut shared: Vec<(String, String, Fix, Vec<String>)> = Vec::new();
    for r in list {
        let Some(fix) = &r.frame.fix else { continue };
        if fix.variant == AI {
            match shared.iter_mut().find(|(agent, id, _, _)| *agent == r.agent && *id == fix.id) {
                Some((_, _, _, names)) => names.push(r.name.clone()),
                None => shared.push((r.agent.clone(), fix.id.clone(), fix.clone(), vec![r.name.clone()])),
            }
        } else {
            items.push((fix.at, routine_card(config, r, fix)));
        }
    }
    for (agent, _, fix, names) in shared {
        items.push((fix.at, ai_card_item(config, &agent, &fix, &names)));
    }
    items
}

/// The cards waiting for `agent` (None: every agent), oldest first.
pub fn pending_items(config: &Config, agent: Option<&str>) -> Vec<Dict> {
    // a family member's routine: hers (routines.rs `member_items`, review C7)
    let mine: Vec<Routine> = routines::all(config, agent).into_iter().filter(|r| r.by.is_none()).collect();
    let mut items = routine_items(config, &mine);
    for (name, conn) in connectors::all(config) {
        if agent.is_some_and(|a| a != name) {
            continue;
        }
        if let Some(fix) = &conn.frame.fix {
            let ends_at = conn.watch.as_ref().and_then(|w| w.until);
            let about =
                About { task: Task::Watcher, kind: None, agent: &name, id: &conn.id, name: &conn.name, fix, ends_at, since: watch_since(&conn) };
            items.push((fix.at, card_item(config, &about)));
        }
    }
    // a mailbox's replies-due watch's « Garder ? » (plans/sources.rs): a watcher's words, its own kind
    for (m, fix) in crate::plans::sources::keep_cards(config, agent) {
        let name = crate::plans::sources::watch_name(config, &m);
        let id = m.trigger.clone().unwrap_or_else(|| m.account.clone());
        let about = About {
            task: Task::Watcher,
            kind: Some(REPLIES_KIND),
            agent: &m.agent,
            id: &id,
            name: &name,
            fix: &fix,
            ends_at: Some(m.ends),
            since: m.asked_at,
        };
        items.push((fix.at, card_item(config, &about)));
    }
    items.sort_by(|a, b| a.0.total_cmp(&b.0));
    items.into_iter().map(|(_, item)| item).collect()
}

/// When a watcher started: its approval (its creation when not known).
pub fn watch_since(conn: &connectors::Connector) -> f64 {
    conn.approved_at.as_deref().or(Some(conn.created_at.as_str())).and_then(crate::place_move::epoch).unwrap_or(0.0)
}

/// The card of routine `r`.
pub fn routine_card(config: &Config, r: &Routine, fix: &Fix) -> Dict {
    let about =
        About { task: Task::Routine, kind: None, agent: &r.agent, id: &r.id, name: &r.name, fix, ends_at: r.frame.until, since: r.created };
    card_item(config, &about)
}

/// The household whose card `fix_id` is (a routine a family member asked for: hers to answer), if any.
pub fn fix_by(config: &Config, agent: &str, fix_id: &str) -> Option<String> {
    routines::all(config, Some(agent))
        .into_iter()
        .find(|r| r.frame.fix.as_ref().is_some_and(|f| f.id == fix_id))
        .and_then(|r| r.by)
}

/// A card gone (answered elsewhere, its task gone or working again): no turn resumed for it, its places told.
pub fn withdraw(config: &Config, fix_id: &str) {
    crate::card_place::taken(config, &format!("{RUN_PREFIX}{fix_id}"));
}

/// Routine `routine` let go of card `fix_id` (deleted, turned back on): the card withdrawn unless another routine
/// still holds it (the common card `AI` of their agent).
pub fn release(config: &Config, fix_id: &str, routine: &str) {
    let held = routines::all(config, None)
        .iter()
        .any(|r| r.id != routine && r.frame.fix.as_ref().is_some_and(|f| f.id == fix_id));
    if !held {
        withdraw(config, fix_id);
    }
}

/// A card just made: in the main conversation and the Boîte (no turn asked it), pushed when `push` as a request
/// (« Une demande attend ton accord », its sealed words `line`). A family member's routine's (`by`): hers, from her
/// bridge (the family conversation's pending cards), she is told; never the creator's (review C7).
pub async fn raise(state: &AppState, agent: &AgentConfig, run_id: &str, line: &str, push: bool) {
    let fix = run_id.strip_prefix(RUN_PREFIX).unwrap_or("");
    if let Some(household) = fix_by(&state.config(), &agent.name, fix) {
        crate::card_place::taken(&state.config(), run_id);
        crate::threads::threads_of(state).touch(&agent.name, None, "card").await;
        if push {
            crate::family_thread::tell_member(state, agent, &household, line).await;
        }
        tracing::info!(target: "bipbridge::task_frame", agent = %agent.name, card = run_id, "task frame card raised for a member");
        return;
    }
    crate::card_place::place_for(state, agent, run_id, None).await;
    crate::card_place::taken(&state.config(), run_id);
    tracing::info!(target: "bipbridge::task_frame", agent = %agent.name, card = run_id, push, "task frame card raised");
    if push {
        state.push.notify_bridge_card(&agent.name, line, crate::tool_asks::PUSH_KEY, run_id).await;
    }
}

/// How an answer went.
#[derive(Debug, Clone, PartialEq)]
pub struct Settled {
    pub task: Task,
    /// The routine's or the watcher's id.
    pub id: String,
    pub variant: String,
    pub yes: bool,
}

/// The person answered card `fix_id` of `agent` (`yes`: « Réparer » / « Garder »): its task changed as the answer says;
/// None: no such card. « Réparer »'s turn is the caller's (`approve`).
pub fn settle(config: &Config, agent: &str, fix_id: &str, yes: bool) -> Option<Settled> {
    try_settle(config, agent, fix_id, yes).ok().flatten()
}

fn settle_routine(config: &Config, agent: &str, fix_id: &str, yes: bool) -> std::io::Result<Option<Settled>> {
    let (zone, now) = (routines::zone(config), py::time_time());
    routines::change(config, |b| {
        // the common card of an agent whose AI didn't answer: its routines on again (« Réessayer »), or left paused
        let mut first = None;
        for r in b
            .routines
            .iter_mut()
            .filter(|r| r.agent == agent && r.frame.fix.as_ref().is_some_and(|f| f.id == fix_id && f.variant == AI))
        {
            r.frame.fix = None;
            resumed(&mut r.frame);
            if yes {
                r.frame.until = back_on_end(r.frame.until, r.frame.default_end, now);
                r.enabled = true;
                r.next_run = routines::next_run_of(r, now, zone);
            } else {
                (r.enabled, r.next_run) = (false, None);
            }
            first.get_or_insert_with(|| r.id.clone());
        }
        if let Some(id) = first {
            return Some(Settled { task: Task::Routine, id, variant: AI.into(), yes });
        }
        let r = b.routines.iter_mut().find(|r| r.agent == agent && r.frame.fix.as_ref().is_some_and(|f| f.id == fix_id))?;
        let fix = r.frame.fix.take()?;
        match (fix.variant.as_str(), yes) {
            (KEEP, true) => {
                r.frame.until = r.frame.until.map(|u| u + KEEP_DAYS_MORE * DAY);
                (r.frame.keep_asked, r.frame.reminded) = (false, false);
            }
            // « L'arrêter le {date} »: its end is the person's now, reached at its date (B2)
            (KEEP, false) => (r.frame.default_end, r.frame.reminded) = (false, false),
            (_, true) => r.frame.repairing = true,
            (_, false) => {
                // « Arrêter »: paused, on its page
                r.enabled = false;
                r.next_run = None;
                r.frame.repairing = false;
                r.frame.retry_at = None;
            }
        }
        Some(Settled { task: Task::Routine, id: r.id.clone(), variant: fix.variant, yes })
    })
}

fn try_settle(config: &Config, agent: &str, fix_id: &str, yes: bool) -> std::io::Result<Option<Settled>> {
    // Watchers can exist before the first routine. Never create an empty registry for them.
    if routines::try_load(config)?.is_some() {
        if let Some(found) = settle_routine(config, agent, fix_id, yes)? {
            return Ok(Some(found));
        }
    }
    Ok(connectors::change(config, |store| {
        let conn = store.agents.get_mut(agent)?.iter_mut().find(|c| c.frame.fix.as_ref().is_some_and(|f| f.id == fix_id))?;
        let fix = conn.frame.fix.take()?;
        match (fix.variant.as_str(), yes) {
            (KEEP, true) => {
                if let Some(w) = conn.watch.as_mut() {
                    w.until = w.until.map(|u| u + KEEP_DAYS_MORE * DAY);
                }
                (conn.frame.keep_asked, conn.frame.reminded) = (false, false);
            }
            // « L'arrêter le {date} »: its end is the person's now (B2)
            (KEEP, false) => {
                if let Some(w) = conn.watch.as_mut() {
                    w.default_end = false;
                }
                conn.frame.reminded = false;
            }
            (_, true) => {}
            // « Arrêter »: switched off, on its page
            (_, false) => conn.enabled = false,
        }
        Some(Settled { task: Task::Watcher, id: conn.id.clone(), variant: fix.variant, yes })
    })
    .ok()
    .flatten()
    // a mailbox's replies-due watch's « Garder ? » (its id: the mailbox's account; never a repair)
    .or_else(|| {
        crate::plans::sources::settle_keep(config, agent, fix_id, yes)
            .map(|account| Settled { task: Task::Watcher, id: account, variant: KEEP.into(), yes })
    }))
}

/// `POST /v1/approve` for a card `bip-fix-<id>`: « Réparer » / « Garder » (once, repair, keep; session and always mean
/// once and keep nothing), « Arrêter » / « L'arrêter le {date} » (deny and the other refusals, stop); anything else
/// changes nothing (422).
pub async fn approve(state: &AppState, agent: &AgentConfig, id: &str, choice: &str) -> ApiResult<axum::response::Response> {
    let choice = choice.trim().to_lowercase();
    let yes = matches!(choice.as_str(), "once" | "session" | "always" | REPAIR | KEEP);
    if yes {
        crate::threads::lab::automation::check(state, agent).await?;
    }
    if !yes && !(routines::refuses(&choice) || choice == "stop") {
        return Err(HttpError::new(422, "choice: once or deny"));
    }
    let (config, name, fix) = (state.config(), agent.name.clone(), id.to_string());
    let settled = tokio::task::spawn_blocking(move || try_settle(&config, &name, &fix, yes))
        .await.map_err(anyhow::Error::from)?.map_err(routines::storage_http)?;
    let Some(settled) = settled else { return Err(HttpError::new(404, "no such request (answered already?)")) };
    tracing::info!(target: "bipbridge::task_frame", agent = %agent.name, task = settled.task.key(), id = %settled.id,
                   variant = %settled.variant, yes, "task frame card answered");
    if yes && settled.variant == REPAIR {
        // ONE turn of its agent, with what failed (no model call before this answer)
        let (state, agent, task_id) = (state.clone(), agent.clone(), settled.id.clone());
        tokio::spawn(async move {
            match settled.task {
                Task::Routine => routines::repair(&state, &agent, &task_id).await,
                Task::Watcher => crate::watchers::repair(&state, &agent, &task_id).await,
            }
        });
    }
    Ok(web::ok(json!({"ok": true, "choice": if yes { "once" } else { "deny" }})))
}

// -- the clock ----------------------------------------------------------------------------------------------------------

/// What the clock found to do with the state.
#[derive(Debug, Clone, PartialEq)]
pub enum Due {
    /// One Boîte line, not pushed, where it answers (a routine gone: the main conversation).
    Line { agent: String, task: Task, id: String, text: String },
    /// A card to place, pushed when `push`.
    Raise { agent: String, run_id: String, line: String, push: bool },
    /// A watcher at its end: removed (connectors.rs `remove`), after its line if any.
    Remove { agent: String, id: String },
}

/// Ran long enough for its end to be told.
fn ran_long(since: f64, ran: bool, now: f64) -> bool {
    ran && since > 0.0 && now - since > ENDED_LINE_DAYS * DAY
}

/// Paused by the person or by « Arrêter » (on, or waiting for its start, is not): a default end never takes it
/// (review B1: « elle reste sur sa page »).
fn paused(r: &Routine) -> bool {
    !r.enabled && !r.awaits_start
}

fn routine_ends_now(r: &Routine, now: f64) -> bool {
    if r.frame.retry_at.is_some() || (crate::threads::lab::enabled() && routines::due(r, now)) {
        // its last run's retry waits (review C3 c)
        return false;
    }
    // a default end never ends it: « Garder ? » asks, nothing stops without its person (B2; paused: B1)
    (!r.frame.default_end && r.frame.until.is_some_and(|u| now > u))
        || (r.frame.count > 0 && routines::end_of(r) == End::Count(0) && r.next_run.is_none())
}

/// What a default end passed without an answer leads to (B2), for a task on: nothing yet (a card « Réparer » waits:
/// its « Garder ? » comes after), « Garder ? » asked again once, or on « until you stop it ».
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Overdue {
    Wait,
    Remind,
    Forever,
}

/// A default end `until` passed at `now` (`fix`: the card waiting, `reminded`: asked again already).
pub fn overdue(until: Option<f64>, fix: &Option<Fix>, reminded: bool, now: f64) -> Overdue {
    if until.is_none_or(|u| now <= u) || fix.as_ref().is_some_and(|f| f.variant != KEEP) {
        return Overdue::Wait;
    }
    if reminded {
        Overdue::Forever
    } else {
        Overdue::Remind
    }
}

fn routine_overdue(r: &Routine, now: f64) -> Overdue {
    if !r.frame.default_end || paused(r) || r.awaits_start {
        return Overdue::Wait;
    }
    overdue(r.frame.until, &r.frame.fix, r.frame.reminded, now)
}

fn watch_overdue(conn: &connectors::Connector, now: f64) -> Overdue {
    let Some(watch) = &conn.watch else { return Overdue::Wait };
    if !watch.default_end || !conn.enabled || conn.status != connectors::APPROVED {
        return Overdue::Wait;
    }
    overdue(watch.until, &conn.frame.fix, conn.frame.reminded, now)
}

fn routine_asks_keep(r: &Routine, now: f64) -> bool {
    r.frame.default_end
        && r.frame.failures < FAILURES_MAX
        && !r.frame.keep_asked
        && r.frame.fix.is_none()
        && !r.awaits_start
        && r.frame.until.is_some_and(|u| u - now <= KEEP_ASK_DAYS * DAY && (u > now || paused(r)))
}

/// Paused past its default end: the end waits, `KEEP_ASK_DAYS` from now each time (it never runs while paused:
/// reviews B1, B1 bis), so a way back on never finds it gone.
fn routine_slides(r: &Routine, now: f64) -> bool {
    r.frame.default_end && paused(r) && r.frame.until.is_some_and(|u| u < now)
}

fn watch_slides(conn: &connectors::Connector, now: f64) -> bool {
    !conn.enabled && conn.watch.as_ref().is_some_and(|w| w.default_end && w.until.is_some_and(|u| u < now))
}

/// A routine's « Réparer / Arrêter » unanswered for `NO_ANSWER_DAYS` (the common card `AI` waits: its routines are
/// paused already).
fn unanswered(fix: &Option<Fix>, now: f64) -> bool {
    fix.as_ref().is_some_and(|f| f.variant == REPAIR && now - f.at >= NO_ANSWER_DAYS * DAY)
}

/// A watcher's « Réparer / Arrêter » to ask again before it stops (`WARN_DAYS` before `NO_ANSWER_DAYS`).
fn watch_warns(fix: &Option<Fix>, now: f64) -> bool {
    fix.as_ref()
        .is_some_and(|f| f.variant == REPAIR && f.warned_at <= 0.0 && now - f.at >= (NO_ANSWER_DAYS - WARN_DAYS) * DAY)
}

/// A watcher's « Réparer / Arrêter » unanswered: switched off only after its warning said the day (Alex 24/11: never
/// stopped without a card that said so first).
fn watch_unanswered(fix: &Option<Fix>, now: f64) -> bool {
    fix.as_ref().is_some_and(|f| f.variant == REPAIR && f.warned_at > 0.0 && now >= stops_at(f))
}

fn watch_ends_now(conn: &connectors::Connector, now: f64) -> bool {
    let Some(watch) = &conn.watch else { return false };
    // a default end never ends it (B2); not approved (a change refused, waiting): it doesn't run, its end neither (R6)
    if watch.default_end || conn.status != connectors::APPROVED {
        return false;
    }
    watch.until.is_some_and(|u| now > u)
}

fn watch_asks_keep(conn: &connectors::Connector, now: f64) -> bool {
    let Some(watch) = &conn.watch else { return false };
    watch.default_end
        && !conn.frame.keep_asked
        && conn.frame.fix.is_none()
        && conn.status == connectors::APPROVED
        && watch.until.is_some_and(|u| u - now <= KEEP_ASK_DAYS * DAY && (u > now || !conn.enabled))
}

/// One look at `now`: ends reached, « Garder ? » to ask, cards nobody answered for a week. The state changes are
/// made here (a routine at its end removed, a card asked or gone); what to tell and raise is returned (`tick`).
pub fn due(config: &Config, now: f64) -> Vec<Due> {
    let mut out = Vec::new();
    let zone = routines::zone(config);
    let mine = routines::all(config, None);
    let routine_work = mine.iter().any(|r| {
        !routines::is_running(&r.id)
            && (routine_ends_now(r, now)
                || routine_asks_keep(r, now)
                || unanswered(&r.frame.fix, now)
                || routine_slides(r, now)
                || routine_overdue(r, now) != Overdue::Wait)
    });
    if routine_work {
        let saved = routines::change(config, |b| {
            let mut gone: Vec<Routine> = Vec::new();
            let mut withdrawn: Vec<String> = Vec::new();
            let mut out = Vec::new();
            for r in b.routines.iter_mut().filter(|r| !routines::is_running(&r.id)) {
                if crate::threads::lab::enabled() && b.attempts.contains_key(&r.id) {
                    continue; // even the final occurrence may still have a receipt to settle
                }
                if routine_ends_now(r, now) {
                    gone.push(r.clone());
                    continue;
                }
                let lang = lang_of_agent(config, &r.agent);
                if unanswered(&r.frame.fix, now) {
                    // a week without an answer: paused, its card gone, one line
                    withdrawn.extend(r.frame.fix.take().map(|f| f.id));
                    (r.enabled, r.next_run, r.frame.repairing, r.frame.retry_at) = (false, None, false, None);
                    let name = routines::flat(&r.name, routines::NAME_MAX);
                    let text = stopped_line(lang, Task::Routine, &name);
                    out.push(Due::Line { agent: r.agent.clone(), task: Task::Routine, id: r.id.clone(), text });
                }
                if routine_slides(r, now) {
                    r.frame.until = Some(now + KEEP_ASK_DAYS * DAY);
                }
                match routine_overdue(r, now) {
                    Overdue::Wait => {}
                    Overdue::Remind => {
                        // « Garder ? » unanswered at its date: it goes on, asked once more, pushed (B2)
                        withdrawn.extend(r.frame.fix.take().map(|f| f.id));
                        let fix = Fix { id: py::token_hex(6), at: now, variant: KEEP.into(), ..Fix::default() };
                        let run_id = format!("{RUN_PREFIX}{}", fix.id);
                        r.frame.until = Some(now + REMIND_DAYS * DAY);
                        (r.frame.fix, r.frame.keep_asked, r.frame.reminded) = (Some(fix), true, true);
                        let name = routines::flat(&r.name, routines::NAME_MAX);
                        let line = keep_sentence(keep_lang(config, &r.agent), Task::Routine, &name, months_since(r.created, now));
                        out.push(Due::Raise { agent: r.agent.clone(), run_id, line, push: true });
                    }
                    Overdue::Forever => {
                        // unanswered again: on « until you stop it », its card gone, nothing more pushed (B2)
                        withdrawn.extend(r.frame.fix.take().map(|f| f.id));
                        (r.frame.until, r.frame.default_end, r.frame.keep_asked, r.frame.reminded) =
                            (None, false, false, false);
                    }
                }
                if routine_asks_keep(r, now) {
                    let fix = Fix { id: py::token_hex(6), at: now, variant: KEEP.into(), ..Fix::default() };
                    let run_id = format!("{RUN_PREFIX}{}", fix.id);
                    (r.frame.fix, r.frame.keep_asked) = (Some(fix), true);
                    out.push(Due::Raise { agent: r.agent.clone(), run_id, line: String::new(), push: false });
                }
            }
            b.routines.retain(|r| !gone.iter().any(|g| g.id == r.id));
            (gone, withdrawn, out)
        });
        // Discard staged notices and withdrawals on any error, including an unconfirmed rename.
        let (gone, mut withdrawn, notices) = saved.unwrap_or_default();
        out.extend(notices);
        for r in &gone {
            // its cards with it
            withdrawn.extend(r.frame.fix.as_ref().map(|f| f.id.clone()));
            routines::withdraw(config, r.card.as_ref().map(|c| c.id.clone()));
            routines::withdraw(config, r.change.as_ref().map(|c| c.card.id.clone()));
            tracing::info!(target: "bipbridge::task_frame", agent = %r.agent, routine = %r.id, "routine at its end: gone");
            if ran_long(r.created, r.last_run.is_some(), now) {
                let lang = lang_of_agent(config, &r.agent);
                // a count end says the runs it was given, never « 0 fois » (review C1)
                let end = match routines::end_of(r) {
                    End::Count(_) => End::Count(r.frame.count),
                    end => end,
                };
                let end = end_words(lang, Task::Routine, &end, zone);
                let text = ended_line(lang, Task::Routine, &routines::flat(&r.name, routines::NAME_MAX), &end);
                out.push(Due::Line { agent: r.agent.clone(), task: Task::Routine, id: r.id.clone(), text });
            }
        }
        for id in &withdrawn {
            withdraw(config, id);
        }
    }
    let watchers = connectors::all(config);
    let watcher_work = watchers.iter().any(|(_, c)| {
        c.watch.is_some()
            && (watch_ends_now(c, now)
                || watch_asks_keep(c, now)
                || watch_warns(&c.frame.fix, now)
                || watch_unanswered(&c.frame.fix, now)
                || watch_slides(c, now)
                || watch_overdue(c, now) != Overdue::Wait)
    });
    if watcher_work {
        let mut gone: Vec<(String, connectors::Connector)> = Vec::new();
        let mut withdrawn: Vec<String> = Vec::new();
        let _ = connectors::change(config, |store| {
            for (agent, list) in store.agents.iter_mut() {
                for conn in list.iter_mut().filter(|c| c.watch.is_some()) {
                    if watch_ends_now(conn, now) {
                        gone.push((agent.clone(), conn.clone()));
                        continue;
                    }
                    let lang = lang_of_agent(config, agent);
                    let name = routines::flat(&conn.name, routines::NAME_MAX);
                    if watch_warns(&conn.frame.fix, now) {
                        // its card again, pushed, saying the day it stops with no answer (Alex 24/11)
                        if let Some(old) = conn.frame.fix.take() {
                            withdrawn.push(old.id.clone());
                            let fix = Fix { id: py::token_hex(6), warned_at: now, ..old };
                            let run_id = format!("{RUN_PREFIX}{}", fix.id);
                            let who = routines::flat(&routines::shown_agent(config, agent), routines::NAME_MAX);
                            let warn = warn_sentence(lang, &day_words(lang, stops_at(&fix), zone));
                            let line = format!("{} · {warn}", fix_title(lang, Task::Watcher, &who, &name));
                            conn.frame.fix = Some(fix);
                            out.push(Due::Raise { agent: agent.clone(), run_id, line, push: true });
                        }
                    }
                    if watch_unanswered(&conn.frame.fix, now) {
                        withdrawn.extend(conn.frame.fix.take().map(|f| f.id));
                        conn.enabled = false;
                        let text = stopped_line(lang, Task::Watcher, &name);
                        out.push(Due::Line { agent: agent.clone(), task: Task::Watcher, id: conn.id.clone(), text });
                    }
                    if watch_slides(conn, now) {
                        if let Some(w) = conn.watch.as_mut() {
                            w.until = Some(now + KEEP_ASK_DAYS * DAY);
                        }
                    }
                    match watch_overdue(conn, now) {
                        Overdue::Wait => {}
                        Overdue::Remind => {
                            withdrawn.extend(conn.frame.fix.take().map(|f| f.id));
                            let fix = Fix { id: py::token_hex(6), at: now, variant: KEEP.into(), ..Fix::default() };
                            let run_id = format!("{RUN_PREFIX}{}", fix.id);
                            if let Some(w) = conn.watch.as_mut() {
                                w.until = Some(now + REMIND_DAYS * DAY);
                            }
                            (conn.frame.fix, conn.frame.keep_asked, conn.frame.reminded) = (Some(fix), true, true);
                            let line =
                                keep_sentence(keep_lang(config, agent), Task::Watcher, &name, months_since(watch_since(conn), now));
                            out.push(Due::Raise { agent: agent.clone(), run_id, line, push: true });
                        }
                        Overdue::Forever => {
                            withdrawn.extend(conn.frame.fix.take().map(|f| f.id));
                            if let Some(w) = conn.watch.as_mut() {
                                (w.until, w.default_end) = (None, false);
                            }
                            (conn.frame.keep_asked, conn.frame.reminded) = (false, false);
                            tracing::info!(target: "bipbridge::task_frame", agent = %agent, watcher = %conn.id,
                                           "default end unanswered twice: on until its person stops it");
                        }
                    }
                    if watch_asks_keep(conn, now) {
                        let fix = Fix { id: py::token_hex(6), at: now, variant: KEEP.into(), ..Fix::default() };
                        let run_id = format!("{RUN_PREFIX}{}", fix.id);
                        (conn.frame.fix, conn.frame.keep_asked) = (Some(fix), true);
                        out.push(Due::Raise { agent: agent.clone(), run_id, line: String::new(), push: false });
                    }
                }
            }
        });
        for (agent, conn) in gone {
            withdrawn.extend(conn.frame.fix.as_ref().map(|f| f.id.clone()));
            let approved = conn.approved_at.as_deref().and_then(crate::place_move::epoch).unwrap_or(0.0);
            let checked = crate::watchers::load(config, &agent, &conn.id).checks > 0;
            if ran_long(approved, checked, now) {
                let lang = lang_of_agent(config, &agent);
                // reached at its date (a « once » one too: R12)
                let end = match conn.watch.as_ref().and_then(|w| w.until) {
                    Some(at) => End::Date(at),
                    None => crate::watchers::end_of(conn.watch.as_ref()),
                };
                let end = end_words(lang, Task::Watcher, &end, zone);
                let text = ended_line(lang, Task::Watcher, &routines::flat(&conn.name, routines::NAME_MAX), &end);
                out.push(Due::Line { agent: agent.clone(), task: Task::Watcher, id: conn.id.clone(), text });
            }
            out.push(Due::Remove { agent, id: conn.id });
        }
        for id in &withdrawn {
            withdraw(config, id);
        }
    }
    // a trigger at its end goes, quietly, its card with it
    if crate::triggers::snapshot(config).is_ok_and(|s| s.triggers.iter().any(|t| t.ends.is_some_and(|e| now > e))) {
        let removed = crate::triggers::try_change(config, |s| {
            s.triggers.extract_if(.., |t| t.ends.is_some_and(|e| now > e)).filter_map(|t| t.card).collect::<Vec<_>>()
        });
        if let Ok(cards) = removed {
            for card in cards {
                crate::card_place::taken(config, &format!("{}{}", crate::triggers::RUN_PREFIX, card.id));
            }
        }
    }
    out
}

/// Every look of the routines' clock (routines.rs `scheduler`): `due`, then its lines, cards and removals.
pub async fn tick(state: &AppState) {
    if crate::threads::lab::automation::ready(&state.store).await.is_err() {
        return;
    }
    let (config, now) = (state.config(), py::time_time());
    let found = {
        let config = config.clone();
        tokio::task::spawn_blocking(move || due(&config, now)).await.unwrap_or_default()
    };
    for d in found {
        let name = match &d {
            Due::Line { agent, .. } | Due::Raise { agent, .. } | Due::Remove { agent, .. } => agent.clone(),
        };
        let Some(agent) = config.agent(Some(&name)).cloned() else { continue };
        match d {
            Due::Line { task: Task::Routine, id, text, .. } => routines::tell_line(state, &agent, &id, &text).await,
            Due::Line { task: Task::Watcher, id, text, .. } => crate::watchers::tell_line(state, &agent, &id, &text).await,
            Due::Raise { run_id, line, push, .. } => raise(state, &agent, &run_id, &line, push).await,
            Due::Remove { id, .. } => {
                // still at its end (a « Garder » answered since its line: R7)
                let still =
                    connectors::get(&state.config(), &agent.name, &id).is_some_and(|c| watch_ends_now(&c, py::time_time()));
                if still {
                    connectors::remove(state, &agent, &id).await;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
