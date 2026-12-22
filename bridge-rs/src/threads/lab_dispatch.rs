//! Private Rust requests only. The queue file is a projection. Only a committed
//! reserved -> started transition authorizes entry into the runtime. Never infer
//! that a missing run handle (or even a missing profile row) means "try again".
use super::{digest, locked, scope, send, text, writable_profile, Receipt, Thread};
use crate::app::AppState;
use crate::config::AgentConfig;
use crate::msg_queue::Sent;
use crate::store::{iso, utcnow, Store};
use crate::web::{ApiResult, HttpError};
use rusqlite::{params, Transaction};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub(in crate::threads) enum Input<'a> {
    Turn { notes: String, suffix: String, eyes: bool },
    Clarification(&'a str),
}

#[derive(Serialize, Deserialize)]
struct Plan {
    notes: String,
    suffix: String,
    instructions: Option<String>,
    phone: Option<String>,
    thinking: Option<bool>,
    voice: bool,
    hashes: Vec<String>,
    /// `msg_queue::Item::eyes`
    #[serde(default)]
    eyes: bool,
}

impl Receipt {
    pub(in crate::threads) async fn keep(
        self,
        state: &AppState,
        thread: &Thread,
        body: &send::NewMessage,
        session: &str,
        input: Input<'_>,
    ) -> ApiResult<()> {
        let agent = thread.agent.clone();
        let thread = thread.id.clone();
        let client = body.client_id.clone();
        let words = body.text.trim().to_owned();
        let session = session.to_owned();
        let (notes, suffix, eyes, target) = match input {
            Input::Turn { notes, suffix, eyes } => (notes, suffix, eyes, None),
            Input::Clarification(run) => (String::new(), String::new(), false, Some(run.to_owned())),
        };
        if body.attachments.iter().any(|a| a.path.is_none()) || self.hashes.len() != body.attachments.len() {
            return Err(HttpError::new(422, "Cannot keep the attachment for recovery"));
        }
        let files = (!body.attachments.is_empty())
            .then(|| serde_json::to_string(&body.attachments))
            .transpose()
            .map_err(anyhow::Error::from)?;
        let plan = serde_json::to_string(&Plan {
            notes,
            suffix,
            instructions: body.instructions.clone(),
            phone: body.phone.as_deref().and_then(crate::reminders::phone_named).map(str::to_owned),
            thinking: body.thinking,
            voice: body.kinds.iter().any(|k| k == "voice"),
            hashes: self.hashes,
            eyes,
        })
        .map_err(anyhow::Error::from)?;
        state
            .store
            .lab_transaction(move |tx| {
                let inserted = tx.execute(
                    "INSERT INTO lab_requests(agent,thread_id,client_id,input_hash,message_uid)
                 SELECT ?,?,?,?,? FROM lab_migration WHERE singleton=1 AND phase='active' AND generation=?",
                    params![agent, thread, client, self.hash, self.uid, self.generation],
                )?;
                if inserted != 1 {
                    return Ok(None);
                }
                let message = format!("m_{}", self.uid);
                let sent = tx.execute(
                    "INSERT INTO thread_sends(agent,thread_id,client_id,text,attachments,message_id,created_at)
                 VALUES (?,?,?,?,?,?,?)",
                    params![agent, thread, client, words, files, message, iso(utcnow())],
                )?;
                let queued = tx.execute(
                    "INSERT INTO lab_dispatch(agent,client_id,message_uid,generation,session_id,target_run,phase,plan)
                 VALUES (?,?,?,?,?,?,'accepted',?)",
                    params![agent, client, self.uid, self.generation, session, target, plan],
                )?;
                anyhow::ensure!(sent == 1 && queued == 1, "incomplete request");
                if files.is_none() && target.is_none() {
                    // The request, visible send and dispatch each advanced the owner's clock.
                    tx.execute(
                        "UPDATE lab_agent_clock SET turn_start=tick-3,turn_writes=3,turn_bumps=0,turn_thread=?,
                         turn_user=?,turn_run=NULL,turn_reply=NULL WHERE agent=?",
                        params![thread, message, agent],
                    )?;
                }
                tx.execute("UPDATE lab_migration SET dirty=1 WHERE singleton=1 AND dirty=0", [])?;
                Ok(Some(()))
            })
            .await?
            .ok_or_else(locked)
    }
}

// Bind a request to one session, attempt and account generation. Queue retries
// reuse this exact attempt, even if the bridge died before spawning the task.
pub(crate) struct Launch {
    pub(crate) run: String,
    pub(crate) uid: String,
    agent: String,
    client: String,
    session: String,
    generation: i64,
    state: AppState,
}

fn reserve_tx(
    tx: &Transaction<'_>,
    agent: &str,
    client: &str,
    session: &str,
    generation: i64,
    target: Option<&str>,
) -> anyhow::Result<(String, String)> {
    let (uid, prior, phase, steer): (String, Option<String>, String, Option<String>) = tx.query_row(
        "SELECT d.message_uid,r.run_id,d.phase,d.target_run
         FROM lab_dispatch d JOIN lab_requests r USING(agent,client_id,message_uid)
         JOIN thread_sends s USING(agent,client_id,thread_id)
         JOIN thread_segments t ON t.agent=d.agent AND t.thread_id=r.thread_id AND t.session_id=d.session_id
         JOIN lab_migration m ON m.singleton=1 AND m.phase='active' AND m.generation=d.generation
         WHERE d.agent=? AND d.client_id=? AND d.session_id=? AND d.generation=?
           AND s.message_id='m_'||d.message_uid AND d.phase IN ('accepted','reserved')
           AND NOT EXISTS(SELECT 1 FROM lab_dispatch p WHERE p.agent=d.agent AND p.seq<d.seq
             AND p.phase IN ('accepted','reserved'))",
        params![agent, client, session, generation],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    anyhow::ensure!(steer.as_deref() == target, "wrong clarification target");
    if phase == "reserved" {
        let run = prior.ok_or_else(|| anyhow::anyhow!("missing attempt"))?;
        anyhow::ensure!(target.is_none_or(|t| t == run));
        return Ok((uid, run));
    }
    let run = target.map(str::to_owned).unwrap_or_else(|| format!("run_{}", uuid::Uuid::new_v4().simple()));
    anyhow::ensure!(
        tx.execute(
            "UPDATE lab_requests SET run_id=? WHERE agent=? AND client_id=? AND message_uid=? AND run_id IS NULL",
            params![run, agent, client, uid]
        )? == 1
    );
    anyhow::ensure!(
        tx.execute("UPDATE lab_dispatch SET phase='reserved' WHERE message_uid=? AND phase='accepted'", [&uid])? == 1
    );
    // Reopening a reservation returned above, without either source write.
    tx.execute(
        "UPDATE lab_agent_clock SET turn_writes=turn_writes+2
         WHERE agent=? AND turn_user='m_'||? AND turn_writes=3 AND tick=turn_start+5",
        params![agent, uid],
    )?;
    Ok((uid, run))
}

pub(crate) async fn reserve(
    state: &AppState,
    agent: &AgentConfig,
    session: &str,
    client: &str,
    target: Option<&str>,
) -> ApiResult<Launch> {
    let generation = profile_ready(state, agent).await?;
    let (a, c, s, t) = (agent.name.clone(), client.to_owned(), session.to_owned(), target.map(str::to_owned));
    let (uid, run) =
        state.store.lab_transaction(move |tx| reserve_tx(tx, &a, &c, &s, generation, t.as_deref())).await?;
    Ok(Launch {
        uid,
        run,
        agent: agent.name.clone(),
        client: client.into(),
        session: session.into(),
        state: state.clone(),
        generation,
    })
}

fn begin_tx(
    tx: &Transaction<'_>,
    agent: &str,
    client: &str,
    uid: &str,
    session: &str,
    run: &str,
    generation: i64,
) -> anyhow::Result<bool> {
    let started = tx.execute(
        "UPDATE lab_dispatch SET phase='started',plan=NULL
        WHERE agent=?1 AND client_id=?2 AND message_uid=?3 AND session_id=?4 AND generation=?5 AND phase='reserved'
        AND EXISTS(SELECT 1 FROM lab_migration WHERE singleton=1 AND phase='active' AND generation=?5)
        AND EXISTS(SELECT 1 FROM lab_requests r JOIN thread_sends s USING(agent,client_id,thread_id)
            JOIN thread_segments t USING(agent,thread_id) JOIN threads h ON h.id=r.thread_id AND h.agent=r.agent
            WHERE r.agent=?1 AND r.client_id=?2 AND r.message_uid=?3 AND s.message_id='m_'||?3
            AND t.session_id=?4 AND r.run_id=?6 AND h.kind='main' AND h.hidden=0)",
        params![agent, client, uid, session, generation, run],
    )? == 1;
    if started {
        // Only the winning launch may enable credit for subsequent bumps and the reply.
        tx.execute(
            "UPDATE lab_agent_clock SET turn_run=?,turn_writes=turn_writes+1
             WHERE agent=? AND turn_user='m_'||? AND turn_writes=5 AND tick=turn_start+6",
            params![run, agent, uid],
        )?;
    }
    Ok(started)
}

// Do not open or upgrade a profile just to inspect a pending request.
async fn profile_ready(state: &AppState, agent: &AgentConfig) -> ApiResult<i64> {
    let generation = writable_profile(state, agent).await?;
    let (root, _) = crate::agent_runtime::profile::resolve_profile_dir(&state.config(), agent);
    let version = tokio::task::spawn_blocking(move || {
        let db =
            rusqlite::Connection::open_with_flags(root.join("state.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.query_row(
            "SELECT max((SELECT user_version FROM pragma_user_version), (SELECT max(version) FROM schema_version))",
            [],
            |r| r.get::<_, i64>(0),
        )
    })
    .await
    .map_err(|_| locked())?
    .map_err(|_| locked())?;
    if version > crate::agent_runtime::state_db::MAX_KNOWN_HERMES_SCHEMA_VERSION {
        return Err(locked());
    }
    Ok(generation)
}

impl Launch {
    pub(crate) async fn begin(self) -> ApiResult<()> {
        let config = self.state.config();
        let agent = config.agent(Some(&self.agent)).ok_or_else(locked)?;
        let thread = super::super::threads_of(&self.state).thread_of(agent, &self.session).await.ok_or_else(locked)?;
        if !scope(&self.state, agent, &thread) || profile_ready(&self.state, agent).await? != self.generation {
            return Err(locked());
        }
        // A partial repair can leave a stale reservation beside an already
        // committed input. A contradiction is never permission to replay.
        let (root, _) = crate::agent_runtime::profile::resolve_profile_dir(&config, agent);
        let (session, uid) = (self.session.clone(), self.uid.clone());
        let safe = tokio::task::spawn_blocking(move || {
            let db = rusqlite::Connection::open_with_flags(
                root.join("state.db"),
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )?;
            db.query_row(
                "SELECT EXISTS(SELECT 1 FROM sessions WHERE id=?1)
                          AND NOT EXISTS(SELECT 1 FROM messages WHERE message_uid=?2)",
                params![session, uid],
                |r| r.get::<_, bool>(0),
            )
        })
        .await
        .map_err(|_| locked())?
        .map_err(|_| locked())?;
        if !safe {
            end_pending(&self.state.store, &self.agent, &self.uid, self.generation, "needs_review").await?;
            return Err(locked());
        }
        let store = self.state.store.clone();
        if store
            .lab_transaction(move |tx| {
                begin_tx(tx, &self.agent, &self.client, &self.uid, &self.session, &self.run, self.generation)
            })
            .await?
        {
            Ok(())
        } else {
            Err(locked())
        }
    }
}

pub(crate) async fn status(
    state: &AppState,
    agent: &AgentConfig,
    thread: &Thread,
    client: &str,
) -> ApiResult<Option<Value>> {
    let rows = state
        .store
        .run(
            "SELECT r.message_uid,r.run_id,d.session_id,d.phase,d.generation, d.target_run,
                EXISTS(SELECT 1 FROM thread_sends s JOIN thread_segments t USING(agent,thread_id)
                  WHERE s.agent=r.agent AND s.thread_id=r.thread_id AND s.client_id=r.client_id
                    AND s.message_id='m_'||r.message_uid AND t.session_id=d.session_id) AS linked
             FROM lab_requests r LEFT JOIN lab_dispatch d USING(agent,client_id,message_uid)
             WHERE r.agent=? AND r.thread_id=? AND r.client_id=?",
            vec![text(&agent.name), text(&thread.id), text(client)],
        )
        .await?;
    let Some(row) = rows.first() else { return Ok(None) };
    let uid = row["message_uid"].as_str().ok_or_else(locked)?;
    let mut phase = "needs_review";
    let mut reply = None;
    match row["phase"].as_str() {
        Some("accepted" | "reserved") => {
            phase = if !profile_ready(state, agent).await.is_ok_and(|g| Some(g) == row["generation"].as_i64()) {
                "read_only"
            } else if row["linked"] != 1
                || row["target_run"].is_string()
                || (row["phase"] == "reserved") != row["run_id"].is_string()
            {
                "needs_review"
            } else {
                "queued"
            };
        }
        Some("cancelled") => phase = "cancelled",
        Some("started") | None => {
            if let (Some(rt), Some(run)) = (state.hermes.rust_runtime(), row["run_id"].as_str()) {
                let bound = row["session_id"].as_str();
                if bound.is_some()
                    && rt.get_run(run).is_ok_and(|m| {
                        m["agent"] == agent.name
                            && m["session_id"].as_str() == bound
                            && matches!(m["status"].as_str(), Some("running" | "waiting_for_approval"))
                    })
                {
                    phase = "running";
                } else if let Some(session) =
                    input_session(state, agent, thread, uid).await.filter(|s| bound.is_none_or(|b| s == b))
                {
                    if let Ok(Some((id, _))) = rt.stored_reply(agent, &session, run).await {
                        phase = "completed";
                        reply = Some(format!("m_{id}"));
                    }
                }
            }
        }
        _ => {} // Unknown or legacy receipt. Never manufacture a new attempt.
    }
    Ok(Some(
        json!({"state":phase,"dispatch_state":phase,"client_id":client,"thread":thread.id,"queued":phase=="queued",
        "message_id":format!("m_{uid}"),"run_id":row["run_id"],"tip":row["session_id"],"reply_id":reply,
        "next":matches!(phase,"queued"|"running").then_some(1000)}),
    ))
}

// A reply to a run alone does not prove it took a particular clarification.
// Older lab receipts without dispatch metadata can only be read by exact UID.
async fn input_session(state: &AppState, agent: &AgentConfig, thread: &Thread, uid: &str) -> Option<String> {
    let (root, _) = crate::agent_runtime::profile::resolve_profile_dir(&state.config(), agent);
    let uid = uid.to_owned();
    let session = tokio::task::spawn_blocking(move || {
        let db =
            rusqlite::Connection::open_with_flags(root.join("state.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.query_row("SELECT min(session_id) FROM messages WHERE message_uid=? HAVING count(*)=1", [uid], |r| {
            r.get::<_, String>(0)
        })
    })
    .await
    .ok()?
    .ok()?;
    let linked = super::super::threads_of(state).thread_of(agent, &session).await?;
    (linked.id == thread.id).then_some(session)
}

// Rebuild only from the accepted send and its sealed uploads. Item.input,
// phone and thinking are deliberately absent from queue JSON.
fn restore(agent: &AgentConfig, files: &mut [send::Attachment], hashes: &[String]) -> Option<()> {
    use base64::Engine;
    use std::{fs, path::Path};
    if hashes.len() != files.len() {
        return None;
    }
    for (file, hash) in files.iter_mut().zip(hashes) {
        let root = fs::canonicalize(agent.upload_dir_host.as_deref()?).ok()?;
        let relative = Path::new(file.path.as_deref()?).strip_prefix(agent.upload_dir_container.as_deref()?).ok()?;
        let path = fs::canonicalize(root.join(relative)).ok()?;
        if !path.starts_with(&root) || !path.is_file() {
            return None;
        }
        if file.kind == "image" {
            let bytes = fs::read(path).ok()?;
            if digest(&bytes) != *hash {
                return None;
            }
            file.data = Some(base64::engine::general_purpose::STANDARD.encode(bytes));
        } else {
            use sha2::{Digest, Sha256};
            let mut reader = fs::File::open(path).ok()?;
            let mut sha = Sha256::new();
            std::io::copy(&mut reader, &mut sha).ok()?;
            if hex::encode(sha.finalize()) != *hash {
                return None;
            }
        }
    }
    Some(())
}

pub(crate) async fn end_pending(
    store: &Store,
    agent: &str,
    uid: &str,
    generation: i64,
    phase: &'static str,
) -> ApiResult<()> {
    let n = store
        .run_count(
            "UPDATE lab_dispatch SET phase=?,plan=NULL WHERE agent=? AND message_uid=? AND generation=?
         AND phase IN ('accepted','reserved')
         AND generation=(SELECT generation FROM lab_migration WHERE singleton=1 AND phase='active')",
            vec![text(phase), text(agent), text(uid), generation.into()],
        )
        .await?;
    if n != 1 {
        return Err(locked());
    }
    Ok(())
}

pub(crate) async fn pending_agents(store: &Store) -> anyhow::Result<Vec<String>> {
    Ok(store
        .run("SELECT DISTINCT agent FROM lab_dispatch WHERE phase IN ('accepted','reserved')", vec![])
        .await?
        .into_iter()
        .filter_map(|row| row["agent"].as_str().map(str::to_owned))
        .collect())
}

// Caller holds the same per-agent gate as acceptance, deletion and queue start.
// A dead clarification target must not silently turn into a new independent job.
pub(crate) async fn pending(state: &AppState, agent: &AgentConfig) -> ApiResult<Vec<crate::msg_queue::Item>> {
    let rows = state
        .store
        .run(
            "SELECT d.*,r.thread_id,r.run_id,s.text,s.attachments,s.created_at,t.session_id AS linked
             FROM lab_dispatch d LEFT JOIN lab_requests r USING(agent,client_id,message_uid)
             LEFT JOIN thread_sends s ON s.agent=d.agent AND s.client_id=d.client_id AND s.thread_id=r.thread_id
                 AND s.message_id='m_'||d.message_uid
             LEFT JOIN thread_segments t ON t.agent=d.agent AND t.thread_id=r.thread_id AND t.session_id=d.session_id
             WHERE d.agent=? AND d.phase IN ('accepted','reserved') ORDER BY d.seq",
            vec![text(&agent.name)],
        )
        .await?;
    if rows.is_empty() {
        return Ok(vec![]);
    }
    let generation = profile_ready(state, agent).await?;
    let mut items = Vec::new();
    for row in rows {
        let field = |k: &str| row[k].as_str().ok_or_else(locked);
        let uid = field("message_uid")?;
        let session = field("session_id")?;
        if row["generation"] != generation {
            return Err(locked());
        }
        let thread = super::super::threads_of(state).get(field("thread_id")?).await?.ok_or_else(locked)?;
        if !scope(state, agent, &thread) {
            return Err(locked());
        }
        let files = serde_json::from_str::<Vec<send::Attachment>>(row["attachments"].as_str().unwrap_or("[]"));
        let plan = serde_json::from_str::<Plan>(field("plan")?);
        let (Ok(files), Ok(plan), true) = (
            files,
            plan,
            row["target_run"].is_null()
                && row["linked"].is_string()
                && row["text"].is_string()
                && (row["phase"] == "reserved") == row["run_id"].is_string(),
        ) else {
            end_pending(&state.store, &agent.name, uid, generation, "needs_review").await?;
            continue;
        };
        let sent = Sent {
            client_id: Some(field("client_id")?.to_owned()),
            phone: plan.phone,
            thinking: plan.thinking,
            voice: plan.voice,
            eyes: plan.eyes,
            attachments: files.iter().map(send::Attachment::shown).collect(),
            ..Sent::default()
        };
        let mut item = crate::msg_queue::new_item(session, field("text")?, false, sent);
        item.id = format!("lab_{uid}");
        item.created_at = field("created_at")?.to_owned();
        items.push(item);
    }
    Ok(items)
}

pub(crate) async fn load(
    state: &AppState,
    agent: &AgentConfig,
    item: &crate::msg_queue::Item,
) -> ApiResult<(Value, Option<String>)> {
    let uid = item.id.strip_prefix("lab_").ok_or_else(locked)?;
    let client = item.client_id.as_deref().ok_or_else(locked)?;
    let rows = state.store.run(
        "SELECT d.plan,d.generation,s.attachments,s.text FROM lab_dispatch d JOIN thread_sends s USING(agent,client_id)
         WHERE d.agent=? AND d.client_id=? AND d.message_uid=? AND s.message_id='m_'||d.message_uid
           AND d.session_id=? AND d.phase IN ('accepted','reserved')",
        vec![text(&agent.name), text(client), text(uid), text(&item.session_id)],
    ).await?;
    let row = rows.first().ok_or_else(locked)?;
    let generation = profile_ready(state, agent).await?;
    if row["generation"] != generation {
        return Err(locked());
    }
    let Plan { hashes, notes, suffix, instructions, .. } =
        serde_json::from_str(row["plan"].as_str().ok_or_else(locked)?).map_err(anyhow::Error::from)?;
    let mut files = serde_json::from_str::<Vec<send::Attachment>>(row["attachments"].as_str().unwrap_or("[]"))
        .map_err(anyhow::Error::from)?;
    let owner = agent.clone();
    let files = tokio::task::spawn_blocking(move || restore(&owner, &mut files, &hashes).map(|_| files))
        .await
        .map_err(anyhow::Error::from)?;
    let Some(files) = files else {
        end_pending(&state.store, &agent.name, uid, generation, "needs_review").await?;
        return Err(HttpError::new(409, "Cannot verify attachments"));
    };
    let words = format!("{}{}", row["text"].as_str().ok_or_else(locked)?, suffix);
    Ok((send::input_of(Some(&notes), &words, &files), instructions))
}

pub(crate) async fn steer(
    state: &AppState,
    agent: &AgentConfig,
    session: &str,
    run: &str,
    client: &str,
    words: &str,
) -> ApiResult<Option<String>> {
    let launch = reserve(state, agent, session, client, Some(run)).await?;
    let uid = launch.uid.clone();
    let rt = state.hermes.rust_runtime().ok_or_else(locked)?;
    if !rt.get_run(run).is_ok_and(|r| r["session_id"] == session && r["agent"] == agent.name) {
        end_pending(&state.store, &agent.name, &uid, launch.generation, "needs_review").await?;
        return Ok(None);
    }
    launch.begin().await?;
    if rt.steer_tagged(run, words, Some(uid)).is_err() {
        return Ok(None);
    }
    Ok(Some(run.into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::{Connection, TransactionBehavior};
    use std::sync::{Arc, Barrier};

    fn fixture(db: &Connection) {
        db.execute_batch(crate::store::SCHEMA).unwrap();
        db.execute_batch(include_str!("lab.sql")).unwrap();
        db.execute_batch(include_str!("lab_dispatch.sql")).unwrap();
        super::super::lab_clock::bridge(db).unwrap();
        db.execute_batch(
            "INSERT INTO lab_migration VALUES(1,'active',7,1);
            INSERT INTO threads(id,agent,kind,created_at,updated_at) VALUES('t','vie','main','a','a');
            INSERT INTO thread_segments VALUES('vie','s','t',1,'new','a');",
        )
        .unwrap();
    }
    fn accept(db: &Connection, client: &str) {
        db.execute("INSERT INTO lab_requests VALUES('vie','t',?1,'hash','msg_'||?1,NULL)", [client]).unwrap();
        db.execute("INSERT INTO thread_sends VALUES('vie',?1,'t','identical',NULL,'m_msg_'||?1,'a')", [client])
            .unwrap();
        db.execute(
            "INSERT INTO lab_dispatch(agent,client_id,message_uid,generation,session_id,phase,plan)
            VALUES('vie',?1,'msg_'||?1,7,'s','accepted','{}')",
            [client],
        )
        .unwrap();
    }
    fn reserve_one(db: &mut Connection, client: &str) -> anyhow::Result<(String, String)> {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let result = reserve_tx(&tx, "vie", client, "s", 7, None)?;
        tx.commit()?;
        Ok(result)
    }
    fn start(db: &mut Connection, client: &str, attempt: &(String, String)) -> bool {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate).unwrap();
        let ok = begin_tx(&tx, "vie", client, &attempt.0, "s", &attempt.1, 7).unwrap();
        tx.commit().unwrap();
        ok
    }
    #[test]
    fn concurrent_devices_reopen_the_same_reservation_and_only_one_starts() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("bridge.db");
        let db = Connection::open(&path).unwrap();
        fixture(&db);
        accept(&db, "first");
        db.execute(
            "UPDATE lab_agent_clock SET turn_start=tick-3,turn_writes=3,turn_thread='t',turn_user='m_msg_first'",
            [],
        )
        .unwrap();
        drop(db);
        let mut db = Connection::open(&path).unwrap();
        let original = reserve_one(&mut db, "first").unwrap();
        drop(db);
        let both = Arc::new(Barrier::new(2));
        let devices: Vec<_> = (0..2)
            .map(|_| {
                let path = path.clone();
                let both = both.clone();
                std::thread::spawn(move || {
                    let mut db = Connection::open(path).unwrap();
                    db.busy_timeout(std::time::Duration::from_secs(5)).unwrap();
                    let attempt = reserve_one(&mut db, "first");
                    both.wait();
                    let attempt = attempt.unwrap();
                    let started = start(&mut db, "first", &attempt);
                    (attempt, started)
                })
            })
            .collect();
        let outcomes: Vec<_> = devices.into_iter().map(|d| d.join().unwrap()).collect();
        assert!(outcomes.iter().all(|(attempt, _)| attempt == &original));
        assert_eq!(outcomes.iter().filter(|(_, won)| *won).count(), 1);
        let mut db = Connection::open(&path).unwrap();
        assert!(reserve_one(&mut db, "first").is_err());
        assert!(!start(&mut db, "first", &original));
        let credited: bool = db
            .query_row(
                "SELECT turn_writes=6 AND tick=turn_start+6 AND turn_run=? FROM lab_agent_clock WHERE agent='vie'",
                [&original.1],
                |r| r.get(0),
            )
            .unwrap();
        assert!(credited);
    }
    #[test]
    fn order_generation_scope_cancellation_and_missing_marker() {
        let mut db = Connection::open_in_memory().unwrap();
        fixture(&db);
        accept(&db, "first");
        accept(&db, "second");
        assert!(reserve_one(&mut db, "second").is_err());
        let attempt = reserve_one(&mut db, "first").unwrap();
        assert!(!start(&mut db, "first", &(attempt.0.clone(), "stale".into())));
        assert!(reserve_one(&mut db, "second").is_err());
        let tx = db.transaction().unwrap();
        assert!(!begin_tx(&tx, "other", "first", &attempt.0, "s", &attempt.1, 7).unwrap());
        assert!(!begin_tx(&tx, "vie", "first", &attempt.0, "other", &attempt.1, 7).unwrap());
        tx.commit().unwrap();
        for change in [
            "UPDATE lab_migration SET phase='maintenance'",
            "UPDATE lab_migration SET phase='active',generation=8",
            "DELETE FROM lab_migration",
        ] {
            db.execute_batch(change).unwrap();
            assert!(reserve_one(&mut db, "first").is_err());
            assert!(!start(&mut db, "first", &attempt));
        }
        db.execute_batch(
            "INSERT INTO lab_migration VALUES(1,'active',7,1);
                         DELETE FROM thread_sends WHERE client_id='first'",
        )
        .unwrap();
        assert!(!start(&mut db, "first", &attempt));
        let next = reserve_one(&mut db, "second").unwrap();
        assert_ne!(next, attempt);
        assert!(start(&mut db, "second", &next));
    }
}
