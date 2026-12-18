//! Private native results. The bridge owns the delivery, the profile owns the
//! answer. An interrupted handback is reconciled by its reserved native run,
//! never by its text and never by asking the model for another answer.
use super::{code_word_in, without_code_word, Delivery, Pipeline};
use crate::agent_runtime::state_db::{RoutineResult, StateDb};
use crate::agent_runtime::ROUTINE_RUN;
use crate::config::AgentConfig;
use crate::agents_admin::lab_profile::{delivery_root, StateFile};
use crate::notifications::{self, BoiteFrom};
use crate::outbox::BoiteMessage;
use crate::routines::{self, Routine};
use crate::push::notices::{Notice, Pointer};
use crate::push::Event;
use crate::store::{iso, utcnow, Store};
use crate::threads::{self, lab, timeline};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, params_from_iter, OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Clone, Serialize, Deserialize)]
struct Payload {
    title: String,
    text: String,
    files: Vec<String>,
    as_written: bool,
    seen: bool,
    notify: bool,
    // Tombstone on the exact reservation. Keep its file list and identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reply_storage_failed: Option<RoutineAttempt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    withheld: Option<RoutineAttempt>,
}

impl From<&Delivery> for Payload {
    fn from(d: &Delivery) -> Self {
        Self {
            title: d.title.clone(),
            text: if !native_routine(&d.key, d.run_id.as_deref()) && code_word_in(&d.text) {
                without_code_word(&d.text)
            } else {
                d.text.clone()
            },
            files: d.files.clone(),
            as_written: d.as_written,
            seen: d.seen,
            notify: d.notify,
            reply_storage_failed: None,
            withheld: None,
        }
    }
}

#[derive(Clone)]
struct Pending {
    thread: String,
    session: Option<String>,
    source: Option<String>,
    run: Option<String>,
    generation: i64,
    writing: bool,
    payload: Payload,
}

fn native_routine(key: &str, run: Option<&str>) -> bool {
    key.starts_with("routine:") && run.is_some_and(|id| id.starts_with(ROUTINE_RUN))
}

// Only the clock launcher selects this protocol, before composing the note.
// Repairs, continuations, legacy profiles and other APIs keep their own contract.
pub(crate) async fn routine_generation(
    p: &Pipeline, agent: &AgentConfig, r: &crate::routines::Routine,
) -> Result<Option<i64>> {
    if !lab::enabled() || r.by.is_some() || r.asker.is_some() || !r.enabled || r.awaits_start
        || !private(p, agent)? || !eligible(p, agent, &r.origin).await?
    {
        return Ok(None);
    }
    let (cfg, owner) = (p.config.get(), agent.clone());
    let supported = tokio::task::spawn_blocking(move || {
        use crate::agent_runtime::{llm, profile};
        let profile = profile::load_profile(&cfg, &owner);
        llm::supports_routine_finish(&profile.model)
            && !crate::profile_files::hands_off(&profile.profile_dir)
    }).await?;
    if !supported {
        return Ok(None);
    }
    Ok(Some(lab::writable(store(p)?).await.map_err(|_| anyhow::anyhow!("inactive account"))?))
}

pub(crate) async fn check_routine(
    p: &Pipeline, agent: &AgentConfig, r: &crate::routines::Routine, session: &str, generation: i64,
) -> Result<String> {
    ensure!(lab::enabled() && private(p, agent)? && eligible(p, agent, &r.origin).await?, "routine scope changed");
    let source = p.threads().context("missing conversations")?.thread_of(agent, session).await.context("missing routine")?;
    ensure!(source.hidden && source.kind == "routine" && source.agent == agent.name
        && source.origin["kind"] == "routine" && source.origin["routine"] == r.id, "wrong routine");
    let book = routines::existing(&p.config.get())?;
    let mut matching = book.routines.iter().filter(|x| x.id == r.id);
    let current = matching.next().context("deleted routine")?;
    ensure!(matching.next().is_none(), "ambiguous routine");
    ensure!(current.agent == agent.name && current.enabled && !current.awaits_start && current.say.is_none()
        && current.origin == r.origin && current.last_session == session && current.by.is_none()
        && current.asker.is_none() && current.prompt == r.prompt && current.muted == r.muted, "routine changed");
    let (pipe, owner) = (p.clone(), agent.clone());
    store(p)?.lab_transaction(move |tx| {
        active(tx, generation)?;
        profile_active(&pipe, &owner, generation)
    }).await?;
    Ok(source.id)
}

async fn routine_result(
    p: &Pipeline, agent: &AgentConfig, ran: &super::Ran,
) -> Result<RoutineResult> {
    let (root, _) = crate::agent_runtime::profile::resolve_profile_dir(&p.config.get(), agent);
    let (name, session, run) = (agent.name.clone(), ran.session.clone(), ran.run_id.clone());
    tokio::task::spawn_blocking(move || StateDb::routine_result(&root, &name, &session, &run))
        .await??.context("no durable routine result")
}

// Ok(false) is a known exclusion. An error must neither select ordinary
// delivery nor turn a ready alert into a permanent skipped:invalid.
fn private(p: &Pipeline, agent: &AgentConfig) -> Result<bool> {
    let cfg = p.config.get();
    let name = &agent.name;
    Ok(cfg.agent(Some(name)) == Some(agent)
        && p.hermes.is_rust_agent(agent)
        && lab::managed_runtime(&cfg, agent)
        && !crate::profile_files::hands_off(&crate::agent_runtime::profile::resolve_profile_dir(&cfg, agent).0)
        && !crate::family_agent::family_for_delivery(&cfg, name).context("family membership unavailable")?
        && !crate::project_agent::project_for_delivery(&cfg, name).context("project membership unavailable")?
        && !crate::agent_shares::shared_for_delivery(&cfg, name).context("household sharing unavailable")?
        && !crate::read_shares::shared_for_delivery(&cfg, name).context("read sharing unavailable")?)
}

fn store(p: &Pipeline) -> Result<&Store> {
    Ok(&p.outbox.as_ref().context("missing outbox")?.store)
}

// A migrated profile and its bridge must belong to the same active
// generation. The original, unmarked generation is only valid in a fresh lab.
fn profile_active(p: &Pipeline, agent: &AgentConfig, generation: i64) -> Result<()> {
    let (root, _) = crate::agent_runtime::profile::resolve_profile_dir(&p.config.get(), agent);
    let path = root.join("state.db");
    if !path.try_exists()? {
        ensure!(generation == 0, "missing migrated profile");
        return Ok(());
    }
    let root = delivery_root(&p.config.get(), agent)?;
    let db = StateFile::pin(&root, false)?.reader()?;
    check_generation(&db, generation)
}

// A terminal row and the generation authorizing it must come from the same
// checked file. Open afresh for every attempt, including the alert claim.
fn with_active_profile<T>(
    p: &Pipeline, agent: &AgentConfig, generation: i64,
    read: impl FnOnce(&rusqlite::Connection) -> Result<T>,
) -> Result<T> {
    let root = delivery_root(&p.config.get(), agent)?;
    let file = StateFile::pin(&root, false)?;
    file.read_verified(|db| {
        check_generation(db, generation)?;
        let result = read(db)?;
        ensure!(private(p, agent)? && delivery_root(&p.config.get(), agent)? == root, "delivery scope changed");
        Ok(result)
    })
}

fn check_generation(db: &rusqlite::Connection, generation: i64) -> Result<()> {
    let table = |name: &str| db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?)",
        [name], |r| r.get::<_, bool>(0),
    );
    if table("lab_migration")? {
        ensure!(db.query_row(
            "SELECT EXISTS(SELECT 1 FROM lab_migration WHERE singleton=1 AND phase='active' AND generation=?)",
            [generation], |r| r.get::<_, bool>(0),
        )?, "inactive profile");
    } else {
        ensure!(generation == 0 && !table("lab_repair_keys")?, "profile generation unknown");
    }
    Ok(())
}

fn reply_id(name: &str, session: &str, run: &str) -> String {
    format!("m_{}", StateDb::reply_uid(name, session, run))
}

fn active(tx: &Transaction<'_>, generation: i64) -> Result<()> {
    ensure!(tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM lab_migration WHERE singleton=1 AND phase='active' AND generation=? AND generation>=0)",
        [generation], |r| r.get::<_, bool>(0),
    )?, "inactive account");
    Ok(())
}

fn target(tx: &Transaction<'_>, agent: &str, thread: &str, session: Option<&str>) -> Result<()> {
    ensure!(valid_target(tx, agent, thread, session)?, "delivery target changed");
    Ok(())
}

fn valid_target(tx: &Transaction<'_>, agent: &str, thread: &str, session: Option<&str>) -> Result<bool> {
    Ok(tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM threads t WHERE t.id=?1 AND t.agent=?2 AND t.kind='main' AND t.hidden=0
           AND (?3 IS NULL OR EXISTS(SELECT 1 FROM thread_segments s
               WHERE s.agent=t.agent AND s.thread_id=t.id AND s.session_id=?3)))",
        params![thread, agent, session], |r| r.get::<_, bool>(0),
    )?)
}

// The caller owns a per-work gate across the optional writing turn. The DB
// constraint also arbitrates independent connections and persists past restart.
// Return true only if a previous attempt supplied the retained payload.
async fn stage(p: &Pipeline, d: &Delivery, source: Option<&str>, writing: bool, expected_generation: Option<i64>) -> Result<bool> {
    let db = store(p)?;
    let generation = lab::writable(db).await.map_err(|_| anyhow::anyhow!("inactive account"))?;
    ensure!(expected_generation.is_none_or(|g| g == generation), "delivery generation changed");
    let threads = p.threads().context("missing conversations")?;
    let main = threads.main(&d.agent).await?;
    let session = (!d.session.is_empty()).then(|| d.session.clone());
    let source = source.filter(|s| !s.is_empty()).map(str::to_owned);
    let agent = d.agent.name.clone();
    let key = d.key.clone();
    let run = d.run_id.clone();
    let expected = if d.as_written { run.as_ref().map(|r| reply_id(&agent, &d.session, r)) } else { None };
    let owner = d.agent.clone();
    let pipe = p.clone();
    let payload = serde_json::to_string(&Payload::from(d))?;
    db.lab_transaction(move |tx| {
        active(tx, generation)?;
        ensure!(private(&pipe, &owner)?, "delivery scope changed");
        profile_active(&pipe, &owner, generation)?;
        target(tx, &agent, &main.id, session.as_deref())?;
        let hidden: Option<String> = tx.query_row(
            "SELECT t.id FROM threads t JOIN thread_segments s ON s.thread_id=t.id AND s.agent=t.agent
             WHERE t.agent=? AND s.session_id=? AND t.hidden=1 AND t.kind IN ('task','routine')",
            params![agent, source], |r| r.get(0),
        ).optional()?;
        if native_routine(&key, run.as_deref()) {
            ensure!(writing != key.ends_with(":interrupted") && expected_generation.is_some()
                && hidden.is_some() && expected.is_none(), "unbound routine");
        }
        if source.is_some() && hidden.is_none() {
            ensure!(!tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM thread_segments WHERE session_id=? AND agent<>?)",
                params![source,agent], |r| r.get::<_, bool>(0),
            )?, "source belongs to a different agent");
        }
        let phase = if writing { "writing" } else { "ready" };
        let inserted = tx.execute(
            "INSERT INTO lab_deliveries(agent,work_key,generation,source_session,source_thread,thread_id,session_id,run_id,phase,pending,reply_id)
             VALUES(?,?,?,?,?,?,?,?,?,?,?) ON CONFLICT(agent,work_key) DO NOTHING",
            params![agent,key,generation,source,hidden,main.id,session,run,phase,payload,expected],
        )?;
        let mut replay = false;
        if inserted == 0 {
            ensure!(!writing, "work already reserved");
            // Only a reserved turn can replace its template. A late retry
            // cannot change a selected destination, body or file list.
            let changed = tx.execute(
                "UPDATE lab_deliveries SET pending=?1,phase='ready',session_id=?2
                 WHERE agent=?3 AND work_key=?4 AND phase='writing' AND generation=?5 AND thread_id=?6
                   AND work_key LIKE 'handback:%' AND (?7 IS NULL OR run_id=?7)",
                params![payload,session,agent,key,generation,main.id,run],
            )?;
            if changed == 0 {
                replay = true;
                ensure!(tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM lab_deliveries WHERE agent=? AND work_key=?
                       AND phase IN ('ready','published') AND thread_id=?)",
                    params![agent,key,main.id], |r| r.get::<_, bool>(0),
                )?, "conflicting delivery attempt");
            }
        }
        tx.execute("UPDATE lab_migration SET dirty=1 WHERE singleton=1 AND dirty=0", [])?;
        Ok(replay)
    }).await
}

pub(crate) async fn reserve_task(p: &Pipeline, request: &crate::handback::Request, source: &str) -> Result<String> {
    let mut fallback = Delivery {
        agent: request.agent.clone(), session: request.session.clone(),
        key: format!("handback:{}", request.key), title: request.title.clone(),
        text: request.fallback.clone(), files: request.links.clone(), as_written: false,
        seen: false, run_id: None, notify: true,
    };
    ensure!(private(p, &request.agent)?, "delivery scope changed");
    if !fallback.session.is_empty()
        && p.threads().context("missing conversations")?.resolve(&request.agent, &fallback.session).await?.is_none()
    {
        fallback.session.clear();
    }
    // Preparing files and resolving the destination can span a freeze.
    // Bind the reservation itself to the job, not to the current account.
    let id = request.key.split_once(':').map_or(request.key.as_str(), |(id, _)| id);
    let job = crate::jobs::load(&p.config.get(), id).context("task unavailable")?;
    let generation = crate::jobs::result_generation(&job).context("invalid task generation")?;
    stage(p, &fallback, Some(source), true, Some(generation)).await?;
    Ok(fallback.key)
}

pub(super) async fn bind(p: &Pipeline, agent: &AgentConfig, key: &str, session: &str) -> Result<String> {
    ensure!(private(p, agent)?, "delivery scope changed");
    let (name, key, session) = (agent.name.clone(), key.to_owned(), session.to_owned());
    let run = format!("run_{}", crate::py::uuid4_hex());
    let owner = agent.clone();
    let pipe = p.clone();
    store(p)?.lab_transaction(move |tx| {
        let (thread, generation): (String, i64) = tx.query_row(
            "SELECT thread_id,generation FROM lab_deliveries WHERE agent=? AND work_key=? AND phase='writing' AND run_id IS NULL",
            params![name,key], |r| Ok((r.get(0)?,r.get(1)?)),
        )?;
        active(tx, generation)?;
        profile_active(&pipe, &owner, generation)?;
        target(tx, &name, &thread, Some(&session))?;
        let expected = reply_id(&name, &session, &run);
        ensure!(tx.execute("UPDATE lab_deliveries SET session_id=?,run_id=?,reply_id=? WHERE agent=? AND work_key=?",
            params![session,run,expected,name,key])? == 1, "attempt not bound");
        Ok(run)
    }).await
}

async fn prepare(p: &Pipeline, agent: &AgentConfig, key: &str) -> Result<Option<Pending>> {
    let (pipe, owner, key) = (p.clone(), agent.clone(), key.to_owned());
    store(p)?.lab_transaction(move |tx| {
        let name = &owner.name;
        let mut stmt = tx.prepare(
            "SELECT thread_id,session_id,source_thread,run_id,generation,phase,pending
             FROM lab_deliveries WHERE agent=? AND work_key=?")?;
        let mut rows = stmt.query(params![name,key])?;
        let row = rows.next()?.context("missing delivery")?;
        let phase: String = row.get(5)?;
        if phase == "published" {
            return Ok(None);
        }
        let mut work = Pending {
            thread: row.get(0)?, session: row.get(1)?, source: row.get(2)?, run: row.get(3)?,
            generation: row.get(4)?, writing: phase == "writing",
            payload: serde_json::from_str(&row.get::<_, String>(6)?)?,
        };
        ensure!(work.payload.withheld.is_none(), "routine delivery withheld");
        ensure!(work.payload.reply_storage_failed.is_none(), "routine write failed permanently");
        // A reservation alone proves neither success nor silence. Only the
        // exact terminal row can turn the sealed file list into a report.
        if work.writing && key.starts_with("routine:") {
            ensure!(lab::enabled() && native_routine(&key, work.run.as_deref()), "invalid routine attempt");
            active(tx, work.generation)?;
            target(tx, name, &work.thread, work.session.as_deref())?;
            let run = work.run.as_deref().context("missing routine attempt")?;
            let data = &mut work.payload;
            ensure!(!data.as_written && !data.seen && data.text.is_empty(), "invalid routine reservation");
            let proof = with_active_profile(&pipe, &owner, work.generation, |db| {
                bound_routine(tx, &pipe, &owner, &key, run, db)
            })?;
            match proof {
                Some(RoutineProof::Finished(RoutineResult::Reply(words))) if data.notify => data.text = words,
                Some(RoutineProof::Finished(RoutineResult::Silent)) if !data.notify && !data.files.is_empty() => {}
                Some(RoutineProof::Finished(RoutineResult::Files)) if data.notify && !data.files.is_empty() => {}
                _ => anyhow::bail!("routine writing suspended: no matching terminal proof"),
            }
            ensure!(tx.execute(
                "UPDATE lab_deliveries AS d SET phase='ready',pending=?
                 WHERE agent=? AND work_key=? AND generation=? AND run_id=? AND phase='writing' AND reply_id IS NULL",
                params![serde_json::to_string(data)?,name,key,work.generation,run],
            )? == 1, "routine result not ready");
            work.writing = false;
        }
        Ok(Some(work))
    }).await
}

fn bump(tx: &Transaction<'_>, name: &str, thread: &str) -> Result<i64> {
    Ok(tx.query_row("UPDATE threads SET version=version+1,updated_at=? WHERE agent=? AND id=? RETURNING version",
        params![iso(utcnow()),name,thread], |r| r.get(0))?)
}

// Use the native attachment merge, including files already handed over by
// the turn. Retry the entire transaction so even RAISE(FAIL) leaves no trace.
fn attach(tx: &Transaction<'_>, name: &str, thread: &str, message: &str, files: &[String]) -> Result<()> {
    if files.is_empty() {
        return Ok(());
    }
    let previous: Option<String> = tx.query_row(
        "SELECT files FROM thread_files WHERE agent=? AND message_id=?",
        params![name,message], |r| r.get(0),
    ).optional()?;
    let mut list: Vec<Value> = serde_json::from_str(previous.as_deref().unwrap_or("[]"))?;
    for path in files {
        if !list.iter().any(|file| file["path"] == path.as_str()) {
            list.push(timeline::file_attachment(path, None));
        }
    }
    ensure!(tx.execute(
        "INSERT INTO thread_files(agent,message_id,thread_id,files,created_at) VALUES(?,?,?,?,?)
         ON CONFLICT(agent,message_id) DO UPDATE SET files=excluded.files WHERE thread_files.thread_id=excluded.thread_id",
        params![name,message,thread,serde_json::to_string(&list)?,iso(utcnow())],
    )? == 1, "file target refused");
    Ok(())
}

#[derive(Debug)]
struct AttachmentFailure;
impl std::fmt::Display for AttachmentFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("attachment refused") }
}

enum Proof {
    Live,
    Routine,
    Answer { uid: String, words: String },
}

fn bind_answer(work: &mut std::sync::Arc<Pending>, uid: &str, words: String) -> Option<String> {
    if super::is_silent(&words) {
        // Never show the fallback or the reason for silence.
        let work = std::sync::Arc::make_mut(work);
        work.payload.notify = false;
        work.payload.text = work.payload.title.clone();
        None
    } else {
        if work.writing {
            std::sync::Arc::make_mut(work).payload.text = if code_word_in(&words) { without_code_word(&words) } else { words };
        }
        Some(format!("m_{uid}"))
    }
}

async fn publish(p: &Pipeline, agent: &AgentConfig, key: &str, recovering: bool) -> Result<()> {
    let Some(pending) = prepare(p, agent, key).await? else { return Ok(()) };
    let mut pending = std::sync::Arc::new(pending);
    ensure!(private(p, agent)?, "delivery scope changed");
    let mut reply = None;
    let mut proof = None;
    if native_routine(key, pending.run.as_deref()) {
        proof = recovering.then(|| std::sync::Arc::new(Proof::Routine));
        ensure!(!pending.writing && !pending.payload.as_written && pending.source.is_some(), "invalid routine receipt");
    } else if let (Some(run), Some(session)) = (&pending.run, &pending.session) {
        if pending.writing || pending.payload.as_written {
            p.hermes.rust_runtime().context("missing native runtime")?;
            if recovering {
                let root = delivery_root(&p.config.get(), agent)?;
                let uid = StateDb::reply_uid(&agent.name, session, run);
                let session = session.clone();
                let found = tokio::task::spawn_blocking(move || -> Result<_> {
                    let db = StateFile::pin(&root, false)?.reader()?;
                    Ok(StateDb::read_reply_on(&db, &session, &uid)?.map(|words| (uid, words)))
                }).await??;
                if let Some((uid, words)) = found {
                    reply = bind_answer(&mut pending, &uid, words.clone());
                    proof = Some(std::sync::Arc::new(Proof::Answer { uid, words }));
                }
            } else {
                proof = Some(std::sync::Arc::new(Proof::Live));
            }
        }
    }
    for attempt in 0..=2 {
        let result = commit(p, agent, key, pending.clone(), reply.clone(), attempt == 2, proof.clone()).await;
        match result {
            Err(err) if err.is::<AttachmentFailure>() && attempt < 2 => {
                if attempt == 0 {
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
            }
            result => return result,
        }
    }
    unreachable!()
}

enum RoutineProof {
    Finished(RoutineResult),
    Interrupted,
}

// A published Boîte receipt has already dropped pending. Recheck the
// source attempt (including a cancelled/deleted answer) before any alert.
fn bound_routine(
    tx: &Transaction<'_>, p: &Pipeline, agent: &AgentConfig, key: &str, run: &str,
    db: &rusqlite::Connection,
) -> Result<Option<RoutineProof>> {
    let id = key.strip_prefix("routine:").and_then(|s| s.split_once(':')).context("invalid work key")?.0;
    let book = routines::existing(&p.config.get())?;
    let Some(r) = book.routines.iter().find(|r| r.id == id) else { return Ok(None) };
    if !private(p, agent)? || p.hub.as_ref().and_then(|h| h.brake_said(&agent.name, run)).is_some()
        || r.agent != agent.name || !r.enabled || r.muted || r.awaits_start || r.by.is_some() || r.asker.is_some()
    {
        return Ok(None);
    }
    let interrupted = key.ends_with(":interrupted");
    let source: Option<(String, String, i64, bool)> = tx.query_row(
        "SELECT d.source_session,d.source_thread,d.generation,d.phase='published' FROM lab_deliveries d
         JOIN threads t ON t.id=d.source_thread AND t.agent=d.agent
         JOIN thread_segments s ON s.agent=t.agent AND s.thread_id=t.id AND s.session_id=d.source_session
         WHERE d.agent=?1 AND d.work_key=?2 AND d.run_id=?3 AND d.reply_id IS NULL AND t.kind='routine' AND t.hidden=1
           AND json_extract(t.origin,'$.kind')='routine'
           AND d.work_key='routine:'||json_extract(t.origin,'$.routine')||':'||d.run_id||?4",
        params![agent.name,key,run,if interrupted { ":interrupted" } else { "" }],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    ).optional()?;
    let Some((source, thread, generation, published)) = source else { return Ok(None) };
    if let Some(a) = book.attempts.get(id).filter(|a| a.run == run || a.session == source) {
        if a.run != run || a.session != source || a.thread != thread || a.generation != generation || !a.matches(r) {
            return Ok(None);
        }
    } else if interrupted && !published {
        return Ok(None);
    }
    let (root, _) = crate::agent_runtime::profile::resolve_profile_dir(&p.config.get(), agent);
    if crate::profile_files::hands_off(&root) {
        return Ok(None);
    }
    if interrupted {
        let other: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM lab_deliveries WHERE agent=? AND work_key IN (?,?))",
            params![agent.name,format!("routine:{id}:{run}"),format!("routine:{id}:{run}:ended")], |row| row.get(0),
        )?;
        return Ok((!other && StateDb::routine_unfinished(db, &agent.name, &source, run)?)
            .then_some(RoutineProof::Interrupted));
    }
    Ok(StateDb::routine_result_on(db, &agent.name, &source, run)?.map(RoutineProof::Finished))
}

// Only a failed answer query may retry and finally fall back to the
// outbox. Access, identity, generation and freshness errors always propagate.
fn live_answer(p: &Pipeline, owner: &AgentConfig, work: &Pending) -> Result<Option<(String, String)>> {
    let session = work.session.as_deref().context("missing reply session")?;
    let run = work.run.as_deref().context("missing reply attempt")?;
    let uid = StateDb::reply_uid(&owner.name, session, run);
    let read = || with_active_profile(p, owner, work.generation, |db| {
        Ok(StateDb::read_bound_reply(db, &owner.name, session, run, &uid))
    });
    let answer = match read()? {
        Ok(words) => words,
        Err(_) => read()?.unwrap_or_else(|err| {
            tracing::warn!(agent=%owner.name,error=%err,"native reply unreadable, keeping result in outbox");
            None
        }),
    };
    Ok(answer.map(|words| (uid, words)))
}

async fn commit(
    p: &Pipeline, agent: &AgentConfig, key: &str, work: std::sync::Arc<Pending>,
    reply: Option<String>, files_only: bool, proof: Option<std::sync::Arc<Proof>>,
) -> Result<()> {
    let outbox = p.outbox.clone().context("missing outbox")?;
    let push = outbox.push.clone();
    let threads = p.threads().context("missing conversations")?;
    let (owner, key) = (agent.clone(), key.to_owned());
    let pipe = p.clone();
    let result = outbox.store.lab_transaction(move |tx| {
        let name = &owner.name;
        let done: bool = tx.query_row(
            "SELECT phase='published' FROM lab_deliveries WHERE agent=? AND work_key=?",
            params![name,key], |r| r.get(0),
        )?;
        if done { return Ok(None); }
        let phase = if work.writing { "writing" } else { "ready" };
        ensure!(tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM lab_deliveries WHERE agent=? AND work_key=? AND generation=? AND phase=?
             AND thread_id=? AND session_id IS ? AND run_id IS ? AND source_thread IS ?
             AND json_type(pending,'$.withheld') IS NULL AND json_type(pending,'$.reply_storage_failed') IS NULL)",
            params![name,key,work.generation,phase,work.thread,work.session,work.run,work.source],
            |r| r.get::<_, bool>(0),
        )?, "delivery changed before publication");
        ensure!(private(&pipe, &owner)?, "delivery scope changed");
        active(tx, work.generation)?;
        target(tx, name, &work.thread, work.session.as_deref())?;
        let mut work = work;
        let mut reply = reply;
        let routine = native_routine(&key, work.run.as_deref());
        if matches!(proof.as_deref(), Some(Proof::Live)) {
            if let Some((uid, words)) = live_answer(&pipe, &owner, &work)? {
                reply = bind_answer(&mut work, &uid, words);
            }
        } else if !routine || proof.is_some() {
            profile_active(&pipe, &owner, work.generation)?;
        }
        let thread = &work.thread;
        let session = &work.session;
        let data = &work.payload;
        // A live turn already committed with FULL. Recovery may instead see
        // cached frames after a failed xSync. Checkpoint and prove the exact
        // terminal row on that very same verified connection, including silence.
        let recovered = if let Some(proof @ (Proof::Routine | Proof::Answer { .. })) = proof.as_deref() {
            let root = delivery_root(&pipe.config.get(), &owner)?;
            let db = StateDb::sync_recovered(&root)?;
            check_generation(&db, work.generation)?;
            if let Proof::Answer { uid, words } = proof {
                let session = session.as_deref().context("missing reply session")?;
                let run = work.run.as_deref().context("missing reply attempt")?;
                ensure!(StateDb::read_bound_reply(&db, name, session, run, uid)?.as_ref() == Some(words)
                    && reply.is_some() != super::is_silent(words)
                    && reply.as_ref().is_none_or(|id| id == &format!("m_{uid}")), "recovered reply changed");
            }
            Some(db)
        } else {
            None
        };
        if routine {
            let run = work.run.as_deref().context("missing attempt")?;
            let read = |db: &rusqlite::Connection| bound_routine(tx, &pipe, &owner, &key, run, db);
            let result = match &recovered {
                Some(db) => read(db)?,
                None => with_active_profile(&pipe, &owner, work.generation, read)?,
            };
            let valid = match result {
                Some(RoutineProof::Finished(RoutineResult::Reply(words))) => data.text == words,
                Some(RoutineProof::Finished(RoutineResult::Silent)) => !data.notify && !data.files.is_empty() && data.text.is_empty(),
                Some(RoutineProof::Finished(RoutineResult::Files)) => !data.files.is_empty() && data.text.is_empty(),
                Some(RoutineProof::Interrupted) => data.notify && data.files.is_empty() && !data.seen,
                None => false,
            };
            ensure!(valid, "routine receipt changed");
        }
        let context = push.context(name);
        let mut spoken = None;
        let notice = if let Some(message) = reply.as_ref().filter(|_| !files_only) {
            attach(tx, name, thread, message, &data.files).context(AttachmentFailure)?;
            Notice::Reply {
                run_id: work.run.clone().context("missing attempt")?,
                text: crate::spoken::strip(&data.text), session_id: session.clone(),
            }
        } else {
            let label = if data.title.trim().is_empty() || data.title == data.text { "📎" } else { &data.title };
            let mut item = BoiteMessage {
                text: if files_only || data.text.trim().is_empty() { label.to_owned() } else { data.text.clone() },
                files: data.files.clone(), ..Default::default()
            };
            let service = pipe.outbox.as_ref().context("missing outbox")?;
            let (text, attachments, said) = service.prepare(&item).or_else(|| {
                item.text = label.to_owned();
                service.prepare(&item)
            }).context("empty delivery")?;
            let id = crate::py::uuid4_hex();
            let stamp = crate::store::outbox_stamp();
            ensure!(tx.execute(
                "INSERT INTO outbox(id,agent,ntfy_id,title,text,created_at,session_id,attachments) VALUES(?,?,?,?,?,?,?,?)",
                params![id,name,key,data.title,text,stamp,session,attachments],
            )? == 1, "outbox refused");
            spoken = Some((id.clone(), said, stamp));
            Notice::Message { outbox_id: id, text, session_id: session.clone(), urgent: false }
        };
        let mut event = notice.event(name, &context).context("missing notification")?;
        event.wait = false;
        event.quiet = !data.notify;
        if let Some((_, _, stamp)) = &spoken {
            event.at = Some(stamp.clone());
            event.from = Some(if key.starts_with("handback:") { BoiteFrom::Task } else { BoiteFrom::Routine });
        } else {
            event.message = reply.clone();
        }
        let pointer = Pointer { n: threads::new_id("n_"), thread: Some(thread.clone()), ..Default::default() };
        let prepared = push.prepare_notice(&event, &pointer);
        let mut row = prepared.row(&event, &pointer);
        row.push = Some(prepared.settled.unwrap_or("lab:ready"));
        let values = notifications::values(&row);
        ensure!(tx.execute(notifications::INSERT, params_from_iter(values))? == 1, "journal refused");
        let version = bump(tx, name, thread)?;
        // The task can finish without adopting a local thread. Check the
        // occurrence even then, including recovery of the writing template.
        if let Some(task) = key.strip_prefix("handback:") {
            ensure!(crate::jobs::current_result(&pipe, name, task, work.generation)?, "task stopped or superseded");
            // A previously unlinked session may now have a conflicting owner.
            // Never adopt a new link here or require one for a Boîte delivery.
            let id = task.split_once(':').map_or(task, |(id, _)| id);
            ensure!(!tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM lab_deliveries d
                 JOIN thread_segments s ON s.session_id=d.source_session
                 LEFT JOIN threads t ON t.id=s.thread_id AND t.agent=s.agent
                 WHERE d.agent=?1 AND d.work_key=?2 AND d.source_session IS NOT NULL
                   AND (s.agent<>d.agent OR t.id IS NULL
                     OR (t.hidden=1 AND (t.kind<>'task' OR json_extract(t.origin,'$.kind') IS NOT 'task'
                       OR json_extract(t.origin,'$.job')<>?3))))",
                params![name,key,id], |r| r.get::<_, bool>(0),
            )?, "conflicting task source");
        }
        if let Some(hidden) = &work.source {
            if let Some((id, _)) = key.strip_prefix("routine:").filter(|_| !native_routine(&key, work.run.as_deref()))
                .and_then(|k| k.split_once(':')) {
                if key.ends_with(":ended") && !data.notify {
                    // A muted loop stop is a quiet, file-free line only. It never
                    // grants permission to publish the run's ordinary report.
                    let book = routines::existing(&pipe.config.get())?;
                    let r = book.routines.iter().find(|r| r.id == id).context("deleted routine")?;
                    ensure!(r.agent == *name && r.enabled && r.muted && !r.awaits_start
                        && data.files.is_empty() && !data.as_written && !data.seen && work.run.is_none()
                        && tx.query_row("SELECT source_session=? FROM lab_deliveries WHERE agent=? AND work_key=?",
                            params![r.last_session,name,key], |row| row.get::<_, bool>(0))?, "quiet notice revoked");
                    if key.starts_with(&format!("routine:{id}:{ROUTINE_RUN}")) {
                        ensure!(book.attempts.get(id).is_some_and(|a| a.matches(r) && a.thread == *hidden
                            && a.generation == work.generation && key == format!("routine:{id}:{}:ended", a.run)),
                            "quiet attempt changed");
                    }
                } else if key.ends_with(":ended") && key.starts_with(&format!("routine:{id}:{ROUTINE_RUN}")) {
                    ensure!(alert_allowed(&pipe, &owner, &key)?, "routine notice revoked");
                } else if let Some(routine) = crate::routines::get(&pipe.config.get(), id) {
                    ensure!(routine.agent == *name && !routine.muted, "routine no longer authorized");
                }
            }
            ensure!(tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM thread_segments s JOIN threads t ON t.id=s.thread_id AND t.agent=s.agent
                  JOIN lab_deliveries d ON d.agent=s.agent AND d.source_session=s.session_id
                  WHERE d.agent=? AND d.work_key=? AND t.id=? AND t.hidden=1)",
                params![name,key,hidden], |r| r.get::<_,bool>(0),
            )?, "source changed");
            bump(tx, name, hidden)?;
        }
        ensure!(tx.execute(
            "UPDATE lab_deliveries SET phase='published',pending=NULL,message_id=?,notification_id=?
             WHERE agent=? AND work_key=? AND phase<>'published'",
            params![event.message,pointer.n,name,key],
        )? == 1, "receipt refused");
        let posted = spoken.is_some() && !files_only && !data.seen;
        Ok(Some((event, pointer, prepared.settled, version, spoken, posted, work, key)))
    }).await?;
    if let Some((event, pointer, settled, version, spoken, posted, work, key)) = result {
        if posted {
            let data = &work.payload;
            if let Err(err) = crate::posted::keep(&p.config.get().data_dir(), &agent.name, &work.thread,
                &key, &data.title, &data.text, &data.files, crate::py::time_time()) {
                tracing::warn!(agent=%agent.name,error=%err,"posted note not kept");
            }
        }
        threads.publish(&agent.name, "thread",
            json!({"thread":work.thread,"agent":agent.name,"version":version,"reason":"background"}));
        if let Some((id, said, _)) = spoken {
            if let Ok(Some(row)) = outbox.store.get_outbox(&id).await {
                outbox.keep_spoken(&row, said);
                drop(outbox.ensure_audio(&row, Some(agent)));
            }
        }
        outbox.push.announce(&event, &pointer);
        if settled.is_none() {
            if let Err(err) = alert(p, agent, &pointer.n, Some(event)).await {
                tracing::warn!(agent=%agent.name,error=%err,"delivery alert interrupted");
            }
        }
    }
    Ok(())
}

// The producer must still belong to this agent. A deleted definition never
// inherits permission from the fact that its report used to be visible.
fn alert_allowed(p: &Pipeline, agent: &AgentConfig, key: &str) -> Result<bool> {
    if !private(p, agent)? {
        return Ok(false);
    }
    let cfg = p.config.get();
    let name = &agent.name;
    let Some((kind, rest)) = key.split_once(':') else { return Ok(false) };
    let Some((id, _)) = rest.split_once(':') else { return Ok(false) };
    Ok(match kind {
        // Only a readable registry can confirm deletion. On error leave the alert ready.
        "routine" => {
            let book = routines::existing(&cfg)?;
            book.routines.iter().find(|r| r.id == id).is_some_and(|r| {
                r.agent == *name && r.enabled && !r.muted && !r.awaits_start
                    && book.attempts.get(id).is_none_or(|a| {
                        key != format!("routine:{id}:{}:ended", a.run) || a.matches(r)
                    })
            })
        }
        "trigger" => crate::triggers::alert_allowed(&cfg, name, id)?,
        _ => false,
    })
}

// Read only identities from the journal. Both the publisher and recovery
// cross the same durable boundary before calling any transport.
fn claim_alert(
    tx: &Transaction<'_>, pipe: &Pipeline, owner: &AgentConfig, id: String, live: Option<Event>,
) -> Result<Option<(Event, Pointer, i64)>> {
    let name = &owner.name;
    let mut stmt = tx.prepare(
        "SELECT d.generation,d.work_key,d.thread_id,d.session_id,d.message_id,n.ref_id,n.type,
                n.hidden=0 AND n.read_at IS NULL AND n.state='open'
                AND n.thread_id=d.thread_id AND n.message_id=d.message_id AND n.session_id IS d.session_id
                AND NOT EXISTS(SELECT 1 FROM lab_deletions x WHERE x.agent=d.agent
                    AND x.thread_id=d.thread_id AND x.item_id=d.message_id)
                AND (d.source_thread IS NULL OR EXISTS(
                    SELECT 1 FROM threads t JOIN thread_segments s ON s.agent=t.agent AND s.thread_id=t.id
                    WHERE t.agent=d.agent AND t.id=d.source_thread AND t.hidden=1 AND t.kind IN ('task','routine')
                      AND s.session_id=d.source_session))
                AND ((n.type='reply' AND n.ref_id=d.run_id AND d.message_id=d.reply_id)
                  OR (n.type='boite' AND EXISTS(
                    SELECT 1 FROM outbox o WHERE o.agent=d.agent AND o.id=n.ref_id AND 'o_'||o.id=d.message_id
                      AND o.ntfy_id=d.work_key AND o.session_id IS d.session_id))) AS valid,n.dedupe_key,d.run_id
         FROM notifications n JOIN lab_deliveries d ON d.notification_id=n.id AND d.agent=n.agent
         WHERE n.id=? AND n.agent=? AND n.push='lab:ready' AND d.phase='published'")?;
    let mut rows = stmt.query(params![id,name])?;
    let Some(row) = rows.next()? else { return Ok(None) };
    let generation = row.get(0)?;
    active(tx, generation)?;
    let key: String = row.get(1)?;
    let thread: String = row.get(2)?;
    let session: Option<String> = row.get(3)?;
    let message: String = row.get(4)?;
    let reference: String = row.get::<_, Option<String>>(5)?.unwrap_or_default();
    let kind: String = row.get(6)?;
    let mut valid = row.get::<_, Option<bool>>(7)? == Some(true)
        && !reference.is_empty()
        && match key.strip_prefix("handback:") {
            Some(task) => private(pipe, owner)? && crate::jobs::current_result(pipe, name, task, generation)?,
            None => alert_allowed(pipe, owner, &key)?,
        }
        && valid_target(tx, name, &thread, session.as_deref())?;
    let run: Option<String> = row.get(9)?;
    let routine = native_routine(&key, run.as_deref());
    if valid && routine && kind == "boite" {
        let run = run.as_deref().context("missing attempt")?;
        valid = with_active_profile(pipe, owner, generation, |db| {
            Ok(matches!(bound_routine(tx, pipe, owner, &key, run, db)?,
                Some(RoutineProof::Finished(RoutineResult::Reply(_) | RoutineResult::Files) | RoutineProof::Interrupted)))
        })?;
    } else if valid && kind == "reply" && !routine {
        valid = with_active_profile(pipe, owner, generation, |db| {
            Ok(match (&session, message.strip_prefix("m_")) {
                (Some(s), Some(uid)) => StateDb::read_bound_reply(db, name, s, &reference, uid)?
                    .is_some_and(|body| !super::is_silent(&body)),
                _ => false,
            })
        })?;
    } else {
        profile_active(pipe, owner, generation)?;
        valid = valid && !routine;
    }
    let notice = if kind == "reply" {
        Notice::Reply { run_id: reference, text: String::new(), session_id: session }
    } else {
        Notice::Message { outbox_id: reference, text: String::new(), session_id: session, urgent: false }
    };
    let push = &pipe.outbox.as_ref().context("missing outbox")?.push;
    let _threads = threads::upgrade(&push.threads).context("presence unavailable")?;
    let mut event = notice.event(name, &push.context(name)).context("missing notification")?;
    event.wait = false;
    event.message = Some(message);
    event.from = Some(if key.starts_with("handback:") { BoiteFrom::Task } else { BoiteFrom::Routine });
    let pointer = Pointer { n: id, thread: Some(thread), ..Default::default() };
    if let Some(original) = live {
        valid = valid && original.agent == event.agent && original.kind == event.kind
            && original.message == event.message && original.ref_id == event.ref_id && original.session == event.session;
        event = original;
    }
    let dedupe: Option<String> = row.get(8)?;
    let prepared = push.prepare_notice(&event, &pointer);
    let status = if valid && dedupe.as_deref() == Some(prepared.row(&event, &pointer).dedupe) {
        prepared.settled.unwrap_or("lab:attempted")
    } else {
        "skipped:invalid"
    };
    let read = (status == "skipped:on_screen").then(|| iso(utcnow()));
    ensure!(tx.execute(
        "UPDATE notifications SET push=?,read_at=COALESCE(read_at,?)
         WHERE id=? AND agent=? AND push='lab:ready'",
        params![status,read,pointer.n,name],
    )? == 1, "alert reservation refused");
    if status != "lab:attempted" {
        return Ok(None);
    }
    tx.execute("UPDATE lab_migration SET dirty=1 WHERE singleton=1 AND dirty=0", [])?;
    ensure!(tx.query_row("SELECT dirty FROM lab_migration WHERE singleton=1", [], |r| r.get::<_, bool>(0))?,
        "alert reservation requires a write barrier");
    Ok(Some((event, pointer, generation)))
}

async fn alert(p: &Pipeline, agent: &AgentConfig, id: &str, live: Option<Event>) -> Result<()> {
    let outbox = p.outbox.as_ref().context("missing outbox")?;
    let (pipe, owner, id) = (p.clone(), agent.clone(), id.to_owned());
    let preview = live.is_some();
    let claim = outbox.store.lab_transaction(move |tx| claim_alert(tx, &pipe, &owner, id, live)).await?;
    let Some((event, pointer, generation)) = claim else { return Ok(()) };
    // From here on even a crash before the socket write is ambiguous. Never
    // release this reservation on timeout, partial fanout or lost acknowledgement.
    let outcome = match outbox.push.transmit(&event, &pointer, preview).await {
        None => "skipped:no_device".to_owned(),
        Some(0) => return Ok(()),
        Some(sent) => format!("sent:{sent}"),
    };
    outbox.store.lab_transaction(move |tx| {
        active(tx, generation)?;
        ensure!(tx.execute(
            "UPDATE notifications SET push=? WHERE id=? AND agent=? AND push='lab:attempted'",
            params![outcome,pointer.n,event.agent],
        )? == 1, "alert acknowledgement refused");
        Ok(())
    }).await
}

pub(crate) async fn eligible(p: &Pipeline, agent: &AgentConfig, session: &str) -> Result<bool> {
    if !lab::enabled() || p.outbox.is_none() || !p.hermes.is_rust_agent(agent) {
        return Ok(false);
    }
    ensure!(p.config.get().agent(Some(&agent.name)) == Some(agent), "unknown delivery owner");
    if !private(p, agent)? {
        return Ok(false);
    }
    let threads = p.threads().context("missing conversations")?;
    if session.is_empty() {
        return Ok(true);
    }
    let Some(thread) = threads.resolve(agent, session).await? else {
        let foreign = store(p)?.run(
            "SELECT 1 FROM thread_segments WHERE session_id=? AND agent<>? LIMIT 1",
            vec![rusqlite::types::Value::Text(session.into()), rusqlite::types::Value::Text(agent.name.clone())],
        ).await?;
        ensure!(foreign.is_empty(), "session belongs to a different agent");
        return Ok(true);
    };
    ensure!(thread.agent == agent.name, "wrong delivery owner");
    Ok(!thread.hidden && thread.kind == "main")
}

// Shared only by one automatic launch and its waiter. This acknowledgement
// is never reconstructed from a visible file after a failed directory sync.
#[derive(Clone)]
pub(crate) struct ClockStart {
    via: routines::Via,
    generation: i64,
    confirmed: std::sync::Arc<std::sync::OnceLock<(f64, Option<f64>)>>,
    pub(crate) dispatch_uncertain: std::sync::Arc<std::sync::atomic::AtomicBool>,
    #[cfg(test)]
    pub(crate) fail_folder_sync: bool,
}

impl ClockStart {
    pub(crate) fn new(via: routines::Via, generation: i64) -> Self {
        Self {
            via, generation, confirmed: Default::default(), dispatch_uncertain: Default::default(),
            #[cfg(test)]
            fail_folder_sync: false,
        }
    }

    pub(crate) fn confirmed(&self) -> Option<(f64, Option<f64>)> {
        self.confirmed.get().copied()
    }

    pub(super) async fn commit(
        &self, p: &Pipeline, agent: &AgentConfig, r: &Routine, attempt: Option<RoutineAttempt>,
    ) -> Result<()> {
        let (pipe, owner, r) = (p.clone(), agent.clone(), r.clone());
        let (generation, via) = (self.generation, self.via);
        #[cfg(test)]
        let fault = self.fail_folder_sync;
        if attempt.is_none() && p.hermes.is_rust_agent(agent) {
            // Compatibility profiles use the automation admission rules,
            // including profiles ineligible for private report delivery.
            let threads = p.threads().context("missing conversations")?;
            ensure!(lab::writable_threads(&threads, agent).await.ok() == Some(generation), "inactive profile");
        }
        let times = store(p)?.lab_transaction(move |tx| {
            active(tx, generation)?;
            ensure!(tx.query_row("SELECT dirty=1 FROM lab_migration WHERE singleton=1", [], |row| row.get::<_, bool>(0))?,
                "missing automation admission");
            let cfg = pipe.config.get();
            ensure!(lab::enabled() && cfg.agent(Some(&r.agent)) == Some(&owner) && !pipe.credit_used(),
                "routine no longer admitted");
            if let Some(a) = &attempt {
                ensure!(a.generation == generation && a.matches(&r) && a.run.starts_with(ROUTINE_RUN),
                    "wrong routine attempt");
                with_active_profile(&pipe, &owner, generation, |db| {
                    ensure!(StateDb::routine_unfinished(db, &owner.name, &a.session, &a.run)?,
                        "missing or ambiguous routine input");
                    Ok(())
                })?;
            }
            ensure!(tx.query_row(
                "SELECT count(*)=1 FROM threads t JOIN thread_segments s ON s.agent=t.agent AND s.thread_id=t.id
                 WHERE t.agent=?1 AND s.session_id=?2 AND t.hidden=1 AND t.kind='routine'
                   AND json_extract(t.origin,'$.kind')='routine' AND json_extract(t.origin,'$.routine')=?3
                   AND (?4 IS NULL OR t.id=?4)",
                params![owner.name, r.last_session, r.id, attempt.as_ref().map(|a| a.thread.as_str())],
                |row| row.get::<_, bool>(0),
            )?, "routine thread changed");
            // The registry fault is thread-local. Arm it inside the blocking
            // worker, immediately around the actual clock write.
            #[cfg(test)]
            if fault {
                crate::profile_files::FAIL_FOLDER_SYNC.set(true);
            }
            let saved = routines::claim_clock(&cfg, &r, via, attempt);
            #[cfg(test)]
            if fault {
                assert!(!crate::profile_files::FAIL_FOLDER_SYNC.replace(false));
            }
            saved?.context("routine changed before launch")
        }).await?;
        self.confirmed.set(times).map_err(|_| anyhow::anyhow!("duplicate clock start"))
    }
}

// Only the private launcher can supply a report destination. Muted turns
// and explicit silence without files never acquire a delivery reservation.
pub(crate) struct RoutineReport {
    pub(super) pipeline: Pipeline,
    pub(super) agent: AgentConfig,
    pub(super) routine: crate::routines::Routine,
    pub(super) generation: i64,
    pub(super) thread: String,
    pub(super) clock: Option<ClockStart>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct RoutineAttempt {
    pub(crate) run: String,
    session: String,
    thread: String,
    generation: i64,
    scope: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    binding: Option<String>,
}

// Retain the launch-time authorization checks without copying the prompt.
// Only the run nonce and session identify the native input.
fn fingerprint(parts: Value) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(parts.to_string()))
}

fn scope(r: &Routine, prompt: &str, muted: bool) -> String {
    fingerprint(json!([r.id, r.agent, r.origin, prompt, muted]))
}

impl RoutineAttempt {
    fn same_source(&self, r: &Routine) -> bool {
        self.session == r.last_session && r.enabled && !r.awaits_start
            && r.by.is_none() && r.asker.is_none() && r.say.is_none()
    }

    fn binding(&self, r: &Routine, muted: bool) -> String {
        fingerprint(json!([r.id, r.agent, r.origin, self.session, self.thread,
            self.generation, self.run, self.scope, muted]))
    }

    // A real failure can already have paused the routine by the time the
    // launcher saves its status. It must still own the exact recorded launch.
    pub(crate) fn owns_completion(&self, r: &Routine, run: &str, generation: i64) -> bool {
        self.run == run && self.generation == generation && self.session == r.last_session && self.same_scope(r)
    }

    fn same_scope(&self, r: &Routine) -> bool {
        self.scope == scope(r, &r.prompt, r.muted)
            && self.binding.as_ref().is_none_or(|b| *b == self.binding(r, r.muted))
    }

    fn matches(&self, r: &Routine) -> bool {
        self.same_source(r) && self.same_scope(r)
    }

    // Only the prompt and mute switch may differ. Never infer an edit from
    // an opaque hash mismatch. Older books have just the full scope hash.
    fn launch_muted(&self, r: &Routine, input: &str) -> Result<bool> {
        if let Some(binding) = &self.binding {
            return [false, true].into_iter().find(|&m| *binding == self.binding(r, m))
                .context("routine launch identity changed");
        }
        // Legacy input was stamped before the routine note. Candidates are
        // checked against the complete original digest, never used as IDs.
        let note = input.rsplit_once("\n\n<!--bip:routine\n").map(|(head, _)| head);
        let unstamped = note.and_then(|head| head.split_once('\n')).map(|(_, body)| body);
        [Some(r.prompt.as_str()), note, unstamped].into_iter().flatten().find_map(|prompt| {
            [false, true].into_iter().find(|&m| self.scope == scope(r, prompt, m))
        }).context("unconfirmed legacy routine scope")
    }
}

impl RoutineReport {
    pub(crate) fn muted(&self) -> bool {
        self.routine.muted
    }

    pub(crate) async fn started(&self, session: &str, run: &str) -> Result<()> {
        let r = &self.routine;
        let mut attempt = RoutineAttempt {
            run: run.into(), session: session.into(), thread: self.thread.clone(),
            generation: self.generation, scope: scope(r, &r.prompt, r.muted), binding: None,
        };
        attempt.binding = Some(attempt.binding(r, r.muted));
        if let Some(clock) = &self.clock {
            return clock.commit(&self.pipeline, &self.agent, r, Some(attempt)).await;
        }
        ensure!(routines::try_change(&self.pipeline.config.get(), |book| {
            let Some(current) = book.routines.iter_mut().find(|x| x.id == r.id) else { return false };
            if book.attempts.contains_key(&r.id) || !attempt.matches(current) {
                return false;
            }
            current.last_status.clear();
            book.attempts.insert(r.id.clone(), attempt);
            true
        })?, "routine changed before launch");
        Ok(())
    }

    pub(crate) async fn reserve(&self, source: &str, run: &str, files: Vec<String>, silent: bool) -> Result<()> {
        let (p, agent, r) = (&self.pipeline, &self.agent, &self.routine);
        ensure!(!r.muted && run.starts_with(ROUTINE_RUN), "invalid report");
        ensure!(lab::automation::after_pause(store(p)?).await, "inactive account");
        ensure!(check_routine(p, agent, r, source, self.generation).await? == self.thread, "routine thread changed");
        let d = self.delivery(run, files, silent).await?;
        stage(p, &d, Some(source), true, Some(self.generation)).await?;
        // The loop brake records its decision before scheduling Stop.
        ensure!(p.hub.as_ref().and_then(|h| h.brake_said(&agent.name, run)).is_none(), "routine stopped");
        Ok(())
    }

    async fn delivery(&self, run: &str, files: Vec<String>, silent: bool) -> Result<Delivery> {
        let (p, agent, r) = (&self.pipeline, &self.agent, &self.routine);
        let home = if !r.origin.is_empty() && p.hermes.session(agent, &r.origin).await.is_ok() {
            r.origin.clone()
        } else {
            let tip = p.tip(agent, "main").await;
            if tip == "main" { String::new() } else { tip }
        };
        ensure!(eligible(p, agent, &home).await?, "report no longer authorized");
        Ok(Delivery {
            agent: agent.clone(), session: home, key: format!("routine:{}:{run}", r.id),
            title: r.name.clone(), text: String::new(), files, as_written: false,
            seen: false, run_id: Some(run.to_owned()), notify: !silent,
        })
    }
}

// The runtime alone can attest a failed write. A restart can only finish
// accounting for a failure already sealed on this exact receipt.
async fn seal_failed_write(
    p: &Pipeline, agent: &AgentConfig, key: &str, a: &RoutineAttempt, live_failure: bool, routine: &Routine,
) -> Result<bool> {
    let (pipe, owner, key, a) = (p.clone(), agent.clone(), key.to_owned(), a.clone());
    let routine = routine.clone();
    store(p)?.lab_transaction(move |tx| {
        let row: Option<(String, Option<String>, String)> = tx.query_row(
            "SELECT d.thread_id,d.session_id,d.pending FROM lab_deliveries d
             JOIN threads t ON t.id=d.source_thread AND t.agent=d.agent
             JOIN thread_segments s ON s.agent=t.agent AND s.thread_id=t.id AND s.session_id=d.source_session
             WHERE d.agent=?1 AND d.work_key=?2 AND d.generation=?3 AND d.run_id=?4 AND d.source_session=?5
               AND d.source_thread=?6 AND d.phase='writing' AND d.reply_id IS NULL AND t.hidden=1 AND t.kind='routine'
               AND json_extract(t.origin,'$.kind')='routine'
               AND d.work_key='routine:'||json_extract(t.origin,'$.routine')||':'||d.run_id",
            params![owner.name,key,a.generation,a.run,a.session,a.thread],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        ).optional()?;
        let Some((thread, session, raw)) = row else {
            ensure!(!live_failure, "missing or changed failed reservation");
            return Ok(false);
        };
        let data: Payload = serde_json::from_str(&raw)?;
        ensure!(data.withheld.is_none() || !live_failure, "conflicting hold");
        if !live_failure && data.reply_storage_failed.is_none() {
            return Ok(false);
        }
        ensure!(!data.as_written && !data.seen && data.text.is_empty() && (data.notify || !data.files.is_empty()),
            "invalid failed reservation");
        active(tx, a.generation)?;
        target(tx, &owner.name, &thread, session.as_deref())?;
        ensure!(private(&pipe, &owner)?
            && pipe.hub.as_ref().and_then(|h| h.brake_said(&owner.name, &a.run)).is_none(), "routine scope changed");
        let root = delivery_root(&pipe.config.get(), &owner)?;
        let db = StateDb::sync_recovered(&root)?;
        check_generation(&db, a.generation)?;
        ensure!(StateDb::routine_unfinished(&db, &owner.name, &a.session, &a.run)?,
            "missing input or conflicting routine result");
        ensure!(!tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM lab_deliveries
             WHERE agent=?1 AND work_key IN (?2||':ended',?2||':interrupted'))",
            params![owner.name,key], |r| r.get::<_, bool>(0),
        )?, "competing routine receipt");
        if !a.matches(&routine) {
            let input = StateDb::routine_input_on(&db, &owner.name, &a.session, &a.run, None)?;
            ensure!(!a.launch_muted(&routine, &input)?, "muted routine cannot reserve");
        }
        if let Some(proof) = &data.reply_storage_failed {
            ensure!(proof == &a, "failed reservation mismatch");
        } else {
            ensure!(tx.execute(
                "UPDATE lab_deliveries SET pending=json_insert(pending,'$.reply_storage_failed',json(?1))
                 WHERE agent=?2 AND work_key=?3 AND phase='writing' AND json_type(pending,'$.reply_storage_failed') IS NULL
                 AND generation=?4 AND run_id=?5 AND source_session=?6 AND source_thread=?7 AND pending=?8 AND reply_id IS NULL",
                params![serde_json::to_string(&a)?,owner.name,key,a.generation,a.run,a.session,a.thread,raw],
            )? == 1, "failed reservation not sealed");
        }
        Ok(true)
    }).await
}

// A hold must commit before releasing the clock in routines.json. If the
// process dies between those writes, even restoring the original settings
// cannot make the reservation publishable or lose the launch it belongs to.
async fn withhold_changed(
    p: &Pipeline, agent: &AgentConfig, r: &Routine, a: &RoutineAttempt, sealed: bool,
) -> Result<&'static str> {
    let (pipe, owner, r, a) = (p.clone(), agent.clone(), r.clone(), a.clone());
    store(p)?.lab_transaction(move |tx| {
        let name = &owner.name;
        active(tx, a.generation)?;
        let cfg = pipe.config.get();
        let book = routines::existing(&cfg)?;
        ensure!(book.attempts.get(&r.id) == Some(&a)
            && book.routines.iter().filter(|x| x.id == r.id).eq([&r])
            && private(&pipe, &owner)?
            && pipe.hub.as_ref().and_then(|h| h.brake_said(name, &a.run)).is_none(),
            "routine authority changed");
        ensure!(tx.query_row(
            "SELECT count(*)=1 AND count(CASE WHEN t.id=?1 AND t.agent=?2 AND t.hidden=1 AND t.kind='routine'
               AND json_extract(t.origin,'$.kind')='routine' AND json_extract(t.origin,'$.routine')=?3
               THEN 1 END)=1 FROM thread_segments s LEFT JOIN threads t ON t.id=s.thread_id AND t.agent=s.agent
             WHERE s.session_id=?4",
            params![a.thread,name,r.id,a.session], |row| row.get::<_, bool>(0),
        )?, "ambiguous routine source");
        let root = delivery_root(&cfg, &owner)?;
        let db = StateDb::sync_recovered(&root)?;
        check_generation(&db, a.generation)?;
        let result = StateDb::routine_result_on(&db, name, &a.session, &a.run)?;
        let input = StateDb::routine_input_on(&db, name, &a.session, &a.run, result.as_ref())?;
        let muted = a.launch_muted(&r, &input)?;
        if let Ok(run) = pipe.hermes.rust_runtime().context("missing native runtime")?.get_run(&a.run) {
            ensure!((run["status"] == "completed") == result.is_some(), "runtime and profile disagree");
        }
        ensure!(private(&pipe, &owner)? && delivery_root(&pipe.config.get(), &owner)? == root,
            "routine authority changed");

        let key = format!("routine:{}:{}", r.id, a.run);
        let ended = format!("{key}:ended");
        let interrupted = format!("{key}:interrupted");
        let mut stmt = tx.prepare(
            "SELECT work_key,phase,pending,thread_id,session_id,
                    agent=?1 AND generation=?2 AND source_session=?3 AND source_thread=?4 AND reply_id IS NULL
                    AND (CASE WHEN work_key=?6 THEN run_id IS NULL ELSE run_id=?8 END)
             FROM lab_deliveries WHERE work_key IN (?5,?6,?7)
                OR run_id=?8 OR (source_session=?3 AND work_key GLOB 'routine:*') LIMIT 2")?;
        let mut rows = stmt.query(params![name,a.generation,a.session,a.thread,key,ended,interrupted,a.run])?;
        let Some(row) = rows.next()? else {
            ensure!(!sealed && !a.matches(&r) && (muted || matches!(result, None | Some(RoutineResult::Silent))),
                "missing routine reservation");
            return Ok(if result.is_none() { "interrupted, changed" } else { "ended, changed" });
        };
        let work: String = row.get(0)?;
        let phase: String = row.get(1)?;
        let pending: Option<String> = row.get(2)?;
        let thread: String = row.get(3)?;
        let session: Option<String> = row.get(4)?;
        let bound: bool = row.get(5)?;
        ensure!(!muted && bound && rows.next()?.is_none() && (work == key || work == ended || work == interrupted),
            "conflicting routine receipt");
        target(tx, name, &thread, session.as_deref())?;
        if sealed {
            ensure!(work == key && phase == "writing" && result.is_none(), "failed receipt changed");
            let data: Payload = serde_json::from_str(pending.as_deref().context("missing seal")?)?;
            ensure!(data.reply_storage_failed.as_ref() == Some(&a) && data.withheld.is_none(), "invalid seal");
            return Ok("ended failed, reply_storage_failed");
        }
        // A writing template without a terminal result remains uncertain.
        ensure!((work == key) == result.is_some(), "unconfirmed routine outcome");
        if phase == "published" {
            // Keep the acquired receipt and any earlier transport decision.
            // Retire only this delivery's still unclaimed alert.
            tx.execute(
                "UPDATE notifications SET push='skipped:invalid' WHERE agent=?1 AND push='lab:ready'
                 AND type='boite' AND id=(SELECT d.notification_id FROM lab_deliveries d
                    JOIN outbox o ON o.agent=d.agent AND o.ntfy_id=d.work_key AND 'o_'||o.id=d.message_id
                    WHERE d.agent=?1 AND d.work_key=?2 AND d.phase='published' AND o.id=notifications.ref_id
                      AND d.message_id=notifications.message_id AND d.thread_id=notifications.thread_id
                      AND d.session_id IS notifications.session_id)",
                params![name,work],
            )?;
            ensure!(!tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM notifications n JOIN lab_deliveries d ON d.notification_id=n.id
                 WHERE d.agent=? AND d.work_key=? AND n.push='lab:ready')",
                params![name,work], |row| row.get::<_, bool>(0),
            )?, "unresolved routine alert");
            return Ok(if work == key { "sent" } else if work == ended { "ended, told" } else { "interrupted, told" });
        }
        let raw = pending.context("missing pending routine")?;
        let data: Payload = serde_json::from_str(&raw)?;
        ensure!(!data.as_written && !data.seen && data.reply_storage_failed.is_none()
            && match result {
                Some(RoutineResult::Reply(words)) => data.notify
                    && if phase == "writing" { data.text.is_empty() } else { data.text == words },
                Some(RoutineResult::Silent) => !data.notify && !data.files.is_empty() && data.text.is_empty(),
                Some(RoutineResult::Files) => data.notify && !data.files.is_empty() && data.text.is_empty(),
                None => phase == "ready" && data.notify && data.files.is_empty() && !data.text.is_empty(),
            }, "invalid routine receipt");
        if data.withheld.is_none() {
            ensure!(!a.matches(&r), "routine scope restored");
            ensure!(tx.execute(
                "UPDATE lab_deliveries SET pending=json_insert(pending,'$.withheld',json(?1))
                 WHERE agent=?2 AND work_key=?3 AND phase=?4 AND pending=?5 AND json_type(pending,'$.withheld') IS NULL",
                params![serde_json::to_string(&a)?,name,work,phase,raw],
            )? == 1, "routine hold refused");
        }
        let held: String = tx.query_row(
            "SELECT pending FROM lab_deliveries WHERE agent=? AND work_key=? AND phase=?
             AND generation=? AND source_session=? AND source_thread=?",
            params![name,work,phase,a.generation,a.session,a.thread], |row| row.get(0),
        )?;
        let mut expected: Value = serde_json::from_str(&raw)?;
        ensure!(expected.is_object(), "invalid routine payload");
        expected["withheld"] = serde_json::to_value(&a)?;
        ensure!(data.withheld.as_ref().is_none_or(|proof| proof == &a)
            && serde_json::from_str::<Value>(&held)? == expected, "wrong withheld attempt");
        Ok(if work == interrupted { "interrupted, changed" } else { "ended, changed" })
    }).await
}

// Called with the same per-routine guard as the clock and manual starts.
// Never infer interruption from a failed lookup, or from 'writing' alone.
pub(crate) async fn recover_routine(p: &Pipeline, agent: &AgentConfig, id: &str) -> Result<()> {
    reconcile_routine(p, agent, id, None).await
}

pub(crate) async fn reconcile_routine(
    p: &Pipeline, agent: &AgentConfig, id: &str, failed: Option<&super::Ran>,
) -> Result<()> {
    let cfg = p.config.get();
    let mut book = routines::existing(&cfg)?;
    let Some(a) = book.attempts.remove(id) else {
        ensure!(failed.is_none(), "missing failed routine attempt");
        return Ok(());
    };
    let r = book.routines.into_iter().find(|r| r.id == id).context("deleted routine")?;
    ensure!(a.same_source(&r) && r.agent == agent.name && a.run.starts_with(ROUTINE_RUN), "routine changed");
    let changed = a.scope != scope(&r, &r.prompt, r.muted);
    ensure!(changed || a.matches(&r), "invalid launch binding");
    let generation = lab::writable(store(p)?).await.map_err(|_| anyhow::anyhow!("inactive account"))?;
    if generation > a.generation {
        // Repair may replace the old thread and its receipts. Never publish,
        // retry or infer a result from them in the new account generation.
        // The person may have muted it or changed its instruction meanwhile (`changed` above): the attempt
        // still belongs to the replaced generation and is released all the same (rv 15/12, L3).
        ensure!(failed.is_none() && a.generation >= 0, "invalid superseded attempt");
        let (pipe, owner) = (p.clone(), agent.clone());
        return store(p)?.lab_transaction(move |tx| {
            active(tx, generation)?;
            profile_active(&pipe, &owner, generation)?;
            ensure!(pipe.config.get().agent(Some(&owner.name)) == Some(&owner), "routine owner changed");
            ensure!(routines::try_change(&cfg, |book| {
                let mut matching = book.routines.iter_mut().filter(|x| x.id == r.id);
                let Some(current) = matching.next() else { return false };
                if matching.next().is_some() || *current != r || book.attempts.get(&r.id) != Some(&a) {
                    return false;
                }
                current.last_status = "interrupted, generation replaced".into();
                current.frame.retry_at = None;
                book.attempts.remove(&r.id);
                true
            })?, "routine changed during recovery");
            Ok(())
        }).await;
    }
    ensure!(generation == a.generation, "inactive account");
    let runtime = p.hermes.rust_runtime().context("missing native runtime")?;
    let live_failure = runtime.reserved_write_failed(&agent.name, &a.session, &a.run);
    if let Some(ran) = failed {
        ensure!(live_failure && ran.run_id == a.run && ran.session == a.session
            && ran.status == "failed" && ran.error == "reply_storage_failed", "unconfirmed failed write");
    }
    if let Ok(run) = runtime.get_run(&a.run) {
        ensure!(run["run_id"] == a.run && run["session_id"] == a.session && run["agent"] == agent.name,
            "routine runtime mismatch");
        ensure!(matches!(run["status"].as_str(), Some("completed" | "failed" | "cancelled" | "interrupted")),
            "routine still running");
    }
    ensure!(check_routine(p, agent, &r, &a.session, a.generation).await? == a.thread, "routine thread changed");
    let key = format!("routine:{id}:{}", a.run);
    let ended = format!("{key}:ended");
    let interrupted = format!("{key}:interrupted");
    // Even an already published key must belong to this launch. Never
    // replace a pending report (including a quiet file) with a notice.
    let rows = store(p)?.run(
        "SELECT work_key,run_id,source_session,source_thread,generation,
                json_type(pending,'$.withheld') IS NOT NULL AS withheld FROM lab_deliveries
         WHERE agent=?1 AND work_key IN (?2,?3,?4)",
        vec![agent.name.clone().into(), key.clone().into(), ended.clone().into(), interrupted.clone().into()],
    ).await?;
    ensure!(rows.len() <= 1, "competing routine receipts");
    let withheld = rows.first().is_some_and(|row| row["withheld"] == 1);
    let sealed = if live_failure || rows.first().is_some_and(|row| row["work_key"] == key) {
        seal_failed_write(p, agent, &key, &a, live_failure, &r).await?
    } else {
        false
    };
    let status = if changed || withheld {
        withhold_changed(p, agent, &r, &a, sealed).await?
    } else if sealed {
        "ended failed, reply_storage_failed"
    } else if let Some(row) = rows.first() {
        let work = row["work_key"].as_str().context("missing work key")?;
        let same_run = if work == ended { row["run_id"].is_null() } else { row["run_id"] == a.run };
        ensure!(same_run && row["generation"] == a.generation && row["source_session"] == a.session
            && row["source_thread"] == a.thread, "routine receipt mismatch");
        publish(p, agent, work, true).await?;
        if work == key { "sent" } else if work == ended { "ended, told" } else { "interrupted, told" }
    } else if r.frame.retry_at.is_some() {
        // Only failed_as can have scheduled a proven safe retry after the
        // claim cleared the previous one. Preserve that decision.
        "ended failed, retry"
    } else {
        let root = delivery_root(&cfg, agent)?;
        let (owner, session, run, generation) = (agent.name.clone(), a.session.clone(), a.run.clone(), a.generation);
        let result = tokio::task::spawn_blocking(move || -> Result<_> {
            let db = StateDb::sync_recovered(&root)?;
            check_generation(&db, generation)?;
            let result = StateDb::routine_result_on(&db, &owner, &session, &run)?;
            ensure!(result.is_some() || StateDb::routine_unfinished(&db, &owner, &session, &run)?,
                "missing or ambiguous routine input");
            Ok(result)
        }).await??;
        match result {
            Some(_) if r.muted => "muted",
            Some(RoutineResult::Silent) => "silent",
            Some(_) => anyhow::bail!("missing report reservation"),
            None if r.muted => "interrupted, muted",
            None => {
                let report = RoutineReport {
                    pipeline: p.clone(), agent: agent.clone(), routine: r.clone(),
                    generation, thread: a.thread.clone(), clock: None,
                };
                let mut d = report.delivery(&a.run, Vec::new(), false).await?;
                d.key = interrupted;
                d.text = match crate::handback::language_of(&cfg, agent).as_str() {
                    "fr" => "La routine a été interrompue. Pour éviter de répéter une action, je ne l’ai pas relancée.",
                    "es" => "La rutina se interrumpió. Para evitar repetir una acción, no la volví a ejecutar.",
                    "de" => "Die Routine wurde unterbrochen. Um keine Aktion zu wiederholen, habe ich sie nicht erneut gestartet.",
                    "nl" => "De routine is onderbroken. Ik heb die niet opnieuw gestart om te voorkomen dat ik een actie herhaal.",
                    _ => "The routine was interrupted. I didn’t restart it to avoid repeating an action.",
                }.into();
                stage(p, &d, Some(&a.session), false, Some(generation)).await?;
                publish(p, agent, &d.key, true).await?;
                "interrupted, told"
            }
        }
    };
    ensure!(check_routine(p, agent, &r, &a.session, a.generation).await? == a.thread, "routine thread changed");
    let mut replaced = None;
    let mut paused = false;
    ensure!(routines::try_change(&cfg, |book| {
        if book.attempts.get(id) != Some(&a) {
            return false;
        }
        let mut matching = book.routines.iter_mut().filter(|x| x.id == id);
        let Some(current) = matching.next() else { return false };
        if matching.next().is_some() || *current != r {
            return false;
        }
        if sealed {
            replaced = routines::count_storage_failure(current);
            paused = r.enabled && !current.enabled;
        }
        current.last_status = status.into();
        book.attempts.remove(id);
        true
    })?, "routine changed during recovery");
    if let Some(old) = replaced {
        crate::task_frame::withdraw(&cfg, &old);
    }
    if paused {
        // The failed delivery must stay sealed. Use the activity log only.
        crate::approval_level::record(&cfg, crate::approval_level::Line {
            agent: r.agent.clone(),
            kind: "routine_change".into(),
            summary: routines::paused_line(&cfg, agent, &r),
            session_id: (!r.origin.is_empty()).then(|| r.origin.clone()),
            ..Default::default()
        });
    }
    Ok(())
}

pub(crate) async fn finish_report(
    p: &Pipeline, agent: &AgentConfig, r: &crate::routines::Routine, ran: &super::Ran, generation: i64,
) -> Result<&'static str> {
    ensure!(lab::enabled() && ran.run_id.starts_with(ROUTINE_RUN)
        && matches!(ran.status.as_str(), "completed" | "gone") && ran.error.is_empty()
        && ran.stopped.is_none() && private(p, agent)?, "routine not completed");
    let key = format!("routine:{}:{}", r.id, ran.run_id);
    let reserved = if r.muted {
        false
    } else {
        match exists(p, &agent.name, &key).await {
            Ok(found) => found,
            Err(err) => {
                tracing::warn!(routine=%r.id, error=%err, "routine reservation unreadable");
                return Ok("not delivered");
            }
        }
    };
    if !reserved {
        check_routine(p, agent, r, &ran.session, generation).await?;
        let result = routine_result(p, agent, ran).await?;
        ensure!(r.muted || result == RoutineResult::Silent, "missing routine reservation");
        return Ok(if r.muted { "muted" } else { "silent" });
    }
    // A read failure after reservation must not create a competing failure
    // notice. Recovery will use the same key and recheck both databases.
    if lab::writable(store(p)?).await.ok() != Some(generation) {
        return Ok("not delivered");
    }
    if let Err(err) = publish(p, agent, &key, false).await {
        tracing::warn!(routine=%r.id, error=%err, "routine report pending");
        return Ok("not delivered");
    }
    Ok("sent")
}

pub(super) async fn deliver(p: &Pipeline, d: &Delivery, source: Option<&str>) -> Result<Option<bool>> {
    if !lab::enabled() || p.outbox.is_none() || !p.hermes.is_rust_agent(&d.agent) {
        return Ok(None);
    }
    let task = d.key.strip_prefix("handback:").is_some_and(|id| {
        !id.is_empty() && !["after-call:", "back-", "card-", "handover-", "offer-", "subtask:"]
            .iter().any(|prefix| id.starts_with(*prefix))
    });
    if !(task || d.key.starts_with("routine:") || d.key.starts_with("trigger:")) {
        return Ok(None);
    }
    let known = exists(p, &d.agent.name, &d.key).await?;
    if known && published(p, &d.agent.name, &d.key).await? {
        return Ok(Some(true));
    }
    let mut visible = d.clone();
    if d.key.starts_with("routine:") || d.key.starts_with("trigger:") {
        if let Some(t) = p.threads().context("missing conversations")?.thread_of(&d.agent, &d.session).await {
            if t.hidden && t.kind == "routine" {
                visible.session.clear();
                visible.as_written = false;
            }
        }
    }
    if !known && !eligible(p, &d.agent, &visible.session).await? {
        return Ok(None);
    }
    ensure!(private(p, &d.agent)?, "delivery scope changed");
    if d.key.starts_with("trigger:") {
        if let Some(run) = &d.run_id {
            for path in crate::made_files::MADE.in_run(&d.agent.name, run) {
                if !visible.files.contains(&path) {
                    visible.files.push(path);
                }
            }
        }
    }
    if !d.session.is_empty() {
        let threads = p.threads().context("missing conversations")?;
        if threads.resolve(&d.agent, &d.session).await?.is_none() {
            // A missing session can never authorize a cross-agent link.
            visible.session.clear();
            visible.as_written = false;
        }
    }
    let replay = stage(p, &visible, source, false, None).await?;
    publish(p, &d.agent, &d.key, replay).await?;
    Ok(Some(true))
}

pub(crate) async fn exists(p: &Pipeline, agent: &str, key: &str) -> Result<bool> {
    let (agent, key) = (agent.to_owned(), key.to_owned());
    store(p)?.lab_transaction(move |tx| {
        Ok(tx.query_row("SELECT EXISTS(SELECT 1 FROM lab_deliveries WHERE agent=? AND work_key=?)",
            params![agent,key], |r| r.get(0))?)
    }).await
}

pub(crate) async fn published(p: &Pipeline, agent: &str, key: &str) -> Result<bool> {
    let (agent, key) = (agent.to_owned(), key.to_owned());
    store(p)?.lab_transaction(move |tx| {
        Ok(tx.query_row("SELECT phase='published' FROM lab_deliveries WHERE agent=? AND work_key=?",
            params![agent,key], |r| r.get(0))?)
    }).await
}

pub(crate) async fn replay(p: &Pipeline, agent: &AgentConfig, key: &str) -> Result<bool> {
    if !exists(p, &agent.name, key).await? {
        return Ok(false);
    }
    publish(p, agent, key, true).await?;
    Ok(true)
}

// Called at startup, and again for ready results whose journal was offline.
// The per-work gate prevents startup from treating a live writer as a crash.
pub(crate) async fn resume(p: &Pipeline, agent: &AgentConfig) -> Result<()> {
    if !lab::enabled() || p.outbox.is_none() || !p.hermes.is_rust_agent(agent) {
        return Ok(());
    }
    let alerts = store(p)?.run(
        "SELECT n.id FROM notifications n JOIN lab_deliveries d ON d.notification_id=n.id AND d.agent=n.agent
         JOIN lab_migration m ON m.singleton=1 AND m.phase='active' AND m.generation=d.generation
         WHERE n.agent=? AND n.push='lab:ready' AND d.phase='published'",
        vec![rusqlite::types::Value::Text(agent.name.clone())],
    ).await?;
    for row in alerts {
        let id = row["id"].as_str().context("invalid notification id")?;
        if let Err(err) = alert(p, agent, id, None).await {
            tracing::warn!(agent=%agent.name,error=%err,"delivery alert interrupted");
        }
    }
    // Keep an unavailable sharing registry local to delivery. The watcher
    // can still poll unrelated sessions and retry these receipts next time.
    match private(p, agent) {
        Ok(true) => {}
        Ok(false) => return Ok(()),
        Err(err) => {
            tracing::warn!(agent=%agent.name,error=%err,"delivery sharing unavailable");
            return Ok(());
        }
    }
    let rows = store(p)?.run(
        "SELECT work_key FROM lab_deliveries WHERE agent=? AND phase<>'published'
         AND CASE WHEN work_key GLOB 'routine:*' AND json_valid(pending)
                  THEN json_type(pending,'$.withheld') IS NULL AND json_type(pending,'$.reply_storage_failed') IS NULL
                  ELSE 1 END",
        vec![rusqlite::types::Value::Text(agent.name.clone())],
    ).await?;
    for row in rows {
        let key = row["work_key"].as_str().context("invalid delivery key")?;
        let gate = format!("delivery/{}/{key}", agent.name);
        let Ok(_guard) = tokio::time::timeout(std::time::Duration::from_millis(10), lab::gate(&gate)).await else {
            continue;
        };
        if let Err(err) = publish(p, agent, key, true).await {
            tracing::warn!(agent=%agent.name,error=%err,"delivery pending");
        }
    }
    Ok(())
}

// The session watcher can discover the native row before handback, or long
// after a files-only fallback. It must not publish that answer a second time.
pub(crate) async fn owns(db: &Store, agent: &str, message: &str) -> Result<bool> {
    use rusqlite::types::Value::Text;
    let rows = db.run(
        "SELECT 1 FROM lab_deliveries WHERE agent=? AND reply_id=?",
        vec![Text(agent.into()), Text(message.into())],
    ).await?;
    Ok(!rows.is_empty())
}
