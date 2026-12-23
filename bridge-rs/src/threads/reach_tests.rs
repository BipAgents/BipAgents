//! A page read from a part of a conversation is the page the whole conversation gives, and that part does not grow with
//! the conversation (21/12: each refresh read years of it, seconds long, and the bridge kept gigabytes).
use super::timeline::Want;
use super::*;
use crate::agent_runtime::state_db::StateDb;
use crate::app::Services;
use rusqlite::{params, Connection};

pub(super) struct Place {
    pub(super) _root: tempfile::TempDir,
    pub(super) state: AppState,
    pub(super) agent: AgentConfig,
    pub(super) thread: Thread,
    pub(super) segments: Vec<Segment>,
}

/// A place whose agent `bip` has the conversation `write` makes in its store: `sessions`, the thread's segments.
pub(super) async fn place(sessions: &[(&str, &str)], write: impl FnOnce(&Connection)) -> Place {
    let root = tempfile::tempdir().unwrap();
    let mut config = crate::config::Config::with_key("test");
    config.outbox.db_path = root.path().join("bridge.db").display().to_string();
    config.source_path = Some(root.path().join("bridge.toml").display().to_string());
    let home = root.path().join("home");
    config.agents.insert(
        "bip".into(),
        AgentConfig { name: "bip".into(), host_home: Some(home.display().to_string()), ..Default::default() },
    );
    let agent = config.agent(Some("bip")).unwrap().clone();
    let folder = home.join("profiles/bip");
    StateDb::open(&folder).unwrap();
    let db = Connection::open(folder.join("state.db")).unwrap();
    for (id, _) in sessions {
        db.execute("INSERT INTO sessions(id, source, started_at) VALUES(?1, 'api_server', 1)", [id]).unwrap();
    }
    db.execute_batch("BEGIN").unwrap();
    write(&db);
    db.execute_batch("COMMIT").unwrap();
    let state = AppState(Arc::new(Services::new(config).unwrap()));
    let threads = threads_of(&state);
    let thread = threads.create("bip", "main", None, Value::Null, false).await.unwrap();
    for (id, linked) in sessions {
        threads.append("bip", &thread.id, id, linked).await.unwrap();
    }
    let segments = threads.segments(&thread.id).await.unwrap();
    assert!(matches!(threads.source(&agent), Source::Db(_)));
    Place { _root: root, state, agent, thread, segments }
}

const DAY: f64 = 86_400.0;

/// `turns` turns in `session` from `first`: plain ones, with tools and big results, steered, with a hidden note before,
/// from another agent, stopped by the brake; every 9th half absorbed by a compaction that copied its last rows.
fn converse(db: &Connection, session: &str, first: usize, turns: usize) {
    let mut order: i64 = 0;
    let start = 1_790_000_000.0;
    let mut add = |n: usize, k: usize, role: &str, content: Option<String>, call: Option<String>, calls: Option<String>, state: (i64, i64), uid: String| {
        order += 1;
        let at = start + n as f64 * DAY / 7.0 + k as f64 * 10.0;
        db.execute(
            "INSERT INTO messages(session_id, role, content, tool_call_id, tool_calls, tool_name, timestamp, active, compacted, \
             display_order, message_uid) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![session, role, content, call, calls, (role == "tool").then_some("web_extract"), at, state.0, state.1, order, uid],
        )
        .unwrap();
    };
    for n in first..first + turns {
        let uid = |k: usize| format!("u{n}x{k}");
        let archived = if n % 9 == 0 { (0, 1) } else { (1, 0) };
        let said = match n % 11 {
            3 => format!("Message from 🤖 Vie (@vie): question {n}"),
            5 => format!("<!--bip:now lundi-->\nquestion {n}"),
            7 => format!("<!--bip:page-change p{n}-->"),
            _ => format!("question {n}"),
        };
        add(n, 0, "user", Some(said), None, None, archived, uid(0));
        for t in 0..n % 5 {
            let id = format!("c{n}_{t}");
            let calls = json!([{"id": id, "type": "function", "function": {"name": "web_extract", "arguments": "{\"url\":\"x\"}"}}]);
            add(n, 1 + 2 * t, "assistant", (t == 1).then(|| "Je regarde.".into()), None, Some(calls.to_string()), archived, uid(1 + 2 * t));
            add(n, 2 + 2 * t, "tool", Some(format!("résultat {n} ").repeat(if t == 0 { 3000 } else { 3 })), Some(id), None, archived, uid(2 + 2 * t));
        }
        if n % 6 == 2 {
            let words = "[OUT-OF-BAND USER MESSAGE — a direct message from the user]\net aussi ceci\n[/OUT-OF-BAND USER MESSAGE]";
            add(n, 20, "user", Some(words.into()), None, None, archived, uid(20));
        }
        add(n, 21, "assistant", Some(format!("réponse {n}")), None, None, archived, uid(21));
        if n % 9 == 0 {
            // an in-place compaction: the last rows of the turn written again, live
            add(n, 21, "assistant", Some(format!("réponse {n}")), None, None, (1, 0), uid(21));
        }
    }
}

impl Place {
    async fn page(&self, read: Read, want: &Want) -> Value {
        let days = timeline::days(&read.items, chrono_tz::Europe::Paris);
        let (page, open) = conversation_page(read.items, want, &days, None);
        let mut answer = page.answer(json!({"id": self.thread.id}), 1, Value::Null, true);
        answer["open"] = json!(open);
        answer
    }

    /// `want`'s page read by parts, checked against the one cut from the whole conversation.
    async fn same(&self, want: &Want) -> Value {
        let threads = threads_of(&self.state);
        let read = |reach| threads.read(&self.agent, &self.thread, &self.segments, Projection::Items, reach);
        let whole = self.page(read(Reach::All).await.unwrap(), want).await;
        let part = threads
            .read_page(&self.agent, &self.thread, &self.segments, Projection::Items, want, None, |_| true)
            .await
            .unwrap();
        let part = self.page(part, want).await;
        assert!(part == whole, "{want:?}\npart  {part}\nwhole {whole}");
        whole
    }
}

fn chosen() -> Want {
    Want { chosen: true, limit: 50, before_count: 20, ..Default::default() }
}

#[tokio::test]
async fn a_page_read_by_parts_is_the_whole_conversations_page() {
    let place = place(&[("a", "root"), ("b", "moved")], |db| {
        converse(db, "a", 0, 260);
        converse(db, "b", 260, 240);
    })
    .await;
    let threads = threads_of(&place.state);
    for n in [3, 200, 300, 495] {
        let at = chrono::DateTime::from_timestamp((1_790_000_000.0 + n as f64 * DAY / 7.0) as i64 + 500, 0).unwrap();
        let sql = "INSERT INTO outbox (id, agent, title, text, created_at) VALUES (?, 'bip', 'Rapport', 'Voilà', ?)";
        threads.store.run(sql, vec![text(&format!("r{n}")), text(&iso(at))]).await.unwrap();
    }
    let mut page = place.same(&chosen()).await;
    assert_eq!(page["items"].as_array().unwrap().len(), timeline::LATEST_PAGE);
    let mut anchors = Vec::new();
    let mut pages = 0;
    while page["more_before"] == json!(true) {
        let first = page["first"].as_str().unwrap().to_string();
        let items = page["items"].as_array().unwrap();
        anchors.push((first.clone(), items[0]["id"].as_str().unwrap().to_string()));
        page = place.same(&Want { before: Some(first), join_id: items[0]["id"].as_str().map(str::to_string), ..chosen() }).await;
        pages += 1;
    }
    assert!(pages > 15, "{pages} pages back to the start");
    for (cursor, id) in anchors.iter().step_by(2) {
        place.same(&Want { after: Some(cursor.clone()), join_id: Some(id.clone()), ..chosen() }).await;
        place.same(&Want { after: Some(cursor.clone()), chosen: false, ..chosen() }).await;
        place.same(&Want { around: Some(id.clone()), after_count: Some(30), ..chosen() }).await;
        place.same(&Want { around: Some(id.clone()), ..chosen() }).await;
        let found = threads
            .with_item(&place.agent, &place.thread, &place.segments, Projection::Items, id)
            .await
            .unwrap();
        assert!(found.iter().any(|i| i.served_id() == id) && found.len() < 300, "{id}");
    }
}

#[tokio::test]
async fn what_a_page_reads_does_not_grow_with_the_conversation() {
    let mut read = Vec::new();
    for turns in [300, 3000] {
        let place = place(&[("a", "root")], |db| converse(db, "a", 0, turns)).await;
        let threads = threads_of(&place.state);
        let source = threads.source(&place.agent);
        let rows = source.find("bip", &place.segments, Reach::of(&chosen())).await.unwrap();
        let part = &rows.parts[0].1;
        assert!(rows.before && !rows.after);
        let bytes: usize = part.rows.iter().map(|r| r.content.as_str().map_or(0, str::len)).sum();
        read.push((part.rows.len(), bytes));
        assert!(place.same(&chosen()).await["more_before"] == json!(true));
        // the engine's own reads: the next message's place and the rows the model gets, from the indexes
        let db = Connection::open(place._root.path().join("home/profiles/bip/state.db")).unwrap();
        let plan = |sql: &str| -> String {
            let mut statement = db.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
            let lines: Vec<String> = statement.query_map([], |r| r.get(3)).unwrap().collect::<Result<_, _>>().unwrap();
            lines.join(" | ")
        };
        let context = plan(&format!("SELECT content FROM {} WHERE session_id = 'a' AND active = 1 AND compacted = 0 ORDER BY COALESCE(display_order, id), id", StateDb::active_messages(&db)));
        assert!(context.contains("bip_messages_active") && !context.contains("TEMP B-TREE"), "{context}");
        let last = plan("SELECT COALESCE(display_order, id) FROM messages WHERE session_id = 'a' ORDER BY COALESCE(display_order, id) DESC LIMIT 1");
        assert!(last.contains("bip_messages_order"), "{last}");
    }
    let ((few, small), (many, big)) = (read[0], read[1]);
    assert!(many <= few + 20 && many < 500, "{few} rows then {many}");
    assert!(big < small * 2, "{small} bytes then {big}");
}

/// One turn that never ends, a clock set back, a row dated years ahead, one without a time: a page there reads no more in a
/// conversation ten times longer.
#[tokio::test]
async fn nor_does_it_in_a_conversation_made_to_break_it() {
    let endless = "CASE WHEN k = 1 THEN 'user' ELSE 'assistant' END";
    let turns = "CASE WHEN k % 2 = 1 THEN 'user' ELSE 'assistant' END";
    let steady = "1790000000 + k * 60";
    let cases = [
        ("one endless turn", endless, steady),
        ("its clock back a day at the middle", turns, "1790000000 + k * 60 - (k > n / 2) * 86400"),
        ("a row years ahead", turns, "1790000000 + k * 60 + (k = 9) * 150000000"),
        ("a row without a time, late", turns, "(k <> n - 9) * (1790000000 + k * 60)"),
    ];
    for (what, role, at) in cases {
        let mut read = Vec::new();
        for n in [2_000, 20_000] {
            let place = place(&[("a", "root")], |db| {
                db.execute_batch(&format!(
                    "WITH RECURSIVE seq(k, n) AS (SELECT 1, {n} UNION ALL SELECT k + 1, n FROM seq WHERE k < n)
                     INSERT INTO messages(session_id, role, content, timestamp, message_uid, display_order)
                     SELECT 'a', {role}, 'ligne ' || k, {at}, 'n' || k, k FROM seq"
                ))
                .unwrap();
            })
            .await;
            let threads = threads_of(&place.state);
            let sql = "INSERT INTO outbox (id, agent, title, text, created_at) VALUES ('r', 'bip', 'Rapport', 'Voilà', ?)";
            let near_the_end = chrono::DateTime::from_timestamp(1_790_000_000 + (n - 20) * 60, 0).unwrap();
            threads.store.run(sql, vec![text(&iso(near_the_end))]).await.unwrap();
            let position = place.segments[0].position;
            let wants = [
                chosen(),
                Want { before: Some(format!("{position}.{}.0", n / 3 * 2 + 1)), ..chosen() },
                Want { after: Some(format!("{position}.2.0")), limit: 20, ..Default::default() },
                Want { after: Some(format!("{position}.{}.0", n - 5)), ..chosen() },
                Want { around: Some(format!("m_n{}", n / 5)), after_count: Some(20), ..chosen() },
            ];
            let mut most = 0;
            for want in &wants {
                place.same(want).await;
                let part = threads.read_page(&place.agent, &place.thread, &place.segments, Projection::Items, want, None, |_| true).await.unwrap();
                most = most.max(part.rows);
            }
            for id in ["m_n3", &format!("m_n{}", n - 3), &format!("m_n{}", n / 2)] {
                let items = threads.with_item(&place.agent, &place.thread, &place.segments, Projection::Items, id).await.unwrap();
                assert!(items.iter().any(|i| i.id == id));
                most = most.max(items.len());
            }
            read.push(most);
        }
        println!("{what}: {read:?} rows at most");
        assert!(read[1] <= read[0] + timeline::PART as usize && read[1] < 2_000, "{what}: {read:?}");
    }
}

/// A message sent and not matched with its row yet is found in the conversation, however many rows came since.
#[tokio::test]
async fn a_message_just_stored_is_found_behind_a_long_turn() {
    let now = chrono::Utc::now().timestamp() as f64;
    let place = place(&[("a", "root")], |db| {
        converse(db, "a", 0, 50);
        let mut insert = db
            .prepare("INSERT INTO messages(session_id, role, content, tool_call_id, tool_calls, timestamp, display_order, message_uid) VALUES('a', ?1, ?2, ?3, ?4, ?5, ?6, ?7)")
            .unwrap();
        insert.execute(params!["user", "Trouve un train", None::<String>, None::<String>, now - 900.0, 5000, "sent"]).unwrap();
        for n in 0..700i64 {
            let id = format!("long{n}");
            let calls = json!([{"id": id, "type": "function", "function": {"name": "web_search", "arguments": "{}"}}]).to_string();
            let at = now - 899.0 + n as f64;
            insert.execute(params!["assistant", None::<String>, None::<String>, calls, at, 5001 + 2 * n, format!("l{n}")]).unwrap();
            insert.execute(params!["tool", "ok", id, None::<String>, at, 5002 + 2 * n, format!("r{n}")]).unwrap();
        }
        insert.execute(params!["user", "Merci", None::<String>, None::<String>, now - 100.0, 7000, "thanks"]).unwrap();
        for n in 0..600i64 {
            insert.execute(params!["user", format!("suite {n}"), None::<String>, None::<String>, now - 99.0 + n as f64 / 10.0, 7001 + n, format!("s{n}")]).unwrap();
        }
    })
    .await;
    let threads = threads_of(&place.state);
    let sent = chrono::DateTime::from_timestamp(now as i64 - 901, 0).unwrap();
    let sql = "INSERT INTO thread_sends (agent, client_id, thread_id, text, created_at) VALUES ('bip', 'client-0001', ?, 'Trouve un train', ?)";
    threads.store.run(sql, vec![text(&place.thread.id), text(&iso(sent))]).await.unwrap();
    let read = threads
        .read_page(&place.agent, &place.thread, &place.segments, Projection::Items, &chosen(), None, |_| true)
        .await
        .unwrap();
    let page = place.page(read, &chosen()).await;
    assert!(!page["items"].as_array().unwrap().iter().any(|i| i["id"] == "s_client-0001"), "drawn as not sent");
    let kept = threads.store.run("SELECT message_id FROM thread_sends", vec![]).await.unwrap();
    assert_eq!(kept[0]["message_id"], "m_sent");
}

// Independent synthetic histories. Reuse only the temporary Place fixture and page serializer.
mod review131 {
    use super::*;

    const T: i64 = 1_790_000_000;
    #[allow(clippy::too_many_arguments)]
    fn insert(db: &Connection, session: &str, k: i64, role: &str, uid: &str, at: i64,
              content: &str, calls: Option<Value>, result: Option<&str>, kind: Option<&str>) {
        db.prepare_cached("INSERT INTO messages(session_id,display_order,role,message_uid,timestamp,content,tool_calls,tool_call_id,display_kind)
                           VALUES(?,?,?,?,?,?,?,?,?)").unwrap().execute(params![session,k,role,uid,at,content,calls.map(|c|c.to_string()),result,kind]).unwrap();
    }
    fn call(name:&str,id:&str)->Value {
        json!({"id":id,"type":"function","function":{"name":name,"arguments":"{}"}})
    }
    fn basic(db:&Connection,n:i64) {
        for k in 1..=n {
            insert(db,"a",k,if k%2==1 {"user"} else {"assistant"},&format!("n{k}"),T+k,&format!("line {k}"),None,None,None);
        }
    }
    fn around(id:&str)->Want {
        Want { around:Some(id.to_owned()), before_count:10, after_count:Some(12), ..chosen() }
    }
    fn render(items:&[Item],w:&Want,running:bool)->Value {
        let days=timeline::days(items,chrono_tz::Europe::Paris);
        let (page,open)=conversation_page(items.to_vec(),w,&days,running.then_some((T+500) as f64));
        let mut v=page.answer(json!({"id":"t"}),1,Value::Null,true);
        v["open"]=json!(open);
        v
    }
    async fn report(p:&Place,at:i64) {
        let sql="INSERT INTO outbox(id,agent,title,text,created_at) VALUES ('rapport','bip','Rapport','routine',?)";
        threads_of(&p.state).store.run(sql,vec![text(&iso(chrono::DateTime::from_timestamp(at,0).unwrap()))]).await.unwrap();
    }

    // One deterministic stream per seed. Vary number of rows per turn, segment cut, tools and order.
    async fn random_case(seed:u64)->(usize,usize) {
        let mut x=seed+47;
        let mut roll=|n:u64| {x=x.wrapping_mul(6364136223846793005).wrapping_add(1); (x>>32)%n};
        let split=45+roll(115);
        let linked=if seed.is_multiple_of(3) {"compression"} else {"moved"};
        let p=place(&[("a","root"),("b",linked)],|db|{
            let mut k=0;
            let mut prev=String::new();
            for turn in 0..(235+roll(65)) {
                let s=if turn<split {"a"} else {"b"};
                let at=T+((turn/3)*1800) as i64;
                let mut row=|role:&str,msg:&str,calls:Option<Value>,result:Option<&str>,kind:Option<&str>| {
                    k+=1;
                    insert(db,s,k,role,&format!("u{k}"),at,msg,calls,result,kind);
                };
                if turn==split && linked=="compression" { row("assistant",&prev,None,None,None); }
                if roll(8)==0 {row("user","interne",None,None,Some("hidden"));}
                let ask=match roll(9) {
                    0=>format!("Message from 🤖 Vie (@vie): P{turn}"),
                    1=>format!("<!--bip:page-change p{turn}-->"),
                    2=>format!("<!--bip:now lundi-->\nQ{turn}"),
                    3=>format!("Q{turn} [Pièce jointe : plan.pdf]"),
                    _=>format!("Q{turn}"),
                };
                row("user",&ask,None,None,None);
                let mut calls=vec![];
                let mut answers=vec![];
                for index in 0..roll(5) {
                    let id=format!("c{turn}_{index}");
                    let todo=roll(6)==0;
                    calls.push(call(if todo {"todo_list"} else {"web_search"},&id));
                    let answer=if todo {json!({"todos":[{"content":"lire","status":"completed"}]}).to_string()}
                        else if roll(7)==0 {r#"{"error":"absent"}"#.into()} else {format!("found {id}")};
                    answers.push((id,answer));
                }
                if !calls.is_empty() {
                    row("assistant","",Some(json!(calls)),None,None);
                    if roll(5)==0 {row("user","ajout",None,None,Some("steer"));}
                    while !answers.is_empty() {
                        let j=roll(answers.len() as u64) as usize;
                        let (id,ans)=answers.swap_remove(j);
                        row("tool",&ans,None,Some(&id),None);
                    }
                }
                prev=match roll(12) {
                    0=>"[SILENT]".into(), 1=>format!("R{turn} MEDIA:/tmp/plan.pdf"),
                    2=>format!("R{turn} MEDIA:/bipagents/pages/bip/gone.html"),
                    _=>format!("R{turn}"),
                };
                if turn==25 && seed.is_multiple_of(16) {prev.push_str(&"é".repeat(100_000));}
                row("assistant",&prev,None,None,None);
            }
            db.execute_batch("UPDATE messages SET active=0 WHERE id%93=0;
                UPDATE messages SET active=0,compacted=1 WHERE id<95;
                UPDATE messages SET display_order=display_order-1 WHERE id%119=0;").unwrap();
            if seed.is_multiple_of(4) { db.execute_batch("UPDATE messages SET timestamp=timestamp-86400 WHERE id>(SELECT max(id)-100 FROM messages)").unwrap(); }
        }).await;
        report(&p,T+((split+50)/3*1800) as i64).await;
        let th=threads_of(&p.state);
        let family=seed%5==1;
        let keep=|i:&Item| !family || matches!(i.kind(),"message"|"notice"|"call"|"boite");
        let mut all=th.read(&p.agent,&p.thread,&p.segments,Projection::OwnerPage(false),Reach::All).await.unwrap().items;
        timeline::keep_only(&mut all, keep);
        let i=roll(all.len() as u64) as usize;
        let id=all[i].served_id().to_string();
        let cursor=all[i].cursor();
        let join=(seed%2==1).then_some(id.clone());
        let wants=[chosen(),Want{before:Some(cursor.clone()),join_id:join.clone(),..chosen()},
            Want{after:Some(cursor.clone()),join_id:join, ..chosen()},
            Want{after:Some(cursor.clone()),chosen:false,..chosen()},
            Want{before:Some(cursor),chosen:false,limit:17,..chosen()},
            around(&id), Want{around:Some(id),..chosen()}];
        let mut diff=0;
        for (j,w) in wants.iter().enumerate() {
            let got=th.read_page(&p.agent,&p.thread,&p.segments,Projection::OwnerPage(false),w,None,keep).await.unwrap();
            let running=seed.is_multiple_of(2);
            let left=render(&all,w,running);
            let right=render(&got.items,w,running && got.to_the_end);
            if left!=right {
                diff+=1;
                let mut keys:Vec<_>=left.as_object().unwrap().keys().filter(|k|left[*k]!=right[*k]).collect();
                keys.sort();
                let ids=|v:&Value| v["items"].as_array().unwrap().iter().map(|i|i["id"].as_str().unwrap().to_string()).collect::<Vec<_>>();
                let (a,b)=(ids(&left),ids(&right));
                let at=a.iter().zip(&b).position(|(a,b)|a!=b).unwrap_or(a.len().min(b.len()));
                eprintln!("DIFF seed={seed} q={j} {w:?} keys={keys:?} first={at} {:?}/{:?}",a.get(at),b.get(at));
            }
        }
        (wants.len(),diff)
    }

    #[tokio::test]
    async fn random_pages() {
        let mut total=0;
        let mut errors=0;
        // (all 128 of the review, and more: `REACH_SEEDS`)
        let seeds = std::env::var("REACH_SEEDS").ok().and_then(|v| v.parse().ok()).unwrap_or(24u64).min(128);
        for seed in 0..seeds {
            let (n,d)=random_case(seed).await;
            total+=n;
            errors+=d;
            if seed%16==15 {eprintln!("REVIEW {} histories {total} pages, {errors} differences",seed+1);}
        }
        assert_eq!(errors,0);
    }

    #[tokio::test]
    async fn late_result() {
        let p=place(&[("a","root")],|db|{
            basic(db,900);
            db.execute("UPDATE messages SET tool_calls=? WHERE id=200",[json!([call("web_search","a1"),call("web_search","a2")]).to_string()]).unwrap();
            insert(db,"a",201,"tool","early",T+201,"ok",None,Some("a2"),None);
            insert(db,"a",410,"tool","late",T+410,r#"{"error":"missing"}"#,None,Some("a1"),None);
        }).await;
        let th=threads_of(&p.state);
        let w=around("m_n200");
        let full=th.items(&p.agent,&p.thread,&p.segments).await.unwrap();
        let part=th.page_items(&p.agent,&p.thread,&p.segments,&w,None,|_|true).await.unwrap();
        let one=th.with_item(&p.agent,&p.thread,&p.segments,Projection::Items,"m_n200.t0").await.unwrap();
        let status=|items:&[Item]| items.iter().find(|i|i.id=="m_n200.t0").unwrap().body["tool"]["status"].clone();
        eprintln!("REVIEW late full={} page={} item={}",status(&full),status(&part),status(&one));
        assert_eq!((status(&part),status(&one)),(status(&full),status(&full)));
    }

    #[tokio::test]
    async fn copied_message() {
        let p=place(&[("a","root")],|db|{
            basic(db,900);
            db.execute_batch("UPDATE messages SET active=0,compacted=0 WHERE id=200").unwrap();
            insert(db,"a",901,"assistant","n200",T+200,"texte corrigé MEDIA:/tmp/test.pdf",None,None,None);
        }).await;
        let th=threads_of(&p.state);
        let w=around("m_n199");
        let full=th.items(&p.agent,&p.thread,&p.segments).await.unwrap();
        let part=th.page_items(&p.agent,&p.thread,&p.segments,&w,None,|_|true).await.unwrap();
        let has=|items:&[Item]|items.iter().any(|i|i.id=="m_n200");
        eprintln!("REVIEW copied full={} page={}",has(&full),has(&part));
        assert_eq!(has(&full),has(&part));
    }

    #[tokio::test]
    async fn clock_back() {
        let p=place(&[("a","root")],|db|{
            basic(db,900);
            db.execute_batch("UPDATE messages SET timestamp=timestamp-600 WHERE id>=801").unwrap();
        }).await;
        report(&p,T+260).await;
        let th=threads_of(&p.state);
        let full=th.items(&p.agent,&p.thread,&p.segments).await.unwrap();
        let part=th.page_items(&p.agent,&p.thread,&p.segments,&chosen(),None,|_|true).await.unwrap();
        let slot=|items:&[Item]|render(items,&chosen(),false)["items"].as_array().unwrap().iter().position(|v|v["id"]=="o_rapport");
        eprintln!("REVIEW clock full={:?} page={:?}",slot(&full),slot(&part));
        assert_eq!(slot(&full),slot(&part));
    }

    #[tokio::test]
    async fn old_send_and_waiting() {
        let p=place(&[("a","root")],|db|basic(db,900)).await;
        let th=threads_of(&p.state);
        let sql="INSERT INTO thread_sends(agent,thread_id,client_id,text,message_id,created_at) VALUES('bip',?,'review-0001','line 1','m_n1',?)";
        th.store.run(sql,vec![text(&p.thread.id),text(&iso(utcnow()))]).await.unwrap();
        let full=th.items(&p.agent,&p.thread,&p.segments).await.unwrap();
        let part=th.after_send(&p.agent,&p.thread,&p.segments,"review-0001").await.unwrap();
        let state=|items:&[Item]|follow::state_of(items,&[],&[],None,false,"review-0001",&p.thread.id)["state"].clone();
        let mut rows=vec![json!({"created_at":T+1})];
        let mut here=rows.clone();
        timeline::place_waiting(&full,&mut rows);
        let end=Sure{items:th.end(&p.agent,&p.thread,&p.segments).await.unwrap(),before:true,to_the_end:true};
        th.place_waiting(&p.agent,&p.thread,&p.segments,&end,&mut here).await.unwrap();
        eprintln!("REVIEW old (send,after) full={:?} part={:?}",(state(&full),&rows),(state(&part),&here));
        assert_eq!((state(&full),rows),(state(&part),here));
        assert!(part.len()<200 && end.items.len()<200);
    }

    #[tokio::test]
    async fn raw_todos_and_active() {
        let raw=json!({"todos":(0..20).map(|k|json!({"id":k.to_string(),"status":"completed","content":"a".repeat(900)})).collect::<Vec<_>>()}).to_string();
        let p=place(&[("a","root")],|db|{
            basic(db,530);
            insert(db,"a",531,"assistant","call",T+531,"",Some(json!([call("todo_list","todo")])),None,None);
            insert(db,"a",532,"tool","result",T+532,&raw,None,Some("todo"),None);
            db.execute_batch("UPDATE messages SET tool_name='todo_list' WHERE id=532;
                              UPDATE messages SET active=0,compacted=1 WHERE id<5;
                              UPDATE messages SET _compressed_summary=1,content='Résumé' WHERE id=5").unwrap();
        }).await;
        let folder=p._root.path().join("home/profiles/bip");
        let db=StateDb::open(&folder).unwrap();
        let active=db.load_active_messages("a").unwrap();
        assert_eq!(active.last().unwrap().content.as_deref(),Some(raw.as_str()));
        Connection::open(folder.join("state.db")).unwrap().execute_batch("DROP INDEX bip_messages_active").unwrap();
        assert_eq!(format!("{active:?}"),format!("{:?}",db.load_active_messages("a").unwrap()));
        let th=threads_of(&p.state);
        let mut rows=th.source(&p.agent).rows("a",true).await.unwrap().as_ref().clone();
        let len=rows.last().unwrap().content.as_str().unwrap().len();
        rows.last_mut().unwrap().content=json!(raw);
        let mut old=timeline::segment_items("bip",0,"a",&rows,&HashSet::new(),&mut String::new());
        crate::steps::fold(&mut old,"fr");
        let part=th.page_items(&p.agent,&p.thread,&p.segments,&chosen(),None,|_|true).await.unwrap();
        let count=|items:&[Item]|items.iter().find(|i|i.kind()=="steps").map(|i|i.body["steps"]["done"].clone());
        eprintln!("REVIEW active={} identical, raw={} read={len} steps raw={:?} page={:?}",active.len(),raw.len(),count(&old),count(&part));
        assert_eq!(count(&old),count(&part));
    }
}

#[test]
fn review131_index() {
    use std::time::{Duration,Instant};
    let temp=tempfile::tempdir().unwrap();
    let dir=temp.path();
    StateDb::open(dir).unwrap();
    let path=dir.join("state.db");
    let db=Connection::open(&path).unwrap();
    db.execute_batch("DROP INDEX idx_messages_session; DROP INDEX bip_messages_active;
        DROP INDEX bip_messages_uid; DROP INDEX bip_messages_order;
        INSERT INTO sessions(id,source,started_at) VALUES('a','api_server',1);
        WITH RECURSIVE seq(k) AS (SELECT 1 UNION ALL SELECT k+1 FROM seq WHERE k<100000)
        INSERT INTO messages(session_id,role,content,timestamp,message_uid,display_order,active,compacted)
        SELECT 'a','user',printf('%01024d',k),1790000000+k,'uid'||k,k,k>99800,k<=99800 FROM seq;
        PRAGMA wal_checkpoint(TRUNCATE)").unwrap();
    let count=|| db.query_row("SELECT COUNT(*) FROM messages",[],|row| row.get::<_,i64>(0)).unwrap();
    let bytes=|| db.query_row("SELECT page_size*page_count FROM pragma_page_size,pragma_page_count",[],|row|row.get::<_,i64>(0)).unwrap();
    let before=bytes();
    // (a full disk costs the indexes, never the conversation)
    db.execute_batch("PRAGMA max_page_count=1").unwrap();
    eprintln!("REVIEW capped file: {:?}, rows={}",StateDb::initialize_schema(&db,false),count());
    assert_eq!(count(),100000);
    assert_eq!(count(),100000);
    db.execute_batch("PRAGMA max_page_count=100000000").unwrap();
    let ro=Connection::open_with_flags(&path,rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    eprintln!("REVIEW read-only {:?}, rows={}",StateDb::initialize_schema(&ro,false),count());
    let start=Instant::now();
    let writer=std::thread::spawn(move || {
        let handle=Connection::open(path).unwrap();
        handle.busy_timeout(Duration::from_secs(10)).unwrap();
        std::thread::sleep(Duration::from_millis(5));
        let wait=Instant::now();
        handle.execute_batch("BEGIN IMMEDIATE; ROLLBACK;").unwrap();
        wait.elapsed()
    });
    StateDb::open(dir).unwrap();
    let took=start.elapsed();
    let wait=writer.join().unwrap();
    let again=Instant::now();
    StateDb::open(dir).unwrap();
    eprintln!("REVIEW index took={took:?} writer_wait={wait:?} reopened={:?} bytes={before}->{}",again.elapsed(),bytes());
    assert_eq!(count(),100000);
}

#[test]
fn review131_many_stores() {
    let tmp=tempfile::tempdir().unwrap();
    let mut cfg=crate::config::Config::with_key("test");
    cfg.hermes.rust_agent=true;
    let mut paths=Vec::new();
    for k in 0..24 {
        let name=format!("agent{k}");
        let path=tmp.path().join(&name);
        StateDb::open(&path).unwrap();
        let db=Connection::open(path.join("state.db")).unwrap();
        db.execute_batch("DROP INDEX idx_messages_session; DROP INDEX bip_messages_active;
                          DROP INDEX bip_messages_order; DROP INDEX bip_messages_uid;").unwrap();
        cfg.agents.insert(name.clone(),AgentConfig{name,host_home:Some(path.display().to_string()),..Default::default()});
        paths.push(path);
    }
    let count=|| paths.iter().filter(|p| Connection::open(p.join("state.db")).unwrap().query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='bip_messages_order')",[],|r|r.get::<_,bool>(0)).unwrap()).count();
    cfg.hermes.coexist_hermes=true;
    crate::agent_runtime::state_db::update_stores(&cfg);
    assert_eq!(count(),0);
    cfg.hermes.coexist_hermes=false;
    crate::profile_files::set_hands_off(Some(paths[0].clone()));
    let start=std::time::Instant::now();
    crate::agent_runtime::state_db::update_stores(&cfg);
    eprintln!("REVIEW 23 empty stores + one hands-off {:?}",start.elapsed());
    assert_eq!(count(),23);
    assert!(!Connection::open(paths[0].join("state.db")).unwrap().query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='bip_messages_order')",[],|r|r.get::<_,bool>(0)).unwrap());
}

#[tokio::test]
async fn review131_growth() {
    for n in [900, 3600] {
        let p=place(&[("a","root")],|db|{
            db.execute_batch(&format!("WITH RECURSIVE seq(k) AS (SELECT 1 UNION ALL SELECT k+1 FROM seq WHERE k<{n})
                INSERT INTO messages(session_id,role,content,timestamp,message_uid,display_order)
                SELECT 'a',CASE WHEN k%2=1 THEN 'user' ELSE 'assistant' END,'texte '||k,1790000000+k,'x'||k,k FROM seq")).unwrap();
        }).await;
        let th=threads_of(&p.state);
        let source=th.source(&p.agent);
        let w=Want{after:Some(format!("{}.2.0",p.segments[0].position)),limit:20,..Default::default()};
        let part=th.read_page(&p.agent,&p.thread,&p.segments,Projection::Items,&w,None,|_|true).await.unwrap();
        let db=Connection::open(p._root.path().join("home/profiles/bip/state.db")).unwrap();
        db.execute_batch("UPDATE messages SET role='assistant' WHERE id>1").unwrap();
        let rows=source.find("bip",&p.segments,Reach::End(400)).await.unwrap();
        eprintln!("REVIEW n={n} after limit 20 materialized={} one turn latest rows={}",part.items.len(),rows.parts[0].1.rows.len());
        assert_eq!(timeline::page(part.items,&w).items.len(),20);
    }
}

#[tokio::test]
async fn review131_item_copy() {
    let p=place(&[("a","root")],|db|{
        db.execute_batch("WITH RECURSIVE seq(k) AS (SELECT 1 UNION ALL SELECT k+1 FROM seq WHERE k<600)
            INSERT INTO messages(session_id,role,content,timestamp,message_uid,display_order)
            SELECT 'a',CASE WHEN k%2=1 THEN 'user' ELSE 'assistant' END,'texte '||k,1790000000+k,'x'||k,k FROM seq;
            UPDATE messages SET active=0,compacted=1 WHERE id=200;
            INSERT INTO messages(session_id,role,content,timestamp,message_uid,display_order)
            VALUES('a','assistant','corrigé','1790000200','x200',601)").unwrap();
    }).await;
    let th=threads_of(&p.state);
    let lookup=|items:Vec<Item>|items.into_iter().find(|i|i.id=="m_x200").unwrap().text().to_string();
    let full=lookup(th.items(&p.agent,&p.thread,&p.segments).await.unwrap());
    let one=lookup(th.with_item(&p.agent,&p.thread,&p.segments,Projection::Items,"m_x200").await.unwrap());
    eprintln!("REVIEW version full={full} item={one}");
    assert_eq!(one,full);
}
