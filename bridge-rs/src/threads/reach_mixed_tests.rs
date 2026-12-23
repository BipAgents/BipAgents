//! Pages read by parts against the whole conversation's, on histories made to break it: clocks that go back, compactions
//! that write messages again, results that come late or answer several calls of one name, continuations, forks, notes,
//! steers, stopped turns, and everything a page places by its time (reports, answered cards, the vault's and a
//! payment's lines, how long a turn took) or by a message's id (what was sent from a phone, the line said at once).
//! `REACH_SEEDS=<n>` (and `REACH_FROM`): more histories than a test run needs (1,020 of them on 23/12: 26,520 pages).
use super::reach_tests::{place, Place};
use super::timeline::Want;
use super::*;
use rusqlite::{params, Connection};
use std::collections::HashMap;

struct Dice(u64);

impl Dice {
    fn roll(&mut self, n: u64) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 33) % n.max(1)
    }
    fn one_in(&mut self, n: u64) -> bool {
        self.roll(n) == 0
    }
}

struct Row {
    session: usize,
    order: i64,
    role: &'static str,
    uid: String,
    at: f64,
    content: Option<String>,
    calls: Option<Value>,
    answers: Option<String>,
    tool: Option<&'static str>,
    kind: Option<&'static str>,
    reasoning: Option<&'static str>,
    state: (i64, i64, i64),
}

const LINKS: [&str; 4] = ["root", "compression", "moved", "compression"];
const NAMES: [&str; 4] = ["a", "b", "c", "d"];

/// A history being written.
struct Pen {
    seed: u64,
    rows: Vec<Row>,
    session: usize,
    order: i64,
    at: f64,
    n: u64,
}

impl Pen {
    fn row(&mut self, d: &mut Dice, role: &'static str, content: Option<String>) -> usize {
        self.n += 1;
        self.order += 1 + (d.one_in(20) as i64) * 3 - (d.one_in(60) as i64); // gaps, and two rows at one place
        self.at += d.roll(9) as f64;
        let uid = if d.one_in(70) { String::new() } else { format!("s{}u{}", self.seed, self.n) };
        let (session, order, at) = (self.session, self.order, self.at);
        self.rows.push(Row { session, order, role, uid, at, content, calls: None, answers: None, tool: None, kind: None, reasoning: None, state: (1, 0, 0) });
        self.rows.len() - 1
    }
}

/// The rows of a history, and the ids and times of its messages.
fn history(seed: u64, now: f64) -> (usize, Vec<Row>) {
    let mut d = Dice(seed.wrapping_mul(7919) + 13);
    let sessions = 1 + d.roll(4) as usize;
    let turns = 60 + d.roll(260);
    // a third ends now: what was just sent counts
    let at = if seed.is_multiple_of(3) { now - turns as f64 * 900.0 } else { 1_790_000_000.0 };
    let calm = d.one_in(3); // a clock that never goes back
    let weak = d.one_in(4); // a model that names its calls the same at each turn
    // the person's last words (none at all: 0), what follows is one turn for ever
    let silent = if seed % 11 == 5 { d.roll(3) * 5 } else { u64::MAX };
    // one row dated years ahead, or without a time
    let wild = [Some(4.0 * 365.0 * 86_400.0), Some(f64::NEG_INFINITY), None][(seed % 9).min(2) as usize].map(|by| (d.roll(turns), by));
    let mut pen = Pen { seed, rows: Vec::new(), session: 0, order: 0, at, n: 0 };
    let mut late: Vec<(u64, String, String, &'static str)> = Vec::new();
    for turn in 0..turns {
        if pen.session + 1 < sessions && d.one_in(turns / sessions as u64) {
            pen.session += 1;
            pen.order = 0;
            if LINKS[pen.session] == "compression" {
                // a continuation begins with its parent's last rows, written again
                let tail: Vec<usize> = (0..pen.rows.len()).rev().take(d.roll(30) as usize).collect();
                for k in tail.into_iter().rev().filter(|k| pen.rows[*k].session == pen.session - 1).collect::<Vec<_>>() {
                    pen.order += 1;
                    let r = &pen.rows[k];
                    let copy = Row {
                        session: pen.session, order: pen.order, role: r.role, uid: r.uid.clone(), at: r.at, content: r.content.clone(), calls: r.calls.clone(),
                        answers: r.answers.clone(), tool: r.tool, kind: r.kind, reasoning: r.reasoning, state: (1, 0, 0),
                    };
                    pen.rows.push(copy);
                }
            }
        }
        pen.at += match d.roll(12) {
            0 => 86_400.0,
            1 => 0.0,
            2..=4 => 30.0,
            _ => 600.0,
        };
        if !calm && d.one_in(25) {
            pen.at -= [20.0, 700.0, 7_200.0, 90_000.0][d.roll(4) as usize];
        }
        if d.one_in(9) {
            let note = ["une note cachée", "[bipagents:go_on]", "<!--bip:page-change p-->"][d.roll(3) as usize].to_string();
            let k = pen.row(&mut d, "user", Some(note));
            pen.rows[k].kind = d.one_in(2).then_some("hidden");
            continue;
        }
        let ask = match d.roll(14) {
            0 | 1 => format!("Message from 🤖 Vie (@vie): question {turn}"),
            2 => format!("<!--bip:now lundi-->\nquestion {turn}"),
            3 => format!("<!--bip:carried 1-->question {turn}"),
            4 => "ok".to_string(),
            5 => format!("regarde [Pièce jointe : plan.pdf (application/pdf, 12 Ko) → /tmp/plan{turn}.pdf]"),
            _ => format!("question {turn}"),
        };
        let ask = match () {
            _ if turn >= silent => format!("<!--bip:page-change p{turn}-->"),
            _ if d.one_in(30) => "[{\"type\":\"image_url\",\"image_url\":{\"url\":\"data:image/png;base64,AAAA\"}}]".to_string(),
            _ => ask,
        };
        let k = pen.row(&mut d, "user", Some(ask));
        if let Some((_, by)) = wild.filter(|w| w.0 == turn) {
            pen.rows[k].at = (pen.rows[k].at + by).max(0.0);
        }
        let steps = if seed % 5 == 3 && d.one_in(40) { 300 } else { [0, 0, 1, 2, 5, 30][d.roll(6) as usize] };
        for step in 0..steps {
            let count = 1 + d.roll(3);
            let mut calls = Vec::new();
            for c in 0..count {
                let id = if weak { format!("call_{c}") } else { format!("c{turn}_{step}_{c}") };
                let name = ["web_search", "terminal", "todo_list", "message_agent", "vault_login", "pay_with_card", "delegate_task", "tool_call", "mcp__bipagents__notebook_read"][d.roll(9) as usize];
                let long = "x".repeat(if d.one_in(12) { 1800 } else { 5 });
                let answer = match name {
                    "todo_list" => json!({"todos": (0..1 + d.roll(14)).map(|k| json!({"id": k, "status": "completed", "content": long})).collect::<Vec<_>>()}).to_string(),
                    _ if d.one_in(6) => json!({"error": "absent"}).to_string(),
                    _ => format!("trouvé {long}"),
                };
                calls.push(json!({"id": id, "type": "function", "function": {"name": name, "arguments": "{\"to\":\"vie\"}"}}));
                late.push((if d.one_in(10) { d.roll(70) } else { 0 }, id, answer, name));
            }
            let said = d.one_in(3).then(|| "Je regarde.".to_string());
            let k = pen.row(&mut d, "assistant", said);
            pen.rows[k].calls = Some(json!(calls));
            pen.rows[k].reasoning = d.one_in(3).then_some("je pense");
            let due: Vec<_> = late.iter().filter(|l| l.0 == 0).cloned().collect();
            late.retain(|l| l.0 > 0);
            for (_, id, answer, name) in due {
                let k = pen.row(&mut d, "tool", Some(answer));
                (pen.rows[k].answers, pen.rows[k].tool) = (Some(id), Some(name));
            }
            if turn < silent && d.one_in(7) {
                let k = pen.row(&mut d, "user", Some("[OUT-OF-BAND USER MESSAGE — a direct message from the user]\net aussi ceci\n[/OUT-OF-BAND USER MESSAGE]".into()));
                pen.rows[k].kind = d.one_in(2).then_some("steer");
            }
        }
        late.iter_mut().for_each(|l| l.0 -= 1.min(l.0));
        if d.one_in(15) {
            pen.row(&mut d, "user", Some("[bipagents:loop_rescue]\nJ'ai arrêté une boucle.\n\nDétails<!--bip:then Tu peux reprendre.-->".into()));
        }
        let reply = match d.roll(16) {
            0 => "[SILENT]".to_string(),
            1 => "(empty)".to_string(),
            2 => format!("voilà {turn}\nMEDIA:/tmp/f{turn}.pdf"),
            3 => String::new(),
            _ => format!("réponse {turn}"),
        };
        let k = pen.row(&mut d, "assistant", Some(reply));
        pen.rows[k].kind = d.one_in(25).then_some("failed_turn");
        pen.rows[k].reasoning = d.one_in(4).then_some("je conclus");
        if d.one_in(40) {
            // an in-place compaction: a summary, then the last rows written again at new places, some changed since
            let here: Vec<usize> = (0..pen.rows.len()).filter(|k| pen.rows[*k].session == pen.session).collect();
            let keep = here[here.len().saturating_sub(1 + d.roll(24) as usize)..].to_vec();
            // summed up; the last ones sometimes taken back instead (a turn undone: shown nowhere)
            let undone = if d.one_in(4) { here[here.len().saturating_sub(40)] } else { usize::MAX };
            for k in here.iter().filter(|k| pen.rows[**k].state.2 == 0).copied().collect::<Vec<_>>() {
                pen.rows[k].state = (0, (k < undone) as i64, 0);
            }
            pen.order += 1;
            let uid = if d.one_in(2) { pen.rows[here[0]].uid.clone() } else { format!("s{seed}sum{turn}") };
            pen.rows.push(Row { session: pen.session, order: pen.order, role: "user", uid, at: pen.at, content: Some("Résumé".into()), calls: None, answers: None, tool: None, kind: None, reasoning: None, state: (1, 0, 1) });
            for k in keep {
                pen.order += 1;
                let r = &pen.rows[k];
                let content = if d.one_in(6) { r.content.as_ref().map(|c| format!("{c} (corrigé)")) } else { r.content.clone() };
                let copy = Row {
                    session: pen.session, order: pen.order, role: r.role, uid: r.uid.clone(), at: r.at, content, calls: r.calls.clone(), answers: r.answers.clone(),
                    tool: r.tool, kind: r.kind, reasoning: r.reasoning, state: (1, 0, 0),
                };
                pen.rows.push(copy);
            }
        }
    }
    (pen.session + 1, pen.rows)
}

async fn made(seed: u64, now: f64) -> (Place, Vec<Row>) {
    let (sessions, rows) = history(seed, now);
    let links: Vec<(&str, &str)> = NAMES.iter().zip(LINKS).take(sessions).map(|(n, l)| (*n, l)).collect();
    let place = place(&links, |db: &Connection| {
        let mut insert = db
            .prepare(
                "INSERT INTO messages(session_id, role, content, tool_call_id, tool_calls, tool_name, timestamp, active, compacted,
                 _compressed_summary, display_order, message_uid, display_kind, reasoning) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
            )
            .unwrap();
        for r in &rows {
            let uid = Some(&r.uid).filter(|u| !u.is_empty());
            insert
                .execute(params![NAMES[r.session], r.role, r.content, r.answers, r.calls.as_ref().map(Value::to_string), r.tool, r.at,
                                 r.state.0, r.state.1, r.state.2, r.order, uid, r.kind, r.reasoning])
                .unwrap();
        }
    })
    .await;
    let mut d = Dice(seed + 99);
    let threads = threads_of(&place.state);
    let mut kept: Vec<(&str, Vec<Param>)> = Vec::new();
    let folder = std::path::PathBuf::from(place.state.config().data_dir());
    std::fs::create_dir_all(folder.join("approvals")).unwrap();
    let when = |at: f64| text(&iso(chrono::DateTime::from_timestamp_millis((at * 1000.0) as i64).unwrap()));
    let (mut cards, mut fills, mut pays, mut reads, mut carnet) = (String::new(), String::new(), String::new(), String::new(), Vec::new());
    let someone = |d: &mut Dice| &rows[d.roll(rows.len() as u64) as usize];
    for n in 0..12 {
        let near = someone(&mut d).at + d.roll(400) as f64 - 60.0;
        let session = d.one_in(3).then(|| NAMES[d.roll(sessions as u64) as usize]);
        let sql = "INSERT INTO outbox (id, agent, title, text, created_at, session_id) VALUES (?, 'bip', 'Rapport', 'Voilà', ?, ?)";
        kept.push((sql, vec![text(&format!("r{n}")), when(near), session.map_or(Param::Null, text)]));
        let r = someone(&mut d);
        let (session, at) = (NAMES[r.session], r.at + d.roll(40) as f64 - 3.0);
        cards += &format!("{}\n", json!({"at": at, "session_id": session, "run_id": format!("run{n}"), "request_id": "q", "choice": "once", "command": "c"}));
        let r = someone(&mut d);
        fills += &format!("{}\n", json!({"at": r.at + d.roll(5) as f64 - 1.0, "agent": "bip", "session": NAMES[r.session], "item": "i", "host": format!("h{n}.test"), "how": "login"}));
        let r = someone(&mut d);
        pays += &format!("{}\n", json!({"at": r.at + d.roll(5) as f64, "agent": "bip", "session": NAMES[r.session], "text": format!("payé {n}")}));
        let r = someone(&mut d);
        reads += &format!("{}\n", json!({"at": r.at + 1.0, "agent": "bip", "session": NAMES[r.session], "page_id": format!("p{n}"), "how": "read"}));
        let r = someone(&mut d);
        let kind = if d.one_in(2) { "follow" } else { "forget" };
        carnet.push(json!({"at": r.at - d.roll(6) as f64, "agent": "bip", "session": NAMES[r.session], "card": kind, "id": format!("k{n}"), "state": "done"}));
    }
    std::fs::create_dir_all(folder.join("notebook/history")).unwrap();
    std::fs::write(folder.join("notebook/state.json"), json!({"cards": carnet}).to_string()).unwrap();
    for (file, lines) in [("approvals/bip.jsonl", cards), (crate::vault_line::FILE, fills), (crate::pay_line::FILE, pays), ("notebook/history/reads.jsonl", reads)] {
        std::fs::write(folder.join(file), lines).unwrap();
    }
    for n in 0..20 {
        let r = someone(&mut d);
        let sql = "INSERT INTO turn_times (agent, run_id, session_id, started, ended, took) VALUES ('bip', ?, ?, ?, ?, '{\"secs\":9}')";
        let (from, to) = (r.at - d.roll(9) as f64, r.at + d.roll(700) as f64);
        kept.push((sql, vec![text(&format!("t{n:02}")), text(NAMES[r.session]), Param::Real(from), Param::Real(to)]));
    }
    let asked: Vec<&Row> = rows.iter().filter(|r| r.role == "user" && !r.uid.is_empty() && r.state.2 == 0).collect();
    for n in 0..30.min(asked.len() as u64) {
        let r = asked[if n < 10 { asked.len() - 1 - n as usize } else { d.roll(asked.len() as u64) as usize }];
        let (client, sent) = (format!("client-{n:04}"), r.at - d.roll(5) as f64);
        if (now - 2.0 * 86_400.0 - sent).abs() < 3600.0 {
            continue; // it stops showing about now: during the test, maybe
        }
        let sql = "INSERT INTO thread_sends (agent, client_id, thread_id, text, message_id, created_at) VALUES ('bip', ?, ?, ?, ?, ?)";
        // most were matched with their row; some not yet, some never stored
        let known = if d.one_in(6) { Param::Null } else { text(&format!("m_{}", r.uid)) };
        let words = if d.one_in(9) { "jamais arrivé".to_string() } else { r.content.clone().unwrap_or_default() };
        kept.push((sql, vec![text(&client), text(&place.thread.id), text(&words), known, when(sent)]));
        if d.one_in(2) {
            let sql = "INSERT INTO thread_instant (agent, client_id, thread_id, text, by_model, created_at) VALUES ('bip', ?, ?, 'je regarde', ?, ?)";
            kept.push((sql, vec![text(&client), text(&place.thread.id), Param::Integer(1 + d.roll(2) as i64), when(sent + 2.0)]));
        }
    }
    let write = move |db: &rusqlite::Transaction| {
        for (sql, values) in kept {
            db.prepare_cached(sql)?.execute(rusqlite::params_from_iter(values))?;
        }
        Ok(())
    };
    threads.store.lab_transaction(write).await.unwrap();
    (place, rows)
}

fn page(items: Vec<Item>, want: &Want, running: Option<f64>) -> Value {
    let days = timeline::days(&items, chrono_tz::Europe::Paris);
    let (page, open) = conversation_page(items, want, &days, running);
    let mut answer = page.answer(json!({"id": "t"}), 1, Value::Null, true);
    answer["open"] = json!(open);
    answer
}

/// The most rows a page of a hundred items may read, whatever the conversation (the parts of turns are short in tests).
const MOST: usize = 4 * 4 * FIRST_ROWS;

/// Every page and lookup of a history that differs, in words; the pages asked for, and the most rows one read.
async fn differences(seed: u64) -> (Vec<String>, usize, usize) {
    let now = chrono::Utc::now().timestamp() as f64;
    let (whole, _) = made(seed, now).await;
    let (part, rows) = made(seed, now).await;
    let mut d = Dice(seed + 5);
    let family = seed % 5 == 1;
    let keep = |i: &Item| !family || matches!(i.kind(), "message" | "notice" | "call" | "boite");
    let from = threads_of(&whole.state);
    let read = from.read(&whole.agent, &whole.thread, &whole.segments, Projection::OwnerPage(false), Reach::All).await.unwrap();
    let raw = read.items.clone();
    let mut all = raw.clone();
    timeline::keep_only(&mut all, keep);
    let mut wants = vec![
        Want { chosen: true, limit: 50, before_count: 20, ..Default::default() },
        Want { limit: 1 + d.roll(200) as usize, ..Default::default() },
        Want { chosen: true, around: Some("m_inconnu".into()), before_count: 20, ..Default::default() },
    ];
    for k in 0..6 {
        let at = &all[if k == 0 { all.len() - 1 - d.roll(3.min(all.len() as u64)) as usize } else { d.roll(all.len() as u64) as usize }];
        let (seg, order, sub) = at.pos;
        let cursor = if d.one_in(6) { timeline::cursor_of((seg, order + 1, sub)) } else { at.cursor() };
        let chosen = d.one_in(2);
        let (limit, join_id) = (1 + d.roll(90) as usize, d.one_in(2).then(|| at.served_id().to_string()));
        let sized = Want { chosen, limit, join_id, before_count: d.roll(40) as usize, ..Default::default() };
        wants.push(Want { before: Some(cursor.clone()), ..sized.clone() });
        wants.push(Want { after: Some(cursor), ..sized.clone() });
        let after_count = d.one_in(2).then(|| d.roll(60) as usize);
        wants.push(Want { around: Some(at.served_id().to_string()), after_count, ..sized });
    }
    // a row's own id, shown or not (a message taken back, a note)
    for _ in 0..2 {
        let row = &rows[d.roll(rows.len() as u64) as usize];
        wants.push(Want { chosen: true, around: Some(format!("m_{}", row.uid)), before_count: 20, after_count: Some(20), ..Default::default() });
    }
    // a card of the Carnet's, a report, an answered card
    let own: Vec<&Item> = all.iter().filter(|i| matches!(i.kind(), "carnet_card" | "boite" | "approval")).collect();
    for _ in 0..3.min(own.len()) {
        let id = own[d.roll(own.len() as u64) as usize].served_id().to_string();
        wants.push(Want { chosen: true, around: Some(id), before_count: 5, after_count: Some(20), ..Default::default() });
    }
    let threads = threads_of(&part.state);
    let running = (seed.is_multiple_of(2)).then(|| rows.last().unwrap().at - 100.0);
    let (mut out, mut most) = (Vec::new(), 0);
    for want in &wants {
        let got = threads.read_page(&part.agent, &part.thread, &part.segments, Projection::OwnerPage(false), want, None, keep).await.unwrap();
        if want.around.is_none() || want.after_count.is_some() {
            most = most.max(got.rows);
            if got.rows > MOST {
                out.push(format!("seed {seed} {want:?}: {} rows read of {}", got.rows, read.rows));
            }
        }
        let (is, was) = (page(got.items, want, running.filter(|_| got.to_the_end)), page(all.clone(), want, running));
        if is != was {
            let ids = |v: &Value| v["items"].as_array().unwrap().iter().map(|i| i["id"].as_str().unwrap().to_string()).collect::<Vec<_>>();
            let keys: Vec<&String> = was.as_object().unwrap().keys().filter(|k| was[*k] != is[*k]).collect();
            let (a, b) = (ids(&was), ids(&is));
            let first = (0..a.len().max(b.len())).find(|k| was["items"].get(k) != is["items"].get(k));
            let of = |v: &Value| first.and_then(|k| v["items"].get(k)).map(|i| i.to_string().chars().take(400).collect::<String>());
            out.push(format!("seed {seed} {want:?}\n  keys {keys:?} of {} / {} items, first {first:?}\n  whole {:?}\n  part  {:?}", a.len(), b.len(), of(&was), of(&is)));
        }
    }
    // what a relative reads since the share: the messages from then on
    for _ in 0..2 {
        let since = rows[d.roll(rows.len() as u64) as usize].at;
        let keep = |i: &Item| crate::agent_feed::readable(i, since);
        let mut hers = raw.clone();
        timeline::keep_only(&mut hers, keep);
        let want = Want { chosen: true, limit: 50, before_count: 20, ..Default::default() };
        let got = threads.read_page(&part.agent, &part.thread, &part.segments, Projection::Items, &want, Some(since), keep).await.unwrap();
        let (is, was) = (page(got.items, &want, None), page(hers, &want, None));
        if is["items"] != was["items"] || is["more_before"] != was["more_before"] {
            out.push(format!("seed {seed} shared since {since}\n  whole {}\n  part  {}", was["first"], is["first"]));
        }
        most = most.max(got.rows);
    }
    let by_id: HashMap<&str, &Item> = raw.iter().map(|i| (i.id.as_str(), i)).collect();
    for _ in 0..4 {
        let id = &raw[d.roll(raw.len() as u64) as usize].id;
        let found = threads.with_item(&part.agent, &part.thread, &part.segments, Projection::OwnerPage(false), id).await.unwrap();
        let found = found.iter().find(|i| i.id == *id);
        if found != by_id.get(id.as_str()).copied() {
            out.push(format!("seed {seed} item {id}\n  whole {:?}\n  part  {found:?}", by_id.get(id.as_str())));
        }
    }
    for n in 0..4 {
        let client = format!("client-{:04}", d.roll(30));
        let found = threads.after_send(&part.agent, &part.thread, &part.segments, &client).await.unwrap();
        let state = |items: &[Item]| follow::state_of(items, &[], &[], None, false, &client, "t");
        let (is, was) = (state(&found), state(&raw));
        // (a long turn's answer is what its end says)
        if is["state"] != was["state"] || is["reply"]["id"] != was["reply"]["id"] {
            out.push(format!("seed {seed} send {client}\n  whole {}\n  part  {}", state(&raw), state(&found)));
        }
        let asked = rows[d.roll(rows.len() as u64) as usize].at + 1.0;
        let mut waits = vec![json!({"created_at": if asked > 1.0 { asked } else { rows[0].at }})];
        let mut here = waits.clone();
        timeline::place_waiting(&raw, &mut waits);
        let end = Sure { items: threads.end(&part.agent, &part.thread, &part.segments).await.unwrap(), before: true, to_the_end: n % 2 == 0 };
        threads.place_waiting(&part.agent, &part.thread, &part.segments, &end, &mut here).await.unwrap();
        if waits != here {
            out.push(format!("seed {seed} waiting\n  whole {waits:?}\n  part  {here:?}"));
        }
    }
    (out, wants.len(), most)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mixed_histories_read_by_parts_give_the_same_pages() {
    let number = |name: &str, none: u64| std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(none);
    let (from, count) = (number("REACH_FROM", 0), number("REACH_SEEDS", 12));
    let (mut wrong, mut pages, mut most) = (Vec::new(), 0, 0);
    let mut going = tokio::task::JoinSet::new();
    for seed in from..from + count {
        if going.len() >= 8 {
            let (out, n, w) = going.join_next().await.unwrap().unwrap();
            (pages, most) = (pages + n, most.max(w));
            wrong.extend(out);
        }
        going.spawn(async move { differences(seed).await });
    }
    while let Some(done) = going.join_next().await {
        let (out, n, w) = done.unwrap();
        (pages, most) = (pages + n, most.max(w));
        wrong.extend(out);
    }
    println!("{count} histories, {pages} pages, {} differences, {most} rows read at most for a page", wrong.len());
    assert!(wrong.is_empty(), "{}", wrong.iter().take(12).cloned().collect::<Vec<_>>().join("\n"));
}
