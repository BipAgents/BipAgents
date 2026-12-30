//! The Carnet's nightly pass (« rangement »), cheap by design: the agents file facts as they talk (the rule in their
//! personality); once a night (or a week, or never: the person's setting) the bridge looks for what they missed.
//!
//! 1. A free pre-filter, no model call: only what was said since the last pass (each agent's conversations are read up
//!    to a time, `tidy.read` of state.json; a summary made meanwhile hides nothing), only the turns where the agent did
//!    not write to the Carnet itself, only those that look like they hold durable facts (a date, a name, a project, a
//!    family word, an appointment…). Nothing left and nothing « À ranger »: no model call at all.
//! 2. Otherwise one call to a small, cheap model (`[notebook] model`, through the agents' own model provider unless
//!    `[notebook] base_url` says otherwise), with the pages' names and those turns, which answers with what to file
//!    (`note`, `task`, `merge` lines); the bridge applies them like an agent's writes, attributed to the agent whose
//!    conversation it was. What it sends is capped (`max_input_chars`), the oldest first: what does not fit waits for the
//!    next night. Nothing is dropped unseen: an answer cut short is asked again on half as much, an empty one again
//!    `TRIES` times at most, and a line leaves « À ranger » only once the answer filed it or set it aside.
//! 3. A hard monthly cap per install (`[notebook] monthly_cap`, 0.10 € by default): a run that could pass it is cut down
//!    or skipped; once reached, the pass waits for the next month (the agents keep filing as they talk). Every run logs
//!    its tokens and its estimated cost (`notebook pass` in the log, and `GET /v1/notebook/runs`).
//! 4. The Carnet's categories (plan « Le sommaire », S2, categories_pass.rs): the pages' headers given their categories
//!    without a model (the whole Carnet once per version of the table), then the pages no word placed, 20 a night at
//!    most (up to 200, the words' narrow ones too, once after a new version), to the same small model under the same
//!    cap.

use std::sync::LazyLock;
use std::time::Duration;

use chrono::{Datelike, Local, Timelike};
use regex::Regex;
use serde_json::{json, Value};

use super::{Part, Who};
use crate::app::AppState;
use crate::config::{AgentConfig, Config};
use crate::hermes::HermesClient;
use crate::tools_knowledge as tk;
use crate::{py, Dict};

/// Runs kept in the state (for the app and the owner's measures).
pub const RUNS_KEPT: usize = 60;
/// One turn's text sent at most.
pub const TURN_CHARS: usize = 700;
/// What the model may answer.
pub const MAX_OUTPUT_TOKENS: i64 = 2500;
/// Nights the same passages are sent again to a model that answers nothing, and a line of « À ranger » it says nothing
/// about, at most.
const TRIES: i64 = 3;
/// A turn begun this recently and not answered yet is left for the next pass, with its answer.
const UNDER_WAY: f64 = 3600.0;
/// Before a message's own time, by less than two messages ever are apart.
const JUST_BEFORE: f64 = 0.001;
/// How often the scheduler looks at the clock.
pub const TICK: Duration = Duration::from_secs(600);

pub const INSTRUCTIONS: &str = "You tidy a person's notebook, shared by their AI agents. You get \
the names of its pages, then excerpts of today's conversations between the person and their agents that the agents \
did not file, and maybe lines « to sort » copied from the agents' memories. File only durable facts worth finding \
again: about a person (birthday, family, preferences, what was agreed), a subject or project (decisions, status, next \
steps), an area of life. A fact is not a task: a birthday or someone else's deadline is a dated fact on its page. \
Add a task only when the person asked for it (« remind me… », « I have to… »: origin asked) or stated their own \
commitment with a deadline (origin own); never invent one. Skip small talk, one-off questions, passwords and codes, and \
anything the person asked not to keep. Each turn says the day it was said: \
tomorrow or Saturday count from that day, never from today; write the date itself, and add no task whose day is \
past. Use an existing page's exact name when the fact is about it. Write each fact \
short (one fact an item), in the language of their message. Never file health facts. Each turn and line is tagged with its \
agent and the agent's group (professional, personal, family… or work): a Pro or work agent's facts go on the project's \
subject page or their work area, never on a family page (the family's, the wider family's, the self page's family). \
Every page has fixed sections, named by \
id: person: who (how they relate, how they met, contact details), dates, family, work, tastes (likes, dislikes, food \
allergies), gifts, agreed (promises, loans, appointments), exchanges (short dated lines), remember; subject: status, \
decisions, next, people, budget, documents, history; area: matters, habits, contacts, ongoing; self (the person \
themself, kind self, one page only): about, family, work, habits, goals, agents (how their agents should \
behave with them); trip (a journey: kind trip): dates, itinerary (one numbered line a day), transport (flights and \
trains: times, booking numbers), lodging, documents, packing, budget, onsite (contacts, addresses); other only when \
nothing fits. You may also get lines filed under « other »: move each to its section when one clearly fits. A subject \
that is clearly a trip (dates, bookings, a destination) becomes one with a « trip » line. Answer \
with JSON lines only, one per line, nothing else:
{\"op\": \"note\", \"agent\": \"<the agent id of its tag>\", \"kind\": \"person|subject|area|self|trip\", \"page\": \"<name>\", \"section\": \"<section id>\", \"facts\": [\"...\"], \"summary\": \"<2-3 short lines, optional>\"}
{\"op\": \"refile\", \"page\": \"<name>\", \"fact\": \"<the line, exactly>\", \"section\": \"<section id>\"}
{\"op\": \"task\", \"agent\": \"<agent id>\", \"origin\": \"asked|own\", \"title\": \"...\", \"due\": \"YYYY-MM-DD\", \"page\": \"<name, optional>\"}
{\"op\": \"merge\", \"from\": \"<page name>\", \"into\": \"<page name>\"}   (two pages about the same person or subject)
{\"op\": \"trip\", \"page\": \"<subject name>\"}   (a subject that is clearly a trip)
{\"op\": \"skip\", \"lines\": [<numbers>]}   (lines « to sort » not worth filing)
{\"op\": \"end\"}   (always your last line, alone when nothing is worth filing)
The lines « to sort » are numbered: a note or a task made from some of them also gives \"lines\": [<their numbers>].";

static DURABLE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)\b\d{1,2}[/.-]\d{1,2}\b|\b\d{4}-\d{2}-\d{2}\b|\b\d{1,2}(?:er)?\s+(?:janv|févr|fevr|mars|avr|mai|juin|juil|août|aout|sept|oct|nov|déc|dec|jan|feb|mar|apr|may|jun|jul|aug|sep|ene|abr|ago|dic|märz|okt|dez)",
        r"|\b(?:anniversaire|birthday|geburtstag|cumpleaños|rendez-vous|rdv|appointment|termin|cita|réunion|meeting|reunión|projet|project|projekt|proyecto|devis|quote|contrat|contract|vertrag|contrato|décid|decid|beschlossen|deadline|échéance|avant le|before|bis zum|antes del|demain|tomorrow|morgen|mañana|lundi|mardi|mercredi|jeudi|vendredi|samedi|dimanche|monday|tuesday|wednesday|thursday|friday|saturday|sunday)",
        r"|\b(?:femme|mari|fils|fille|frère|soeur|sœur|mère|père|maman|papa|wife|husband|son|daughter|brother|sister|mother|father|frau|mann|sohn|tochter|bruder|schwester|esposa|esposo|hijo|hija|hermano|hermana|madre|padre)\b",
        r"|\b(?:allergi|préf[eè]re|aime|déteste|prefer|likes|loves|hates|mag|liebt|prefiere|le gusta|odia|n'oublie|remember|vergiss|recuerda|toujours|always|jamais|never|adresse|address|déménag|moving|umzug|mudanza)"
    ))
    .expect("valid regex")
});
/// A capitalised word that does not start a sentence: a name.
static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[a-zà-ÿ,;:]\s+\p{Lu}\p{Ll}{2,}").expect("valid regex"));

/// Whether the person's words look like they hold a durable fact (the free pre-filter).
pub fn looks_durable(text: &str) -> bool {
    tk::chars(text) >= 15 && (DURABLE.is_match(text) || NAME.is_match(text))
}

/// A message's text (its parts joined): offer_ideas.rs too.
pub(crate) fn content(message: &Dict) -> String {
    match message.get("content") {
        Some(Value::Array(parts)) => {
            parts.iter().filter_map(|p| p.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join(" ")
        }
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    }
}

fn wrote_notebook(message: &Dict) -> bool {
    match message.get("tool_calls") {
        Some(Value::Array(calls)) => calls.iter().any(|c| {
            let name = c
                .get("function")
                .and_then(|f| f.get("name"))
                .or_else(|| c.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("");
            // (a tool the engine found by its search is called through `tool_call`, named in its arguments)
            let inner = if name == "tool_call" { c.to_string() } else { String::new() };
            [name, &inner].iter().any(|n| n.contains("notebook_write") || n.contains("notebook_task"))
        }),
        _ => false,
    }
}

/// A turn: what the person said and what the agent answered; `covered` when the agent wrote to the Carnet in it.
#[derive(Debug, Clone, PartialEq)]
pub struct Turn {
    pub person: String,
    pub reply: String,
    pub covered: bool,
    /// When the person said it (Unix seconds; 0: the row does not say).
    pub at: f64,
}

/// The turns of `messages` (oldest first). A row Hermes wrote itself (its nudge after an empty reply, a compaction's
/// rows: hermes_rows.rs) is no turn of the person's: the agent's words after it stay in the turn it went on with, and
/// its « (empty) » placeholder is no reply. The person's words are theirs alone (threads/timeline.rs `person_text`): the
/// time note each message opens on holds a date, and made every « merci » look like a durable fact.
pub fn turns(messages: &[Dict]) -> Vec<Turn> {
    let mut out: Vec<Turn> = Vec::new();
    for message in messages {
        let role = message.get("role").and_then(Value::as_str).unwrap_or("");
        let kind = message.get("display_kind").and_then(Value::as_str);
        if kind == Some("hidden") {
            continue;
        }
        match role {
            "user" => {
                let raw = content(message);
                // a sub-agent's report, a routine's prompt, a turn the bridge started: no words of the person's, and
                // what the agent says of it next is not the reply of their turn before
                let person = if crate::hermes_rows::wrote_row(&raw) {
                    continue;
                } else if crate::hermes_rows::report_row(&raw, kind).is_some() || crate::offer_ideas::scheduled(&raw, kind) {
                    String::new()
                } else {
                    // without the app's note that it answered at once (instant_reply.rs)
                    match crate::threads::timeline::person_text(&crate::instant_reply::without_note(&raw)) {
                        // (another agent's message, a new one's brief from Bip: not the person's either)
                        Some(words) if crate::threads::timeline::peer_of(&words).is_some() => String::new(),
                        Some(words) => tk::squeeze(&words),
                        // the bridge's own words added during the answer: the turn goes on
                        None if raw.contains(crate::threads::timeline::STEER_OPEN) => continue,
                        None => String::new(),
                    }
                };
                let at = message.get("timestamp").and_then(Value::as_f64).unwrap_or(0.0);
                out.push(Turn { person, reply: String::new(), covered: false, at });
            }
            "assistant" => {
                if let Some(turn) = out.last_mut() {
                    if wrote_notebook(message) {
                        turn.covered = true;
                    }
                    let text = tk::squeeze(&crate::spoken::strip(&content(message))); // its words (spoken.rs)
                    if !crate::hermes_rows::empty_reply(&text) {
                        turn.reply = text;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// The turns kept by the pre-filter.
pub fn keep(turns: Vec<Turn>) -> Vec<Turn> {
    turns.into_iter().filter(|t| !t.covered && looks_durable(&t.person)).collect()
}

// -- state ---------------------------------------------------------------------------------------------------------

fn tidy_state(state: &Dict) -> Dict {
    match state.get("tidy") {
        Some(Value::Object(m)) => m.clone(),
        _ => Dict::new(),
    }
}

/// `state` with this month's spending `spend`.
pub(crate) fn set_spending(state: &mut Dict, spend: Dict) {
    let mut tidy = tidy_state(state);
    tidy.insert("spend".into(), Value::Object(spend));
    state.insert("tidy".into(), Value::Object(tidy));
}

fn month() -> String {
    Local::now().format("%Y-%m").to_string()
}

/// This month's spending (`eur`, tokens), reset each month.
pub fn spending(config: &Config) -> Dict {
    spending_in(&super::read_state(config))
}

/// This month's spending as `state` holds it.
pub(crate) fn spending_in(state: &Dict) -> Dict {
    let tidy = tidy_state(state);
    match tidy.get("spend") {
        Some(Value::Object(m)) if m.get("month").and_then(Value::as_str) == Some(month().as_str()) => m.clone(),
        _ => {
            let mut m = Dict::new();
            m.insert("month".into(), json!(month()));
            m.insert("eur".into(), json!(0.0));
            m.insert("tokens_in".into(), json!(0));
            m.insert("tokens_out".into(), json!(0));
            m.insert("model_calls".into(), json!(0));
            m
        }
    }
}

/// Whether the pass is due now: its setting, the hour, once a day (or a week), and the cap not reached.
pub fn due(config: &Config, now: chrono::DateTime<Local>) -> bool {
    let every = super::nightly(config);
    if every == "never" || !super::root(config).exists() && config.agents.is_empty() {
        return false;
    }
    if now.hour() < config.notebook.hour {
        return false;
    }
    let last = tk::str_or_empty(tidy_state(&super::read_state(config)).get("last_day"));
    let today = now.format("%Y-%m-%d").to_string();
    if last == today {
        return false;
    }
    if every == "weekly" {
        if let Ok(day) = chrono::NaiveDate::parse_from_str(&last, "%Y-%m-%d") {
            if (now.date_naive() - day).num_days() < 7 {
                return false;
            }
        }
    }
    let _ = now.weekday();
    true
}

// -- the model -----------------------------------------------------------------------------------------------------

/// The model the pass calls: (base url, model, key). `[notebook] base_url` and `key`, else the first agent's own
/// provider and key (mail_scan::model_of) with `[notebook] model` (or the agent's model when that is empty).
pub fn model(config: &Config) -> Option<(String, String, String)> {
    let wanted = config.notebook.model.clone();
    if !config.notebook.base_url.is_empty() {
        let key = config.notebook.key.clone().unwrap_or_default();
        return Some((config.notebook.base_url.clone(), wanted, key));
    }
    for agent in config.agents.values() {
        if let Ok(found) = crate::mail_scan::model_of(config, agent) {
            let name = if wanted.is_empty() { found["model"].clone() } else { wanted };
            return Some((found["base_url"].clone(), name, found["key"].clone()));
        }
    }
    None
}

pub(crate) fn cost(config: &Config, tokens_in: i64, tokens_out: i64) -> f64 {
    (tokens_in as f64 * config.notebook.price_in + tokens_out as f64 * config.notebook.price_out) / 1_000_000.0
}

/// About 3.5 characters a token (French and English prose, JSON).
pub(crate) fn tokens_of(chars: usize) -> i64 {
    (chars as f64 / 3.5).ceil() as i64
}

// -- one pass ------------------------------------------------------------------------------------------------------

/// What one agent's conversations gave since the last pass: its turns kept, and the time they are read up to.
struct Gathered {
    agent: AgentConfig,
    health: bool,
    seen: usize,
    kept: Vec<Turn>,
    read_to: f64,
}

/// `agent`'s turns said after `since` and up to `now`.
async fn gather(
    hermes: &HermesClient,
    config: &Config,
    agent: &AgentConfig,
    since: f64,
    now: f64,
) -> anyhow::Result<Gathered> {
    let (mut all, mut read_to) = (Vec::new(), now);
    for session in hermes.list_sessions(agent, 200).await? {
        if !crate::live_brief::is_conversation(&session) {
            continue;
        }
        let Some(id) = session.get("id").and_then(Value::as_str) else { continue };
        // (a session that does not say when it was last active is read: a doubt never skips a conversation)
        let active = crate::live_brief::last_activity(&session);
        if active.is_some_and(|at| at <= since) {
            continue;
        }
        let mut turns = turns(&hermes.session_messages_since(agent, id, since).await?);
        for turn in turns.iter_mut().filter(|t| t.at <= 0.0) {
            turn.at = active.unwrap_or(now).min(now);
        }
        // a turn still under way is read whole at the next pass
        if let Some(open) = turns.last().filter(|t| t.reply.is_empty() && t.at > now - UNDER_WAY) {
            read_to = read_to.min(open.at - JUST_BEFORE);
        }
        all.append(&mut turns);
    }
    all.retain(|t| t.at <= read_to);
    let seen = all.len();
    Ok(Gathered { agent: agent.clone(), health: super::health_agent(config, &agent.name), seen, kept: keep(all), read_to })
}

/// Since when `agent`'s conversations are read: up to where the last pass read them; for an agent it did not read then
/// (new, its Carnet just turned on), since that pass.
fn read_from(tidy: &Dict, agent: &str, now: f64) -> f64 {
    let read = tidy.get("read").and_then(Value::as_object);
    let last = || tidy.get("since").filter(|_| read.is_some());
    read.and_then(|r| r.get(agent)).or_else(last).and_then(Value::as_f64).unwrap_or_else(|| first_read(tidy, now))
}

/// The first pass that reads up to a time (22/12): from the last pass that really read something. With the Rust engine
/// (1.3) none did (« no conversation » every night): what was said since is read now. None ever: a day and a half before
/// the first pass kept.
fn first_read(tidy: &Dict, now: f64) -> f64 {
    let runs = tidy.get("runs").and_then(Value::as_array).cloned().unwrap_or_default();
    let read = |run: &&Value| {
        run["turns_seen"].as_i64().unwrap_or(0) > 0
            && matches!(run["reason"].as_str(), Some("filed" | "nothing to file"))
    };
    let at = |run: &Value| crate::live_brief::seconds(run.get("at"));
    match runs.iter().find(read) {
        Some(run) => at(run),
        None => runs.last().and_then(at).map(|at| at - 36.0 * 3600.0),
    }
    .unwrap_or(now - 36.0 * 3600.0)
}

/// `text` cut at `n` characters, « … » after: offer_ideas.rs too.
pub(crate) fn clip(text: &str, n: usize) -> String {
    if tk::chars(text) <= n {
        text.to_string()
    } else {
        format!("{}…", tk::head(text, n))
    }
}

/// One pass at a time in this bridge (review 2 of carnet-categories, R2): the night's and the app's « ranger
/// maintenant » would send the same pages twice and each count only its own spending against the cap.
static RUNNING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The right to run a pass now, or None while another one runs.
pub(crate) fn try_running() -> Option<tokio::sync::MutexGuard<'static, ()>> {
    RUNNING.try_lock().ok()
}

/// The pass, now. `forced`: run even if not due (the app's « ranger maintenant », the owner's tests). Returns the run's
/// record (also kept in the state and logged); while another pass runs, a record that says so, nothing done.
pub async fn run(config: &Config, hermes: &HermesClient, http: &reqwest::Client) -> Dict {
    let started = tk::now_iso_seconds();
    let mut record = Dict::new();
    record.insert("at".into(), json!(started));
    let Some(_running) = try_running() else {
        record.insert("skipped".into(), json!("another pass is running"));
        return record;
    };
    let result = run_inner(config, hermes, http, &mut record).await;
    if let Err(err) = result {
        record.insert("error".into(), json!(clip(&format!("{err:#}"), 300)));
    }
    // the pages no word placed (« Autres »): a few a night to the same small model, inside the same cap, before the
    // month's spending is counted (categories_pass.rs)
    if let Err(err) = super::categories_pass::night(config, http, &mut record).await {
        record.insert("categories_error".into(), json!(clip(&format!("{err:#}"), 300)));
    }
    save_run(config, &record);
    let int = |k: &str| record.get(k).and_then(serde_json::Value::as_i64).unwrap_or(0);
    let (seen, kept, tokens_in, tokens_out, applied) =
        (int("turns_seen"), int("turns_kept"), int("tokens_in"), int("tokens_out"), int("applied"));
    let eur = record.get("eur").and_then(serde_json::Value::as_f64).unwrap_or(0.0);
    let called = record.get("model_called").map(py::truthy).unwrap_or(false);
    let reason = tk::str_or_empty(record.get("reason"));
    tracing::info!(reason = %reason, turns_seen = seen, turns_kept = kept, model_called = called, tokens_in = tokens_in,
        tokens_out = tokens_out, eur = eur, applied = applied, "notebook pass");
    record
}

/// A run recorded: kept in the state (the last runs), its tokens and cost added to the month's spending.
pub(crate) fn save_run(config: &Config, record: &Dict) {
    let spend = spending(config);
    let _guard = super::lock();
    let saved = super::update_state(config, |s| {
        let mut tidy = tidy_state(s);
        tidy.insert("last_day".into(), json!(Local::now().format("%Y-%m-%d").to_string()));
        let mut all = match tidy.get("runs") {
            Some(Value::Array(r)) => r.clone(),
            _ => Vec::new(),
        };
        all.insert(0, Value::Object(record.clone()));
        all.truncate(RUNS_KEPT);
        tidy.insert("runs".into(), Value::Array(all));
        let mut spend = spend.clone();
        let add_i = |m: &mut Dict, k: &str, v: i64| {
            let now = m.get(k).and_then(Value::as_i64).unwrap_or(0);
            m.insert(k.into(), json!(now + v));
        };
        let tokens_in = record.get("tokens_in").and_then(Value::as_i64).unwrap_or(0);
        let tokens_out = record.get("tokens_out").and_then(Value::as_i64).unwrap_or(0);
        add_i(&mut spend, "tokens_in", tokens_in);
        add_i(&mut spend, "tokens_out", tokens_out);
        if record.get("model_called").map(py::truthy).unwrap_or(false) {
            // (two when the pages left in « Autres » went to the model too: categories_pass.rs `night`)
            add_i(&mut spend, "model_calls", record.get("model_calls").and_then(Value::as_i64).unwrap_or(1));
        }
        let eur = spend.get("eur").and_then(Value::as_f64).unwrap_or(0.0)
            + record.get("eur").and_then(Value::as_f64).unwrap_or(0.0);
        spend.insert("eur".into(), json!((eur * 1_000_000.0).round() / 1_000_000.0));
        tidy.insert("spend".into(), Value::Object(spend));
        s.insert("tidy".into(), Value::Object(tidy));
        // the night's « Autres » calls are in this record: their own reckoning is done (categories_pass.rs `recover`)
        s.shift_remove(super::categories_pass::KEY_SPENT);
    });
    if let Err(err) = saved {
        tracing::warn!(error = %err, "notebook pass not recorded");
    }
}

async fn run_inner(
    config: &Config,
    hermes: &HermesClient,
    http: &reqwest::Client,
    record: &mut Dict,
) -> anyhow::Result<()> {
    record.insert("model_called".into(), json!(false));
    record.insert("tokens_in".into(), json!(0));
    record.insert("tokens_out".into(), json!(0));
    record.insert("eur".into(), json!(0.0));
    record.insert("applied".into(), json!(0));
    // the agents' memories, copied once (no model)
    // accepted proposals left untouched long after their date: archived (no model)
    let archived = tokio::task::spawn_blocking({
        let c = config.clone();
        move || super::archive_stale(&c, Local::now().date_naive())
    })
    .await??;
    if archived > 0 {
        record.insert("archived".into(), json!(archived));
    }
    // the photos of papers whose record is gone (papers.rs)
    tokio::task::spawn_blocking({
        let c = config.clone();
        move || super::papers::sweep(&c)
    })
    .await?;
    // the journal of the agents' reads: 90 days (reads.rs)
    tokio::task::spawn_blocking({
        let c = config.clone();
        move || super::reads::purge(&c, crate::py::time_time())
    })
    .await??;
    // the phone reminders of tasks no longer in the Carnet (an edit outside the bridge, an older bridge): taken off
    tokio::task::spawn_blocking({
        let c = config.clone();
        move || super::clean_reminders(&c)
    })
    .await??;
    // « Mode voyage »: the subjects that are clearly trips become trips; the records' reminders proposed (no model)
    let trips = tokio::task::spawn_blocking({
        let c = config.clone();
        move || super::trip::detect(&c)
    })
    .await??;
    if trips > 0 {
        record.insert("trips".into(), json!(trips));
    }
    // « Archives »: purchases' classes, the trips from bookings, trips in their folder, what is past archived (no
    // model); before the reminders, so an archived record is not proposed
    let archives = tokio::task::spawn_blocking({
        let c = config.clone();
        move || super::archive::run(&c, crate::dates::today(&c))
    })
    .await??;
    record.extend(archives.view());
    // a page holding several journeys (« Voyages »): its split proposed to the person, once (no model)
    let splits = tokio::task::spawn_blocking({
        let c = config.clone();
        move || super::trip_split::detect(&c)
    })
    .await??;
    if splits > 0 {
        record.insert("splits".into(), json!(splits));
    }
    let proposed = tokio::task::spawn_blocking({
        let c = config.clone();
        move || super::records::propose_due(&c, crate::dates::today(&c))
    })
    .await??;
    if proposed > 0 {
        record.insert("proposed".into(), json!(proposed));
    }
    let seeded = tokio::task::spawn_blocking({
        let c = config.clone();
        move || super::seed(&c)
    })
    .await??;
    if seeded > 0 {
        record.insert("seeded".into(), json!(seeded));
    }
    // pages from before the outlines: re-filed once by their words (no model)
    let refiled = tokio::task::spawn_blocking({
        let c = config.clone();
        move || super::refile_existing(&c)
    })
    .await??;
    if refiled > 0 {
        record.insert("refiled".into(), json!(refiled));
    }
    // « Rangement de l'existant » (plan « Le sommaire », S2): each page's categories written in its header, the whole
    // Carnet once per version of the table, then each night the pages without any and those in « Autres » (no model;
    // categories_pass.rs)
    // (it failing — the state not writable — never costs the rest of the night: S2 review 1, R1)
    let sorted = tokio::task::spawn_blocking({
        let c = config.clone();
        move || super::categories_pass::sort(&c)
    })
    .await?
    .unwrap_or_else(|err| {
        tracing::warn!(error = %format!("{err:#}"), "notebook categories pass stopped");
        record.insert("categories_error".into(), json!(clip(&format!("{err:#}"), 300)));
        super::categories_pass::Sorted::default()
    });
    if sorted.filed > 0 {
        record.insert("categorized".into(), json!(sorted.filed));
    }
    if sorted.skipped > 0 {
        record.insert("categories_skipped".into(), json!(sorted.skipped));
    }
    if sorted.done {
        record.insert("categories_v".into(), json!(super::categories_pass::VERSION));
    }
    // the points clearly in the wrong place: proposed in a card, never moved here (misplaced.rs, no model)
    let misplaced = tokio::task::spawn_blocking({
        let c = config.clone();
        move || super::misplaced::detect(&c)
    })
    .await??;
    if misplaced > 0 {
        record.insert("misplaced".into(), json!(misplaced));
    }
    let unsorted = super::unsorted(config, super::REFILE_PER_NIGHT);
    record.insert("unsorted".into(), json!(unsorted.len()));
    let tidy = tidy_state(&super::read_state(config));
    let now = py::time_time();
    // each agent's conversations, read up to this time once the pass is done
    let mut read_to = Dict::new();
    let mut gathered: Vec<Gathered> = Vec::new();
    let mut failed: Vec<String> = Vec::new();
    for agent in config.agents.values() {
        // The agents the person gave their health to are left out: their conversations may hold health data, which
        // only goes to a model the person accepted for it (an EU one with the offer), not to the pass's small model.
        if !super::enabled(config, &agent.name) || super::health_agent(config, &agent.name) {
            continue;
        }
        let since = read_from(&tidy, &agent.name, now);
        read_to.insert(agent.name.clone(), json!(since));
        match gather(hermes, config, agent, since, now).await {
            Ok(g) => {
                read_to.insert(agent.name.clone(), json!(g.read_to));
                gathered.push(g);
            }
            Err(err) => {
                tracing::warn!(agent = %agent.name, error = %clip(&err.to_string(), 200), "notebook pass: conversations not read");
                failed.push(agent.name.clone());
            }
        }
    }
    let seen: usize = gathered.iter().map(|g| g.seen).sum();
    let kept: usize = gathered.iter().map(|g| g.kept.len()).sum();
    record.insert("turns_seen".into(), json!(seen));
    record.insert("turns_kept".into(), json!(kept));
    // (a line the model said nothing about `TRIES` times stays in « À ranger », no longer sent)
    let tries = tidy.get("sort_tries").and_then(Value::as_object).cloned().unwrap_or_default();
    let tried = |line: &String| tries.get(&line_key(line)).and_then(Value::as_i64).unwrap_or(0);
    let mut inbox_lines = to_sort(super::inbox(config).1);
    inbox_lines.retain(|line| tried(line) < TRIES);
    inbox_lines.sort_by_key(tried);
    record.insert("inbox".into(), json!(inbox_lines.len()));
    if kept == 0 && inbox_lines.is_empty() && unsorted.is_empty() {
        record.insert("reason".into(), json!(if seen == 0 { "no conversation" } else { "nothing to file" }));
        return save_read(config, read_to, now, None, &[]);
    }
    let cap = config.notebook.monthly_cap;
    let spent = spending(config).get("eur").and_then(Value::as_f64).unwrap_or(0.0);
    let left = cap - spent;
    // the input: the pages' names, the turns (the oldest first, of all the agents), the lines to sort
    let pages: Vec<String> = super::all_pages(config, Part::Main)
        .into_iter()
        .filter(|(_, p)| super::KINDS.contains(&p.kind().as_str()))
        .map(|(_, p)| {
            let aliases = p.aliases();
            if aliases.is_empty() {
                format!("- {} ({})", p.title, p.kind())
            } else {
                format!("- {} ({}; also {})", p.title, p.kind(), aliases.join(", "))
            }
        })
        .collect();
    let mut index = format!(
        "Today: {}. Its pages:\n{}",
        Local::now().format("%Y-%m-%d"),
        if pages.is_empty() { "(none yet)".into() } else { pages.join("\n") }
    );
    index = clip(&index, 3000);
    let mut queue: Vec<(&AgentConfig, &Turn)> =
        gathered.iter().flat_map(|g| g.kept.iter().map(|turn| (&g.agent, turn))).collect();
    queue.sort_by(|a, b| a.1.at.total_cmp(&b.1.at));
    let budget_chars = config.notebook.max_input_chars;
    // the most chars this run may send without passing the cap (its answer counted at its maximum)
    let affordable = if config.notebook.price_in > 0.0 {
        let euros =
            left - cost(config, 0, MAX_OUTPUT_TOKENS) - cost(config, tokens_of(INSTRUCTIONS.len() + index.len()), 0);
        ((euros.max(0.0) * 1_000_000.0 / config.notebook.price_in) * 3.5) as usize
    } else {
        usize::MAX
    };
    let room = budget_chars.min(affordable);
    if left <= 0.0 || room < 400 {
        record.insert("reason".into(), json!("monthly cap reached"));
        // nothing counts as read: those turns are looked at again next month
        return Ok(());
    }
    // after an answer cut short: at most half of what that call held (`retry`, below)
    let retry = tidy.get("retry").cloned().unwrap_or(Value::Null);
    let limit = retry["limit"].as_u64().map_or(usize::MAX, |n| n.max(1) as usize);
    let mut kept_blocks: Vec<String> = Vec::new();
    let mut size = 0;
    for (agent, turn) in queue.iter().take(limit) {
        let block = format!(
            "[{} · said {}]\nPerson: {}\nAgent: {}",
            agent_tag(config, &agent.name),
            chrono::DateTime::from_timestamp(turn.at as i64, 0).unwrap_or_default().with_timezone(&Local).format("%A %Y-%m-%d"),
            clip(&turn.person, TURN_CHARS),
            clip(&turn.reply, TURN_CHARS / 2)
        );
        if size + block.len() > room {
            break;
        }
        size += block.len();
        kept_blocks.push(block);
    }
    let (now_sent, waiting) = queue.split_at(kept_blocks.len());
    // what waits for the next night is not read yet
    for (agent, turn) in waiting {
        let before = turn.at - JUST_BEFORE;
        if read_to.get(&agent.name).and_then(Value::as_f64).is_some_and(|at| at > before) {
            read_to.insert(agent.name.clone(), json!(before));
        }
    }
    if !waiting.is_empty() {
        record.insert("waiting".into(), json!(waiting.len()));
    }
    let mut sent_inbox: Vec<String> = Vec::new();
    for line in inbox_lines.iter().take(limit.saturating_sub(kept_blocks.len())) {
        if size + line.len() > room {
            break;
        }
        size += line.len();
        sent_inbox.push(line.clone());
    }
    let mut sent_unsorted: Vec<super::Unsorted> = Vec::new();
    for line in unsorted.iter().take(limit.saturating_sub(kept_blocks.len() + sent_inbox.len())) {
        let size_of = line.page.len() + line.fact.len() + 20;
        if size + size_of > room {
            break;
        }
        size += size_of;
        sent_unsorted.push(line.clone());
    }
    let sent = kept_blocks.len() + sent_inbox.len() + sent_unsorted.len();
    if sent == 0 {
        record.insert("reason".into(), json!("monthly cap reached"));
        return Ok(());
    }
    // a passage of an agent other people talk to in this call (its turns, a line of its memory to sort): the agent a
    // line of the answer names is only the model's word, so no health of the answer is filed (`apply`)
    let facing = crate::vault::others_facing_agents(config);
    let faces = |agent: &str| agent.contains(crate::households::SEPARATOR) || facing.contains(&agent.trim().to_lowercase());
    let mixed = now_sent.iter().any(|(agent, _)| faces(&agent.name))
        || sent_inbox.iter().any(|line| inbox_agent(config, line).is_some_and(|a| faces(&a)));
    let mut user = format!(
        "{index}\n\nConversations:\n{}",
        if kept_blocks.is_empty() { "(none)".into() } else { kept_blocks.join("\n\n") }
    );
    if !sent_inbox.is_empty() {
        let tagged: Vec<String> =
            sent_inbox.iter().enumerate().map(|(n, line)| format!("{}. {}", n + 1, inbox_line(config, line))).collect();
        user.push_str(&format!("\n\nTo sort (from the agents' memories):\n{}", tagged.join("\n")));
    }
    if !sent_unsorted.is_empty() {
        let lines: Vec<String> =
            sent_unsorted.iter().map(|u| format!("- [{}] ({}) {}", u.page, u.kind, u.fact)).collect();
        user.push_str(&format!("\n\nFiled under « other » (refile them when a section fits):\n{}", lines.join("\n")));
    }
    let Some((base, model, key)) = model(config) else {
        record.insert("reason".into(), json!("no model to call"));
        return Ok(());
    };
    record.insert("model".into(), json!(model));
    // (its language named: left to guess, GLM filed an English person's facts in French, Alex 30/12)
    let rules = crate::names::localize(INSTRUCTIONS, &super::language(config));
    let mut body = json!({"model": model, "max_tokens": MAX_OUTPUT_TOKENS,
                          "messages": [{"role": "system", "content": rules}, {"role": "user", "content": user}]});
    if crate::model_route::routes_effort(&base) || crate::archives::records_fill::is_local(&base) {
        crate::model_route::no_thinking(&base, &mut body);
    }
    crate::model_route::add_to_body(&config.model_provider_order, &base, &mut body);
    let request = http.post(format!("{base}/chat/completions")).bearer_auth(key).timeout(Duration::from_secs(120));
    let (status, data) = crate::model_route::send_short(request, &body).await?;
    record.insert("model_called".into(), json!(true));
    let usage = data.get("usage").cloned().unwrap_or(json!({}));
    let tokens_in = usage
        .get("prompt_tokens")
        .and_then(Value::as_i64)
        .unwrap_or_else(|| tokens_of(INSTRUCTIONS.len() + user.len()));
    let tokens_out = usage.get("completion_tokens").and_then(Value::as_i64).unwrap_or(0);
    record.insert("tokens_in".into(), json!(tokens_in));
    record.insert("tokens_out".into(), json!(tokens_out));
    record.insert("eur".into(), json!((cost(config, tokens_in, tokens_out) * 1_000_000.0).round() / 1_000_000.0));
    if status >= 400 {
        record.insert("reason".into(), json!(format!("the model answered {status}")));
        return Ok(()); // nothing counts as read: tried again next night
    }
    let choice = data.pointer("/choices/0").cloned().unwrap_or(Value::Null);
    let answer = choice.pointer("/message/content").and_then(Value::as_str).unwrap_or("").to_string();
    let ended = ended(&answer, choice["finish_reason"].as_str());
    // an answer cut short or empty says nothing of what it leaves out: nothing of it is filed nor counted as read.
    // Cut: asked again on half as much; empty, or cut on one passage: again as it is, `TRIES` times at most, then left
    let mut next: Option<Value> = None;
    if ended != Ended::Whole {
        record.insert("reason".into(), json!(if ended == Ended::Cut { "the answer was cut short" } else { "no answer" }));
        let tried = retry["tried"].as_i64().unwrap_or(0);
        let again = if ended == Ended::Cut && sent > 1 {
            Some(json!({"tried": tried, "limit": sent / 2}))
        } else if tried + 1 < TRIES {
            Some(json!({"tried": tried + 1, "limit": retry["limit"]}))
        } else {
            None
        };
        if let Some(again) = again {
            return keep_retry(config, Some(again));
        }
        next = retry["limit"].as_u64().map(|n| json!({"limit": n}));
    } else if limit != usize::MAX && limit < sent + waiting.len() {
        next = Some(json!({"limit": limit.saturating_mul(2)}));
    }
    let c = config.clone();
    let agents: Vec<(String, bool)> = gathered.iter().map(|g| (g.agent.name.clone(), g.health)).collect();
    let whole = ended == Ended::Whole;
    let (applied, sent_inbox) = tokio::task::spawn_blocking(move || {
        let applied = if whole { apply(&c, &answer, &agents, &sent_inbox, mixed)? } else { 0 };
        let _guard = super::lock();
        super::mark_tried(&c, &sent_unsorted)?;
        anyhow::Ok((applied, sent_inbox))
    })
    .await??;
    record.insert("applied".into(), json!(applied));
    if whole {
        record.insert("reason".into(), json!("filed"));
    }
    save_read(config, read_to, now, next, &sent_inbox)
}

/// How the model's answer ended.
#[derive(Debug, PartialEq)]
enum Ended {
    Whole,
    Cut,
    Empty,
}

/// `answer` ended by its token limit, or in the middle of a line: cut. Without a single line: empty (« nothing to file »
/// is said, `{"op": "end"}`; a model that never says it costs `TRIES` calls).
fn ended(answer: &str, finish_reason: Option<&str>) -> Ended {
    let last = answer.lines().map(|l| l.trim().trim_matches(',')).rfind(|l| l.starts_with('{'));
    match last {
        _ if finish_reason == Some("length") => Ended::Cut,
        None => Ended::Empty,
        Some(line) if serde_json::from_str::<Value>(line).is_err() => Ended::Cut,
        Some(_) => Ended::Whole,
    }
}

/// How `sort_tries` keeps a line of « À ranger »: its fingerprint, never its text.
fn line_key(line: &str) -> String {
    super::forget::hash(&super::fold(line))
}

/// What the next pass sends again after an answer that was not whole.
fn keep_retry(config: &Config, retry: Option<Value>) -> anyhow::Result<()> {
    let _guard = super::lock();
    super::update_state(config, |s| {
        let mut tidy = tidy_state(s);
        tidy.shift_remove("retry");
        tidy.extend(retry.map(|r| ("retry".to_string(), r)));
        s.insert("tidy".into(), Value::Object(tidy));
    })?;
    Ok(())
}

/// The pass done: each agent's conversations read up to `read_to`, this pass's time, what the next one is limited to,
/// and one more try for the lines of « À ranger » it sent (`sent`) that are still there.
fn save_read(config: &Config, read_to: Dict, now: f64, retry: Option<Value>, sent: &[String]) -> anyhow::Result<()> {
    keep_retry(config, retry)?;
    let _guard = super::lock();
    let left = super::inbox(config).1;
    super::update_state(config, |s| {
        let mut tidy = tidy_state(s);
        tidy.insert("read".into(), Value::Object(read_to));
        tidy.insert("since".into(), json!(now));
        let before = tidy.get("sort_tries").and_then(Value::as_object).cloned().unwrap_or_default();
        let mut tries = Dict::new();
        for line in &left {
            let key = line_key(line);
            let n = before.get(&key).and_then(Value::as_i64).unwrap_or(0) + i64::from(sent.contains(line));
            if n > 0 {
                tries.insert(key, json!(n));
            }
        }
        tidy.insert("sort_tries".into(), Value::Object(tries));
        s.insert("tidy".into(), Value::Object(tidy));
    })?;
    Ok(())
}

/// The lines of « À ranger » the pass sends its model (and takes out once sorted): never a health fact parked there by
/// an agent with no health agent to hold it (notebook::file_apart, Alex 01/12: never lost, never read by the pass's
/// model), it stays where it is.
pub fn to_sort(lines: Vec<String>) -> Vec<String> {
    lines
        .into_iter()
        .filter(|line| !super::lexicon::extracted_health(&super::split_attribution(line.trim_start_matches("- ")).0))
        .collect()
}

/// A turn's or a line's tag for the model: « agent kerfy · Pro » (its group, or work for the work Bip).
fn agent_tag(config: &Config, agent: &str) -> String {
    let group = super::assign::group_label(config, agent);
    if group.is_empty() {
        format!("agent {agent}")
    } else {
        format!("agent {agent} · {group}")
    }
}

/// A line of « À ranger » with the tag of the agent whose memory it came from (its attribution, « — *Kerfy
/// Studio, 2026-10-25* »); a line no agent of this install wrote is sent untagged.
fn inbox_line(config: &Config, line: &str) -> String {
    match inbox_agent(config, line) {
        Some(agent) => format!("- [{}] {}", agent_tag(config, &agent), line.trim_start_matches("- ")),
        None => line.to_string(),
    }
}

/// The agent of this install that wrote a line of « À ranger » (its attribution), if one did.
fn inbox_agent(config: &Config, line: &str) -> Option<String> {
    let (_, by) = super::split_attribution(line.trim_start_matches("- "));
    by.and_then(|(name, _)| super::assign::agent_named(config, &name))
}

/// The model's lines applied (each checked as an agent's write would be). Returns how many changed something.
/// `mixed`: the call held a passage of an agent other people talk to — no health of the answer is filed apart then
/// (review of carnet-health-file-apart, 05/12: the agent a line names is the model's word, not a proof).
/// `inbox`: the lines of « À ranger » sent, numbered from 1: those a line of the answer filed or set aside (`lines`)
/// leave it, no other.
pub fn apply(
    config: &Config,
    answer: &str,
    agents: &[(String, bool)],
    inbox: &[String],
    mixed: bool,
) -> anyhow::Result<usize> {
    let _guard = super::lock();
    let mut applied = 0;
    let mut sorted: Vec<String> = Vec::new();
    for line in answer.lines() {
        let line = line.trim().trim_matches(',');
        if !line.starts_with('{') {
            continue;
        }
        let Ok(Value::Object(op)) = serde_json::from_str::<Value>(line) else { continue };
        let s = |k: &str| tk::str_or_empty(op.get(k)).trim().to_string();
        // the agent its tag named; none known: the nightly pass's own line, never another agent's name
        let agent = s("agent");
        let who = if config.agent(Some(&agent)).is_some() { Who::nightly(config, &agent) } else { Who::tidy(config) };
        let private = op.get("private").map(py::truthy).unwrap_or(false);
        let w = super::words(&super::language(config));
        let page = s("page");
        // a line marked private, or of an agent that holds the person's health (its conversations never reach the
        // pass: `run`): that stays with the health agent, in the private part
        if private || agents.iter().any(|(a, h)| *a == agent && *h) {
            continue;
        }
        // health, anyone's (lexicon::extracted_health, wider than the strict filing: « contrôle cardiaque »,
        // « rendez-vous médical »): never in the shared part, nor a page made for it. Filed apart as an agent's note is
        // (Alex, 05/12: `file_apart`, `task_apart_locked`: the private health part, else « À ranger »), never dropped —
        // only when the whole call held passages of the person's own agents alone (not `mixed`) and the line names one
        // of them. Otherwise it may be someone else's (the family's agent, a project's, one shared with a relative:
        // vault::others_facing; another household's; an untagged line): left out, as before.
        let health = super::lexicon::extracted_health;
        let own = !mixed
            && config.agent(Some(&agent)).is_some()
            && !agent.contains(crate::households::SEPARATOR)
            && !crate::vault::others_facing(config, &agent);
        let health_page = super::fold(&page) == super::fold(w.health) || health(&page);
        let part = Part::Main;
        // only what the person asked or committed to (never a proposal: that is the agents', with the person)
        let origin = if s("origin") == "own" { "own" } else { "asked" };
        // something of it was left out here (someone else's health, a note without a fact): its lines stay to sort
        let mut left_out = false;
        let result: anyhow::Result<bool> = match s("op").as_str() {
            "note" => {
                let kind = if super::KINDS.contains(&s("kind").as_str()) { s("kind") } else { "subject".into() };
                let facts: Vec<String> = match op.get("facts") {
                    Some(Value::Array(f)) => f.iter().map(py::py_str).collect(),
                    _ => Vec::new(),
                };
                // a fact or a summary that tells it (all of a page made for it): apart
                let (mut apart, facts): (Vec<String>, Vec<String>) =
                    facts.into_iter().partition(|f| health_page || health(f));
                let summary = s("summary");
                let summary = if !summary.trim().is_empty() && (health_page || health(&summary)) {
                    apart.extend(summary.lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from));
                    ""
                } else {
                    summary.as_str()
                };
                left_out = !own && !apart.is_empty()
                    || apart.is_empty() && facts.iter().all(|f| f.trim().is_empty()) && summary.trim().is_empty();
                let filed = if own && !apart.is_empty() {
                    super::file_apart(config, &kind, &page, &s("section"), &apart, &[], &who).map(|n| n > 0)
                } else {
                    Ok(false)
                };
                filed.and_then(|filed| {
                    if health_page {
                        return Ok(filed);
                    }
                    super::note_locked(config, part, &kind, &page, &s("section"), &facts, &[], "", summary, &who)
                        .map(|w| filed || !w.added.is_empty() || w.created)
                })
            }
            // a task about it (« Emmener papa à sa prise de sang »)
            "task" if health(&s("title")) || health_page => {
                if own {
                    super::task_apart_locked(config, &s("title"), &s("due"), &page, origin, &who)
                } else {
                    left_out = true;
                    Ok(false)
                }
            }
            // said days ago (the first nights catch up): never a reminder for a day already past
            "task" if !s("due").is_empty() && s("due") < Local::now().format("%Y-%m-%d").to_string() => {
                left_out = true;
                Ok(false)
            }
            "task" => super::add_task_locked(config, part, &s("title"), &s("due"), &page, origin, "", &who)
                .map(|added| !added.existing),
            "skip" => Ok(false),
            // nothing else on a page made for it
            _ if health_page => Ok(false),
            "refile" => super::refile_locked(config, &page, &s("fact"), &s("section"), &Who::tidy(config)),
            "merge" => super::merge_locked(config, Part::Main, &s("from"), &s("into"), &who).map(|m| m.is_some()),
            "trip" => super::trip::convert_locked(config, &page, &Who::tidy(config)),
            _ => Ok(false),
        };
        if result.is_ok() && !left_out && ["note", "task", "skip"].contains(&s("op").as_str()) {
            let cited = op.get("lines").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_u64);
            sorted.extend(cited.filter_map(|n| inbox.get((n as usize).checked_sub(1)?).cloned()));
        }
        match result {
            Ok(true) => applied += 1,
            Ok(false) => {}
            Err(err) => tracing::debug!(error = %err, "notebook pass: a line not applied"),
        }
    }
    super::inbox_remove_locked(config, &sorted, &Who::tidy(config))?;
    Ok(applied)
}

/// The scheduler: every ten minutes, the pass if it is due.
pub async fn scheduler(state: AppState) {
    // the categories' word tables made now, not under the Carnet's lock at the first write (review 2, R10)
    let _ = tokio::task::spawn_blocking(super::categories::warm).await;
    // at once: the reminders removed tasks left on the phone (and duplicates), asked off once (free, no model)
    let config = state.config();
    match tokio::task::spawn_blocking(move || super::clean_reminders(&config)).await {
        Ok(Err(err)) => tracing::warn!(error = %err, "notebook reminders not cleaned"),
        Err(err) => tracing::warn!(error = %err, "notebook reminders not cleaned"),
        Ok(Ok(n)) if n > 0 => tracing::info!(requests = n, "notebook reminders cleaned"),
        Ok(Ok(_)) => {}
    }
    tokio::time::sleep(Duration::from_secs(60)).await;
    // the pages from before the outlines put in theirs at once (no model), not at the first night
    let config = state.config();
    match tokio::task::spawn_blocking(move || super::refile_existing(&config)).await {
        Ok(Err(err)) => tracing::warn!(error = %err, "notebook pages not re-filed"),
        Err(err) => tracing::warn!(error = %err, "notebook pages not re-filed"),
        Ok(Ok(_)) => {}
    }
    // the trips out of the subjects, the purchases' classes, the archives (2026-10-23): at once, not at the first night
    let config = state.config();
    if super::root(&config).join("carnet").is_dir() {
        match tokio::task::spawn_blocking(move || super::archive::run(&config, crate::dates::today(&config))).await {
            Ok(Err(err)) => tracing::warn!(error = %format!("{err:#}"), "notebook archives not tidied"),
            Err(err) => tracing::warn!(error = %err, "notebook archives not tidied"),
            Ok(Ok(done)) => {
                let view = done.view();
                if !view.is_empty() {
                    tracing::info!(done = %serde_json::Value::Object(view), "notebook archives tidied");
                }
            }
        }
    }
    loop {
        let config = state.config();
        if due(&config, Local::now()) {
            run(&config, &state.hermes, &state.http).await;
        }
        tokio::time::sleep(TICK).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(role: &str, text: &str) -> Dict {
        json!({"role": role, "content": text}).as_object().unwrap().clone()
    }

    #[test]
    fn the_pre_filter_keeps_what_looks_durable_and_not_filed() {
        assert!(looks_durable("L'anniversaire de Marc est le 14 novembre"));
        assert!(looks_durable("J'ai vu Sophie hier pour le devis"));
        assert!(looks_durable("My daughter starts school next week"));
        assert!(!looks_durable("merci !"));
        assert!(!looks_durable("quel temps fait-il aujourd'hui ?"));
        let mut filed = message("assistant", "Noté.");
        filed.insert(
            "tool_calls".into(),
            json!([{"function": {"name": "mcp_bipagents_notebook_write", "arguments": "{}"}}]),
        );
        let all = turns(&[
            message("user", "Rendez-vous chez le dentiste le 3 novembre"),
            filed,
            message("user", "Mon frère Paul arrive samedi"),
            message("assistant", "Super !"),
            message("user", "ok merci"),
            message("assistant", "Avec plaisir."),
        ]);
        assert_eq!(all.len(), 3);
        assert!(all[0].covered && !all[1].covered);
        let kept = keep(all);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].person, "Mon frère Paul arrive samedi");
    }

    /// 22/12: the time each message opens on holds a date and made every « merci » look durable; a routine's prompt and
    /// the engine's own summary are not the person's words; a Carnet write called through `tool_call` counts.
    #[test]
    fn only_the_persons_own_words_are_read() {
        let mut filed = message("assistant", "Noté.");
        filed.insert(
            "tool_calls".into(),
            json!([{"function": {"name": "tool_call", "arguments": "{\"name\": \"notebook_write\", \"arguments\": {}}"}}]),
        );
        let summary = format!("{}12 messages précédents de cette conversation]\nPaul arrive le 3 novembre", crate::agent_runtime::SUMMARY_OPENING);
        let all = turns(&[
            message("user", "<!--bip:now jeudi 29 octobre 2026, 9 h 12-->\nmerci !"),
            message("assistant", "Avec plaisir."),
            message("user", &summary),
            message("user", "<!--bip:routine météo-->\nDonne la météo du 3 novembre"),
            message("assistant", "Soleil le 3 novembre."),
            message("user", "<!--bip:now jeudi 29 octobre 2026, 9 h 15-->\nMon frère Paul arrive le 3 novembre"),
            filed,
        ]);
        assert_eq!(all[0].person, "merci !");
        assert!(all.iter().all(|t| !t.person.contains("météo") && !t.person.contains("Résumé")), "{all:?}");
        assert!(all.last().unwrap().covered);
        assert!(keep(all).is_empty());
    }

    #[test]
    fn an_answer_cut_short_or_empty_is_told_from_a_whole_one() {
        assert_eq!(ended("{\"op\": \"end\"}", Some("stop")), Ended::Whole);
        assert_eq!(ended("```json\n{\"op\": \"skip\", \"lines\": [1]},\n```", None), Ended::Whole);
        assert_eq!(ended("{\"op\": \"end\"}", Some("length")), Ended::Cut);
        assert_eq!(ended("{\"op\": \"end\"}\n{\"op\": \"note\", \"ki", None), Ended::Cut);
        assert_eq!(ended("", Some("length")), Ended::Cut);
        assert_eq!(ended("", Some("stop")), Ended::Empty);
        assert_eq!(ended("Nothing worth filing.", None), Ended::Empty);
    }

    /// Where the first pass that keeps a time starts: from the last one that read something, never a guess that skips.
    #[test]
    fn the_first_read_starts_at_the_last_pass_that_read() {
        let now = 1_000_000_000.0;
        let iso = |at: f64| chrono::DateTime::from_timestamp(at as i64, 0).unwrap().to_rfc3339();
        let run = |at: f64, reason: &str, seen: i64| json!({"at": iso(at), "reason": reason, "turns_seen": seen});
        let tidy = |runs: Vec<Value>| json!({"since": now - 60.0, "runs": runs}).as_object().unwrap().clone();
        let runs = vec![
            run(now - 100.0, "no conversation", 0),
            run(now - 150.0, "monthly cap reached", 5),
            run(now - 200.0, "filed", 3),
            run(now - 300.0, "filed", 3),
        ];
        assert_eq!(read_from(&tidy(runs), "vie", now), now - 200.0);
        let never = vec![run(now - 100.0, "no conversation", 0), run(now - 90_000.0, "no conversation", 0)];
        assert_eq!(read_from(&tidy(never), "vie", now), now - 90_000.0 - 129_600.0);
        assert_eq!(read_from(&Dict::new(), "vie", now), now - 129_600.0);
        // then its own time; an agent the last pass did not read: that pass's
        let mut kept = tidy(vec![]);
        kept.insert("read".into(), json!({"vie": now - 10.0}));
        assert_eq!((read_from(&kept, "vie", now), read_from(&kept, "new", now)), (now - 10.0, now - 60.0));
    }

    /// 30/12: a new agent's role, in Bip's brief to it, was filed on « You » as something the person had said.
    #[test]
    fn another_agents_message_is_no_turn_of_the_persons() {
        let brief = format!("{}\nMessage from Bip (@agent): Welcome, Family! Your role: the kids' appointments.", crate::launch::note("Bip"));
        assert!(keep(turns(&[message("user", &brief), message("assistant", "I start tomorrow.")])).is_empty());
    }

    /// 05/12: a sub-agent's report (one, or a batch behind Hermes' header) is no turn of the person's, and the agent's
    /// words after it are not the reply to their turn before.
    #[test]
    fn a_sub_agent_report_is_no_turn_of_the_persons() {
        let all = turns(&[
            message("user", "Mon frère Paul arrive samedi à 10 h"),
            message("assistant", "Noté."),
            message(
                "user",
                "[IMPORTANT: 2 background subagent delegations completed for this session.]\n\n\
                 [ASYNC DELEGATION COMPLETE — d1]\nLe train de Paul arrive à 9 h 52.",
            ),
            message("assistant", "Le train de Paul arrive à 9 h 52."),
        ]);
        assert_eq!(all.len(), 2, "{all:?}");
        assert_eq!((all[0].person.as_str(), all[0].reply.as_str()), ("Mon frère Paul arrive samedi à 10 h", "Noté."));
        assert_eq!(all[1].person, "");
    }

    /// Alex 04/12: Hermes' nudge after an empty reply is a `user` row, its « (empty) » placeholder the reply before it.
    /// Neither is a turn of the person's nor the agent's reply: the answer after the nudge is the person's turn's.
    #[test]
    fn hermes_nudge_and_empty_reply_are_no_turn() {
        let all = turns(&[
            message("user", "Mon frère Paul arrive samedi à 10 h"),
            message("assistant", "(empty)"),
            message(
                "user",
                "You just executed tool calls but returned an empty response. Please process the tool results above \
                 and continue with the task.",
            ),
            message("assistant", "Noté, Paul arrive samedi à 10 h."),
        ]);
        assert_eq!(all.len(), 1, "{all:?}");
        assert_eq!(all[0].person, "Mon frère Paul arrive samedi à 10 h");
        assert_eq!(all[0].reply, "Noté, Paul arrive samedi à 10 h.");
    }

    /// Model bench of 01/12 (carnet-no-health): a model files health said without a word the strict filing knows
    /// (« contrôle cardiaque », « rendez-vous médical », « prise de sang », « cardiologie »). The night's pass never
    /// files it in the shared part: not as a fact, a summary, a page nor a task. A line no agent of the person's tagged
    /// may be anyone's: not parked in « À ranger » either.
    #[test]
    fn the_night_pass_never_files_health() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("k".repeat(32));
        config.hermes.home = dir.path().join("hermes").to_string_lossy().into_owned();
        config.outbox.db_path = dir.path().join("data/outbox.db").to_string_lossy().into_owned();
        super::super::update_state(&config, |s| {
            s.insert("language".into(), json!("fr"));
        })
        .unwrap();
        let answer = [
            json!({"op": "note", "kind": "person", "page": "Papa", "section": "agreed",
                   "facts": ["Contrôle cardiaque le 3 décembre", "Aime le jardinage"], "summary": "Suivi en cardiologie"}),
            json!({"op": "note", "kind": "subject", "page": "Rendez-vous médical de papa", "section": "status",
                   "facts": ["Le 3 décembre, Hugo l'emmène"]}),
            json!({"op": "task", "origin": "asked", "title": "Emmener papa à sa prise de sang", "due": ""}),
            json!({"op": "task", "origin": "asked", "title": "Réserver le restaurant Le Jardin", "due": ""}),
        ]
        .map(|v| v.to_string())
        .join("\n");
        apply(&config, &answer, &[], &[], false).unwrap();
        let mut written: Vec<String> =
            super::super::all_pages(&config, Part::Main).into_iter().map(|(_, p)| p.render()).collect();
        written.extend(super::super::tasks(&config, Part::Main).into_iter().map(|t| t.title));
        let all = super::super::fold(&written.join("\n"));
        for word in ["cardi", "medical", "prise de sang"] {
            assert!(!all.contains(word), "{word} filed: {written:?}");
        }
        assert!(all.contains("aime le jardinage") && all.contains("reserver le restaurant le jardin"), "{written:?}");
        assert!(super::super::inbox(&config).1.is_empty());
    }

    fn with_agents(dir: &std::path::Path) -> Config {
        let mut config = super::super::tests_config(dir);
        for name in ["quotidien", "sante", "famille"] {
            let agent = AgentConfig { name: name.into(), display_name: name.into(), ..Default::default() };
            config.agents.insert(name.into(), agent);
        }
        let data = std::path::PathBuf::from(config.data_dir());
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("family-agent.json"), r#"{"agent": "famille", "created": 1.0, "lang": "fr"}"#).unwrap();
        assert!(crate::vault::others_facing(&config, "famille"));
        super::super::update_state(&config, |s| {
            s.insert("language".into(), json!("fr"));
        })
        .unwrap();
        config
    }

    /// The bench's answer, each line tagged with `agent`.
    fn health_answer(agent: &str) -> String {
        [
            json!({"op": "note", "agent": agent, "kind": "person", "page": "Papa", "section": "agreed",
                   "facts": ["Contrôle cardiaque le 3 décembre", "Aime le jardinage"], "summary": "Suivi en cardiologie"}),
            json!({"op": "note", "agent": agent, "kind": "subject", "page": "Rendez-vous médical de papa",
                   "section": "status", "facts": ["Le 3 décembre, Hugo l'emmène"]}),
            json!({"op": "task", "agent": agent, "origin": "asked", "title": "Emmener papa à sa prise de sang",
                   "due": "2099-12-03"}),
            json!({"op": "task", "agent": agent, "origin": "asked", "title": "Réserver le restaurant Le Jardin",
                   "due": ""}),
        ]
        .map(|v| v.to_string())
        .join("\n")
    }

    /// Everything the shared part holds but « À ranger », folded.
    fn shared_text(config: &Config) -> String {
        let inbox = super::super::words("fr").inbox_path();
        let mut written: Vec<String> = super::super::all_pages(config, Part::Main)
            .into_iter()
            .filter(|(path, _)| *path != inbox)
            .map(|(_, p)| p.render())
            .collect();
        written.extend(super::super::tasks(config, Part::Main).into_iter().map(|t| t.title));
        super::super::fold(&written.join("\n"))
    }

    /// Alex, 05/12 (audit of 1.2, C1-4): health the night's pass finds in a conversation of the person's own agents is
    /// filed apart as an agent's note is, never dropped — in « À ranger » without a health agent (with its date), in
    /// the private health part with one (its task there, dated) — and never in the shared part. From the family's agent
    /// (other people talk to it), or from a call that also held its passages, it may be someone else's: left out, as
    /// before.
    #[test]
    fn the_night_pass_files_the_persons_own_health_apart() {
        let dir = tempfile::tempdir().unwrap();
        let config = with_agents(dir.path());
        apply(&config, &health_answer("quotidien"), &[], &[], false).unwrap();
        let shared = shared_text(&config);
        for word in ["cardi", "medical", "prise de sang"] {
            assert!(!shared.contains(word), "{word} in the shared part: {shared}");
        }
        assert!(shared.contains("aime le jardinage") && shared.contains("reserver le restaurant le jardin"), "{shared}");
        let (_, parked) = super::super::inbox(&config);
        let parked = parked.join("\n");
        for line in [
            "Contrôle cardiaque le 3 décembre",
            "Papa : Suivi en cardiologie",
            "Rendez-vous médical de papa : Le 3 décembre, Hugo l'emmène",
            "Emmener papa à sa prise de sang : 2099-12-03",
        ] {
            assert!(parked.contains(line), "{line} not parked: {parked}");
        }
        // the night after: those lines stay in « À ranger », never sent to the pass's model
        assert!(to_sort(parked.lines().map(String::from).collect()).is_empty(), "{parked}");

        // with a health agent: its private part, the task dated there
        let dir = tempfile::tempdir().unwrap();
        let config = with_agents(dir.path());
        crate::health::set_enabled(&config, "sante", true).unwrap();
        apply(&config, &health_answer("quotidien"), &[], &[], false).unwrap();
        let shared = shared_text(&config);
        assert!(!shared.contains("cardi") && !shared.contains("prise de sang"), "{shared}");
        assert!(super::super::inbox(&config).1.is_empty());
        let private: Vec<String> =
            super::super::all_pages(&config, Part::Health).into_iter().map(|(_, p)| p.render()).collect();
        let private = private.join("\n");
        assert!(private.contains("# Papa") && private.contains("Contrôle cardiaque le 3 décembre"), "{private}");
        assert!(private.contains("Le 3 décembre, Hugo l'emmène"), "{private}");
        let tasks = super::super::open_tasks(&config, Part::Health);
        assert!(
            tasks.iter().any(|t| t.title.starts_with("Emmener papa à sa prise de sang") && t.due == "2099-12-03"),
            "{tasks:?}"
        );

        // the family's agent: nothing of it anywhere, the rest filed
        let dir = tempfile::tempdir().unwrap();
        let config = with_agents(dir.path());
        apply(&config, &health_answer("famille"), &[], &[], false).unwrap();
        assert!(super::super::inbox(&config).1.is_empty());
        let shared = shared_text(&config);
        assert!(!shared.contains("cardi") && shared.contains("aime le jardinage"), "{shared}");
        assert!(super::super::all_pages(&config, Part::Health).is_empty());

        // review of carnet-health-file-apart (05/12): the call also held the family's agent's passages, so the agent a
        // line names is only the model's word (« quotidien » here may be Marie's « ma prise de sang jeudi »): nothing
        // of its health is filed, with or without a health agent; the rest is
        for health_agent in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let config = with_agents(dir.path());
            if health_agent {
                crate::health::set_enabled(&config, "sante", true).unwrap();
            }
            apply(&config, &health_answer("quotidien"), &[], &[], true).unwrap();
            assert!(super::super::inbox(&config).1.is_empty(), "{:?}", super::super::inbox(&config).1);
            assert!(super::super::all_pages(&config, Part::Health).is_empty());
            assert!(super::super::open_tasks(&config, Part::Health).is_empty());
            let shared = shared_text(&config);
            assert!(!shared.contains("cardi") && !shared.contains("prise de sang"), "{shared}");
            assert!(shared.contains("aime le jardinage") && shared.contains("reserver le restaurant"), "{shared}");
        }
    }

    /// Alex, 01/12 (carnet-no-health): a health fact parked in « À ranger » (no health agent to hold it) is never lost:
    /// the pass neither sends it to its model nor takes it out; the other lines go on being sorted.
    #[test]
    fn health_parked_in_the_inbox_stays_there() {
        let lines = vec![
            "- Papa : Contrôle cardiaque le 3 décembre — *Quotidien, 2026-12-01*".to_string(),
            "- Aime le jardinage — *Quotidien, 2026-12-01*".to_string(),
            "- Rendez-vous médical de papa : Le 3 décembre à 10 h — *Quotidien, 2026-12-01*".to_string(),
        ];
        assert_eq!(to_sort(lines), ["- Aime le jardinage — *Quotidien, 2026-12-01*"]);
    }
}
