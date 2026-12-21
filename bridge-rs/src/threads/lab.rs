//! One private native conversation on a synthetic lab account. No new public API or
//! storage on a normal bridge. The app always gets the server's canonical layout.
use indexmap::IndexMap;
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex, Weak};

use super::lab_history::NativeStep;
use super::{lab_clock, lab_history, send, text, Thread};
use crate::app::AppState;
use crate::config::AgentConfig;
use crate::store::Store;
use crate::web::{ApiResult, HttpError};

#[path = "lab_dispatch.rs"]
pub(crate) mod dispatch;
#[path = "lab_automation.rs"]
pub(crate) mod automation;

pub(crate) fn enabled() -> bool {
    super::activation::serving() || std::env::var("BIPAGENTS_LAB_REFONTE").as_deref() == Ok("1")
}

// Check installation and engine first. Sharing is a separate decision
// because ordinary readers and private delivery have different error handling.
pub(crate) fn managed_runtime(config: &crate::config::Config, agent: &AgentConfig) -> bool {
    enabled()
        && !super::activation::read_only(&agent.name)
        && !super::activation::ordinary(&agent.name)
        && crate::agent_runtime::is_enabled(Some(config), &agent.name)
        && !config.hermes.coexist_hermes
        && !crate::agent_restart::existing_hermes(config)
}

// Ordinary callers keep their existing projections. Delivery needs to
// distinguish an unavailable sharing registry from an unshared profile.
pub(crate) fn managed_profile(config: &crate::config::Config, agent: &AgentConfig) -> bool {
    managed_runtime(config, agent)
        && !crate::family_thread::is_common(config, &agent.name)
        && !crate::project_agent::is_project(config, &agent.name)
        && !crate::agent_shares::is_shared_with_me(config, &agent.name)
        && crate::agent_shares::shared_with(config, &agent.name).is_empty()
}

pub(crate) fn init(conn: &Connection) -> anyhow::Result<()> {
    if !enabled() {
        return Ok(());
    }
    let tx = conn.unchecked_transaction()?;
    let fresh: bool = tx.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name GLOB 'lab_*')",
        [],
        |r| r.get(0),
    )?;
    tx.execute_batch(include_str!("lab.sql"))?;
    tx.execute_batch(include_str!("../lab_delivery.sql"))?;
    tx.execute_batch(include_str!("lab_dispatch.sql"))?;
    lab_clock::bridge(&tx)?;
    if fresh {
        anyhow::ensure!(!super::activation::serving(), "missing conversation migration");
        tx.execute("INSERT INTO lab_migration(singleton,phase,generation) VALUES(1,'active',0)", [])?;
    }
    tx.commit()?;
    Ok(())
}

pub(super) fn scope(state: &AppState, agent: &AgentConfig, thread: &Thread) -> bool {
    !thread.hidden && thread.kind == "main" && thread.agent == agent.name && private_main(state, agent)
}

// A configured native engine also serves personal homes and projects. Require
// both a managed profile and the runtime that actually handles this agent.
pub(super) fn private_native(
    config: &crate::config::Config,
    hermes: &crate::hermes::HermesClient,
    agent: &AgentConfig,
) -> bool {
    managed_profile(config, agent) && hermes.is_rust_agent(agent)
}

pub(super) fn private_main(state: &AppState, agent: &AgentConfig) -> bool {
    private_native(&state.config(), &state.hermes, agent)
}

// Resolving "main" may adopt sessions or create a thread. Check before that
// write, then validate the exact thread even when no agent was supplied.
pub(super) async fn named(
    state: &AppState,
    agent: Option<&AgentConfig>,
    id: &str,
) -> ApiResult<(AgentConfig, Thread)> {
    if id == "main" && agent.is_some_and(|a| !private_main(state, a)) {
        return Err(HttpError::not_found());
    }
    let (agent, thread) = super::threads_of(state).named_exact(agent, id).await?;
    if !scope(state, &agent, &thread) {
        return Err(HttpError::not_found());
    }
    Ok((agent, thread))
}

// One flight per private thread from *before* reading its rows until the checkpoint
// commits. Unlike a global queue lock, this cannot hold another agent back.
type Gate = tokio::sync::Mutex<()>;
pub(crate) async fn gate(agent: &str) -> tokio::sync::OwnedMutexGuard<()> {
    static GATES: LazyLock<Mutex<HashMap<String, Weak<Gate>>>> = LazyLock::new(Default::default);
    let lock = {
        let mut locks = GATES.lock().unwrap_or_else(|e| e.into_inner());
        locks.retain(|_, l| l.strong_count() > 0);
        let lock = locks.get(agent).and_then(Weak::upgrade).unwrap_or_default();
        locks.insert(agent.into(), Arc::downgrade(&lock));
        lock
    };
    lock.lock_owned().await
}

fn locked() -> HttpError {
    HttpError::new(423, "This account is read-only while it is being repaired.")
}

pub(crate) async fn writable(store: &Store) -> ApiResult<i64> {
    let rows = store
        .run("SELECT generation FROM lab_migration WHERE singleton=1 AND phase='active' AND generation>=0", vec![])
        .await
        .map_err(|_| locked())?;
    rows.first().and_then(|row| row.get("generation")).and_then(Value::as_i64).ok_or_else(locked)
}

pub(crate) async fn writable_profile(state: &AppState, agent: &AgentConfig) -> ApiResult<i64> {
    writable_threads(&super::threads_of(state), agent).await
}

pub(crate) async fn writable_threads(threads: &super::Threads, agent: &AgentConfig) -> ApiResult<i64> {
    super::activation::check(&agent.name)?;
    lab_clock::read(threads, agent)
        .await
        .map_err(|_| locked())?
        .active()
        .ok_or_else(locked)
}

pub(super) fn digest(bytes: impl AsRef<[u8]>) -> String {
    hex::encode(Sha256::digest(bytes.as_ref()))
}

fn fingerprint(agent: &AgentConfig, files: &[send::Attachment]) -> Option<Vec<Value>> {
    use std::{fs, io, path::Path};
    files
        .iter()
        .map(|file| {
            let hash = if file.kind == "image" {
                digest(send::photo_bytes(file.data.as_deref()?)?)
            } else {
                // Uploaded paths carry a random prefix. Verify the file belongs to this
                // profile, hash the bytes, and never use the generated path as identity.
                let prefix = Path::new(agent.upload_dir_container.as_deref()?);
                let name = Path::new(file.path.as_deref()?).strip_prefix(prefix).ok()?;
                let root = fs::canonicalize(agent.upload_dir_host.as_deref()?).ok()?;
                let path = fs::canonicalize(root.join(name)).ok()?;
                if !path.starts_with(&root) || !path.is_file() {
                    return None;
                }
                let mut reader = fs::File::open(path).ok()?;
                let mut sha = Sha256::new();
                io::copy(&mut reader, &mut sha).ok()?;
                hex::encode(sha.finalize())
            };
            Some(json!([file.kind, file.name, file.mime, hash, file.text]))
        })
        .collect()
}

/// A pilot file send carries its expected count even before its first receipt.
/// This is only a negative check. Never rewrite client_id or trust it for file access.
pub(super) fn check_file_count(client_id: &str, actual: usize) -> ApiResult<()> {
    if client_id.len() != 36 {
        return Ok(());
    }
    let Ok(id) = uuid::Uuid::parse_str(client_id) else {
        return Ok(());
    };
    let bytes = id.as_bytes();
    if bytes[6] == 0x8b && bytes[7] == 0xfa && bytes[8] & 0xc0 == 0x80 {
        let expected = u16::from_be_bytes([bytes[9], bytes[10]]);
        if expected != 0 && usize::from(expected) != actual {
            return Err(HttpError::new(409, "This message has a different attachment count."));
        }
    }
    Ok(())
}

pub(super) struct Receipt {
    generation: i64,
    hash: String,
    pub(super) uid: String,
    pub(super) hashes: Vec<String>,
}

pub(super) async fn identify(
    state: &AppState,
    agent: &AgentConfig,
    thread: &Thread,
    body: &send::NewMessage,
) -> ApiResult<Result<Receipt, Value>> {
    let store = &state.store;
    let generation = writable_profile(state, agent).await?;
    check_file_count(&body.client_id, body.attachments.len())?;
    let a = agent.clone();
    let files = body.attachments.clone();
    let files = tokio::task::spawn_blocking(move || fingerprint(&a, &files))
        .await
        .ok()
        .flatten()
        .ok_or_else(|| HttpError::new(422, "Unknown attachment"))?;
    let mut identity = json!([
        "owner",
        agent.name,
        thread.id,
        body.text,
        files,
        body.instructions,
        body.notes,
        body.after,
        body.thinking
    ]);
    if let Some(target) = &body.reply_to {
        identity.as_array_mut().unwrap().push(json!(target));
    }
    let hash = digest(identity.to_string());
    let rows = store
        .run(
            "SELECT thread_id,input_hash FROM lab_requests WHERE agent=?1 AND client_id=?2
             UNION ALL SELECT thread_id,NULL FROM lab_deletions
             WHERE agent=?1 AND thread_id=?3 AND item_id='s_'||?2",
            vec![text(&agent.name), text(&body.client_id), text(&thread.id)],
        )
        .await?;
    // An imported, unsent row has no request receipt. A stale phone must not
    // recreate it after its explicit deletion, even if its cursor has expired.
    if rows.iter().any(|row| row["input_hash"].is_null()) {
        return Err(HttpError::new(409, "This unsent message was deleted."));
    }
    if let Some(row) = rows.first() {
        if row["thread_id"] != thread.id || row["input_hash"] != hash {
            return Err(HttpError::new(409, "This message identifier already has a different request."));
        }
        let mut known = dispatch::status(state, agent, thread, &body.client_id).await?.ok_or_else(locked)?;
        if known["dispatch_state"] == "queued" {
            crate::msg_queue::queues_of(state).kick(&agent.name);
        }
        if known["dispatch_state"] == "read_only" {
            return Err(locked());
        }
        if known["dispatch_state"] != "needs_review" {
            known["state"] = json!("known");
        }
        return Ok(Err(known));
    }
    let hashes = files.iter().filter_map(|f| f[3].as_str().map(str::to_owned)).collect();
    Ok(Ok(Receipt { generation, hash, hashes, uid: format!("msg_{}", uuid::Uuid::new_v4().simple()) }))
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Snapshot {
    // Retain server order with the existing hashes, without storing keys twice.
    rows: IndexMap<String, String>,
    page: String,
    history: String,
    proof: Option<lab_history::Proof>,
    history_cursor: String,
    // Set only on a verified question. The owner clock cannot reuse a start
    // tick, even if another device sends while this window is retained.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    open_start: Option<i64>,
    zone: String,
    deleted_through: i64,
}

impl Snapshot {
    fn inherit(
        &mut self,
        tx: &Transaction<'_>,
        agent: &str,
        thread: &str,
        window: &Window,
        old: Self,
    ) -> rusqlite::Result<()> {
        if self.continues(&old, &window.meta["thread"]["tip"]) {
            self.open_start = old.open_start;
        } else if window.pending()["run"].is_null() {
            if !completed_turn(tx, agent, thread, window, self, &old)? {
                return Ok(());
            }
        } else {
            let Some(start) = opened_turn(tx, agent, thread, window, self, &old)? else { return Ok(()) };
            self.open_start = Some(start);
        }
        self.history_cursor = old.history_cursor;
        Ok(())
    }

    // Compare the entire projection, including the order bound into page.
    // Only zone and the random history marker may differ between idle readers.
    fn same_idle_projection(&self, other: &Self) -> bool {
        self.proof.is_some()
            && self.proof == other.proof
            && self.history == other.history
            && self.deleted_through == other.deleted_through
            && self.open_start.is_none()
            && other.open_start.is_none()
            && self.page == other.page
            && self.rows.iter().eq(other.rows.iter())
    }

    // A cold reader in another zone interposed one identical projection.
    // Revalidate only its immediate predecessor, never search by since or
    // carry an append across a zone boundary.
    fn before_zone_switch(
        &mut self,
        tx: &Transaction<'_>,
        agent: &str,
        thread: &str,
        generation: i64,
        revision: i64,
    ) -> rusqlite::Result<Option<String>> {
        let prior: Option<(String, String)> = tx
            .query_row(
                "SELECT sync_cursor,snapshot FROM lab_windows
                 WHERE agent=? AND thread_id=? AND generation=? AND revision=?-1",
                params![agent, thread, generation, revision],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((known, raw)) = prior else { return Ok(None) };
        let Ok(other) = serde_json::from_str::<Snapshot>(&raw) else { return Ok(None) };
        if self.zone != other.zone || !self.same_idle_projection(&other) {
            return Ok(None);
        }
        self.history_cursor = other.history_cursor;
        Ok(Some(known))
    }

    fn continues(&self, old: &Self, tip: &Value) -> bool {
        let (Some(new), Some(prior)) = (&self.proof, &old.proof) else { return false };
        if self.zone != old.zone || self.deleted_through != old.deleted_through {
            return false;
        }
        if new == prior {
            return self.page == old.page && self.rows == old.rows && self.history == old.history;
        }
        // While open, only an identical reread or the matching reply can continue.
        if old.open_start.is_some() {
            return false;
        }
        let Some(n) = new.appended(prior, tip) else { return false };
        self.joins(old, n)
    }

    fn joins(&self, old: &Self, n: usize) -> bool {
        // Require an exact join, including the layout of every surviving line.
        let Some(kept) = self.rows.len().checked_sub(n) else { return false };
        kept > 0
            && self.rows.len() == (old.rows.len() + n).min(80)
            && self.rows.iter().take(kept).eq(old.rows.iter().skip(old.rows.len().saturating_sub(kept)))
            && self.rows.keys().skip(kept).all(|id| !old.rows.contains_key(id))
    }
}

// Only after the start has won, the send bump has committed, and the real
// question is visible. A provisional send or an unrelated live run cannot join.
fn opened_turn(
    tx: &Transaction<'_>,
    agent: &str,
    thread: &str,
    window: &Window,
    snapshot: &Snapshot,
    old: &Snapshot,
) -> rusqlite::Result<Option<i64>> {
    let (Some(new), Some(prior)) = (&snapshot.proof, &old.proof) else { return Ok(None) };
    let Some(user) = window.items.last() else { return Ok(None) };
    let pending = window.pending();
    if old.open_start.is_some()
        || snapshot.zone != old.zone
        || snapshot.deleted_through != old.deleted_through
        || !new.native_step(prior, &window.meta["thread"]["tip"], NativeStep::Question)
        || !snapshot.joins(old, 1)
        || user["role"] != "person"
        || user.get("sending").is_some()
        || user.get("attachments").is_some()
        || window.meta["layout"]["open"] != user["id"]
        || pending["run"]["status"] != "running"
        || !super::lab_cache::otherwise_idle(pending)
    {
        return Ok(None);
    }
    let start = prior.bridge_tick();
    let proven = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM lab_agent_clock AS c WHERE agent=? AND turn_thread=?
           AND turn_start=? AND turn_start+turn_writes=tick AND tick=?
           AND turn_writes=7 AND turn_bumps=1 AND turn_user=? AND turn_run=? AND turn_reply IS NULL
           AND (SELECT count(*) FROM pragma_table_info('threads'))=9
           AND (SELECT count(*) FROM pragma_table_info('notifications'))=17)",
        params![agent, thread, start, new.bridge_tick(), user["id"].as_str(), pending["run"]["run_id"].as_str()],
        |r| r.get::<_, bool>(0),
    )?;
    Ok(proven.then_some(start))
}

// A user row can decorate a previous message through thread_sends. Only
// credit this receipt if both of its actual targets are new rows, in order.
fn completed_turn(
    tx: &Transaction<'_>,
    agent: &str,
    thread: &str,
    window: &Window,
    snapshot: &Snapshot,
    old: &Snapshot,
) -> rusqlite::Result<bool> {
    let (Some(new), Some(prior)) = (&snapshot.proof, &old.proof) else { return Ok(false) };
    // A split turn still has to balance from the original start. The
    // one-row join rechecks the exact question, including its layout.
    let (start, step, added) = match old.open_start {
        Some(start) if start.checked_add(7) == Some(prior.bridge_tick()) => (start, NativeStep::Reply, 1),
        Some(_) => return Ok(false),
        None => (prior.bridge_tick(), NativeStep::Complete, 2),
    };
    if snapshot.zone != old.zone
        || snapshot.deleted_through != old.deleted_through
        || !new.native_step(prior, &window.meta["thread"]["tip"], step)
        || !snapshot.joins(old, added)
    {
        return Ok(false);
    }
    let [.., user, reply] = window.items.as_slice() else { return Ok(false) };
    if user["role"] != "person"
        || reply["role"] != "agent"
        || !super::lab_cache::idle(window.pending())
        || user.get("attachments").is_some()
        || reply.get("attachments").is_some()
    {
        return Ok(false);
    }
    tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM lab_agent_clock WHERE agent=? AND turn_thread=?
           AND turn_start=? AND turn_start+turn_writes=tick AND tick=?
           AND turn_bumps=2 AND turn_writes IN (9,10) AND turn_run IS NOT NULL AND turn_user=? AND turn_reply=?
           AND (SELECT count(*) FROM pragma_table_info('threads'))=9
           AND (SELECT count(*) FROM pragma_table_info('notifications'))=17)",
        params![agent, thread, start, new.bridge_tick(), user["id"].as_str(), reply["id"].as_str()],
        |r| r.get(0),
    )
}

/// A canonical projection, never a response to a particular device. The
/// checkpoint transaction still decides expiry, generation and tombstones.
pub(super) struct Window {
    meta: Value,
    items: Vec<Value>,
    order: Vec<String>,
    rows: IndexMap<String, String>,
    page: String,
    pub(super) zone: String,
}

impl Window {
    pub(super) fn project(mut meta: Value, zone: &str) -> anyhow::Result<Self> {
        let Value::Array(items) = meta["items"].take() else {
            anyhow::bail!("timeline missing items");
        };
        let mut order = Vec::new();
        let mut rows = IndexMap::new();
        let mut bytes = Vec::new();
        for item in &items {
            let id = item["id"].as_str().ok_or_else(|| anyhow::anyhow!("missing item id"))?.to_owned();
            bytes.clear();
            serde_json::to_writer(&mut bytes, item)?;
            anyhow::ensure!(rows.insert(id.clone(), digest(&bytes)).is_none(), "duplicate item id");
            order.push(id);
        }
        let page = digest(serde_json::to_vec(&(&meta, &order))?);
        Ok(Self { meta, items, order, rows, page, zone: zone.to_owned() })
    }

    pub(super) fn pending(&self) -> &Value {
        &self.meta["pending"]
    }
}

pub(super) async fn changes(
    store: &Store,
    thread: &Thread,
    window: Arc<Window>,
    stamp: lab_clock::Stamp,
    since: Option<&str>,
) -> ApiResult<Value> {
    let agent = thread.agent.clone();
    let thread = thread.id.clone();
    let since = since.map(str::to_owned);
    store
        .lab_transaction(move |tx| sync(tx, &agent, &thread, &window, stamp, since.as_deref()))
        .await
        .map_err(super::unavailable)?
        .ok_or_else(changed)
}

pub(super) fn compact(mut answer: Value, requested: bool, since: Option<&str>) -> Value {
    if requested && answer["reset"] == false && since.is_some() && since == answer["sync_cursor"].as_str() {
        answer["unchanged"] = json!(true);
        let object = answer.as_object_mut().unwrap();
        object.remove("order");
        object.remove("window");
    }
    answer
}

pub(super) fn changed() -> HttpError {
    let mut err = HttpError::new(503, "The snapshot changed while reading it.");
    err.code = Some("lab_snapshot_changed");
    err
}

fn sync(
    tx: &Transaction<'_>,
    agent: &str,
    thread: &str,
    window: &Window,
    stamp: lab_clock::Stamp,
    since: Option<&str>,
) -> anyhow::Result<Option<Value>> {
    const KEEP: i64 = 32;
    let (generation, tick) = tx.query_row(
        "SELECT (SELECT generation FROM lab_migration WHERE singleton=1 AND phase='active' AND generation>=0),
            COALESCE((SELECT tick FROM lab_agent_clock WHERE agent=?),0)",
        [agent],
        |r| Ok((r.get::<_, Option<i64>>(0)?, r.get::<_, i64>(1)?)),
    )?;
    if tick != stamp.bridge_tick() || (stamp.active().is_some() && generation != stamp.active()) {
        return Ok(None);
    }
    let active = stamp.active();
    let reusable = stamp.reusable();
    let Window { meta, items, order, rows, page, zone } = window;
    let mut answer = meta.clone();
    let latest_deleted: i64 = tx.query_row(
        "SELECT COALESCE(MAX(version),0) FROM lab_deletions WHERE agent=? AND thread_id=?",
        params![agent, thread],
        |r| r.get(0),
    )?;
    let cursor = || uuid::Uuid::new_v4().simple().to_string();
    let mut snapshot = Snapshot {
        history_cursor: digest(cursor()),
        open_start: None,
        rows: rows.clone(),
        page: page.clone(),
        history: stamp.history(),
        proof: stamp.proof,
        zone: zone.to_owned(),
        deleted_through: latest_deleted,
    };
    let mut token = cursor();
    let mut old: Option<Snapshot> = None;
    let mut exact = false;
    if let Some(generation) = active {
        let last:Option<(i64,String,String)>=tx.query_row("SELECT revision,sync_cursor,snapshot FROM lab_windows WHERE agent=? AND thread_id=? AND generation=? ORDER BY revision DESC LIMIT 1",params![agent,thread,generation],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
        // A checkpoint is canonical across readers. A stale or foreign since
        // must never choose which history cursor the next reader will get.
        let mut alternate = None;
        if let Some((revision, previous)) = last
            .as_ref()
            .and_then(|(n, _, raw)| serde_json::from_str::<Snapshot>(raw).ok().map(|previous| (*n, previous)))
        {
            if reusable
                && previous.zone != *zone
                && super::lab_cache::idle(window.pending())
                && snapshot.same_idle_projection(&previous)
            {
                alternate = snapshot.before_zone_switch(tx, agent, thread, generation, revision)?;
            } else {
                snapshot.inherit(tx, agent, thread, window, previous)?;
            }
        }
        let encoded = serde_json::to_string(&snapshot)?;
        let current = last.as_ref().filter(|(_, _, s)| s == &encoded).map(|(_, known, _)| known);
        if let Some(known) = current.or(alternate.as_ref()) {
            token = known.clone();
            exact = since == Some(known.as_str());
        } else {
            let version = last.map_or(1, |(n, _, _)| n + 1);
            tx.execute(
                "INSERT INTO lab_windows(agent,thread_id,generation,revision,sync_cursor,snapshot) VALUES(?,?,?,?,?,?)",
                params![agent, thread, generation, version, token, encoded],
            )?;
            tx.execute(
                "DELETE FROM lab_windows WHERE agent=? AND thread_id=? AND (generation<>? OR revision<=?)",
                params![agent, thread, generation, version - KEEP],
            )?;
        }
        if let Some(since) = since.filter(|_| !exact) {
            let previous: Option<String> = tx
                .query_row(
                    "SELECT snapshot FROM lab_windows WHERE agent=? AND thread_id=? AND generation=? AND sync_cursor=?",
                    params![agent, thread, generation, since],
                    |r| r.get(0),
                )
                .optional()?;
            old = previous.and_then(|s| serde_json::from_str::<Snapshot>(&s).ok()).filter(|s| {
                &s.zone == zone && !matches!((&s.proof, &snapshot.proof), (Some(a), Some(b)) if a.scope != b.scope)
            });
        }
    }
    let mut deleted = Vec::new();
    let mut removed = Vec::new();
    if let Some(ref previous) = old {
        let mut statement=tx.prepare("SELECT item_id,version FROM lab_deletions WHERE agent=? AND thread_id=? AND version>? ORDER BY version,item_id")?;
        let gone = statement.query_map(params![agent, thread, previous.deleted_through], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })?;
        let mut ids = HashSet::new();
        for row in gone {
            let (id, version) = row?;
            deleted.push(json!({"id":id,"version":version}));
            ids.insert(id);
        }
        for id in previous.rows.keys() {
            if !rows.contains_key(id) && !ids.contains(id) {
                removed.push(id.clone());
            }
        }
        removed.sort_unstable(); // Preserve the previous BTreeMap enumeration on the wire.
        answer["items"] = Value::Array(
            items
                .iter()
                .filter(|item| {
                    let id = item["id"].as_str().unwrap();
                    rows.get(id) != previous.rows.get(id)
                })
                .cloned()
                .collect(),
        );
    } else {
        answer["items"] = if exact { json!([]) } else { Value::Array(items.clone()) };
        // After cursor expiry the apps keep unsent drafts outside the replacement
        // window. Only an explicit withdrawal can discard such a draft. Bound
        // recovery to one page of recent send IDs, outside the cached projection.
        if !exact && active.is_some() && latest_deleted > 0 && since.is_some_and(|s| !s.is_empty()) {
            let mut statement = tx.prepare(
                "SELECT item_id, version FROM lab_deletions
                 WHERE agent=? AND thread_id=? AND item_id GLOB 's_*'
                 ORDER BY version DESC, item_id DESC LIMIT 80",
            )?;
            let recent = statement.query_map(params![agent, thread], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
            })?;
            for row in recent {
                let (id, version) = row?;
                if !rows.contains_key(&id) {
                    deleted.push(json!({"id":id,"version":version}));
                }
            }
            deleted.reverse();
        }
    }
    answer["read_only"] = json!(active.is_none());
    answer["thread"]["read_only"] = json!(active.is_none());
    answer["reset"] = json!(!exact && old.is_none());
    answer["sync_cursor"] = json!(token);
    answer["history_cursor"] = json!(snapshot.history_cursor);
    answer["window"] = json!({"first":order.first(),"last":order.last()});
    answer["order"] = json!(order);
    answer["removed"] = json!(removed);
    answer["deleted"] = json!(deleted);
    Ok(Some(answer))
}

fn mark_deleted(tx: &Transaction<'_>, agent: &str, thread: &str, ids: Vec<String>, version: i64) -> anyhow::Result<()> {
    for id in ids {
        tx.execute("DELETE FROM bubble_sources WHERE thread=? AND id=?", params![thread, id])?;
        tx.execute("DELETE FROM bubble_quotes WHERE thread=? AND item=?", params![thread, id])?;
        tx.execute(
            "INSERT OR REPLACE INTO lab_deletions(agent,thread_id,item_id,version) VALUES(?,?,?,?)",
            params![agent, thread, id, version],
        )?;
    }
    tx.execute("UPDATE lab_migration SET dirty=1 WHERE singleton=1 AND dirty=0", [])?;
    Ok(())
}

/// Only the explicit DELETE gets tombstones. A disappearing window item, or
/// replacement by the accepted message, must never be treated as a deletion.
pub(super) async fn forget_pending(
    store: &Store,
    thread: &Thread,
    client: &str,
    created: &str,
    generation: i64,
) -> ApiResult<i64> {
    let (agent, thread) = (thread.agent.clone(), thread.id.clone());
    let (client, created) = (client.to_owned(), created.to_owned());
    store
        .lab_transaction(move |tx| {
            let active: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM lab_migration WHERE singleton=1 AND phase='active' AND generation=?)",
                [generation],
                |r| r.get(0),
            )?;
            if !active {
                return Ok(Err(locked()));
            }
            let removed = tx.execute(
                "DELETE FROM thread_sends WHERE agent=?1 AND thread_id=?2 AND client_id=?3 AND created_at=?4
             AND COALESCE(message_id,'')='' AND NOT EXISTS(SELECT 1 FROM lab_requests WHERE agent=?1 AND client_id=?3)",
                params![agent, thread, client, created],
            )?;
            if removed != 1 {
                return Ok(Err(HttpError::new(409, "This pending message changed.")));
            }
            let mut ids = vec![format!("s_{client}")];
            if tx.execute(
                "DELETE FROM thread_instant WHERE agent=? AND thread_id=? AND client_id=?",
                params![agent, thread, client],
            )? == 1
            {
                ids.push(format!("i_{client}"));
            }
            let version = tx.query_row(
                "UPDATE threads SET version=version+1,updated_at=? WHERE agent=? AND id=? RETURNING version",
                params![crate::store::iso(crate::store::utcnow()), agent, thread],
                |r| r.get(0),
            )?;
            mark_deleted(tx, &agent, &thread, ids, version)?;
            Ok(Ok(version))
        })
        .await?
}

pub(super) async fn deleted(store: &Store, thread: &Thread, ids: Vec<String>) -> ApiResult<()> {
    let (agent, thread) = (thread.agent.clone(), thread.id.clone());
    store
        .lab_transaction(move |tx| {
            let version: i64 = tx.query_row(
                "UPDATE threads SET version=version+1 WHERE id=? AND agent=? RETURNING version",
                params![thread, agent],
                |r| r.get(0),
            )?;
            mark_deleted(tx, &agent, &thread, ids, version)?;
            Ok(())
        })
        .await?;
    Ok(())
}

/// Synthetic delayed delivery from the lab fixture. Resolve the real run in its
/// original profile; never let the fixture select the target message directly.
pub(super) async fn deliver(
    axum::extract::State(state): axum::extract::State<AppState>,
    axum::extract::Path(id): axum::extract::Path<String>,
    q: crate::web::QueryMap,
) -> ApiResult<axum::response::Response> {
    let get = |key: &str| q.get(key).ok_or_else(HttpError::not_found);
    let agent = crate::app::agent_or_404(&state.config(), Some(get("agent")?))?;
    let threads = super::threads_of(&state);
    let (agent, thread) = named(&state, Some(&agent), &id).await?;
    let _guard = gate(&agent.name).await;
    writable_profile(&state, &agent).await?;
    let (run, session, path) = (get("run")?, get("session")?, get("path")?);
    let known=state.store.run("SELECT 1 FROM lab_requests r JOIN thread_segments s USING (agent,thread_id) WHERE agent=? AND thread_id=? AND run_id=? AND s.session_id=?",vec![text(&agent.name),text(&thread.id),text(run),text(session)]).await?;
    if known.is_empty() {
        return Err(HttpError::not_found());
    }
    let upload = send::Attachment {
        kind: "document".into(),
        path: Some(path.into()),
        name: None,
        mime: None,
        size: None,
        data: None,
        text: None,
    };
    let owner = agent.clone();
    if tokio::task::spawn_blocking(move || fingerprint(&owner, &[upload])).await.ok().flatten().is_none() {
        return Err(HttpError::not_found());
    }
    let (target, message) =
        threads.find_message(&agent, session, Some(run), None, 0.0).await.ok_or_else(HttpError::not_found)?;
    if target != thread.id {
        return Err(HttpError::not_found());
    }
    if !threads.attach(&agent, &thread.id, &message, &[path.to_owned()]).await {
        return Err(HttpError::new(503, "Delivery not committed"));
    }
    threads.bump(&thread, "file").await?;
    Ok(crate::web::ok(json!({"message_id":message})))
}

/// A key can only describe one byte stream. An interrupted storage operation
/// deliberately leaves a pending reservation: do not copy it a second time.
pub(crate) async fn reserve_upload(
    store: &Store,
    owner: &str,
    id: &str,
    path: &std::path::Path,
    name: &str,
    mime: Option<&str>,
) -> ApiResult<Option<Value>> {
    if !(8..=64).contains(&id.len()) || !id.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_')) {
        return Err(HttpError::new(422, "Invalid upload identifier"));
    }
    let generation = writable(store).await?;
    let path = path.to_owned();
    let bytes = tokio::task::spawn_blocking(move || -> std::io::Result<String> {
        let mut reader = std::fs::File::open(path)?;
        let mut sha = Sha256::new();
        std::io::copy(&mut reader, &mut sha)?;
        Ok(hex::encode(sha.finalize()))
    })
    .await
    .map_err(anyhow::Error::from)?
    .map_err(anyhow::Error::from)?;
    let hash = digest(json!([name, mime, bytes]).to_string());
    let (owner, id) = (owner.to_owned(), id.to_owned());
    let prior=store.lab_transaction(move|tx|{
        let old: Option<(String,Option<String>)>=tx.query_row(
            "SELECT hash,result FROM lab_uploads WHERE agent=? AND upload_id=?",params![owner,id],|row|Ok((row.get(0)?,row.get(1)?))).optional()?;
        if let Some((seen,prior))=old {
            return Ok(Some(if hash==seen {prior} else {None}));
        }
        let inserted=tx.execute("INSERT INTO lab_uploads(agent,upload_id,hash) SELECT ?,?,? FROM lab_migration WHERE singleton=1 AND phase='active' AND generation=?",params![owner,id,hash,generation])?;
        anyhow::ensure!(inserted==1,"generation changed");
        tx.execute("UPDATE lab_migration SET dirty=1 WHERE singleton=1 AND dirty=0",[])?;
        Ok(None)
    }).await.map_err(|_|locked())?;
    match prior {
        None => Ok(None),
        Some(Some(data)) => Ok(Some(serde_json::from_str(&data).map_err(anyhow::Error::from)?)),
        Some(None) => Err(HttpError::new(409, "The upload identifier is taken or needs verification.")),
    }
}

pub(crate) async fn finish_upload(store: &Store, owner: &str, id: &str, stored: &Value) -> ApiResult<()> {
    let n=store.run_count("UPDATE lab_uploads SET result=? WHERE agent=? AND upload_id=? AND result IS NULL AND (SELECT phase FROM lab_migration WHERE singleton=1)='active'",vec![text(&stored.to_string()),text(owner),text(id)]).await?;
    if n == 1 {
        Ok(())
    } else {
        Err(locked())
    }
}

#[cfg(test)]
mod history_tests {
    use super::*;

    fn window(first: i64, changes: i64) -> Snapshot {
        let order: Vec<_> = (first..first + 80).map(|id| id.to_string()).collect();
        Snapshot {
            rows: order.iter().map(|id| (id.clone(), digest(id))).collect(),
            page: first.to_string(),
            history: changes.to_string(),
            proof: serde_json::from_value(json!({
                "scope":"owner", "observer":[1,20,7], "appends":first, "counts":first,
                "tick":2*first+changes, "session":"s", "native":0, "usages":0
            }))
            .unwrap(),
            history_cursor: "marker".into(),
            open_start: None,
            zone: "UTC".into(),
            deleted_through: 0,
        }
    }

    #[test]
    fn interposed_zone_requires_exact_idle_proof() -> anyhow::Result<()> {
        let mut db = Connection::open_in_memory()?;
        let tx = db.transaction()?;
        tx.execute_batch(include_str!("lab.sql"))?;
        let saved = window(1, 0);
        tx.execute("INSERT INTO lab_windows VALUES('a','t',1,1,'known',?)", [serde_json::to_string(&saved)?])?;
        let mut current = window(1, 0);
        current.history_cursor = "fresh".into();
        assert_eq!(current.before_zone_switch(&tx, "a", "t", 1, 2)?.as_deref(), Some("known"));
        assert_eq!(current.history_cursor, "marker");
        assert!(current.before_zone_switch(&tx, "a", "t", 1, 3)?.is_none());
        assert!(current.before_zone_switch(&tx, "a", "t", 2, 2)?.is_none());
        current.zone = "Europe/Paris".into();
        assert!(current.same_idle_projection(&saved));
        assert!(current.before_zone_switch(&tx, "a", "t", 1, 2)?.is_none());
        for field in ["page", "rows", "order", "deleted", "open", "proof", "grant", "tick"] {
            let mut changed = window(1, 0);
            match field {
                "page" => changed.page = "other".into(),
                "rows" => {
                    changed.rows.insert("1".into(), "edited".into());
                }
                "order" => changed.rows.swap_indices(0, 1),
                "deleted" => changed.deleted_through = 1,
                "open" => changed.open_start = Some(1),
                "proof" => changed.proof = None,
                "grant" => changed.proof.as_mut().unwrap().scope = "new".into(),
                _ => changed.history = "other".into(),
            }
            assert!(!changed.same_idle_projection(&saved), "{field}");
            assert!(changed.before_zone_switch(&tx, "a", "t", 1, 2)?.is_none(), "{field}");
        }
        Ok(())
    }

    #[test]
    fn history_needs_both_a_join_and_a_write_proof() {
        let old: Snapshot = serde_json::from_slice(&serde_json::to_vec(&window(1, 0)).unwrap()).unwrap();
        let tip = json!("s");
        assert!(window(1, 0).continues(&old, &tip));
        assert!(window(2, 0).continues(&old, &tip));
        assert!(window(4, 0).continues(&old, &tip));
        assert!(!window(2, 1).continues(&old, &tip));
        assert!(!window(2, 2).continues(&old, &tip));
        assert!(!window(2, 0).continues(&old, &json!("another")));
        let mut next = window(2, 0);
        next.rows.swap_indices(0, 1);
        assert!(!next.continues(&old, &tip));
        next.rows.swap_indices(0, 1);
        next.rows.insert("2".into(), "edited".into());
        assert!(!next.continues(&old, &tip));
        let mut unknown = window(1, 0);
        unknown.proof = None;
        assert!(!unknown.continues(&old, &tip));
    }

    #[test]
    fn native_turn_needs_both_clocks_and_the_reserved_rows() -> anyhow::Result<()> {
        let mut db = Connection::open_in_memory()?;
        let tx = db.transaction()?;
        tx.execute_batch(crate::store::SCHEMA)?;
        tx.execute_batch(include_str!("lab.sql"))?;
        tx.execute_batch(include_str!("lab_dispatch.sql"))?;
        lab_clock::bridge(&tx)?;
        tx.execute_batch(
            "INSERT INTO lab_agent_clock(agent,tick,turn_start,turn_writes,turn_bumps,turn_thread,turn_user,turn_run,turn_reply)
             VALUES('a',30,20,10,2,'t','81','run','82');",
        )?;
        let mut old = window(1, 0);
        let mut next = window(3, 0);
        let proof = json!({
            "scope":"owner", "observer":[1,30,7], "appends":3, "counts":1, "tick":7,
            "session":"s", "native":2, "usages":1
        });
        let items: Vec<_> = (3..=82)
            .map(|n| json!({"id":n.to_string(),"role":if n % 2 == 1 { "person" } else { "agent" }}))
            .collect();
        let page = Window::project(
            json!({
                "items":items, "thread":{"tip":"s"},
                "pending":{"tasks":0,"background":[],"approvals":[],"questions":[]}
            }),
            "UTC",
        )?;
        next.rows = page.rows.clone();
        for (key, hash) in old.rows.iter_mut().skip(2) {
            *hash = next.rows[key].clone();
        }
        next.proof = serde_json::from_value(proof.clone())?;
        let check = |s: &Snapshot| completed_turn(&tx, "a", "t", &page, s, &old);
        assert!(check(&next)?);
        for field in ["native", "usages", "tick", "appends", "counts"] {
            let mut changed = proof.clone();
            changed[field] = json!(9);
            next.proof = serde_json::from_value(changed)?;
            assert!(!check(&next)?, "{field}");
        }
        next.proof = serde_json::from_value(proof)?;
        tx.execute("UPDATE lab_agent_clock SET turn_user='1'", [])?;
        assert!(!check(&next)?);
        tx.execute("UPDATE lab_agent_clock SET turn_user='81',turn_writes=9", [])?;
        assert!(!check(&next)?);
        Ok(())
    }

    #[test]
    fn only_a_verified_open_question_can_bridge_two_readers() -> anyhow::Result<()> {
        let mut db = Connection::open_in_memory()?;
        let tx = db.transaction()?;
        tx.execute_batch(crate::store::SCHEMA)?;
        tx.execute_batch(include_str!("lab.sql"))?;
        tx.execute_batch(include_str!("lab_dispatch.sql"))?;
        lab_clock::bridge(&tx)?;
        tx.execute_batch(
            "INSERT INTO lab_agent_clock(agent,tick,turn_start,turn_writes,turn_bumps,turn_thread,turn_user,turn_run)
             VALUES('a',27,20,7,1,'t','81','run');",
        )?;
        let projected = |first: i64| {
            let items: Vec<_> = (first..first + 80)
                .map(|n| json!({"id":n.to_string(),"role":if n % 2 == 1 { "person" } else { "agent" }}))
                .collect();
            let mut meta = json!({
                "thread":{"tip":"s"}, "items":items, "layout":{"open":null},
                "pending":{"tasks":0,"background":[],"approvals":[],"questions":[],"run":null,
                           "queue":{"running":null,"items":[],"paused":false}}
            });
            if first == 2 {
                meta["pending"]["run"] = json!({"status":"running","run_id":"run"});
                meta["layout"]["open"] = json!("81");
            }
            Window::project(meta, "UTC")
        };
        let sample = |first: i64, page: &Window, tick: i64, bridge: i64, usage: i64| -> anyhow::Result<Snapshot> {
            let mut s = window(first, 0);
            s.rows = page.rows.clone();
            s.page = page.page.clone();
            s.history_cursor = format!("fresh-{first}");
            s.proof = serde_json::from_value(json!({
                "scope":"owner", "observer":[1,bridge,7], "appends":first, "counts":1, "tick":tick,
                "session":"s", "native":first-1, "usages":usage
            }))?;
            Ok(s)
        };
        let baseline = projected(1)?;
        let mut during = projected(2)?;
        let end = projected(3)?;
        let initial = || sample(1, &baseline, 2, 20, 0);
        let mut mid = sample(2, &during, 4, 27, 0)?;
        let check = |page: &Window, s: &Snapshot| -> anyhow::Result<bool> {
            Ok(opened_turn(&tx, "a", "t", page, s, &initial()?)?.is_some())
        };
        assert!(check(&during, &mid)?);
        during.meta["pending"]["run"]["run_id"] = json!("other");
        assert!(!check(&during, &mid)?);
        during.meta["pending"]["run"]["run_id"] = json!("run");
        during.meta["pending"]["queue"]["items"] = json!([{}]);
        assert!(!check(&during, &mid)?);
        during.meta["pending"]["queue"]["items"] = json!([]);
        for (tick, bridge, usage) in [(5, 27, 0), (6, 27, 0), (4, 28, 0), (4, 27, 1)] {
            assert!(!check(&during, &sample(2, &during, tick, bridge, usage)?)?);
        }
        mid.inherit(&tx, "a", "t", &during, initial()?)?;
        assert_eq!(mid.open_start, Some(20));
        assert_eq!(mid.history_cursor, "fresh-1");
        let saved = serde_json::to_string(&mid)?;
        for _ in 0..40 {
            let mut other = sample(2, &during, 4, 27, 0)?;
            other.inherit(&tx, "a", "t", &during, serde_json::from_str(&saved)?)?;
            assert_eq!(serde_json::to_string(&other)?, saved);
        }

        tx.execute("UPDATE lab_agent_clock SET tick=30,turn_writes=10,turn_reply='82',turn_bumps=2", [])?;
        let finish = |previous, tick| -> anyhow::Result<Snapshot> {
            let mut last = sample(3, &end, tick, 30, 1)?;
            last.inherit(&tx, "a", "t", &end, previous)?;
            Ok(last)
        };
        let final_page = finish(serde_json::from_str(&saved)?, 7)?;
        assert_eq!(final_page.history_cursor, "fresh-1");
        assert_eq!(final_page.open_start, None);
        for tick in [6, 8, 9] {
            assert_eq!(finish(serde_json::from_str(&saved)?, tick)?.history_cursor, "fresh-3");
        }
        for (field, value) in [
            ("open_start", Value::Null),
            ("open_start", json!(21)),
            ("zone", json!("Europe/Paris")),
            ("deleted_through", json!(1)),
            ("proof", Value::Null),
        ] {
            let mut prior = serde_json::to_value(&mid)?;
            prior[field] = value;
            assert_eq!(finish(serde_json::from_value(prior)?, 7)?.history_cursor, "fresh-3", "{field}");
        }
        for (field, value) in [
            ("scope", json!("changed")),
            ("session", json!("another")),
            ("observer", json!([1, 27, 8])),
            ("observer", json!([2, 27, 7])),
        ] {
            let mut prior = serde_json::to_value(&mid)?;
            prior["proof"][field] = value;
            assert_eq!(finish(serde_json::from_value(prior)?, 7)?.history_cursor, "fresh-3", "{field}");
        }
        for key in ["native", "usages"] {
            let mut incomplete = serde_json::to_value(&mid)?;
            incomplete["proof"].as_object_mut().unwrap().remove(key);
            assert!(serde_json::from_value::<Snapshot>(incomplete).is_err());
        }
        tx.execute("UPDATE lab_agent_clock SET tick=29,turn_writes=9", [])?;
        let mut on_screen = sample(3, &end, 7, 29, 1)?;
        on_screen.inherit(&tx, "a", "t", &end, serde_json::from_str(&saved)?)?;
        assert_eq!(on_screen.history_cursor, "fresh-1");
        tx.execute("UPDATE lab_agent_clock SET tick=30,turn_writes=10", [])?;
        mid.rows.insert("81".into(), "different".into());
        assert_eq!(finish(mid, 7)?.history_cursor, "fresh-3");
        tx.execute("UPDATE lab_agent_clock SET turn_start=21,turn_writes=9", [])?;
        assert_eq!(finish(serde_json::from_str(&saved)?, 7)?.history_cursor, "fresh-3");
        Ok(())
    }
}

#[cfg(test)]
mod file_count_tests {
    use super::check_file_count;

    #[test]
    fn both_phone_formats_require_the_whole_selection() {
        let id = "CCABB210-A123-8BFA-9200-02EFC0ACEE35";
        for key in [id.to_owned(), id.to_ascii_lowercase()] {
            for n in [0, 1, 3] {
                assert_eq!(check_file_count(&key, n).unwrap_err().status.as_u16(), 409);
            }
            check_file_count(&key, 2).unwrap();
        }
        check_file_count("CCABB210-A123-8BFA-9201-01EFC0ACEE35", 257).unwrap();
    }

    #[test]
    fn legacy_ids_and_other_uuid_formats_remain_opaque() {
        for key in [
            "opaque-id",
            "CCABB210-A123-4BFA-9200-02EFC0ACEE35",
            "CCABB210-A123-8BFC-9200-02EFC0ACEE35",
            "CCABB210-A123-8BFA-0200-02EFC0ACEE35",
            "CCABB210-A123-8BFA-9200-00EFC0ACEE35",
            "CCABB210-A123-8BFA-9200-02EFC0ACEE3Z",
        ] {
            check_file_count(key, 0).unwrap();
            check_file_count(key, 1).unwrap();
        }
    }
}
