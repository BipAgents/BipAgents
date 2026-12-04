//! The plan's AI credit as the guichet tells this place (a server of the offer). Decided by Alex on 2026-10-26: no
//! wall when the credit is used. Since 02/12 the credit is the week's (1,20 € per person, back every Monday 04:00 in
//! the place's time): `resumes` is that Monday (the 1st of next month from an older guichet).
//!
//!     ~/.local/state/bipagents/credit.json     {"state": "ok" | "low" | "full" | "stopped", "resumes": <Unix s>}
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

/// The agent's browser tools while the credit is used.
pub const BROWSER_REFUSED: &str = "The AI credit is used up: the browser is paused until it comes back on Monday or \
until credit is added in the app (conversations go on).\nTell your person simply, in their language: « The AI credit \
is used up, so I can't open web pages for now; it comes back on Monday, or as soon as you add credit in the app. »";
/// A background task asked while the credit is used.
pub const JOBS_REFUSED: &str = "the AI credit is used up: background tasks start again on Monday or as soon as credit is \
added in the app";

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
    /// when the credit comes back (Unix seconds): Monday 04:00 in the place's time, or an older guichet's 1st
    pub resumes: Option<f64>,
}

impl Credit {
    pub const OK: Credit = Credit { state: State::Ok, resumes: None };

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
    Credit { state, resumes }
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


/// The note an agent's Boîte gets the first time its routines pause, in its language; `day`: the day its credit comes
/// back ([`comes_back_on`]: « lundi » since the credit is the week's, 02/12), else « at the next top-up ».
/// TODO-TEXT(weekly-credit): the new wording waits for Alex's OK (it said « next month » before).
pub fn routines_note(lang: &str, day: Option<&str>) -> String {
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
            let day = comes_back_on(credit.resumes, crate::py::time_time(), crate::routines::zone(&config), &lang);
            let text = routines_note(&lang, day.as_deref());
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
        assert!(routines_note("fr", None).contains("routines sont en pause"));
        assert!(routines_note("nl", None).contains("pauze"));
        assert!(routines_note("xx", None).starts_with("Le crédit"));
    }

    /// The credit comes back every Monday since 02/12 (1,20 € per person and week): the note names the day its credit
    /// comes back (within the week ahead, in the place's zone), never « next month ».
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
        let note = routines_note("fr", Some("lundi"));
        assert!(note.contains("reprennent lundi"), "{note}");
        for lang in ["fr", "en", "de", "es", "nl"] {
            for day in [None, Some("x")] {
                let note = routines_note(lang, day).to_lowercase();
                for month in ["mois", "month", "monat", "mes ", "maand"] {
                    assert!(!note.contains(month), "{lang}: {note}");
                }
            }
        }
        // what the agent is told when its browser or a task is refused
        for text in [BROWSER_REFUSED, JOBS_REFUSED] {
            assert!(!text.to_lowercase().contains("month"), "{text}");
            assert!(text.contains("Monday"), "{text}");
        }
    }
}
