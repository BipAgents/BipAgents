//! The plan's AI credit as the guichet tells this place (a server of the offer). Decided by Alex on 2026-10-26: no
//! wall when the credit is used. Since 02/12 the credit is the week's (1,20 € per person, back every Monday 04:00 in
//! the place's time): the guichet says `period` « week » and `resumes` is that Monday (the free week's end during a
//! free week). An older guichet says no `period`: the month's, `resumes` the 1st of next month, and every text here is
//! the month's as before.
//!
//!     ~/.local/state/bipagents/credit.json     {"state": "ok" | "low" | "full" | "stopped", "resumes": <Unix s>,
//!                                              "period": "week"}
//!
//! The guichet answers each server beat with its places' states (its credit_pool.rs); the seat agent
//! (installer/cloud/seat-agent.py, root) writes this file for the place. No file (a home install, a guichet that
//! hasn't said yet) is `ok`, and so is a file past its `resumes` (the credit back): a stale file never keeps anything
//! paused.
//!
//! `full`: the credit is used and the place's AI key runs on a grace margin; `stopped`: the grace is used too
//! (the router refuses the key; the apps offer credit packs). On both, the conversations are never blocked here, but
//! what runs by itself pauses:
//!
//! - routines: their runs skipped while it lasts (routines.rs); the first time, one short note in each agent's Boîte
//!   (never one per run);
//! - the agent's browser: its tools refused with a plain message ([`BROWSER_REFUSED`], browser_mcp.rs);
//! - background tasks: new ones refused ([`JOBS_REFUSED`]); a running task stops after its current step (jobs.rs),
//!   a mail scan after its current batch (mail_scan.rs), an archive's extraction after its current document
//!   (archives/records_fill.rs);
//! - watchers: their checks go on, but a change waits to wake its agent (watchers.rs).
//!
//! Back to `ok` or `low` (a pack bought, the credit back on Monday): the routines run again, the tasks and mail scans paused for
//! the credit go on ([`run_forever`]).

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use crate::app::AppState;

/// The file, under the place's home.
pub const FILE: &str = ".local/state/bipagents/credit.json";
/// A task or a mail scan paused for the credit (its `reason` / `error`).
pub const REASON: &str = "credit";
/// How often the place looks at its credit.
pub const EVERY_SECONDS: u64 = 60;

/// The agent's browser tools while the month's credit is used (an older guichet's, no `period`).
pub const BROWSER_REFUSED: &str = "This month's AI credit is used up: the browser is paused until next month or \
until credit is added in the app (conversations go on).\nTell your person simply, in their language: « This month's \
credit is used up, so I can't open web pages for now; it comes back next month or as soon as you add credit in the \
app. »";
/// A background task asked while the month's credit is used (an older guichet's).
pub const JOBS_REFUSED: &str = "this month's AI credit is used up: background tasks start again next month or as soon \
as credit is added in the app";
/// How the browser's refusal starts once the credit is the week's ([`browser_refused`]).
const BROWSER_REFUSED_WEEK: &str = "The AI credit is used up: the browser is paused until ";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Ok,
    Low,
    Full,
    Stopped,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Credit {
    pub state: State,
    /// when the credit comes back (Unix seconds): Monday 04:00 in the place's time (the free week's end during one),
    /// or an older guichet's 1st
    pub resumes: Option<f64>,
    /// the guichet gives the credit each week (`period` « week », 02/12); false: an older guichet's month
    pub weekly: bool,
}

impl Credit {
    pub const OK: Credit = Credit { state: State::Ok, resumes: None, weekly: false };

    /// Whether what runs by itself pauses (routines, the browser, background tasks).
    pub fn paused(&self) -> bool {
        matches!(self.state, State::Full | State::Stopped)
    }
}

/// The place's home (`$HOME`).
pub fn home() -> PathBuf {
    std::env::var("HOME")
        .ok()
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(crate::py::expanduser("~")))
}

/// The file under a home.
pub fn file_of(home: &Path) -> PathBuf {
    home.join(FILE)
}

/// The credit the file says now (`ok` when there is none, it can't be read, or its new month has come).
pub fn read(path: &Path, now: f64) -> Credit {
    let Ok(text) = std::fs::read_to_string(path) else { return Credit::OK };
    let Ok(Value::Object(data)) = serde_json::from_str::<Value>(&text) else { return Credit::OK };
    let resumes = data.get("resumes").and_then(Value::as_f64);
    if resumes.is_some_and(|r| now >= r) {
        return Credit::OK;
    }
    let state = match data.get("state").and_then(Value::as_str) {
        Some("low") => State::Low,
        Some("full") => State::Full,
        Some("stopped") => State::Stopped,
        _ => State::Ok,
    };
    let weekly = data.get("period").and_then(Value::as_str) == Some("week");
    Credit { state, resumes, weekly }
}

/// The zone the guichet counts the place's week in: the one its seat agent tells it (seat-agent.py `activity`: the
/// person's `time_zone`, else the phone's), from `time.json` in the bridge's data folder; else the server's.
pub fn place_zone(data_dir: &Path) -> chrono_tz::Tz {
    let text = std::fs::read_to_string(data_dir.join("time.json")).unwrap_or_default();
    let person: crate::dates::Person = serde_json::from_str(&text).unwrap_or_default();
    let zone = [person.time_zone.as_str(), person.device.as_str()].into_iter().find_map(crate::dates::parse_zone);
    zone.or_else(|| crate::dates::parse_zone(&crate::dates::server_zone())).unwrap_or(chrono_tz::Tz::UTC)
}

/// The zone of the place whose home this is (the bridge's default data folder): for the browser's own program, which
/// has no bridge config.
pub fn home_zone() -> chrono_tz::Tz {
    place_zone(Path::new(&crate::py::expanduser(crate::config::DEFAULT_DATA_DIR)))
}

/// What the agent's browser tools answer while the credit is used: the month's as before (an older guichet), else the
/// week's, naming the day it comes back ([`comes_back_on`]: Monday, the free week's end) when it is within the week.
pub fn browser_refused(credit: &Credit, now: f64, zone: chrono_tz::Tz) -> String {
    if !credit.weekly {
        return BROWSER_REFUSED.into();
    }
    match comes_back_on(credit.resumes, now, zone, "en") {
        Some(day) => format!(
            "{BROWSER_REFUSED_WEEK}it comes back on {day} or until credit is added in the app (conversations go on).\n\
Tell your person simply, in their language: « The AI credit is used up, so I can't open web pages for now; it comes \
back on {day}, or as soon as you add credit in the app. »"
        ),
        None => format!(
            "{BROWSER_REFUSED_WEEK}it comes back or until credit is added in the app (conversations go on).\nTell your \
person simply, in their language: « The AI credit is used up, so I can't open web pages for now; it comes back by \
itself, or as soon as you add credit in the app. »"
        ),
    }
}

/// Whether a browser answer is [`browser_refused`]'s (the month's or the week's).
pub fn is_browser_refused(text: &str) -> bool {
    text == BROWSER_REFUSED || text.starts_with(BROWSER_REFUSED_WEEK)
}

/// What a background task or a mail scan asked while the credit is used is told: the month's as before (an older
/// guichet), else the week's, with the day it comes back when it is within the week.
pub fn jobs_refused(credit: &Credit, now: f64, zone: chrono_tz::Tz) -> String {
    if !credit.weekly {
        return JOBS_REFUSED.into();
    }
    match comes_back_on(credit.resumes, now, zone, "en") {
        Some(day) => {
            format!("the AI credit is used up: background tasks start again on {day} or as soon as credit is added in the app")
        }
        None => "the AI credit is used up: background tasks start again when it comes back or as soon as credit is \
added in the app"
            .into(),
    }
}

/// The credit now, from `path` or the place's own file.
pub fn now_at(path: Option<&Path>) -> Credit {
    let own;
    let path = match path {
        Some(p) => p,
        None => {
            own = file_of(&home());
            &own
        }
    };
    read(path, crate::py::time_time())
}

// -- routines -----------------------------------------------------------------------------------------------------


/// The note an agent's Boîte gets the first time its routines pause, in its language: the month's as before (an older
/// guichet), else the week's (texts approved by Alex 04/12), with `day` the day its credit comes back
/// ([`comes_back_on`]: « lundi », the free week's end), else « at the next top-up ».
pub fn routines_note(lang: &str, weekly: bool, day: Option<&str>) -> String {
    // fr, en, de, es, nl; another: English, as the apps
    let lang = crate::schedule_words::lang(lang);
    if !weekly {
        return routines_note_month(lang).into();
    }
    match (lang, day) {
        ("en", Some(day)) => format!(
            "The AI credit is used up: your routines are paused. Our conversations go on. They start again on {day}, \
or as soon as you add credit in the app."
        ),
        ("en", None) => "The AI credit is used up: your routines are paused. Our conversations go on. They start again \
at the next top-up, or as soon as you add credit in the app."
            .into(),
        ("de", Some(day)) => format!(
            "Das KI-Guthaben ist aufgebraucht: Deine Routinen pausieren. Unsere Gespräche gehen weiter. Sie laufen am \
{day} wieder, oder sobald du in der App Guthaben hinzufügst."
        ),
        ("de", None) => "Das KI-Guthaben ist aufgebraucht: Deine Routinen pausieren. Unsere Gespräche gehen weiter. Sie \
laufen bei der nächsten Aufladung wieder, oder sobald du in der App Guthaben hinzufügst."
            .into(),
        ("es", Some(day)) => format!(
            "El crédito de IA se ha agotado: tus rutinas están en pausa. Nuestras conversaciones siguen. Vuelven el \
{day}, o en cuanto añadas crédito en la app."
        ),
        ("es", None) => "El crédito de IA se ha agotado: tus rutinas están en pausa. Nuestras conversaciones siguen. \
Vuelven con la próxima recarga, o en cuanto añadas crédito en la app."
            .into(),
        ("nl", Some(day)) => format!(
            "Het AI-tegoed is op: je routines staan op pauze. Onze gesprekken gaan door. Ze starten weer op {day}, of \
zodra je tegoed toevoegt in de app."
        ),
        ("nl", None) => "Het AI-tegoed is op: je routines staan op pauze. Onze gesprekken gaan door. Ze starten weer bij \
de volgende aanvulling, of zodra je tegoed toevoegt in de app."
            .into(),
        (_, Some(day)) => format!(
            "Le crédit d’IA est utilisé : tes routines sont en pause. Nos discussions continuent. Elles reprennent \
{day}, ou dès que tu ajoutes du crédit dans l’app."
        ),
        (_, None) => "Le crédit d’IA est utilisé : tes routines sont en pause. Nos discussions continuent. Elles \
reprennent à la prochaine recharge, ou dès que tu ajoutes du crédit dans l’app."
            .into(),
    }
}

/// The month's note (an older guichet's), as before 02/12.
fn routines_note_month(lang: &str) -> &'static str {
    match crate::schedule_words::lang(lang) {
        "en" => {
            "This month's AI credit is used up: your routines are paused. Our conversations go on. They start \
again next month, or as soon as you add credit in the app."
        }
        "de" => {
            "Das KI-Guthaben dieses Monats ist aufgebraucht: Deine Routinen pausieren. Unsere Gespräche gehen \
weiter. Sie laufen nächsten Monat wieder, oder sobald du in der App Guthaben hinzufügst."
        }
        "es" => {
            "El crédito de IA de este mes se ha agotado: tus rutinas están en pausa. Nuestras conversaciones \
siguen. Vuelven el mes que viene, o en cuanto añadas crédito en la app."
        }
        "nl" => {
            "Het AI-tegoed van deze maand is op: je routines staan op pauze. Onze gesprekken gaan door. Ze \
starten weer volgende maand, of zodra je tegoed toevoegt in de app."
        }
        _ => {
            "Le crédit d’IA du mois est utilisé : tes routines sont en pause. Nos discussions continuent. Elles \
reprennent le mois prochain, ou dès que tu ajoutes du crédit dans l’app."
        }
    }
}

/// The day of the week the credit comes back (`resumes`), in the place's zone and the agent's language, when it is
/// within the week ahead (an older guichet's 1st of next month is further: no day then).
pub fn comes_back_on(resumes: Option<f64>, now: f64, zone: chrono_tz::Tz, lang: &str) -> Option<String> {
    use chrono::{Datelike, TimeZone};
    let resumes = resumes.filter(|r| *r > now && *r - now <= 7.0 * 86_400.0)?;
    let at = zone.timestamp_opt(resumes as i64, 0).single()?;
    let names: [&str; 7] = match lang {
        "en" => ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"],
        "de" => ["Montag", "Dienstag", "Mittwoch", "Donnerstag", "Freitag", "Samstag", "Sonntag"],
        "es" => ["lunes", "martes", "miércoles", "jueves", "viernes", "sábado", "domingo"],
        "nl" => ["maandag", "dinsdag", "woensdag", "donderdag", "vrijdag", "zaterdag", "zondag"],
        _ => ["lundi", "mardi", "mercredi", "jeudi", "vendredi", "samedi", "dimanche"],
    };
    Some(names[at.weekday().num_days_from_monday() as usize].to_string())
}

/// One look at the credit. Used up: the routines skip their runs (routines.rs) and each agent that has some gets one
/// note in its Boîte, once per pause and month; back: the tasks and mail scans paused for the credit go on, when it
/// was paused at the last look (`was_paused`).
pub async fn check(state: &AppState, credit: Credit, was_paused: Option<bool>) {
    let config = state.config();
    if credit.paused() {
        for agent in config.agents.values() {
            if !crate::routines::list(&config, Some(&agent.name)).iter().any(|r| r.enabled) {
                continue;
            }
            // the same id is stored once (a restart, a second round: nothing again)
            let lang = crate::handback::language_of(&config, agent);
            let id = format!("credit-pause:{}:{}", agent.name, credit.resumes.unwrap_or(0.0) as i64);
            let zone = place_zone(Path::new(&config.data_dir()));
            let day = comes_back_on(credit.resumes, crate::py::time_time(), zone, &lang);
            let text = routines_note(&lang, credit.weekly, day.as_deref());
            let note = crate::outbox::BoiteMessage { id: Some(id), ..crate::outbox::BoiteMessage::new(&text) };
            if let Err(e) = state.outbox.ingest(agent, note, true).await {
                tracing::warn!(agent = %agent.name, error = %format!("{e:#}"), "credit note not stored");
            }
        }
        return;
    }
    if was_paused == Some(true) {
        crate::jobs::jobs_of(state).resume_after_credit(&config).await;
    }
}

/// Every minute, for ever: the credit's file read, what runs by itself paused or resumed.
pub async fn run_forever(state: AppState) {
    let mut was: Option<bool> = None;
    loop {
        let credit = now_at(None);
        check(&state, credit, was).await;
        was = Some(credit.paused());
        tokio::time::sleep(Duration::from_secs(EVERY_SECONDS)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_says_the_state_until_its_new_month() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("credit.json");
        assert_eq!(read(&path, 100.0), Credit::OK); // none: ok
        std::fs::write(&path, r#"{"state": "full", "resumes": 200}"#).unwrap();
        assert!(read(&path, 100.0).paused());
        assert_eq!(read(&path, 100.0).resumes, Some(200.0));
        assert_eq!(read(&path, 200.0), Credit::OK); // the new month came: a stale file pauses nothing
        std::fs::write(&path, r#"{"state": "stopped"}"#).unwrap();
        assert!(read(&path, 100.0).paused());
        std::fs::write(&path, r#"{"state": "low", "resumes": 200}"#).unwrap();
        assert!(!read(&path, 100.0).paused());
        std::fs::write(&path, "not json").unwrap();
        assert_eq!(read(&path, 100.0), Credit::OK);
    }

    #[test]
    fn the_note_is_in_the_agent_s_language() {
        for weekly in [false, true] {
            assert!(routines_note("fr", weekly, None).contains("routines sont en pause"));
            assert!(routines_note("nl", weekly, None).contains("pauze"));
            assert!(routines_note("xx", weekly, None).starts_with("Th"), "another language: English, as the apps");
        }
    }

    /// The credit comes back every Monday since 02/12 (1,20 € per person and week): once the guichet says the week,
    /// the note names the day its credit comes back (within the week ahead, in the place's zone), never « next month ».
    #[test]
    fn the_note_names_the_day_the_credit_comes_back() {
        let paris: chrono_tz::Tz = "Europe/Paris".parse().unwrap();
        // 2026-12-07 03:00 UTC: Monday 04:00 in Paris; seen from Thursday 3/12
        let (now, resumes) = (1_796_266_800.0, 1_796_612_400.0);
        assert_eq!(comes_back_on(Some(resumes), now, paris, "fr").as_deref(), Some("lundi"));
        assert_eq!(comes_back_on(Some(resumes), now, paris, "en").as_deref(), Some("Monday"));
        assert_eq!(comes_back_on(Some(resumes), now, paris, "de").as_deref(), Some("Montag"));
        assert_eq!(comes_back_on(Some(resumes), now, paris, "es").as_deref(), Some("lunes"));
        assert_eq!(comes_back_on(Some(resumes), now, paris, "nl").as_deref(), Some("maandag"));
        // further than a week (an older guichet's 1st of the month), or not said: no day
        assert_eq!(comes_back_on(Some(resumes + 8.0 * 86_400.0), now, paris, "fr"), None);
        assert_eq!(comes_back_on(None, now, paris, "fr"), None);
        let note = routines_note("fr", true, Some("lundi"));
        assert!(note.contains("reprennent lundi"), "{note}");
        for lang in ["fr", "en", "de", "es", "nl"] {
            for day in [None, Some("x")] {
                let note = routines_note(lang, true, day).to_lowercase();
                for month in ["mois", "month", "monat", "mes ", "maand"] {
                    assert!(!note.contains(month), "{lang}: {note}");
                }
            }
        }
        // what the agent is told when its browser or a task is refused: the day the credit comes back
        let week = Credit { state: State::Full, resumes: Some(resumes), weekly: true };
        for text in [browser_refused(&week, now, paris), jobs_refused(&week, now, paris)] {
            assert!(!text.to_lowercase().contains("month"), "{text}");
            assert!(text.contains("on Monday"), "{text}");
        }
        assert!(is_browser_refused(&browser_refused(&week, now, paris)));
        // not said: no day, never a wrong one
        let unsaid = Credit { resumes: None, ..week };
        for text in [browser_refused(&unsaid, now, paris), jobs_refused(&unsaid, now, paris)] {
            assert!(!text.contains("Monday") && !text.to_lowercase().contains("month"), "{text}");
        }
        assert!(is_browser_refused(&browser_refused(&unsaid, now, paris)));
    }

    /// A free week's credit comes back at its end, not on a Monday (the guichet's `resumes`, 02/12): the agent is told
    /// that day. Before 04/12 the browser's and the tasks' refusals said « Monday » whatever the day.
    #[test]
    fn a_free_week_s_credit_comes_back_at_its_end_not_on_monday() {
        let paris: chrono_tz::Tz = "Europe/Paris".parse().unwrap();
        // the free week ends on Thursday 10/12 at 15:30 in Paris (14:30 UTC); seen from Saturday 5/12
        let (now, end) = (1_796_464_800.0, 1_796_913_000.0);
        let trial = Credit { state: State::Stopped, resumes: Some(end), weekly: true };
        for text in [browser_refused(&trial, now, paris), jobs_refused(&trial, now, paris)] {
            assert!(text.contains("on Thursday") && !text.contains("Monday"), "{text}");
        }
        assert_eq!(comes_back_on(trial.resumes, now, paris, "fr").as_deref(), Some("jeudi"));
        assert!(routines_note("fr", true, Some("jeudi")).contains("reprennent jeudi"));
    }

    /// An older guichet says no `period` (the month's credit): the place's bridge says exactly what it said before
    /// 02/12, to its agents and in their Boîte (the 1.2 apps and bridge ship before the guichet's week).
    #[test]
    fn an_older_guichet_s_month_says_the_month_as_before() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("credit.json");
        let paris: chrono_tz::Tz = "Europe/Paris".parse().unwrap();
        // 1 January 2027, 00:00 UTC, seen from Monday 28 December: within the week, still the month's words
        let (now, first) = (1_798_444_800.0, 1_798_761_600.0);
        std::fs::write(&path, format!(r#"{{"state": "full", "resumes": {first}}}"#)).unwrap();
        let month = read(&path, now);
        assert!(month.paused() && !month.weekly);
        assert_eq!(browser_refused(&month, now, paris), BROWSER_REFUSED);
        assert_eq!(jobs_refused(&month, now, paris), JOBS_REFUSED);
        assert!(BROWSER_REFUSED.starts_with("This month's AI credit is used up") && JOBS_REFUSED.contains("next month"));
        assert!(is_browser_refused(BROWSER_REFUSED));
        assert!(routines_note("fr", month.weekly, Some("vendredi")).contains("reprennent le mois prochain"));
        assert!(routines_note("en", month.weekly, None).starts_with("This month's AI credit is used up"));
        // the week's guichet (`period` « week », the seat agent writes it since 04/12)
        std::fs::write(&path, format!(r#"{{"state": "full", "resumes": {first}, "period": "week"}}"#)).unwrap();
        assert!(read(&path, now).weekly);
        std::fs::write(&path, format!(r#"{{"state": "full", "resumes": {first}, "period": "month"}}"#)).unwrap();
        assert!(!read(&path, now).weekly);
    }

    /// The day is counted in the zone the guichet counts the place's week in: the person's, else the phone's
    /// (seat-agent.py tells the guichet the same), else the server's.
    #[test]
    fn the_place_s_zone_is_the_one_the_guichet_counts_its_week_in() {
        let dir = tempfile::tempdir().unwrap();
        let tokyo: chrono_tz::Tz = "Asia/Tokyo".parse().unwrap();
        std::fs::write(dir.path().join("time.json"), r#"{"time_zone": "Asia/Tokyo", "device": "Europe/Paris"}"#).unwrap();
        assert_eq!(place_zone(dir.path()), tokyo);
        std::fs::write(dir.path().join("time.json"), r#"{"time_zone": "", "device": "Asia/Tokyo"}"#).unwrap();
        assert_eq!(place_zone(dir.path()), tokyo);
        // Monday 04:00 in Tokyo is Sunday 19:00 UTC: Monday for the place, whatever the server's zone
        let (now, resumes) = (1_796_266_800.0, 1_796_583_600.0);
        assert_eq!(comes_back_on(Some(resumes), now, place_zone(dir.path()), "en").as_deref(), Some("Monday"));
        std::fs::remove_file(dir.path().join("time.json")).unwrap();
        assert_eq!(
            place_zone(dir.path()),
            crate::dates::parse_zone(&crate::dates::server_zone()).unwrap_or(chrono_tz::Tz::UTC)
        );
    }
}
