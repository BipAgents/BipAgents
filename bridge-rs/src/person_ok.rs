//! A card « Oui / Non » the bridge asks the person while an agent's call waits (security audit of 17/11), for what
//! must never happen on the agent's word alone (« Envoyer sur ce site ? », a form sent to a site, was one until
//! 09/12/2026: no site needs the person's OK any more, send_check.rs):
//!
//! - **an event deleted from the person's calendar** (audit 1.3, Alex: `calendar_delete` critical, as `mail_trash`):
//!   the phone's calendar or a mailbox's (CalDAV, deleted at once there, no trash).
//!
//! Each card is listed with the approvals (`GET /v1/approvals`, run id `bip-ok-<id>`, choices `once` / `deny`, its
//! kind in `bip_ok.kind`, the plain sentence in `bip_summary`, what it is about in `bip_detail`): the apps draw it as
//! any approval and answer it with `POST /v1/approve` (`once`, `deny`; 1.2, Alex 29/11: no « Toujours » on a card any
//! more, an older app's `always` or `session` is a plain « Oui »; the « Toujours » given before still apply,
//! approval_level.rs). It is placed in the turn's conversation and pushed.
//! The same call asked again while its card waits (a retry, a parallel call: same agent, kind and command) waits on
//! that card: never a second one (Terra Moka, 09/12: one site asked three times).
//! No answer within `[browser] consent_seconds`: nothing done, the agent says it waits. A turn nobody follows (a
//! routine…): the card is held as the night's other approvals (held_approvals.rs) and its « Oui » later lets that very
//! call (its command and what it showed) through once.
//!
//! - **a write in a family agent's Obsidian vault** (obsidian.rs, Alex 20/11): a new note or added text
//!   (`service_write`), or text already there changed (`notes_change`); a person's own agent writes at once since
//!   10/12 (the one rule, approval_level.rs).
//!
//! - **an event added or changed in the person's Google Calendar** (google_calendar.rs, Alex 20/11: never silently):
//!   « Oui » or « Non »; a « Toujours » given before 1.2 (`calendar_write`) still lets that agent's adds and changes
//!   in the primary calendar through (approval_level.rs); its deletions are `calendar_delete` cards, asked each time.
//!
//! - **Outlook** (outlook.rs, Alex 23/11): an event added or changed in its calendar (`calendar_write:outlook`, as
//!   Google Calendar's, its « Toujours » kept apart, and each account's apart: `calendar_write:outlook:<id>`), an event
//!   deleted (`calendar_delete`), mails tidied in its mailbox (`mail_archive`, `mail_move`, `mail_mark_read`,
//!   `mail_trash`) and a contact added or changed (`contacts_write`). 1.1 (Alex 24/11): the tidyings and the contacts
//!   follow the one rule as the IMAP boxes' do — outlook_mail.rs and outlook_contacts.rs look at it BEFORE making
//!   this card (approval_level.rs `at_once`): let through, no card, a line in « Ce que tes agents font tout seuls »;
//!   else (a trash) this card. Once made, a card is still never answered by the bridge (approval_level.rs
//!   `settled_by_level`). A new version of a document in their online documents goes through too since 10/12
//!   (drives_write.rs); another type still asks here.
//!
//! - **the person's own contact details given to a new site** (contact_sites.rs, owner 10/12: « Une carte »):
//!   « Donner tes coordonnées à <site> ? », once per site (`contact_site`).
//!
//! - **an order, a booking or a payment its browser is about to make** (second_look.rs, Alex 26/12): « Commander sur
//!   <site> ? » with the amounts the page shows (`press`), then the press.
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

/// The kinds whose `bip_detail` is a sentence, not code: the apps show it as plain text (`bip_detail_plain`).
pub const PLAIN_DETAIL: &[&str] = &[crate::contact_sites::KIND, crate::second_look::KIND];

/// The run id of a card (the apps show it as any card of the bridge's).
pub const RUN_PREFIX: &str = "bip-ok-";
/// The tools whose call waits for the person's answer on this card (turn_status.rs `HOLDING`). Not `calendar_add` /
/// `calendar_update`: the phone's are queued at once, and the turn's status would take their repeats for the person's
/// wait instead of a loop (runs.rs' brake); a Google Calendar card shows in the conversation all the same.
pub const HOLDS_THE_CALL: &[&str] = &[
    "calendar_delete",
    crate::sandbox::WRITE,
    crate::notebook::tools::RECORD,
    crate::storage_watch::TOOL_NAME,
    "obsidian_create",
    "obsidian_append",
    "obsidian_edit",
    crate::drives_write::TOOL,
    // Outlook's tidying (outlook_mail.rs) waits on its card; an IMAP box's returns at once (its card is mail_tidy.rs')
    "mail_bulk",
    // the person's details to a new site waits on its card (contact_sites.rs, Google review #30)
    crate::contact_sites::TOOL,
];
/// An event deleted from the person's calendar.
pub const CALENDAR_DELETE: &str = "calendar_delete";
/// A new note, or text added to one, in the person's Obsidian vault (obsidian.rs): a write in their own service.
pub const NOTES_WRITE: &str = "service_write";
/// Most of one of the person's notes removed by a change (obsidian.rs, review of fix-cards-rule-1012): a delete, critical.
pub const NOTES_DELETE: &str = "notes_delete";
/// Text already in one of the person's notes changed (obsidian.rs): not critical since 10/12 (a family agent's asks).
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
    /// `CALENDAR_DELETE`, `NOTES_WRITE`, `NOTES_CHANGE`, `CALENDAR_WRITE` or another kind below.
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
    /// The calls waiting on this card (the same call asked again while it waits joins it): gone with the last.
    waiters: usize,
}

static ASKS: LazyLock<Mutex<HashMap<String, Ask>>> = LazyLock::new(Default::default);

fn asks() -> std::sync::MutexGuard<'static, HashMap<String, Ask>> {
    ASKS.lock().unwrap_or_else(|e| e.into_inner())
}

/// The kind of a card's item (`bip_ok.kind`), as approval_level.rs names it; an unknown one: `CALENDAR_DELETE`
/// (critical).
pub fn kind_of(item: &Dict) -> &'static str {
    match item.get("bip_ok").and_then(|o| o.get("kind")).and_then(Value::as_str) {
        Some(CALENDAR_DELETE) => CALENDAR_DELETE,
        Some("files_delete") => "files_delete",
        Some(NOTES_WRITE) => NOTES_WRITE,
        Some(NOTES_CHANGE) => NOTES_CHANGE,
        Some(NOTES_DELETE) => NOTES_DELETE,
        Some(crate::contact_sites::KIND) => crate::contact_sites::KIND,
        Some(crate::second_look::KIND) => crate::second_look::KIND,
        Some(CALENDAR_WRITE) => CALENDAR_WRITE,
        Some(CALENDAR_WRITE_OUTLOOK) => CALENDAR_WRITE,
        // Outlook's mails tidied (outlook_mail.rs `mail_bulk`): the same kinds as the IMAP boxes' cards
        Some("mail_archive") => "mail_archive",
        Some("mail_mark_read") => "mail_mark_read",
        Some("mail_move") => "mail_move",
        Some("mail_trash") => "mail_trash",
        // an Outlook contact added or changed (outlook_contacts.rs)
        Some(CONTACTS_WRITE) => CONTACTS_WRITE,
        // a file saved in the person's online documents (drives_write.rs): a new file or version whose format requires a card
        Some(crate::drives_write::KIND_CREATE) => crate::drives_write::KIND_CREATE,
        Some(crate::drives_write::KIND_REPLACE) => crate::drives_write::KIND_REPLACE,
        _ => CALENDAR_DELETE,
    }
}

pub(crate) fn data_of(card: &Card) -> Dict {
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
            let mut item = item;
            if PLAIN_DETAIL.contains(&a.card.kind) {
                item["bip_detail_plain"] = json!(true); // a sentence, shown as text, never as code (Google review #34)
            }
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
        let mut table = asks();
        let last = table.get_mut(&self.0).is_none_or(|a| {
            a.waiters = a.waiters.saturating_sub(1);
            a.waiters == 0
        });
        if last {
            table.remove(&self.0);
        }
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
    let turn = state.hub.turn_of(&agent.name, card.tool).map(|t| t.run_id);
    if let Some(run) = turn.as_deref().filter(|r| crate::held_approvals::deferred::resumed(r)) {
        return match crate::held_approvals::deferred::take(state, agent, run, card.tool, &data).await {
            Ok(()) => Answer::Once,
            Err(_) => Answer::Deny,
        };
    }
    let origin = crate::held_approvals::origin(&config, agent);
    if origin.is_some() && !turn.as_deref().is_some_and(|r| crate::agent_shares::relative_run(&config, r))
        && crate::held_approvals::book_available(state, agent)
    {
        let sha = crate::held_approvals::args_sha(&data);
        let (c, agent, command) = (state.config.clone(), agent.clone(), card.command.clone());
        let config = config.clone();
        let expected = origin.clone();
        let grant = tokio::task::spawn_blocking(move || {
            let current = c.get();
            if crate::held_approvals::origin(&current, &agent) != expected || current.outbox.db_path != config.outbox.db_path
            {
                return None;
            }
            crate::held_approvals::take_grant(&current, &agent.name, &command, &sha)
        })
        .await
        .ok()
        .flatten();
        if grant.is_some() {
            return Answer::Once;
        }
    }
    let unattended = turn.as_deref().and_then(|run| state.hub.nobody_there_for(&agent.name, run).map(|s| (run, s)));
    if let Some((run, session)) = unattended {
        return hold(state, agent, run, session, data, card.tool, origin).await;
    }
    let (id, notify, new) = open_ask(&config.data_dir(), &agent.name, card.clone());
    let _gone = CardGone(id.clone());
    let _waits = PersonWaits::start(&state.hub, &agent.name, turn.as_deref());
    if new {
        let run = format!("{RUN_PREFIX}{id}");
        crate::card_place::place_for(state, agent, &run, turn.as_deref()).await;
        state.push.notify_bridge_card(&agent.name, &card.summary, "mail_request", &run).await;
    }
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

/// The card for `card` in this bridge (`place`): the one already waiting for the same call (same agent, kind and
/// command: a retry, a parallel call), joined, or a new one. Its id, its bell, and whether it is new.
fn open_ask(place: &str, agent: &str, card: Card) -> (String, Arc<Notify>, bool) {
    let mut table = asks();
    let waiting = table.iter_mut().find(|(_, a)| {
        a.place == place
            && a.agent == agent
            && a.answer.is_none()
            && a.card.kind == card.kind
            && a.card.command == card.command
    });
    if let Some((id, ask)) = waiting {
        ask.waiters += 1;
        return (id.clone(), ask.notify.clone(), false);
    }
    let id = py::uuid4_hex()[..12].to_string();
    let notify = Arc::new(Notify::new());
    table.insert(
        id.clone(),
        Ask {
            place: place.to_string(),
            agent: agent.to_string(),
            card,
            at: py::time_time(),
            answer: None,
            notify: notify.clone(),
            waiters: 1,
        },
    );
    (id, notify, true)
}

/// The card held for a turn nobody follows (held_approvals.rs), placed in that turn's conversation and pushed once.
async fn hold(
    state: &AppState,
    agent: &AgentConfig,
    run: &str,
    session: Option<String>,
    data: Dict,
    tool: &str,
    origin: Option<String>,
) -> Answer {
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
    let Some((card, joined)) =
        crate::held_approvals::defer(state, agent, run, session, data, routine.map(|r| r.id), until, Some(tool), origin).await
    else {
        return Answer::Deny;
    };
    let card_run = format!("{}{}", crate::held_approvals::RUN_PREFIX, card.id);
    crate::card_place::place_for(state, agent, &card_run, Some(run)).await;
    if !joined {
        state.push.notify_bridge_card(&agent.name, &card.summary, "mail_request", &card_run).await;
    }
    tracing::info!(agent = %agent.name, card = %card.id, "card held for the person (nobody follows the turn)");
    Answer::Held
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
        assert_eq!(kind_of(&item("x")), CALENDAR_DELETE);
        assert_eq!(kind_of(&item("site_form")), CALENDAR_DELETE, "no site card since 09/12: an old kind is critical");
    }

    #[test]
    fn a_waiting_card_is_listed_and_answered_once() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("k");
        config.outbox.db_path = dir.path().join("bridge.db").to_string_lossy().into_owned();
        let card = Card {
            kind: CALENDAR_DELETE,
            tool: "calendar_delete",
            command: "calendar_delete e1".into(),
            summary: "Vie veut supprimer « Dentiste »".into(),
            detail: "mardi".into(),
        };
        asks().insert(
            "t1abc".into(),
            Ask {
                place: config.data_dir(),
                agent: "vie".into(),
                card,
                at: 1.0,
                answer: None,
                notify: Arc::new(Notify::new()),
                waiters: 1,
            },
        );
        let mut elsewhere = Config::with_key("k");
        elsewhere.outbox.db_path = dir.path().join("other").join("bridge.db").to_string_lossy().into_owned();
        assert!(pending_items(&elsewhere, None).iter().all(|i| i["request_id"] != "t1abc"), "another bridge's");
        assert_eq!(answer(&elsewhere, "vie", "t1abc", "once", "test"), None);
        let items = pending_items(&config, Some("vie"));
        let item = items.iter().find(|i| i["request_id"] == "t1abc").unwrap();
        assert_eq!(item["run_id"], "bip-ok-t1abc");
        assert_eq!(item["choices"], json!(["once", "deny"]));
        assert!(item.get("bip_always").is_none(), "1.2: never « Toujours » on a card");
        assert_eq!(crate::approval_level::classify_card(item), CALENDAR_DELETE);
        assert!(crate::approval_level::rule_of(CALENDAR_DELETE).critical);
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
            asks().insert(
                id.into(),
                Ask {
                    place: config.data_dir(),
                    agent: "vie".into(),
                    card: card(),
                    at: 1.0,
                    answer: None,
                    notify: Arc::new(Notify::new()),
                    waiters: 1,
                },
            );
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

    /// Terra Moka (09/12): one site asked three times. A card that stays (a calendar deletion, a write in the
    /// person's services…) asked again or in parallel for the same call while it waits is ONE card: the second ask
    /// joins it, both get the person's one answer, and the card goes with the last of them. Another call: its own.
    #[test]
    fn the_same_call_asked_twice_or_in_parallel_is_one_card() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("k");
        config.outbox.db_path = dir.path().join("bridge.db").to_string_lossy().into_owned();
        let place = config.data_dir();
        let card = |command: &str| Card {
            kind: CALENDAR_DELETE,
            tool: "calendar_delete",
            command: command.into(),
            summary: "Vie veut supprimer « Dentiste »".into(),
            detail: String::new(),
        };
        let (first, bell, new) = open_ask(&place, "vie", card("calendar_delete e1"));
        let (second, _, joined_new) = open_ask(&place, "vie", card("calendar_delete e1"));
        let (third, _, _) = open_ask(&place, "vie", card("calendar_delete e1"));
        assert!(new && !joined_new && first == second && second == third);
        let (other, _, other_new) = open_ask(&place, "vie", card("calendar_delete e2"));
        assert!(other_new && other != first, "another event: its own card");
        let (coach, _, _) = open_ask(&place, "coach", card("calendar_delete e1"));
        assert_ne!(coach, first, "another agent's: its own");
        let mine = |i: &Dict| i["command"] == "calendar_delete e1";
        assert_eq!(pending_items(&config, Some("vie")).iter().filter(|i| mine(i)).count(), 1, "one card shown");
        // the person answers once: every waiting call has it; the card stays until the last one is done
        let waiting = bell.notified();
        assert_eq!(answer(&config, "vie", &first, "once", "test"), Some(("once", false)));
        drop(waiting);
        drop(CardGone(first.clone()));
        drop(CardGone(first.clone()));
        assert_eq!(asks().get(&first).and_then(|a| a.answer), Some(Answer::Once), "the third call still reads it");
        drop(CardGone(first.clone()));
        assert!(asks().get(&first).is_none(), "gone with the last");
        // answered, a new ask of the same call is a new card (the « Oui » was for that call)
        let (again, _, again_new) = open_ask(&place, "vie", card("calendar_delete e1"));
        assert!(again_new && again != first);
        for id in [again, other, coach] {
            drop(CardGone(id));
        }
    }
}
