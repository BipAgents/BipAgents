//! What holds the words of a conversation, and how it goes (21/12: an agent deleted left everything its person had
//! written to it in `bridge.db`, for ever, and in every backup).
//!
//! **One list** ([`FILES`]: the data folder; [`TABLES`]: `bridge.db`), read by the deletion of an agent and by the
//! deletion of one conversation ([`Gone`]). Whatever keeps a conversation's words or an agent's name is in it, with
//! what happens to it: erased with both, erased with the agent only, gone with age, or kept and why. A table, or a name
//! of the data folder, that is not in it makes a test fail: adding one means saying how it goes.
//!
//! **It survives a stop** ([`JOURNAL`]): a deletion is written there before anything is touched and leaves it once all
//! is erased. What a crash, a full disk or a locked database left undone is finished at the next start, or a minute
//! later. An agent's stores are erased a second time a moment after: a turn still ending may have written there
//! meanwhile. Rows go by small batches, so the other agents' writes go in between.
//!
//! **What agents deleted before 1.3.1 left behind** is erased once per place, at start ([`past`]): only agents that are
//! nowhere any more (not in the configuration, no folder of theirs). In doubt nothing is touched; a count is logged,
//! never a name nor a word.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::app::AppState;
use crate::config::Config;
use crate::store::Store;

/// The journal, in the data folder.
pub const JOURNAL: &str = "erasing.json";
/// Rows erased in one transaction.
const BATCH: usize = 200;
/// How often what is left in the journal is taken up again.
const EVERY: Duration = Duration::from_secs(60);
/// An agent's stores are erased again this long after the first time at least…
const AGAIN_SECONDS: f64 = 30.0;
/// …and at most, whatever the hub still says of its turns.
const AGAIN_AT_MOST_SECONDS: f64 = 6.0 * 3600.0;
/// The Hermes sessions behind a deleted conversation (its calls, its finished tasks) that Hermes can't delete now are
/// asked again for this long.
const HIDDEN_SECONDS: f64 = 7.0 * 86_400.0;

// -- what goes ----------------------------------------------------------------------------------------------------------

/// One conversation: its thread and the Hermes sessions that held it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Conversation {
    pub thread: String,
    /// The thread's kind (`main` keeps its id and starts again empty).
    pub kind: String,
    #[serde(default)]
    pub sessions: Vec<String>,
}

/// Whose words go: all an agent's (`of`: None), or one conversation's.
#[derive(Debug, Clone, PartialEq)]
pub struct Gone {
    pub agent: String,
    pub of: Option<Conversation>,
    /// When it was deleted (Unix seconds): what a main conversation started again holds since then stays.
    pub at: f64,
}

impl Gone {
    pub fn agent(name: &str) -> Self {
        Gone { agent: name.to_string(), of: None, at: crate::py::time_time() }
    }

    pub fn conversation(agent: &str, of: Conversation) -> Self {
        Gone { agent: agent.to_string(), of: Some(of), at: crate::py::time_time() }
    }

    pub fn whole(&self) -> bool {
        self.of.is_none()
    }

    pub fn sessions(&self) -> &[String] {
        self.of.as_ref().map(|c| c.sessions.as_slice()).unwrap_or_default()
    }

    /// Whether what is kept for `agent` in `session` goes.
    pub fn takes(&self, agent: &str, session: Option<&str>) -> bool {
        agent == self.agent && (self.whole() || session.is_some_and(|s| self.sessions().iter().any(|x| x == s)))
    }

    /// The same of an entry of a store: its agent is its own, or the one of the offer or routine it is about, or
    /// `of_agent` (a file of one agent's, whose entries don't say it).
    fn holds(&self, entry: &Value, of_agent: Option<&str>) -> bool {
        match entry {
            Value::Object(map) => {
                let inner = || ["offer", "routine"].iter().find_map(|k| map.get(*k)?.get("agent")?.as_str());
                let Some(agent) = map.get("agent").and_then(Value::as_str).or_else(inner).or(of_agent) else {
                    return false;
                };
                let session = ["session", "session_id"].iter().find_map(|k| map.get(*k)?.as_str());
                self.takes(agent, session)
            }
            // a list of agents, or of (agent, …)
            Value::String(name) => self.whole() && *name == self.agent,
            Value::Array(items) => self.whole() && items.first().and_then(Value::as_str) == Some(&self.agent),
            _ => false,
        }
    }
}

type Erase = fn(&Config, &Gone) -> io::Result<()>;

/// How a file or folder of the data folder goes.
pub enum Goes {
    /// At once, with an agent and with one conversation.
    Both(Erase),
    /// At once with the agent; it is the agent's, a conversation's deletion leaves it.
    WithAgent(Erase),
    /// The same through the module's own `forget`, which logs what it could not do.
    Forget(fn(&Config, &str)),
    /// The entry named erases it too.
    With(&'static str),
    /// By itself, with age.
    Ages(&'static str),
    /// It stays, and why.
    Stays(&'static str),
}

use Goes::{Ages, Both, Forget, Stays, With, WithAgent};

/// Every name directly in the data folder.
pub const FILES: &[(&str, Goes)] = &[
    // -- a conversation's own words
    ("live-calls", Both(crate::live_calls::erase)),
    ("briefs", Both(crate::live_brief::erase)),
    ("call-recaps", With("briefs")),
    ("posted", Both(crate::posted::erase)),
    // what a chain of agents spent stays counted there (`chain-ledger.json`: amounts)
    ("jobs", Both(crate::jobs::erase)),
    ("approvals", Both(crate::approvals_log::erase)),
    ("held-approvals.json", Both(crate::held_approvals::erase)),
    ("tool-asks.json", Both(crate::tool_asks::erase)),
    ("urgent-carts.json", Both(crate::urgent_pay::erase)),
    ("card-places.json", Both(crate::card_place::erase)),
    ("pay-lines.jsonl", Both(crate::pay_line::erase)),
    ("vault-fills.jsonl", Both(crate::vault_line::erase)),
    // shown read-only: it ends for its readers too (`run`)
    ("read-shares.json", Both(crate::read_shares::erase)),
    // one conversation's: msg_queue.rs `forget_sessions`, which holds the queue in memory (`in_memory`)
    ("queue", WithAgent(|c, g| child(c, "queue", &format!("{}.json", g.agent)))),
    // -- the agent's
    ("routines.json", WithAgent(crate::routines::erase)),
    ("triggers.json", WithAgent(crate::triggers::erase)),
    ("plans.json", WithAgent(crate::plans::erase)),
    ("offers.json", WithAgent(crate::plans::offers::erase)),
    ("plans-sources.json", WithAgent(crate::plans::sources::erase)),
    ("offer_ideas.json", WithAgent(crate::offer_ideas::erase)),
    // its settings and accounts are the person's; drafts.json, outlook's too: 30 days, no agent in them
    ("mail", WithAgent(|c, g| crate::mail_tidy::erase(c, g).and(crate::mail_rules::erase(c, g)))),
    ("mail-scans", WithAgent(|c, g| remove(&crate::mail_scan::job_path(c, &g.agent)))),
    ("agent-pairs.json", WithAgent(crate::agent_pairs::erase)),
    ("agent-hops.json", WithAgent(crate::agent_hops::erase)),
    ("agent-firsts.json", Forget(crate::agent_hops::forget_first)),
    ("contact-sites.json", WithAgent(crate::contact_sites::erase)),
    ("tips.json", WithAgent(crate::feature_tips::erase)),
    ("heavy_work.json", WithAgent(crate::heavy_work::erase)),
    ("space-tidy.json", WithAgent(crate::space_tidy::erase)),
    ("storage.json", WithAgent(crate::storage_watch::erase)),
    ("space-archives", WithAgent(|c, g| child(c, "space-archives", &g.agent))),
    ("space-out", WithAgent(|c, g| child(c, "space-out", &g.agent))),
    ("connector-data", WithAgent(|c, g| child(c, "connector-data", &g.agent))),
    ("templates", WithAgent(crate::templates::erase)),
    ("agent_proactive.json", WithAgent(crate::agent_proactive::erase)),
    ("agent_groups.json", WithAgent(|c, g| crate::agent_groups::set_group(c, &g.agent, "").map(|_| ()))),
    ("agent-shares.json", WithAgent(crate::agent_shares::erase)),
    ("family-news.json", WithAgent(crate::family_news::erase)),
    ("sent-photos.json", WithAgent(crate::files_kept::erase)),
    ("sent-files", Forget(crate::sent_files::forget)),
    ("agent-audio", WithAgent(|c, g| child(c, "agent-audio", &g.agent))),
    ("envoi", WithAgent(|c, g| child(c, "envoi", &g.agent))),
    ("rust-toolsets", WithAgent(|c, g| child(c, "rust-toolsets", &format!("{}.json", g.agent)))),
    ("coexist-authored", WithAgent(|c, g| child(c, "coexist-authored", &format!("{}.json", g.agent)))),
    ("workspaces", WithAgent(|c, g| child(c, "workspaces", &hex::encode(&g.agent)))),
    ("mounted-outputs", WithAgent(|c, g| child(c, "mounted-outputs", &hex::encode(&g.agent)))),
    ("whatsapp-import", WithAgent(crate::whatsapp_import::erase)),
    ("phone-exit.json", Forget(crate::phone_exit::forget)),
    ("backups", WithAgent(before_rust)),
    // the mails held for its address, and its link to a mailbox of the person's own. A Kerfy Studio address keeps its
    // record until the guichet has deleted it (`mailboxes`), or its mails have aged out (`purge_due`)
    (
        "agent-email",
        WithAgent(|c, g| {
            crate::agent_email::drop_own(c, &g.agent)?;
            child(c, "agent-email/held", &g.agent)
        }),
    ),
    ("connectors", Forget(crate::connectors::forget)),
    ("agent-tools.json", Forget(crate::agent_tools::forget)),
    ("agent-pages", With("agent-tools.json")),
    ("shared-pages.json", With("agent-tools.json")),
    ("approval-level.json", With("agent-tools.json")),
    ("agent-maps", With("agent-tools.json")),
    ("agent_shared_memory.json", With("agent-tools.json")),
    ("archives.json", With("agent-tools.json")),
    ("archive-index", With("agent-tools.json")),
    ("archive-records", With("agent-tools.json")),
    ("friends-cards.json", Forget(crate::friends_cards::forget)),
    ("guide.json", Forget(crate::guide::forget)),
    ("project-agents.json", Forget(crate::project_agent::forget)),
    ("family-agent.json", Forget(crate::family_agent::forget)),
    ("health", Forget(crate::health::forget)),
    ("calendar.json", Forget(crate::calendar::forget)),
    ("reminders.json", Forget(crate::reminders::forget)),
    ("contacts.json", Forget(crate::contacts::forget)),
    // -- with age
    ("shared-files", Ages("app.rs `purge_loop`: the files of an agent that is gone, at the next round")),
    ("shared-files.json", Ages("as shared-files")),
    ("shared-held", Ages("a relative's file waiting for its message: a day")),
    ("drive-undo.json", Ages("30 days: ids, no words")),
    ("meet.json", Ages("30 days once over: the person's own appointments with a relative")),
    ("map-routes", Ages("30 days: routes, no agent")),
    ("audio", Ages("the outbox's readings: with their rows (`outbox`)")),
    // -- the agent's rights, gone through delete_agent's own steps
    ("agent-rules.json", Stays("who may write to whom: shares.rs `forget`")),
    ("tool-access.json", Stays("which agents have which tool: tool_access.rs `sync`")),
    ("shares", Stays("its shared folder: shares.rs `forget`")),
    ("authored-shares", Stays("as shares")),
    ("holder-root", Stays("an empty root for podman")),
    ("sandbox.json", Stays("volumes' names: sandbox.rs `forget`")),
    ("sandbox-sites.json", Stays("as sandbox.json")),
    ("sandbox-proxy", Stays("as sandbox.json")),
    ("browsers", Stays("its browser: browsers.rs `remove`")),
    ("spaces", Stays("its own space: spaces.rs `remove`")),
    ("obsidian", Stays("which agents read the person's vault: obsidian.rs `forget_agent`")),
    ("outlook", Stays("the person's mailboxes: outlook.rs `forget_agent`")),
    ("connections", Stays("the person's accounts: drives.rs, google_calendar.rs `forget_agent`")),
    // -- the person's own, wherever it was said
    ("vault", Stays("the person's vault (its rights: `forget_agent`) and the payments' journal, 3 years, by law")),
    ("link", Stays("the person's Link wallet")),
    ("notebook", Stays("the Carnet: what the person had noted, theirs to erase")),
    ("family-notebook.json", Stays("the family's Carnet")),
    ("family-searched.json", Stays("the family's own searches")),
    ("rooms", Stays("the group discussions are everyone's in them: the agent's messages stay, shown « gone »")),
    ("rooms-guest.json", Stays("sessions lent to a relative's discussion: ids")),
    ("site-memory", Stays("how sites work: no person, no agent")),
    ("skill-library", Stays("the person's own skills")),
    ("shared-with-me.json", Stays("a relative's agents")),
    ("vault_used.json", Stays("which items were used, no words")),
    // -- the place's own, no agent's words
    ("agent_restarts.json", Stays("the time and reason of each agent's last restart")),
    ("agent_notify.json", Stays("a switch of 1.1, dropped at start")),
    ("authored-skills", Stays("hashes")),
    ("offers.key", Stays("a key")),
    ("bridge.db", Stays("table by table: `TABLES`")),
    (JOURNAL, Stays("this journal: names until the end of an erasure")),
    ("own-space-back.json", Stays("a move under way")),
    ("place-move.json", Stays("a move under way")),
    ("agents-preparing.json", Stays("agents being made")),
    ("console.json", Stays("a switch")),
    ("fast-browser.json", Stays("a program's version")),
    ("files.json", Stays("a number of days")),
    ("time.json", Stays("the person's time zone")),
    ("measures.json", Stays("counts")),
    ("offer-catalogue.json", Stays("the offer's models and prices, as the guichet last said them")),
    ("weather", Stays("a switch of 1.1, dropped at start; the forecasts' cache")),
    ("triggers-mail.json", Stays("mailboxes' positions")),
    ("device-keys.json", Stays("the phones' keys")),
    ("households.json", Stays("the linked households")),
    ("family-relay.json", Stays("links' keys")),
    ("family-relay-seen", Stays("nonces")),
    ("home-link", Stays("a link's keys")),
    ("peers.json", Stays("Hermes' own peers, no words")),
    ("phone-exit", Stays("a link's keys")),
    ("map-tiles", Stays("maps")),
    ("map-vector", Stays("maps")),
    ("exercises", Stays("gym exercises' pictures and movements")),
    ("favicons", Stays("sites' icons")),
    ("lan", Stays("a certificate")),
    ("search", Stays("a port")),
    ("profiles", Stays("the hub's own, the agent's folder goes with it")),
];

/// How a table of `bridge.db` goes.
pub enum Rows {
    /// With the agent, all its rows; with one conversation, those this condition takes (none: it holds no words of
    /// it). `?1` the agent, `?2` the conversation's threads (JSON), `?3` its sessions (JSON), `?4` its kind, `?5` when
    /// it was deleted.
    Go(Option<&'static str>),
    /// It stays, and why.
    Keep(&'static str),
}

/// Every table of `bridge.db`, the ones that lead to the others last.
pub const TABLES: &[(&str, Rows)] = &[
    // the Boîte: a routine's report has no session, or its run's (a `routine` thread): it stays in the main one
    ("outbox", Rows::Go(Some("?4<>'routine' AND session_id IN (SELECT value FROM json_each(?3))"))),
    (
        "notifications",
        Rows::Go(Some(
            "(thread_id IN (SELECT value FROM json_each(?2)) AND created_at<=?5) \
             OR (?4<>'routine' AND session_id IN (SELECT value FROM json_each(?3)))",
        )),
    ),
    ("thread_sends", Rows::Go(Some(IN_THREAD))),
    ("thread_instant", Rows::Go(Some(IN_THREAD))),
    ("thread_files", Rows::Go(Some(IN_THREAD))),
    ("long_text_files", Rows::Go(Some(IN_THREAD))),
    ("turn_times", Rows::Go(Some("session_id IN (SELECT value FROM json_each(?3))"))),
    ("watched_runs", Rows::Go(Some("session_id IN (SELECT value FROM json_each(?3))"))),
    ("cron_jobs", Rows::Go(None)),
    // ids and hashes, no words: the other devices' place in it, by which they are told what was deleted
    ("lab_windows", Rows::Go(None)),
    // no words once sent, and a late retry must still find that it was (`thread_sends`' trigger empties the plan)
    ("lab_dispatch", Rows::Go(None)),
    ("lab_requests", Rows::Go(None)),
    ("lab_deletions", Rows::Go(None)),
    ("lab_uploads", Rows::Go(None)),
    (
        "lab_deliveries",
        Rows::Go(Some(
            "phase<>'published' AND ?4<>'routine' AND (source_session IN (SELECT value FROM json_each(?3)) \
             OR source_thread IN (SELECT value FROM json_each(?2)))",
        )),
    ),
    ("lab_held_cards", Rows::Go(Some("json_extract(snapshot,'$.held.session') IN (SELECT value FROM json_each(?3))"))),
    ("threads", Rows::Go(Some("kind<>'main' AND id IN (SELECT value FROM json_each(?2))"))),
    ("thread_segments", Rows::Go(Some("session_id IN (SELECT value FROM json_each(?3))"))),
    // replies and reactions name no agent: store.rs' triggers take them with the rows above, in the same transaction
    ("bubble_sources", Rows::Keep(WITH_THREAD)),
    ("bubble_quotes", Rows::Keep(WITH_THREAD)),
    ("bubble_signs", Rows::Keep(WITH_THREAD)),
    ("bubble_links", Rows::Keep(WITH_THREAD)),
    ("devices", Rows::Keep("the phones")),
    ("lab_agent_clock", Rows::Keep("a counter by agent: a name used again would count from zero")),
    ("lab_native_profiles", Rows::Keep("the names that can't be used again")),
    ("lab_migration", Rows::Keep("one line: the migration's state")),
    ("conversation_release", Rows::Keep("the names that can't be used again")),
    ("conversation_retired", Rows::Keep("the names that can't be used again")),
    ("lab_repair_keys", Rows::Keep("keys only; a long text's file name goes with its row (`long_texts`)")),
    ("lab_import_gaps", Rows::Keep("as lab_repair_keys")),
];

const WITH_THREAD: &str = "no agent in it: gone with its `threads`, `thread_segments` or `thread_sends` row (triggers)";
const IN_THREAD: &str = "thread_id IN (SELECT value FROM json_each(?2)) AND created_at<=?5";

// -- the stores' files (each module takes its own lock around these) ------------------------------------------------------

/// The entries of a JSON store that go: in `lists` (a top-level list or a map by id; « » : the file itself), those of
/// the agent (or conversation); in `keyed` (a map by agent), the agent's. Written whole and only when something goes.
/// A file that can't be read or isn't JSON is left as it is, and said.
pub fn book(path: &Path, gone: &Gone, lists: &[&str], keyed: &[&str]) -> io::Result<()> {
    book_and(path, gone, lists, keyed, |_| ())
}

/// [`book`], then `more` on the store (its return is the store's own business: compared as written).
pub fn book_and(
    path: &Path,
    gone: &Gone,
    lists: &[&str],
    keyed: &[&str],
    more: impl FnOnce(&mut Value),
) -> io::Result<()> {
    let text = match std::fs::read(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        read => read?,
    };
    let mut data: Value = serde_json::from_slice(&text)?;
    let before = data.clone();
    for name in lists {
        if name.is_empty() {
            drop_entries(&mut data, gone);
        } else if let Some(map) = data.as_object_mut() {
            // one entry on its own (a lease), or many
            if map.get(*name).is_some_and(|v| v.get("agent").is_some_and(Value::is_string) && gone.holds(v, None)) {
                map.shift_remove(*name);
            } else if let Some(entries) = map.get_mut(*name) {
                drop_entries(entries, gone);
            }
        }
    }
    for name in keyed.iter().filter(|_| gone.whole()) {
        let map =
            if name.is_empty() { data.as_object_mut() } else { data.get_mut(*name).and_then(Value::as_object_mut) };
        if let Some(map) = map {
            map.shift_remove(&gone.agent);
        }
    }
    more(&mut data);
    if data == before {
        return Ok(());
    }
    crate::profile_files::write_atomic_with(path, &serde_json::to_vec(&data)?, 0o600)
}

fn drop_entries(entries: &mut Value, gone: &Gone) {
    match entries {
        Value::Array(items) => items.retain(|e| !gone.holds(e, None)),
        Value::Object(map) => map.retain(|_, e| !gone.holds(e, None)),
        _ => {}
    }
}

/// The lines of a JSON lines file that go (`of_agent`: the agent whose file it is, when its lines don't say).
pub fn lines(path: &Path, gone: &Gone, of_agent: Option<&str>) -> io::Result<()> {
    let text = match std::fs::read_to_string(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        read => read?,
    };
    let goes = |line: &&str| serde_json::from_str::<Value>(line).is_ok_and(|v| gone.holds(&v, of_agent));
    let kept: String = text.lines().filter(|l| !goes(l)).flat_map(|l| [l, "\n"]).collect();
    if kept.lines().count() == text.lines().count() {
        return Ok(());
    }
    crate::profile_files::write_atomic_with(path, kept.as_bytes(), 0o600)
}

/// A file or a folder, never through a link (a link itself goes).
pub fn remove(path: &Path) -> io::Result<()> {
    let result = match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
        Err(e) => Err(e),
    };
    match result {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// `name` in the folder `folder` of the data folder.
fn child(config: &Config, folder: &str, name: &str) -> io::Result<()> {
    if name.is_empty() || name.starts_with('.') || name.contains(['/', '\\', '\0']) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a plain name"));
    }
    remove(&PathBuf::from(config.data_dir()).join(folder).join(name))
}

/// Its personality and memory in the copies made before the Rust engine (agent_runtime/migrate.rs, the last 3).
fn before_rust(config: &Config, gone: &Gone) -> io::Result<()> {
    let entries = match std::fs::read_dir(PathBuf::from(config.data_dir()).join("backups")) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        read => read?,
    };
    for entry in entries {
        let name = entry?.file_name().to_string_lossy().into_owned();
        if name.starts_with("pre-rust-agent-") {
            child(config, &format!("backups/{name}/profiles"), &gone.agent)?;
        }
    }
    Ok(())
}

/// Every file of [`FILES`] that goes, each one tried: the first error.
pub fn files(config: &Config, gone: &Gone) -> io::Result<()> {
    let mut result = Ok(());
    for (name, goes) in FILES {
        let erase = match goes {
            Both(erase) => erase,
            WithAgent(erase) if gone.whole() => erase,
            Forget(forget) if gone.whole() => {
                forget(config, &gone.agent);
                continue;
            }
            _ => continue,
        };
        if let Err(error) = erase(config, gone) {
            tracing::warn!(target: "bipbridge::erase", store = name, error = %error, "not erased yet");
            result = result.and(Err(error));
        }
    }
    result
}

// -- bridge.db ----------------------------------------------------------------------------------------------------------

/// The rows that go. `keep_name`: the agent's name must stay known (a place of the offer never gives it again,
/// threads/activation.rs `reserve_profile_ids`): one bare line of `threads`, no title.
pub async fn rows(store: &Store, gone: &Gone, keep_name: bool) -> anyhow::Result<()> {
    let threads = match &gone.of {
        None => Vec::new(),
        Some(of) => {
            let sessions = json!(of.sessions).to_string();
            let found = store
                .run(
                    "SELECT DISTINCT thread_id FROM thread_segments WHERE agent=? AND session_id IN (SELECT value FROM json_each(?))",
                    vec![gone.agent.clone().into(), sessions.into()],
                )
                .await?;
            let mut all = vec![of.thread.clone()];
            all.extend(
                found.iter().filter_map(|r| r["thread_id"].as_str()).filter(|t| *t != of.thread).map(str::to_string),
            );
            all
        }
    };
    let present: BTreeSet<String> = store
        .run("SELECT name FROM sqlite_schema WHERE type='table'", vec![])
        .await?
        .iter()
        .filter_map(|r| r["name"].as_str().map(str::to_string))
        .collect();
    let mut result = Ok(());
    for (table, rows) in TABLES {
        let Rows::Go(condition) = rows else { continue };
        let condition = match (gone.whole(), condition) {
            (true, _) => "1",
            (false, Some(condition)) => condition,
            (false, None) => continue,
        };
        if !present.contains(*table) {
            continue;
        }
        if let Err(error) = table_rows(store, table, condition, gone, &threads, keep_name && gone.whole()).await {
            tracing::warn!(target: "bipbridge::erase", store = table, error = %format!("{error:#}"), "not erased yet");
            result = result.and(Err(error));
        }
    }
    // the pages freed are zeroed (store.rs `secure_delete`), the journal's copies of them go with this
    let _ = store.run("PRAGMA wal_checkpoint(TRUNCATE)", vec![]).await;
    result
}

/// The rows of an agent's long texts, or of one conversation's until `at` (their files deleted: threads/long_texts.rs).
pub async fn long_texts(store: &Store, agent: &str, of: Option<(&str, f64)>) -> anyhow::Result<()> {
    let gone = Gone {
        agent: agent.to_string(),
        of: of.map(|(thread, _)| Conversation { thread: thread.to_string(), ..Conversation::default() }),
        at: of.map(|(_, at)| at).unwrap_or_default(),
    };
    let (condition, threads) = match of {
        Some((thread, _)) => (IN_THREAD, vec![thread.to_string()]),
        None => ("1", Vec::new()),
    };
    table_rows(store, "long_text_files", condition, &gone, &threads, false).await
}

/// A time (Unix seconds) as `bridge.db` writes it.
pub fn stamp(at: f64) -> String {
    chrono::DateTime::from_timestamp_micros((at * 1e6) as i64).map(crate::store::iso).unwrap_or_default()
}

async fn table_rows(
    store: &Store,
    table: &'static str,
    condition: &'static str,
    gone: &Gone,
    threads: &[String],
    keep_name: bool,
) -> anyhow::Result<()> {
    let kind = gone.of.as_ref().map(|c| c.kind.clone()).unwrap_or_default();
    let params =
        [gone.agent.clone(), json!(threads).to_string(), json!(gone.sessions()).to_string(), kind, stamp(gone.at)];
    loop {
        let params = params.clone();
        let more = store
            .lab_transaction(move |tx| {
                let mut keep = String::new();
                if keep_name && table == "threads" {
                    let name: Option<String> = tx
                        .query_row(
                            "SELECT id FROM threads WHERE agent=? ORDER BY kind='main' DESC, created_at, id LIMIT 1",
                            [&params[0]],
                            |r| r.get(0),
                        )
                        .optional()?;
                    if let Some(id) = name {
                        tx.execute(
                            "UPDATE threads SET title=NULL, origin=NULL, hidden=1 WHERE id=? \
                             AND (title IS NOT NULL OR origin IS NOT NULL OR hidden<>1)",
                            [&id],
                        )?;
                        keep = id;
                    }
                }
                let sql = format!("SELECT rowid FROM {table} WHERE agent=?1 AND ({condition})");
                let mut found = select(tx, &sql, &params)?;
                if !keep.is_empty() {
                    let kept: i64 = tx.query_row("SELECT rowid FROM threads WHERE id=?", [&keep], |r| r.get(0))?;
                    found.retain(|id| *id != kept);
                }
                // a long text's file is named after its first words: its key goes from the migration's notes too
                let noted = match table {
                    "long_text_files" => noting(tx)?,
                    _ => Vec::new(),
                };
                let more = found.len() > BATCH;
                for id in found.iter().take(BATCH) {
                    if table == "outbox" {
                        // its reading aloud first: without its row nothing would know the file
                        let audio: Option<String> =
                            tx.query_row("SELECT audio_path FROM outbox WHERE rowid=?", [id], |r| r.get(0))?;
                        if let Some(path) = audio.filter(|p| !p.is_empty()) {
                            remove(Path::new(&path))?;
                        }
                    }
                    let key: Option<String> = match noted.is_empty() {
                        true => None,
                        false => tx
                            .query_row("SELECT json_array(agent,path) FROM long_text_files WHERE rowid=?", [id], |r| {
                                r.get(0)
                            })
                            .optional()?,
                    };
                    tx.execute(&format!("DELETE FROM {table} WHERE rowid=?"), [id])?;
                    for notes in &noted {
                        tx.execute(&format!("DELETE FROM {notes} WHERE name='long_text_files' AND pk=?"), [&key])?;
                    }
                }
                Ok(more)
            })
            .await?;
        if !more {
            return Ok(());
        }
        tokio::task::yield_now().await;
    }
}

/// The migration's tables of keys this database has (threads/activation.rs `install_tracking`).
fn noting(tx: &Connection) -> rusqlite::Result<Vec<String>> {
    let mut statement = tx.prepare(
        "SELECT name FROM sqlite_schema WHERE type='table' AND name IN ('lab_repair_keys','lab_import_gaps')",
    )?;
    let found = statement.query_map([], |r| r.get(0))?;
    found.collect()
}

/// Rows' numbers (`params`: as many as the statement has).
fn select(tx: &Connection, sql: &str, params: &[String]) -> rusqlite::Result<Vec<i64>> {
    let mut statement = tx.prepare(sql)?;
    let wanted = statement.parameter_count().min(params.len());
    let found = statement.query_map(rusqlite::params_from_iter(&params[..wanted]), |r| r.get(0))?;
    found.collect()
}

// -- the whole ----------------------------------------------------------------------------------------------------------

/// Whether a deleted agent's name must stay known in `bridge.db`.
fn keeps_name(config: &Config) -> bool {
    config.cloud || crate::threads::lab::enabled()
}

/// All of it: what the bridge holds in memory first (it would write it again), the files, the rows. Everything is
/// tried; the first error comes back. Doing it again changes nothing.
pub async fn run(state: &AppState, gone: &Gone) -> anyhow::Result<()> {
    in_memory(state, gone);
    let (config, what) = (state.config(), gone.clone());
    let keep_name = keeps_name(&config);
    let files = tokio::task::spawn_blocking(move || files(&config, &what)).await?;
    // the shares it ends (read_shares.rs), beside the deletion: a guichet that doesn't answer never holds it
    let told = state.clone();
    tokio::spawn(async move { crate::read_shares::tell_stopped(&told).await });
    let rows = rows(&state.store, gone, keep_name).await;
    files?;
    rows
}

fn in_memory(state: &AppState, gone: &Gone) {
    let queues = crate::msg_queue::queues_of(state);
    match &gone.of {
        None => queues.forget(&gone.agent),
        Some(of) => queues.forget_sessions(&gone.agent, &of.sessions),
    }
    crate::threads::threads_of(state).forget_kept(gone);
}

// -- the journal --------------------------------------------------------------------------------------------------------

/// How far an agent's deletion is.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Phase {
    /// The person asked: its folder and its section may still be there.
    Asked,
    /// It is out of the configuration.
    Gone,
    /// Its stores are erased; once more a moment later.
    Swept,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Leaving {
    phase: Phase,
    at: f64,
    /// A family's agent: its members' apps are told.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    family: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Unfinished {
    agent: String,
    at: f64,
    of: Conversation,
    /// The Hermes sessions behind it still to delete (its calls, its finished tasks).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    hidden: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Journal {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    agents: BTreeMap<String, Leaving>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    conversations: Vec<Unfinished>,
    /// The agents whose Kerfy Studio address is still to delete at the guichet ([`mailboxes`]).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    mail: BTreeSet<String>,
    /// When what the agents deleted before had left was erased ([`past`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    past: Option<f64>,
}

static WRITING: Mutex<()> = Mutex::new(());

fn journal_path(config: &Config) -> PathBuf {
    PathBuf::from(config.data_dir()).join(JOURNAL)
}

fn read(config: &Config) -> io::Result<Journal> {
    match std::fs::read(journal_path(config)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Journal::default()),
        text => Ok(serde_json::from_slice(&text?)?),
    }
}

fn change<T>(config: &Config, f: impl FnOnce(&mut Journal) -> T) -> io::Result<T> {
    let _one = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let mut journal = read(config)?;
    let before = journal.clone();
    let out = f(&mut journal);
    if journal != before {
        let path = journal_path(config);
        std::fs::create_dir_all(path.parent().unwrap_or(Path::new(".")))?;
        crate::profile_files::write_registry(&path, &serde_json::to_vec(&journal)?)?;
    }
    Ok(out)
}

/// A line of the journal that can't be written stops nothing: the deletion goes on, only a crash in it would not be
/// finished.
fn note(config: &Config, f: impl FnOnce(&mut Journal)) {
    if let Err(error) = change(config, f) {
        tracing::warn!(target: "bipbridge::erase", error = %error, "the deletions' journal can't be written");
    }
}

/// `agent`'s deletion starts (before anything of it is touched).
pub fn asked(config: &Config, agent: &str, family: bool) {
    let entry = Leaving { phase: Phase::Asked, at: crate::py::time_time(), family };
    note(config, |j| {
        j.agents.insert(agent.to_string(), entry);
    });
}

/// It could not be: the agent stays, whole.
pub fn cancelled(config: &Config, agent: &str) {
    note(config, |j| {
        j.agents.remove(agent);
    });
}

fn step(config: &Config, agent: &str, phase: Phase) {
    note(config, |j| {
        let entry = j.agents.entry(agent.to_string()).or_insert(Leaving { phase, at: 0.0, family: false });
        (entry.phase, entry.at) = (phase, crate::py::time_time());
    });
}

/// `agent` is out of the configuration.
pub fn left(config: &Config, agent: &str) {
    step(config, agent, Phase::Gone);
}

/// The names of agents whose stores are not all erased yet: a new agent must not find them.
pub fn names(config: &Config) -> Vec<String> {
    read(config).map(|j| j.agents.into_keys().chain(j.mail).collect()).unwrap_or_default()
}

/// The stores of an agent that has just left. An error is logged and taken up again: the agent is deleted already.
pub async fn after(state: &AppState, agent: &str) {
    let config = state.config();
    if crate::agent_email::may_be_at_guichet(&config, agent) {
        note(&config, |j| {
            j.mail.insert(agent.to_string());
        });
        tokio::spawn(mailboxes(state.clone())); // beside the deletion: a guichet that doesn't answer never holds it
    }
    match run(state, &Gone::agent(agent)).await {
        Ok(()) => step(&state.config(), agent, Phase::Swept),
        Err(error) => {
            tracing::warn!(target: "bipbridge::erase", error = %format!("{error:#}"), "a deleted agent's stores not all erased: tried again");
        }
    }
}

/// The addresses of deleted agents, at the guichet: one it doesn't delete now is tried again at the next round.
async fn mailboxes(state: AppState) {
    let config = state.config();
    for agent in read(&config).map(|j| j.mail).unwrap_or_default() {
        // an agent put back by hand since keeps its address
        if !state.config().agents.contains_key(&agent) {
            if let Err(error) = crate::agent_email::delete_with_agent(&config, &agent).await {
                tracing::warn!(target: "bipbridge::erase", error = %error.detail, "a deleted agent's address not deleted yet");
                continue;
            }
        }
        note(&config, |j| {
            j.mail.remove(&agent);
        });
    }
}

/// One conversation erased, its Hermes sessions already deleted. `hidden`: the sessions behind it, deleted too. An
/// error comes back once it is noted: it is taken up again.
pub async fn conversation(state: &AppState, gone: &Gone, hidden: Vec<String>) -> anyhow::Result<()> {
    let Some(of) = gone.of.clone() else { return Ok(()) };
    let entry = Unfinished { agent: gone.agent.clone(), at: gone.at, of, hidden };
    let noted = entry.clone();
    note(&state.config(), |j| j.conversations.push(noted));
    finish_conversation(state, entry).await
}

async fn finish_conversation(state: &AppState, mut entry: Unfinished) -> anyhow::Result<()> {
    let config = state.config();
    let same = |e: &Unfinished, at: f64, thread: &str| e.at == at && e.of.thread == thread;
    let (at, thread) = (entry.at, entry.of.thread.clone());
    // an agent deleted since: its own erasure takes everything
    if let Some(agent) = config.agents.get(&entry.agent) {
        let mut left = Vec::new();
        for session in std::mem::take(&mut entry.hidden) {
            match state.hermes.delete_session(agent, &session).await {
                Ok(()) | Err(crate::hermes::HermesError::Http { status: 404, .. }) => {}
                Err(_) if crate::py::time_time() - at < HIDDEN_SECONDS => left.push(session),
                Err(_) => {}
            }
        }
        crate::threads::long_texts::forget(&state.store, &config, agent, Some((&thread, at))).await?;
        run(state, &Gone { agent: entry.agent.clone(), of: Some(entry.of.clone()), at }).await?;
        if !left.is_empty() {
            note(&config, |j| {
                if let Some(e) = j.conversations.iter_mut().find(|e| same(e, at, &thread)) {
                    e.hidden = left;
                }
            });
            return Ok(());
        }
    }
    note(&config, |j| j.conversations.retain(|e| !same(e, at, &thread)));
    Ok(())
}

/// The Hermes sessions behind a conversation the person never sees as such: its Live calls' and its finished tasks'.
pub fn hidden_sessions(config: &Config, agent: &str, sessions: &[String]) -> Vec<String> {
    let mut out: Vec<String> = crate::live_calls::sessions_of(config, agent, sessions);
    out.extend(crate::jobs::ended_sessions(config, agent, sessions));
    out.sort();
    out.dedup();
    out.retain(|s| !s.is_empty() && !sessions.contains(s));
    out
}

// -- at start, and after --------------------------------------------------------------------------------------------------

/// What a stop left undone, then what comes later; what the agents of before had left, once.
pub async fn run_forever(state: AppState) {
    tokio::time::sleep(Duration::from_secs(1)).await;
    let mut look_back = true;
    loop {
        round(&state, &mut look_back).await;
        tokio::time::sleep(EVERY).await;
    }
}

/// `look_back`: whether the agents of before are looked at (a failure there waits for the next start).
async fn round(state: &AppState, look_back: &mut bool) {
    let config = state.config();
    if crate::place_move::moving(&config) {
        return; // the place is being copied: the other one finishes it
    }
    let journal = match read(&config) {
        Ok(journal) => journal,
        Err(error) => {
            tracing::warn!(target: "bipbridge::erase", error = %error, "the deletions' journal can't be read");
            return;
        }
    };
    for name in journal.agents.keys() {
        if let Err(error) = finish(state, name).await {
            tracing::warn!(target: "bipbridge::erase", error = %format!("{error:#}"), "a deletion not finished yet");
        }
    }
    if !journal.mail.is_empty() {
        tokio::spawn(mailboxes(state.clone()));
    }
    for entry in journal.conversations {
        if let Err(error) = finish_conversation(state, entry).await {
            tracing::warn!(target: "bipbridge::erase", error = %format!("{error:#}"), "a conversation not all erased yet");
        }
    }
    if journal.past.is_none() && *look_back {
        match past(state).await {
            Ok(Some(done)) => {
                tracing::info!(target: "bipbridge::erase", erased = done.erased, left = done.left,
                    "what the agents deleted before had left behind: erased");
                note(&state.config(), |j| j.past = Some(crate::py::time_time()));
            }
            Ok(None) => {}
            Err(error) => {
                *look_back = false;
                tracing::warn!(target: "bipbridge::erase", error = %format!("{error:#}"), "what the agents deleted before left: tried again at the next start");
            }
        }
    }
}

/// One agent's deletion taken up where it is.
async fn finish(state: &AppState, name: &str) -> anyhow::Result<()> {
    let _guard = crate::agents_admin::LOCK.lock().await;
    let config = state.config();
    let Some(entry) = read(&config)?.agents.get(name).cloned() else { return Ok(()) };
    let served = config.agents.get(name).cloned();
    match (entry.phase, served) {
        (Phase::Asked, Some(agent)) => crate::agents_admin::remove_held(state, &agent, entry.family, true).await,
        // the name is an agent's again (its section put back by hand): it is living, nothing of it goes
        (_, Some(_)) => {
            cancelled(&config, name);
            Ok(())
        }
        (Phase::Asked | Phase::Gone, None) => {
            let agent = crate::config::AgentConfig { name: name.to_string(), ..Default::default() };
            crate::agents_admin::forget_removed(state, &agent, entry.family).await
        }
        (Phase::Swept, None) => {
            let since = crate::py::time_time() - entry.at;
            let turning = !state.hub.live_runs(name).is_empty() && since < AGAIN_AT_MOST_SECONDS;
            if since >= AGAIN_SECONDS && !turning {
                run(state, &Gone::agent(name)).await?;
                cancelled(&config, name);
            }
            Ok(())
        }
    }
}

// -- the agents deleted before --------------------------------------------------------------------------------------------

pub struct Past {
    pub erased: usize,
    /// Names whose agent may still be somewhere: nothing of theirs touched.
    pub left: usize,
}

/// What agents deleted before 1.3.1 had left behind. None: not now (it is looked at again).
async fn past(state: &AppState) -> anyhow::Result<Option<Past>> {
    let config = state.config();
    let sure = {
        let config = config.clone();
        tokio::task::spawn_blocking(move || place_is_whole(&config)).await?
    };
    if let Err(why) = sure {
        static SAID: Mutex<Option<&'static str>> = Mutex::new(None);
        if SAID.lock().unwrap_or_else(|e| e.into_inner()).replace(why) != Some(why) {
            tracing::info!(target: "bipbridge::erase", why, "what the agents deleted before left: not looked at now");
        }
        return Ok(None);
    }
    let mut done = Past { erased: 0, left: 0 };
    for name in names_in(&state.store).await? {
        // creations and deletions wait while one name is looked at and erased; the others' turns never do
        let _guard = crate::agents_admin::LOCK.lock().await;
        let config = state.config();
        if config.agents.contains_key(&name) || names(&config).contains(&name) {
            continue;
        }
        let (looked, who) = (config.clone(), name.clone());
        if !tokio::task::spawn_blocking(move || is_nowhere(&looked, &who)).await? {
            done.left += 1;
            continue;
        }
        run(state, &Gone::agent(&name)).await?;
        if crate::agent_email::kept_at_guichet(&config, &name) {
            note(&config, |j| {
                j.mail.insert(name.clone()); // its address still takes mail nobody reads: the next round asks (`mailboxes`)
            });
        }
        done.erased += 1;
    }
    // before 1.3.1 a row deleted stayed readable in the file's free space (store.rs `secure_delete`): written anew, once
    // (its copy, then its log: twice the file). Whatever happened, the log gives its room back.
    let written = state.store.run("VACUUM", vec![]).await;
    state.store.run("PRAGMA wal_checkpoint(TRUNCATE)", vec![]).await?;
    written?;
    Ok(Some(done))
}

/// Every agent some row is of.
async fn names_in(store: &Store) -> anyhow::Result<BTreeSet<String>> {
    let present = store.run("SELECT name FROM sqlite_schema WHERE type='table'", vec![]).await?;
    let mut out = BTreeSet::new();
    for (table, rows) in TABLES {
        if matches!(rows, Rows::Go(_)) && present.iter().any(|r| r["name"] == **table) {
            let found = store.run(&format!("SELECT DISTINCT agent FROM {table}"), vec![]).await?;
            out.extend(found.iter().filter_map(|r| r["agent"].as_str().map(str::to_string)));
        }
    }
    Ok(out)
}

/// Whether what is seen here is all the place's agents: else an agent only out of sight would pass for deleted.
fn place_is_whole(config: &Config) -> Result<(), &'static str> {
    if !config.hermes.enabled() {
        return Err("the agents are set up by hand");
    }
    if crate::profile_files::hands_off_home(config).is_some() {
        return Err("a personal Hermes");
    }
    if crate::place_move::moving(config) || crate::cloud_setup::restoring(config) {
        return Err("a move or a restoration");
    }
    let import = crate::place_backup::home().join(crate::place_import::FOLDER).join("progress.json");
    match std::fs::read(&import) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        read => {
            let progress = read.ok().and_then(|t| serde_json::from_slice::<Value>(&t).ok());
            if !progress.is_some_and(|p| p.get("done").is_some_and(crate::py::truthy)) {
                return Err("an import");
            }
        }
    }
    // each agent of the configuration is where it should be: the disks are mounted, the folders readable
    for agent in config.agents.values() {
        if !std::fs::read_dir(crate::agents_admin::profile_folder(config, agent)).is_ok_and(|mut e| e.next().is_some())
        {
            return Err("an agent's folder can't be read");
        }
    }
    if std::fs::read_dir(profiles(config)).is_err() {
        return Err("the agents' folder can't be read");
    }
    Ok(())
}

fn profiles(config: &Config) -> PathBuf {
    PathBuf::from(crate::agents_admin::install_home(config)).join("profiles")
}

/// Whether the agent `name` is deleted for sure: a name the bridge gives, no folder of it (in the hub, or a space of
/// its own), not in the configuration as it is on the disk, not a relative's, not one being made or kept ready.
fn is_nowhere(config: &Config, name: &str) -> bool {
    let absent =
        |path: PathBuf| matches!(std::fs::symlink_metadata(path), Err(e) if e.kind() == io::ErrorKind::NotFound);
    let written = || -> Option<bool> {
        let text = std::fs::read_to_string(config.source_path.as_deref()?).ok()?;
        let file: toml::Value = toml::from_str(&text).ok()?;
        Some(file.get("agents").is_some_and(|a| a.get(name).is_some()))
    };
    crate::agents_admin::PROFILE_ID.is_match(name)
        && name != "default"
        && crate::households::split(name).is_none()
        && !crate::agent_pool::is_spare_id(name)
        && !crate::agent_pool::is_held(name)
        && !crate::agent_pool::pooled(config).contains(name)
        && !crate::agents_admin::being_made(config, name)
        && !crate::agent_prepare::read(config).iter().any(|e| e.id == name)
        && absent(profiles(config).join(name))
        && absent(PathBuf::from(&config.spaces.root).join(name))
        && written() == Some(false)
}

#[cfg(test)]
#[path = "erase_tests.rs"]
mod tests;
