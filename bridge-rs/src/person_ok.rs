//! A card « Oui / Non » the bridge asks the person while an agent's call waits (security audit of 17/11), for what
//! must never happen on the agent's word alone:
//!
//! - **a form sent to a site not allowed yet** (audit 1.2, Alex « Oui, 1re fois par site »): the agent's browser
//!   refuses the first form it would send to a site (browser_mcp.rs `guard`), the agent calls `ask_to_send`
//!   (form_send.rs) and the card asks « Envoyer sur ce site ? » with « Oui » (for ten minutes there) or « Non »; a
//!   site for good is the person's own choice in « Sites autorisés »;
//! - **an event deleted from the person's calendar** (audit 1.3, Alex: `calendar_delete` critical, as `mail_trash`):
//!   the phone's calendar or a mailbox's (CalDAV, deleted at once there, no trash).
//!
//! Each card is listed with the approvals (`GET /v1/approvals`, run id `bip-ok-<id>`, choices `once` / `deny`, its
//! kind in `bip_ok.kind`, the plain sentence in `bip_summary`, what it is about in `bip_detail`): the apps draw it as
//! any approval and answer it with `POST /v1/approve` (`once`, `deny`; 1.2, Alex 29/11: no « Toujours » on a card any
//! more, an older app's `always` or `session` is a plain « Oui »; the « Toujours » given before still apply,
//! approval_level.rs). It is placed in the turn's conversation and pushed.
//! No answer within `[browser] consent_seconds`: nothing done, the agent says it waits. A turn nobody follows (a
//! routine…): the card is held as the night's other approvals (held_approvals.rs) and its « Oui » later lets that very
//! call (its command and what it showed) through once.
//!
//! - **a write in the person's Obsidian vault** (obsidian.rs, Alex 20/11): a new note or added text (kind
//!   `service_write`, as a write in their other services: their level or a « Toujours » may let it through, checked
//!   by obsidian.rs before asking), or text already there changed (`notes_change`, critical).
//!
//! - **an event added or changed in the person's Google Calendar** (google_calendar.rs, Alex 20/11: never silently):
//!   « Oui » or « Non »; a « Toujours » given before 1.2 (`calendar_write`) still lets that agent's adds and changes
//!   in the primary calendar through (approval_level.rs); its deletions are `calendar_delete` cards, asked each time.
//!
//! - **Outlook** (outlook.rs, Alex 23/11): an event added or changed in its calendar (`calendar_write:outlook`, as
//!   Google Calendar's, its « Toujours » kept apart, and each account's apart: `calendar_write:outlook:<id>`), an event
//!   deleted (`calendar_delete`), mails tidied in its mailbox (`mail_archive`, `mail_move`, `mail_mark_read`,
//!   `mail_trash`) and a contact added or changed (`contacts_write`). 1.1 (Alex 24/11): the tidyings and the contacts
//!   follow the approval level as the IMAP boxes' do — outlook_mail.rs and outlook_contacts.rs look at it BEFORE making
//!   this card (approval_level.rs `at_once`): let through, no card, a line in « Validé pour toi »; else this card, with
//!   « Toujours autoriser » for its kind when it isn't critical. Once made, a card is still never answered by the
//!   level (approval_level.rs `settled_by_level`).
//!
//! The other kinds are critical (approval_level.rs: always asked, whatever the level). Not a Python module.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::Notify;

use crate::app::AppState;
use crate::config::{AgentConfig, Config};
use crate::{py, Dict};

/// The run id of a card (the apps show it as any card of the bridge's).
pub const RUN_PREFIX: &str = "bip-ok-";
/// The tools whose call waits for the person's answer on this card (turn_status.rs `HOLDING`). Not `calendar_add` /
/// `calendar_update`: the phone's are queued at once, and the turn's status would take their repeats for the person's
/// wait instead of a loop (runs.rs' brake); a Google Calendar card shows in the conversation all the same.
pub const HOLDS_THE_CALL: &[&str] = &[
    crate::form_send::TOOL,
    "calendar_delete",
    "obsidian_create",
    "obsidian_append",
    "obsidian_edit",
    crate::drives_write::TOOL,
    // Outlook's tidying (outlook_mail.rs) waits on its card; an IMAP box's returns at once (its card is mail_tidy.rs')
    "mail_bulk",
];
/// A form sent to a site not allowed yet for this agent.
pub const SITE_FORM: &str = "site_form";
/// An event deleted from the person's calendar.
pub const CALENDAR_DELETE: &str = "calendar_delete";
/// A new note, or text added to one, in the person's Obsidian vault (obsidian.rs): a write in their own service.
pub const NOTES_WRITE: &str = "service_write";
/// Text already in one of the person's notes changed (obsidian.rs): critical.
pub const NOTES_CHANGE: &str = "notes_change";
/// An event added to or changed in the person's Google Calendar (google_calendar.rs).
pub const CALENDAR_WRITE: &str = "calendar_write";
/// The same in their Outlook calendar (outlook_calendar.rs): a `calendar_write` (critical) whose « Toujours » is kept
/// under its own key (approval_level.rs): one given for Google Calendar never lets Outlook's through, nor the reverse.
pub const CALENDAR_WRITE_OUTLOOK: &str = "calendar_write:outlook";
/// A contact added to or changed in the person's Outlook contacts (outlook_contacts.rs, 1.1): not critical, by the
/// approval level as a write in their own service, its « Toujours » under its kind.
pub const CONTACTS_WRITE: &str = "contacts_write";

/// What the card shows and what it is for.
#[derive(Debug, Clone)]
pub struct Card {
    /// `SITE_FORM`, `CALENDAR_DELETE`, `NOTES_WRITE`, `NOTES_CHANGE` or `CALENDAR_WRITE`.
    pub kind: &'static str,
    /// The tool whose call waits (its turn found by it).
    pub tool: &'static str,
    /// What a held « Oui » grants exactly (held_approvals.rs `take_grant`).
    pub command: String,
    pub summary: String,
    pub detail: String,
}

/// The person's answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Once,
    Deny,
    /// Nobody answered in time.
    NoAnswer,
    /// Nobody follows this turn: the card waits for the person (held_approvals.rs).
    Held,
}

struct Ask {
    /// The bridge whose card it is (its data folder: one per process, but tests run several in one).
    place: String,
    agent: String,
    card: Card,
    at: f64,
    answer: Option<Answer>,
    notify: Arc<Notify>,
}

static ASKS: LazyLock<Mutex<HashMap<String, Ask>>> = LazyLock::new(Default::default);

fn asks() -> std::sync::MutexGuard<'static, HashMap<String, Ask>> {
    ASKS.lock().unwrap_or_else(|e| e.into_inner())
}

/// The kind of a card's item (`bip_ok.kind`), as approval_level.rs names it; an unknown one: `SITE_FORM` (critical).
pub fn kind_of(item: &Dict) -> &'static str {
    match item.get("bip_ok").and_then(|o| o.get("kind")).and_then(Value::as_str) {
        Some(CALENDAR_DELETE) => CALENDAR_DELETE,
        Some(NOTES_WRITE) => NOTES_WRITE,
        Some(NOTES_CHANGE) => NOTES_CHANGE,
        Some(CALENDAR_WRITE) => CALENDAR_WRITE,
        Some(CALENDAR_WRITE_OUTLOOK) => CALENDAR_WRITE,
        // Outlook's mails tidied (outlook_mail.rs `mail_bulk`): the same kinds as the IMAP boxes' cards
        Some("mail_archive") => "mail_archive",
        Some("mail_mark_read") => "mail_mark_read",
        Some("mail_move") => "mail_move",
        Some("mail_trash") => "mail_trash",
        // an Outlook contact added or changed (outlook_contacts.rs)
        Some(CONTACTS_WRITE) => CONTACTS_WRITE,
        // a file saved in the person's online documents (drives_write.rs): a new one, or a new version (critical)
        Some(crate::drives_write::KIND_CREATE) => crate::drives_write::KIND_CREATE,
        Some(crate::drives_write::KIND_REPLACE) => crate::drives_write::KIND_REPLACE,
        _ => SITE_FORM,
    }
}

fn data_of(card: &Card) -> Dict {
    json!({"command": card.command, "description": card.summary, "bip_summary": card.summary,
           "bip_detail": card.detail, "bip_kind": card.kind})
    .as_object()
    .cloned()
    .unwrap_or_default()
}

/// The cards waiting, in Hermes' approvals' shape (`GET /v1/approvals`), oldest first.
pub fn pending_items(config: &Config, agent: Option<&str>) -> Vec<Dict> {
    let place = config.data_dir();
    let table = asks();
    let mut items: Vec<(f64, Dict)> = table
        .iter()
        .filter(|(_, a)| a.place == place && a.answer.is_none() && agent.is_none_or(|n| n == a.agent))
        .filter_map(|(id, a)| {
            let item = json!({
                "agent": a.agent, "run_id": format!("{RUN_PREFIX}{id}"), "request_id": id,
                "command": a.card.command, "description": a.card.summary, "bip_summary": a.card.summary,
                "bip_detail": a.card.detail, "choices": ["once", "deny"], "created_at": a.at, "session_id": null,
                "bip_ok": {"kind": a.card.kind},
            });
            // (1.2, Alex 29/11: « Toujours autoriser » no longer offered on a card; those given before still apply)
            item.as_object().cloned().map(|d| (a.at, d))
        })
        .collect();
    items.sort_by(|a, b| a.0.total_cmp(&b.0));
    items.into_iter().map(|(_, d)| d).collect()
}

/// The answer a choice word means here (the card's choices are `once` and `deny`): a yes is « Oui » (an older app's
/// `session` or `always` too), anything else a no.
fn answer_of(choice: &str) -> Answer {
    let word = choice.trim().to_lowercase();
    if crate::card_place::allowed(&word) {
        Answer::Once
    } else {
        Answer::Deny
    }
}

/// A card answered (`POST /v1/approve`): the choice it was taken as (and false: a card does nothing itself, its call
/// does), None when no such card waits.
pub fn answer(config: &Config, agent: &str, id: &str, choice: &str, via: &str) -> Option<(&'static str, bool)> {
    let (card, taken) = {
        let mut table = asks();
        let place = config.data_dir();
        let ask = table.get_mut(id).filter(|a| a.place == place && a.agent == agent && a.answer.is_none())?;
        // never « Toujours » any more (1.2): an older app's `always` is a plain « Oui »
        let taken = answer_of(choice);
        ask.answer = Some(taken);
        ask.notify.notify_waiters();
        (ask.card.clone(), taken)
    };
    let word = if taken == Answer::Once { "once" } else { "deny" };
    let done = false;
    let fields = json!({
        "session_id": null, "run_id": format!("{RUN_PREFIX}{id}"), "request_id": id, "command": card.command,
        "description": card.summary, "topic": card.kind, "choice": word, "via": via,
    });
    if let Some(map) = fields.as_object() {
        if let Err(exc) = crate::approvals_log::record(config, agent, map) {
            tracing::warn!(agent, error = %exc, "card decision not kept");
        }
    }
    tracing::info!(agent, kind = card.kind, choice = word, done, "person's card answered");
    Some((word, done))
}

/// Takes the card away when the call ends, whatever way.
struct CardGone(String);

impl Drop for CardGone {
    fn drop(&mut self) {
        asks().remove(&self.0);
    }
}

/// The turn `run` waits for the person's answer to a card while this lives: not its work for the long-work safety net
/// (runs.rs `person_waits`).
struct PersonWaits(Arc<crate::runs::RunHub>, String, Option<String>);

impl PersonWaits {
    fn start(hub: &Arc<crate::runs::RunHub>, agent: &str, run: Option<&str>) -> PersonWaits {
        if let Some(run) = run {
            hub.person_waits(agent, run, true);
        }
        PersonWaits(hub.clone(), agent.to_string(), run.map(str::to_string))
    }
}

impl Drop for PersonWaits {
    fn drop(&mut self) {
        if let Some(run) = &self.2 {
            self.0.person_waits(&self.1, run, false);
        }
    }
}

/// The person's answer to `card`, for `agent`'s call (see the module's comment).
pub async fn ask(state: &AppState, agent: &AgentConfig, card: Card) -> Answer {
    let config = state.config();
    let data = data_of(&card);
    let sha = crate::held_approvals::args_sha(&data);
    let granted = {
        let (c, name, command) = (config.clone(), agent.name.clone(), card.command.clone());
        tokio::task::spawn_blocking(move || crate::held_approvals::take_grant(&c, &name, &command, &sha))
            .await
            .ok()
            .flatten()
    };
    if granted.is_some() {
        return Answer::Once; // the « Oui » the person gave to the card held for this very call
    }
    let turn = state.hub.turn_of(&agent.name, card.tool).map(|t| t.run_id);
    let unattended = turn.as_deref().and_then(|run| state.hub.nobody_there_for(&agent.name, run).map(|s| (run, s)));
    if let Some((run, session)) = unattended {
        hold(state, agent, run, session, data).await;
        return Answer::Held;
    }
    let id = py::uuid4_hex()[..12].to_string();
    let notify = Arc::new(Notify::new());
    let line = card.summary.clone();
    asks().insert(
        id.clone(),
        Ask { place: config.data_dir(), agent: agent.name.clone(), card, at: py::time_time(), answer: None,
              notify: notify.clone() },
    );
    let _gone = CardGone(id.clone());
    let _waits = PersonWaits::start(&state.hub, &agent.name, turn.as_deref());
    let run = format!("{RUN_PREFIX}{id}");
    crate::card_place::place_for(state, agent, &run, turn.as_deref()).await;
    state.push.notify_bridge_card(&agent.name, &line, "mail_request", &run).await;
    let wait = Duration::from_secs(u64::from(config.browser.consent_seconds.max(1)));
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        let wake = notify.notified();
        let answered = asks().get(&id).map(|a| a.answer);
        match answered {
            Some(Some(answer)) => return answer,
            Some(None) => {}
            None => return Answer::Deny,
        }
        if tokio::time::timeout_at(deadline, wake).await.is_err() {
            return Answer::NoAnswer;
        }
    }
}

/// The card held for a turn nobody follows (held_approvals.rs), placed in that turn's conversation and pushed once.
async fn hold(state: &AppState, agent: &AgentConfig, run: &str, session: Option<String>, data: Dict) {
    let config = state.config();
    let routine = match session.as_deref() {
        Some(s) => crate::routines::of_session(state, agent, s).await,
        None => None,
    };
    let now = py::time_time();
    let until = routine
        .as_ref()
        .and_then(|r| r.next_run)
        .filter(|next| *next > now)
        .map_or(now + crate::held_approvals::KEEP_SECONDS, |next| next.min(now + crate::held_approvals::KEEP_SECONDS));
    let (c, name, r, s, rid) = (config, agent.name.clone(), run.to_string(), session, routine.map(|r| r.id));
    let Ok((card, joined)) = tokio::task::spawn_blocking(move || {
        crate::held_approvals::hold(&c, &name, &r, s.as_deref(), &data, rid.as_deref(), until)
    })
    .await
    else {
        return;
    };
    let card_run = format!("{}{}", crate::held_approvals::RUN_PREFIX, card.id);
    crate::card_place::place_for(state, agent, &card_run, Some(run)).await;
    if !joined {
        state.push.notify_bridge_card(&agent.name, &card.summary, "mail_request", &card_run).await;
    }
    tracing::info!(agent = %agent.name, card = %card.id, "card held for the person (nobody follows the turn)");
}

/// One of four sentences by language (« fr », « de », « es », else English).
pub fn pick<'a>(lang: &str, fr: &'a str, en: &'a str, de: &'a str, es: &'a str) -> &'a str {
    match lang.split(['-', '_']).next().unwrap_or("") {
        "fr" => fr,
        "de" => de,
        "es" => es,
        _ => en,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 1.2 (Alex 29/11): never « Toujours » on a card, an older app's `always` or `session` is a plain « Oui ».
    #[test]
    fn a_yes_is_once_whatever_word_says_it_and_anything_else_is_a_no() {
        assert_eq!(answer_of("always"), Answer::Once);
        assert_eq!(answer_of("session"), Answer::Once);
        assert_eq!(answer_of("once"), Answer::Once);
        assert_eq!(answer_of("deny"), Answer::Deny);
        assert_eq!(answer_of("whatever"), Answer::Deny);
        let item = |kind: &str| json!({"bip_ok": {"kind": kind}}).as_object().cloned().unwrap();
        assert_eq!(kind_of(&item("calendar_delete")), CALENDAR_DELETE);
        assert_eq!(kind_of(&item("x")), SITE_FORM);
    }

    #[test]
    fn a_waiting_card_is_listed_and_answered_once() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("k");
        config.outbox.db_path = dir.path().join("bridge.db").to_string_lossy().into_owned();
        let card = Card { kind: SITE_FORM, tool: crate::form_send::TOOL, command: "ask_to_send shop.example".into(),
                          summary: "Envoyer sur ce site ? Vie veut envoyer un formulaire à shop.example".into(),
                          detail: "message".into() };
        asks().insert("t1abc".into(), Ask { place: config.data_dir(), agent: "vie".into(), card, at: 1.0,
                                            answer: None, notify: Arc::new(Notify::new()) });
        let mut elsewhere = Config::with_key("k");
        elsewhere.outbox.db_path = dir.path().join("other").join("bridge.db").to_string_lossy().into_owned();
        assert!(pending_items(&elsewhere, None).iter().all(|i| i["request_id"] != "t1abc"), "another bridge's");
        assert_eq!(answer(&elsewhere, "vie", "t1abc", "once", "test"), None);
        let items = pending_items(&config, Some("vie"));
        let item = items.iter().find(|i| i["request_id"] == "t1abc").unwrap();
        assert_eq!(item["run_id"], "bip-ok-t1abc");
        assert_eq!(item["choices"], json!(["once", "deny"]));
        assert!(item.get("bip_always").is_none(), "1.2: never « Toujours » on a card");
        assert_eq!(crate::approval_level::classify_card(item), SITE_FORM);
        assert!(crate::approval_level::rule_of(SITE_FORM).critical);
        assert!(pending_items(&config, Some("coach")).iter().all(|i| i["request_id"] != "t1abc"));
        assert_eq!(answer(&config, "coach", "t1abc", "always", "test"), None, "another agent's card");
        assert_eq!(answer(&config, "vie", "t1abc", "always", "test"), Some(("once", false)), "an older app's: a plain « Oui »");
        assert_eq!(answer(&config, "vie", "t1abc", "once", "test"), None, "answered once");
        asks().remove("t1abc");
    }

    /// Google Calendar's adds and changes: no « Oui, pour cette conversation » (Alex 23/11), and since 1.2 no
    /// « Toujours autoriser » either (Alex 29/11): an older app's « always » or « session » is a plain « Oui ».
    #[test]
    fn a_calendar_card_offers_neither_toujours_nor_for_this_conversation() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("k");
        config.outbox.db_path = dir.path().join("bridge.db").to_string_lossy().into_owned();
        let card = || Card { kind: CALENDAR_WRITE, tool: "calendar_add", command: "calendar_add x".into(),
                             summary: "Vie veut ajouter un événement".into(), detail: String::new() };
        for id in ["w1", "w2", "w3"] {
            asks().insert(id.into(), Ask { place: config.data_dir(), agent: "vie".into(), card: card(), at: 1.0,
                                           answer: None, notify: Arc::new(Notify::new()) });
        }
        let items = pending_items(&config, Some("vie"));
        let of = |id: &str| items.iter().find(|i| i["request_id"] == id).unwrap().clone();
        for id in ["w1", "w2", "w3"] {
            assert_eq!(of(id)["choices"], json!(["once", "deny"]), "{id}");
            assert_eq!(crate::approval_level::classify_card(&of(id)), CALENDAR_WRITE);
        }
        // 1.2 (Alex 29/11): no « Toujours » on any card any more, the calendar's neither
        for id in ["w1", "w2"] {
            assert!(of(id).get("bip_always").is_none() && of(id).get("bip_always_kind").is_none(), "{id}");
            let shown = crate::approval_level::with_always(&config, of(id));
            assert!(shown.get("bip_always").is_none() && shown.get("bip_always_kind").is_none(), "{shown:?}");
        }
        assert_eq!(answer(&config, "vie", "w1", "always", "test"), Some(("once", false)), "an older app's: a plain « Oui »");
        assert_eq!(answer(&config, "vie", "w2", "always", "test"), Some(("once", false)), "the same");
        assert_eq!(answer(&config, "vie", "w3", "session", "test"), Some(("once", false)), "an older app's word");
        for id in ["w1", "w2", "w3"] {
            asks().remove(id);
        }
    }
}
