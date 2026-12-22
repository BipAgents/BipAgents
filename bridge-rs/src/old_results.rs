//! What a tool answered, erased from the conversation's store after 30 days (Alex's decision of 21/12). The person's and
//! the agent's words, their files and pages, and each step of a reply (its name, its status) stay; only the detail of
//! the step goes. The row stays with [`GONE`]: the providers refuse a call without its result, and the agent reads that
//! the call was made: most tools act (a payment, a mail, a task), and their answer often said not to do it again.
//!
//! **Kept**, because something reads them later: the task list (« Étapes »), the memory tool's (they prove which
//! memories were removed: memory_context.rs), the person's answers to a question (the Carnet's sources), the vault's
//! (the « Rempli par le coffre » line), another agent's answer, a sub-agent's dispatch, a result holding a picture or
//! naming a file handed over (`MEDIA:`), one no longer than the words that would replace it, and a batch whose tools
//! can't be told.
//!
//! When: an agent that does nothing, a hundred rows at a time, on from where the last pass stopped (`state_meta`). Then
//! the file is made smaller, at night, once a twentieth of it was erased. Never a personal Hermes.
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use rusqlite::types::Value as SqlValue;
use rusqlite::{params, Connection, InterruptHandle, OptionalExtension};
use serde_json::Value;
use tokio::sync::oneshot::Sender;

use crate::agent_runtime::state_db::StateDb;
use crate::app::AppState;
use crate::config::{AgentConfig, Config};

pub const DAYS: f64 = 30.0;
/// What the model reads instead (English, as the rest of its prompt). The apps never show it (timeline.rs).
pub const GONE: &str = "[This tool result was erased after 30 days. The call was already made: never redo an action because of this note.]";
/// The same for a call that failed: the timeline tells a failure from this start (`{"error"`).
const GONE_FAILED: &str = "{\"error\": \"[This tool result was erased after 30 days. The call was already made: never redo an action because of this note.]\"}";

/// Rows looked at in one transaction.
const BATCH: usize = 100;
/// Between two batches: the agent's own writes go first.
const PAUSE: Duration = Duration::from_millis(200);
const EVERY: Duration = Duration::from_secs(3600);
/// After the start, which has enough to do.
const FIRST: Duration = Duration::from_secs(600);
/// Where the last pass stopped, in the store itself: a stop, a move or a restored backup go on from there.
const CURSOR: &str = "bip_old_results";
/// The bytes erased since the file was last made smaller. SQLite calls few of its pages empty then: they are half full
/// (on a store of small rows, 31 MB erased left 1 MB of empty pages, and 43 MB less once written again).
const FREED: &str = "bip_old_results_freed";

/// Then its row: a result that repeats an earlier page (navigation.rs), noted with the day that page was first read.
const COPY: &str = "bip_given_back:";

const KEPT: [&str; 6] = ["todo_list", "todo", "memory", "clarify", "browser_vault", "message_agent"];

pub fn is_gone(content: &str) -> bool {
    content == GONE || content == GONE_FAILED
}

/// The tools a result comes from: its own, or those of the batch it answers (`tool_call`). None: can't be told.
fn tools(name: &str, content: &str) -> Option<Vec<String>> {
    if name.is_empty() {
        return None;
    }
    if name != "tool_call" {
        return Some(vec![name.to_string()]);
    }
    let text = crate::vault_line::unwrapped(content);
    let batch = serde_json::from_str::<Value>(&text).ok()?;
    let names: Vec<String> = batch.as_array()?.iter().filter_map(|one| one["name"].as_str().map(str::to_string)).collect();
    (!names.is_empty() && names.len() == batch.as_array()?.len()).then_some(names)
}

/// What the result becomes; None: kept.
fn erased(name: &str, content: &str) -> Option<&'static str> {
    if content.len() <= GONE_FAILED.len()
        || content.starts_with(crate::threads::source::CONTENT_JSON_PREFIX)
        || content.starts_with("[{\"type\"")
        || content.contains("MEDIA:")
    {
        return None;
    }
    let tools = tools(name, content)?;
    let kept = |tool: &String| {
        let bare = crate::loop_brake::bare(tool);
        KEPT.contains(&bare) || crate::runs::delegate_tool(tool)
    };
    if tools.iter().any(kept) {
        return None;
    }
    let failed = crate::threads::timeline::failed_result(tools.first()?, &crate::threads::timeline::result_words(content));
    Some(if failed { GONE_FAILED } else { GONE })
}

/// One pass's step: the rows erased, and whether nothing older than `before` is left after it.
#[derive(Debug, Default, PartialEq)]
pub struct Step {
    pub rows: usize,
    pub bytes: usize,
    pub over: bool,
}

/// The result `row` repeats a page first read `at`: erased when that one is, not 30 days after it was given back.
pub fn given_back(conn: &Connection, row: i64, at: f64) -> rusqlite::Result<()> {
    note(conn, &format!("{COPY}{row}"), at as i64)
}

/// The next [`BATCH`] results written before `before`, erased, and the copies of pages first read before it. A row dated
/// after `now` (a clock once wrong) is passed over and kept: waiting for its day would stop there for years.
pub fn step(conn: &Connection, before: f64, now: f64) -> rusqlite::Result<Step> {
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    let from = noted(&tx, CURSOR)?;
    let mut rows = tx
        .prepare("SELECT id, timestamp, COALESCE(tool_name, ''), content FROM messages WHERE id > ?1 AND role = 'tool' ORDER BY id LIMIT ?2")?
        .query_map(params![from, BATCH as i64], |r| {
            // (not a text: kept, as it is)
            Ok((r.get::<_, i64>(0)?, r.get::<_, f64>(1)?, r.get::<_, String>(2)?, r.get_ref(3)?.as_str().ok().map(str::to_string)))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let old = rows.iter().position(|(_, at, ..)| *at >= before && *at <= now).unwrap_or(rows.len());
    let mut done = Step { over: rows.len() < BATCH || old < rows.len(), ..Default::default() };
    rows.truncate(old);
    let upto = rows.last().map(|r| r.0);
    let copies = tx
        .prepare("SELECT m.id, CAST(s.value AS REAL), COALESCE(m.tool_name, ''), m.content FROM state_meta AS s JOIN messages AS m
                  ON m.id = CAST(substr(s.key, ?1) AS INTEGER) WHERE s.key GLOB ?2 AND CAST(s.value AS REAL) < ?3")?
        .query_map(params![COPY.len() as i64 + 1, format!("{COPY}*"), before], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, f64>(1)?, r.get::<_, String>(2)?, r.get_ref(3)?.as_str().ok().map(str::to_string)))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    // (once each, and only a page given back: a row's number may serve again)
    for copy in copies {
        if copy.3.as_deref().is_some_and(|text| text.contains(crate::agent_runtime::NO_LONGER)) && rows.iter().all(|r| r.0 != copy.0) {
            rows.push(copy);
        }
    }
    if rows.is_empty() {
        return Ok(done);
    }
    let has = |name: &str| {
        tx.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'trigger' AND name = ?1)", [name], |r| r.get::<_, bool>(0))
    };
    let index = SearchIndex(has("messages_fts_insert")? && !has("messages_fts_update")?);
    let moves = has("messages_display_identity_update")?;
    for (id, at, name, content) in &rows {
        let Some(content) = content.as_deref().filter(|_| *at < before) else { continue };
        let Some(gone) = erased(name, content) else { continue };
        let places = if moves { places(&tx, *id)? } else { Vec::new() };
        index.leaves(&tx, *id)?;
        tx.execute("UPDATE messages SET content = ?1, api_content = NULL WHERE id = ?2", params![gone, id])?;
        index.comes(&tx, *id)?;
        for (id, order, identity) in places {
            tx.execute("UPDATE messages SET display_order = ?1, display_identity = ?2 WHERE id = ?3", params![order, identity, id])?;
        }
        done.rows += 1;
        done.bytes += content.len() - gone.len();
    }
    if let Some(upto) = upto {
        note(&tx, CURSOR, upto)?;
    }
    tx.execute("DELETE FROM state_meta WHERE key GLOB ?1 AND CAST(value AS REAL) < ?2", params![format!("{COPY}*"), before])?;
    if done.bytes > 0 {
        note(&tx, FREED, noted(&tx, FREED)? + done.bytes as i64)?;
    }
    tx.commit()?;
    Ok(done)
}

fn noted(conn: &Connection, key: &str) -> rusqlite::Result<i64> {
    let found = conn.query_row("SELECT CAST(value AS INTEGER) FROM state_meta WHERE key = ?1", [key], |r| r.get(0));
    Ok(found.optional()?.unwrap_or(0))
}

fn note(conn: &Connection, key: &str, value: i64) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO state_meta(key, value) VALUES(?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value.to_string()],
    )?;
    Ok(())
}

/// A row's place in the conversation and its copies' (a compaction's): Hermes' own trigger forgets both when a content
/// changes (`messages_display_identity_update`), and the step would move. Written again after the change. (The same
/// condition as Hermes' index on the identities, and no sort by id (`UNION`): each row would read its whole session.)
fn places(conn: &Connection, id: i64) -> rusqlite::Result<Vec<(i64, SqlValue, SqlValue)>> {
    conn.prepare_cached(PLACES)?.query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect()
}

const PLACES: &str = "SELECT id, display_order, display_identity FROM messages WHERE id = ?1
    UNION ALL SELECT m.id, m.display_order, m.display_identity FROM messages AS row JOIN messages AS m
       ON m.session_id = row.session_id AND m.display_identity = row.display_identity AND (m.active = 1 OR m.compacted = 1)
    WHERE row.id = ?1";

/// The word index over the messages: Hermes' stores change it by a trigger of their own on an update, those the Rust
/// engine made have none (nothing changed a content before).
struct SearchIndex(bool);

impl SearchIndex {
    /// (a row Hermes was still indexing when it left is in no index: the same test as the triggers')
    fn change(&self, conn: &Connection, id: i64, columns: &str, first: &str) -> rusqlite::Result<()> {
        if self.0 {
            conn.prepare_cached(&format!(
                "INSERT INTO messages_fts({columns}rowid, content, tool_name, tool_calls)
                 SELECT {first}id, content, tool_name, tool_calls FROM messages_fts_src WHERE id = ?1
                 AND (id > COALESCE((SELECT CAST(value AS INTEGER) FROM state_meta WHERE key = 'fts_rebuild_high_water'), -1)
                   OR id <= COALESCE((SELECT CAST(value AS INTEGER) FROM state_meta WHERE key = 'fts_rebuild_progress'), -1))"
            ))?
            .execute([id])?;
        }
        Ok(())
    }

    fn leaves(&self, conn: &Connection, id: i64) -> rusqlite::Result<()> {
        self.change(conn, id, "messages_fts, ", "'delete', ")
    }

    fn comes(&self, conn: &Connection, id: i64) -> rusqlite::Result<()> {
        self.change(conn, id, "", "")
    }
}

/// The hours the file is made smaller, where the person lives: a turn that starts meanwhile waits for it.
const NIGHT: std::ops::Range<u32> = 2..5;
/// Not for less than this.
const WORTH: i64 = 20 << 20;
/// Left on the disk besides the two copies it takes.
const SPARE: u64 = 300 << 20;
/// Nor a larger store: a message sent while it is written again waits for it (5 s for this size on a disk of 100 MB/s),
/// and is refused after 10 s. Its empty room is used again all the same.
const MOST: u64 = 512 << 20;

/// The stores being written again, by agent, and what stops each.
fn held() -> std::sync::MutexGuard<'static, std::collections::BTreeMap<String, InterruptHandle>> {
    static HELD: std::sync::Mutex<std::collections::BTreeMap<String, InterruptHandle>> = std::sync::Mutex::new(std::collections::BTreeMap::new());
    HELD.lock().unwrap_or_else(|e| e.into_inner())
}

/// A message comes for this agent (threads/send.rs): its store is let go at once. Its turn exists only once the store
/// took it, and the wait holds the thread that would see it.
pub fn make_way(agent: &str) {
    if let Some(running) = held().get(agent) {
        running.interrupt();
    }
}

/// What the store's file weighs, when a twentieth of it at least is empty or was erased since it was last made smaller.
fn emptied(conn: &Connection) -> rusqlite::Result<Option<u64>> {
    let of = |what: &str| conn.query_row(&format!("PRAGMA {what}"), [], |r| r.get::<_, i64>(0));
    let (pages, free, page) = (of("page_count")?, of("freelist_count")?, of("page_size")?);
    let (all, empty) = (pages * page, (free * page).max(noted(conn, FREED)?));
    Ok((empty >= WORTH && empty * 20 >= all).then_some(((pages - free) * page) as u64))
}

/// The store's file without its empty pages. SQLite writes the rest twice (a copy, then its journal) before the file
/// gets smaller: not when the disk lacks the room. Then the journal goes into the file, first without holding the
/// writers. On a connection of its own.
pub fn shrink(conn: &Connection, room: u64) -> rusqlite::Result<bool> {
    let Some(rest) = emptied(conn)? else { return Ok(false) };
    if rest > MOST || room < rest.saturating_mul(2).saturating_add(SPARE) {
        return Ok(false);
    }
    // written to the disk after the writers are let in, not before: a power cut then leaves the file as it was
    conn.execute_batch("PRAGMA synchronous = NORMAL; VACUUM")?;
    note(conn, FREED, 0)?;
    for how in ["PASSIVE", "TRUNCATE"] {
        conn.query_row(&format!("PRAGMA wal_checkpoint({how})"), [], |_| Ok(()))?;
    }
    Ok(true)
}

/// The agents whose store the bridge keeps: never a personal Hermes, nor an agent another engine answers for.
fn ours(config: &Config) -> Vec<(AgentConfig, PathBuf)> {
    config
        .agents
        .values()
        .filter(|a| !config.hermes.coexist_hermes && crate::agent_runtime::is_enabled(Some(config), &a.name))
        .map(|a| (a.clone(), crate::agent_runtime::profile::resolve_profile_dir(config, a).0))
        .filter(|(_, dir)| !crate::profile_files::hands_off(dir) && dir.join("state.db").is_file())
        .collect()
}

/// The agent's store, never made here: an agent deleted meanwhile would come back as an empty folder (erase.rs).
fn store_of(config: &Config, agent: &AgentConfig, dir: &Path) -> anyhow::Result<Option<StateDb>> {
    Ok(dir.join("state.db").is_file().then(|| StateDb::open_for_agent(dir, config, agent)).transpose()?)
}

fn one_step(config: &Config, agent: &AgentConfig, dir: &Path) -> anyhow::Result<Step> {
    let Some(db) = store_of(config, agent, dir)? else { return Ok(Step { over: true, ..Default::default() }) };
    if db.is_read_only() {
        return Ok(Step { over: true, ..Default::default() });
    }
    let now = crate::py::time_time();
    Ok(db.write(|conn| step(conn, now - DAYS * 86_400.0, now))?)
}

/// Where SQLite writes its copy (os_unix.c `unixTempFileDir`).
fn copies() -> PathBuf {
    let set = ["SQLITE_TMPDIR", "TMPDIR"].iter().filter_map(std::env::var_os).map(PathBuf::from).find(|d| d.is_dir());
    set.unwrap_or_else(|| "/var/tmp".into())
}

/// `hold`: what stops it on the way.
fn smaller(config: &Config, agent: &AgentConfig, dir: &Path, hold: Sender<InterruptHandle>) -> anyhow::Result<bool> {
    let hour = chrono::Timelike::hour(&chrono::Utc::now().with_timezone(&crate::dates::load(config).zone()));
    if !NIGHT.contains(&hour) && test_interval().is_none() {
        return Ok(false);
    }
    // an encrypted place's words never go to the system's own temporary folder
    if crate::private_temp::verified_mount(&crate::sealed_keys::Place::of(config))?.is_some() {
        return Ok(false);
    }
    let free = |at: &Path| crate::heavy_work::free_bytes(at);
    let Some(room) = free(dir).zip(free(&copies())).map(|(store, copy)| store.min(copy)) else { return Ok(false) };
    let Some(db) = store_of(config, agent, dir)? else { return Ok(false) };
    if db.is_read_only() {
        return Ok(false);
    }
    Ok(db.write(|conn| {
        let _ = hold.send(conn.get_interrupt_handle());
        held().insert(agent.name.clone(), conn.get_interrupt_handle());
        let done = shrink(conn, room);
        held().remove(&agent.name);
        done
    })?)
}

/// `smaller`, stopped as soon as the agent has something to do: it holds the store's writers, and a turn waits 5 s for
/// them at most. The next hour tries again.
async fn made_smaller(state: &AppState, config: &Arc<Config>, agent: &AgentConfig, dir: &Path) -> anyhow::Result<bool> {
    let (hold, held) = tokio::sync::oneshot::channel();
    let (c, a, d) = (config.clone(), agent.clone(), dir.to_path_buf());
    let mut work = tokio::task::spawn_blocking(move || smaller(&c, &a, &d, hold));
    if let Ok(running) = held.await {
        loop {
            tokio::select! {
                done = &mut work => return done?,
                _ = tokio::time::sleep(Duration::from_millis(100)) => {
                    if state.hub.agent_running(&agent.name) {
                        running.interrupt();
                    }
                }
            }
        }
    }
    work.await?
}

/// One agent's old results, then its file; the rows and bytes erased.
async fn pass(state: &AppState, config: &Arc<Config>, agent: &AgentConfig, dir: &Path) -> anyhow::Result<(usize, usize)> {
    let calm = || async { crate::agent_restart::agent_calm(config, agent).await == Some(true) };
    let (mut rows, mut bytes) = (0, 0);
    while calm().await {
        let (c, a, d) = (config.clone(), agent.clone(), dir.to_path_buf());
        let step = tokio::task::spawn_blocking(move || one_step(&c, &a, &d)).await??;
        (rows, bytes) = (rows + step.rows, bytes + step.bytes);
        if step.over {
            break;
        }
        tokio::time::sleep(PAUSE).await;
    }
    if calm().await {
        let started = std::time::Instant::now();
        if made_smaller(state, config, agent, dir).await? {
            tracing::info!(agent = %agent.name, took_ms = started.elapsed().as_millis() as u64, "conversation store made smaller");
        }
    }
    Ok((rows, bytes))
}

/// The tests' own interval, only ever shorter, and at any hour (`BIP_TEST_OLD_RESULTS_SECONDS`).
fn test_interval() -> Option<Duration> {
    let seconds = std::env::var("BIP_TEST_OLD_RESULTS_SECONDS").ok()?.trim().parse::<u64>().ok()?;
    Some(Duration::from_secs(seconds.clamp(1, FIRST.as_secs())))
}

pub async fn run_forever(state: AppState) {
    if let Some(every) = test_interval() {
        tracing::warn!(seconds = every.as_secs(), "old tool results looked at at a test interval");
    }
    tokio::time::sleep(test_interval().unwrap_or(FIRST)).await;
    loop {
        let config = state.config();
        for (agent, dir) in ours(&config) {
            match pass(&state, &config, &agent, &dir).await {
                Ok((0, _)) => {}
                Ok((rows, bytes)) => tracing::info!(agent = %agent.name, rows, bytes, "tool results older than 30 days erased"),
                Err(error) => tracing::warn!(agent = %agent.name, error = %format!("{error:#}"), "old tool results: later"),
            }
        }
        tokio::time::sleep(test_interval().unwrap_or(EVERY)).await;
    }
}

#[cfg(test)]
#[path = "old_results_tests.rs"]
mod tests;
