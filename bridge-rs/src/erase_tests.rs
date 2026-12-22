//! Nothing that holds words is out of the list; a deletion takes one agent's and leaves the other's, whatever the store.
use super::*;

// -- the list itself -----------------------------------------------------------------------------------------------------

/// The names of the data folder the code writes, as read in the sources: `data_dir()` joined to a literal or to a
/// constant, at once or through a local (`let data = …data_dir()…`).
fn names_in_sources() -> (BTreeMap<String, String>, Vec<String>) {
    use regex::Regex;
    fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                sources(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") && !path.to_string_lossy().contains("tests") {
                out.push(path);
            }
        }
    }
    let mut files = Vec::new();
    sources(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut files);
    let constant = Regex::new(r#"const (\w+): &str = "([^"]*)";"#).unwrap();
    let mut constants: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    let texts: Vec<(String, String)> = files
        .iter()
        .map(|path| {
            let text = std::fs::read_to_string(path).unwrap();
            let code = text.split("\n#[cfg(test)]\nmod ").next().unwrap_or_default().to_string();
            let module = path.file_stem().unwrap().to_string_lossy().into_owned();
            let own = constants.entry(module).or_default();
            own.extend(constant.captures_iter(&code).map(|c| (c[1].to_string(), c[2].to_string())));
            (path.to_string_lossy().into_owned(), code)
        })
        .collect();
    let at_once =
        Regex::new(r#"data_dir\(\)\)?,?\s*(?:\)?\s*\.join\(|,?\s*)&?(?:"([^"]+)"|((?:\w+::)*[A-Z][A-Z_]+))\s*\)"#).unwrap();
    let local = Regex::new(r"let (?:mut )?(\w+)(?:: \w+)? = [^;{]*?data_dir\(\)\)*;").unwrap();
    let (mut found, mut unknown) = (BTreeMap::new(), Vec::new());
    for (path, code) in &texts {
        let own = Path::new(path).file_stem().unwrap().to_string_lossy().into_owned();
        let mut add = |literal: Option<&str>, name: Option<&str>| {
            let value = match (literal, name) {
                (Some(text), _) => Some(text.to_string()),
                (_, Some(name)) => {
                    let mut parts = name.rsplit("::");
                    let last = parts.next().unwrap();
                    let module = parts.next().filter(|m| *m != "self").unwrap_or(&own);
                    constants.get(module).and_then(|c| c.get(last)).cloned()
                }
                _ => None,
            };
            match value {
                Some(text) => {
                    found.entry(text.split('/').next().unwrap().to_string()).or_insert(path.clone());
                }
                None => unknown.push(format!("{path}: {}", name.unwrap_or_default())),
            }
        };
        for c in at_once.captures_iter(code) {
            add(c.get(1).map(|m| m.as_str()), c.get(2).map(|m| m.as_str()));
        }
        let locals: BTreeSet<String> = local.captures_iter(code).map(|c| c[1].to_string()).collect();
        for name in locals {
            let joined = Regex::new(&format!(
                r#"(?:\b{name}\)?\.join\(|join\(&?{name},\s*)&?(?:"([^"]+)"|((?:\w+::)*[A-Z][A-Z_]+))\s*\)"#
            ))
            .unwrap();
            for c in joined.captures_iter(code) {
                add(c.get(1).map(|m| m.as_str()), c.get(2).map(|m| m.as_str()));
            }
        }
    }
    (found, unknown)
}

#[test]
fn every_name_of_the_data_folder_says_how_it_goes() {
    let (found, unknown) = names_in_sources();
    assert!(unknown.is_empty(), "names this test can't read: {unknown:#?}");
    assert!(found.len() > 80, "the sources are no longer read: {}", found.len());
    let known: BTreeSet<&str> = FILES.iter().map(|(name, _)| *name).collect();
    assert_eq!(known.len(), FILES.len(), "a name twice in FILES");
    let missing: Vec<_> = found.iter().filter(|(name, _)| !known.contains(name.as_str())).collect();
    assert!(missing.is_empty(), "say in erase.rs `FILES` how these go when an agent is deleted: {missing:#?}");
    let unseen: Vec<_> = known.iter().filter(|name| !found.contains_key(**name)).collect();
    println!("in FILES, not read in the sources: {unseen:?}");
    for (name, goes) in FILES {
        if let With(other) = goes {
            assert!(FILES.iter().any(|(n, g)| n == other && matches!(g, Both(_) | WithAgent(_) | Forget(_))), "{name}: {other}");
        }
    }
}

// -- a place whose every store is full -------------------------------------------------------------------------------------

/// Made-up words, found back wherever they are: whose, in which conversation (`own`: the agent's, of none), where kept.
fn word(agent: &str, conversation: &str, store: &str) -> String {
    format!("MOT.{agent}.{conversation}.{store}.FIN")
}

fn session(agent: &str, conversation: &str) -> String {
    format!("s-{agent}-{conversation}")
}

fn thread(agent: &str, conversation: &str) -> String {
    format!("t-{agent}-{conversation}")
}

/// Its kinds are its names: the main one, another one, a routine's run.
const CONVERSATIONS: [&str; 3] = ["main", "side", "routine"];
const BEFORE: &str = "2026-12-01T10:00:00.000Z";

/// `new` added to a JSON store already there: maps joined, lists one after the other.
fn join(into: &mut Value, new: Value) {
    match (into, new) {
        (Value::Object(a), Value::Object(b)) => {
            for (key, value) in b {
                match a.get_mut(&key) {
                    Some(there) => join(there, value),
                    None => {
                        a.insert(key, value);
                    }
                }
            }
        }
        (Value::Array(a), Value::Array(b)) => a.extend(b),
        _ => {}
    }
}

struct Data(PathBuf);

impl Data {
    fn text(&self, path: &str, text: &str) {
        let path = self.0.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn line(&self, path: &str, line: Value) {
        let before = std::fs::read_to_string(self.0.join(path)).unwrap_or_default();
        self.text(path, &format!("{before}{line}\n"));
    }

    fn store(&self, path: &str, new: Value) {
        let mut all = match std::fs::read(self.0.join(path)) {
            Ok(text) => serde_json::from_slice(&text).unwrap(),
            Err(_) => match new {
                Value::Array(_) => json!([]),
                _ => json!({}),
            },
        };
        join(&mut all, new);
        self.text(path, &all.to_string());
    }
}

/// Everything one conversation leaves in the data folder.
fn fill_conversation(data: &Data, a: &str, c: &str, n: usize) {
    let (s, w) = (session(a, c), |store: &str| word(a, c, store));
    let id = format!("{:x}", 0xa000_0000_0000usize + n);
    data.store(
        &format!("live-calls/{a}/{s}.json"),
        json!({"records": [{"id": id, "live_session": format!("live-{s}"), "started_at": 1.0, "ended_at": 2.0,
                            "seconds": 1, "lines": [{"role": "user", "text": w("live-calls")}], "media": []}]}),
    );
    data.store(
        "live-calls/open.json",
        json!({"calls": [{"agent": a, "session": s, "live_session": format!("open-{s}"), "started_at": 1.0,
                          "after": [w("live-open")]}]}),
    );
    data.store(&format!("briefs/{a}/{s}.json"), json!({"notes": w("briefs")}));
    data.text(&format!("call-recaps/{a}/{s}.txt"), &w("call-recaps"));
    data.store("briefs/scratch.json", json!({"sessions": [{"agent": a, "session": s, "text": w("scratch")}]}));
    data.store(&format!("posted/{a}/{s}.json"), json!([{"text": w("posted"), "at": 1.0}]));
    for (k, state) in ["done", "running"].iter().enumerate() {
        data.store(
            &format!("jobs/t{:012x}.json", 0xb000_0000_0000usize + n * 2 + k),
            json!({"id": format!("t{:012x}", 0xb000_0000_0000usize + n * 2 + k), "agent": a, "from_session": s,
                   "session_id": format!("task-{state}-{s}"), "state": state, "task": w(&format!("job-{state}"))}),
        );
    }
    data.line(&format!("approvals/{a}.jsonl"), json!({"at": 1.0, "session": s, "command": w("approvals")}));
    data.line(&format!("approvals/{a}.asked.jsonl"), json!({"at": 1.0, "session_id": s, "command": w("asked")}));
    data.store(
        "held-approvals.json",
        json!({"held": [{"id": id, "agent": a, "kind": "x", "run": "r", "session": s, "command": w("held"), "at": 1.0,
                         "until": 9e9}]}),
    );
    data.store("tool-asks.json", json!({"asks": [{"id": id, "agent": a, "session": s, "why": w("tool-asks")}]}));
    data.store("urgent-carts.json", json!([{"id": id, "agent": a, "session": s, "merchant": w("urgent")}]));
    data.store("card-places.json", json!({format!("card-{id}"): {"agent": a, "session": s, "text": w("card-places")}}));
    data.line("pay-lines.jsonl", json!({"at": 1.0, "agent": a, "session": s, "run": "r", "text": w("pay-lines")}));
    data.line("vault-fills.jsonl", json!({"at": 1.0, "agent": a, "session": s, "run": "r", "text": w("vault-fills")}));
    // its shares: the conversation's own, and for the main one the agent's whole thread's
    for thread in [false, true].into_iter().filter(|whole| !whole || c == "main") {
        let id = format!("share-{a}-{c}-{thread}");
        data.store("read-shares.json", json!({"shares": {id.clone(): {"id": id, "agent": a, "session": s, "thread": thread,
            "title": w("read-shares"), "guichet": "http://127.0.0.1:1", "writer": format!("writer-{id}"), "created": 1.0,
            "ends": 9e9, "key": "k", "invites": {"h": {"name": w("invited")}}}}}));
    }
    data.store(
        &format!("queue/{a}.json"),
        json!({"version": 1, "items": [{"id": id, "session_id": s, "text": w("queue"), "created_at": BEFORE}],
               "runs": {s.clone(): format!("run-{s}")},
               "steers": [{"run_id": format!("run-{s}"), "text": w("steer")}]}),
    );
}

/// Everything an agent leaves in the data folder beside its conversations.
fn fill_agent(data: &Data, a: &str) {
    let w = |store: &str| word(a, "own", store);
    let entry = |store: &str| json!({"id": format!("{store}-{a}"), "agent": a, "text": w(store)});
    let by_name = |store: &str| json!({a: {"text": w(store)}});
    data.store("routines.json", json!({"routines": [entry("routines")], "transfers": [entry("transfers")],
        "migrated": {format!("m-{a}"): entry("migrated")}}));
    data.store("triggers.json", json!({"triggers": [entry("triggers")]}));
    data.store("plans.json", json!({"plans": [entry("plans")], "declined": [entry("declined")],
        "reminders": [entry("plan-reminders")], "moving": {format!("plans-{a}"): {"text": w("moving")}}}));
    data.store("offers.json", json!({"offers": [entry("offers")], "answers": [entry("answers")],
        "doing": [{"offer": entry("doing")}],
        "daily": {"recent": [entry("daily-recent")], "interests": [entry("daily-interests")]}}));
    data.store("plans-sources.json", json!({"hints": [entry("hints")], "mails": {format!("x-{a}"): entry("mails")}}));
    data.store("offer_ideas.json", json!({"agents": by_name("ideas"), "runs": [entry("idea-runs")]}));
    data.store("mail/tidy.json", json!({"cards": [entry("tidy")], "jobs": [entry("tidy-jobs")]}));
    data.store("mail/rules.json", json!({"cards": [entry("rule-cards")], "rules": [entry("rules")],
        "filed": [entry("filed")], "digests": by_name("digests")}));
    data.store(&format!("mail-scans/{a}.json"), entry("mail-scans"));
    // with an agent of another household: no agent of this place is left in it
    data.store("agent-pairs.json", json!({"pairs": {format!("p-{a}"): {"agents": [a, "loin__ailleurs"],
        "sessions": {a: format!("pair-{a}")}, "messages": [{"text": w("agent-pairs")}]}}}));
    data.store("agent-hops.json", json!({"cards": [entry("agent-hops")]}));
    data.store("contact-sites.json", by_name("contact-sites"));
    data.store("tips.json", json!({"cards": [entry("tips")], "notes": by_name("tip-notes"), "talks": by_name("talks")}));
    if a == "rose" {
        data.store("heavy_work.json", json!({"lease": entry("heavy")}));
    }
    data.store("space-tidy.json", json!({"history": [entry("space-tidy")], "told": by_name("told")}));
    data.store("storage.json", json!({"cards": [entry("storage")], "history": [entry("storage-history")],
        "rules": by_name("storage-rules"), "notes": by_name("storage-notes")}));
    for folder in ["space-archives", "space-out", "connector-data", "agent-audio", "envoi", "agent-pages", "agent-maps",
        "archive-index", "archive-records", "agent-email/held", "connectors", "sent-files"]
    {
        let store = folder.replace('/', "-");
        data.text(&format!("{folder}/{a}/2026-12/{}.txt", w(&store)), &w(&store));
    }
    for folder in ["rust-toolsets", "coexist-authored", "whatsapp-import"] {
        data.text(&format!("{folder}/{a}.json"), &json!([w(folder)]).to_string());
    }
    data.store(&format!("whatsapp-import/pending/u-{a}.json"), entry("whatsapp-pending"));
    data.text(&format!("workspaces/{}/note.txt", hex::encode(a)), &w("workspaces"));
    data.text(&format!("mounted-outputs/{}/1-2", hex::encode(a)), &w("mounted-outputs"));
    data.store("templates/routines.json", by_name("templates"));
    data.store("agent_proactive.json", json!({"levels": by_name("proactive")}));
    data.store("agent_groups.json", json!({"agents": {a: w("groups")}}));
    data.store("agent-shares.json", json!({"conversations": [entry("agent-shares")]}));
    data.store("family-news.json", json!({"proposals": [entry("news")], "received": [entry("received")],
        "history": [entry("news-history")], "notes": by_name("news-notes")}));
    data.store("sent-photos.json", json!([entry("sent-photos")]));
    data.store("phone-exit.json", json!({"cards": [{"id": "c", "agent": a, "site": "x.test", "reason": w("phone-exit"),
        "kind": "ask", "at": 1.0}]}));
    data.text(&format!("backups/pre-rust-agent-1/profiles/{a}/SOUL.md"), &w("backups"));
    data.store("connectors/connectors.json", json!({"agents": {a: [{"id": "c1", "name": w("connector-list")}]}}));
    data.store("agent-tools.json", json!({"tokens": {a: "0".repeat(64)}}));
    data.store("shared-pages.json", json!({"made": [entry("shared-pages")]}));
    data.store("approval-level.json", json!({"lines": [{"id": "l", "agent": a, "kind": "x", "summary": w("level"),
        "at": crate::py::time_time()}], "always": {a: {w("always"): 1.0}}}));
    data.store("agent_shared_memory.json", json!({"taken": {a: [w("shared-memory")]}}));
    data.store("archives.json", json!({"archives": [{"id": format!("a-{a}"), "agent": a, "name": w("archives"),
        "kind": "folder", "source": "/nowhere", "folder": "/nowhere"}]}));
    data.store("friends-cards.json", json!({"cards": by_name("friends")}));
    data.store("guide.json", json!({"proposals": [entry("guide")]}));
    for store in ["calendar.json", "reminders.json", "contacts.json"] {
        data.store(store, json!({"agents": [a]}));
    }
}

fn fill_rows(db: &Connection, a: &str, c: &str) {
    let (s, t) = (session(a, c), thread(a, c));
    let w = |store: &str| word(a, c, store);
    let title = w("threads");
    let run = |sql: &str, values: &[&str]| {
        db.execute(sql, rusqlite::params_from_iter(values)).unwrap_or_else(|e| panic!("{sql}: {e}"));
    };
    run("INSERT INTO threads(id,agent,kind,title,created_at,updated_at) VALUES(?,?,?,?,?,?)",
        &[&t, a, c, if c == "main" { "" } else { &title }, BEFORE, BEFORE]);
    run("INSERT INTO thread_segments VALUES(?,?,?,1,'first',?)", &[a, &s, &t, BEFORE]);
    run("INSERT INTO thread_sends VALUES(?,?,?,?,NULL,NULL,?)", &[a, &format!("c-{t}"), &t, &w("thread_sends"), BEFORE]);
    run("INSERT INTO thread_instant VALUES(?,?,?,?,0,?)", &[a, &format!("c-{t}"), &t, &w("thread_instant"), BEFORE]);
    // an answer to a message of it (its excerpt kept there) and a reaction on that message
    let (said, meta) = (format!("m_said-{t}"), json!({"text": w("bubble_sources")}).to_string());
    run("INSERT INTO bubble_sources VALUES(?,?,?,1,?)", &[&t, &said, &s, &meta]);
    run("INSERT INTO bubble_quotes VALUES(?,?,?)", &[&t, &format!("s_c-{t}"), &said]);
    run("INSERT INTO bubble_signs VALUES(?,?,'person',?,0)", &[&t, &said, &w("bubble_signs")]);
    run("INSERT INTO long_text_files VALUES(?,?,?,?)",
        &[a, &format!("2026-12/0123456789ab-{}.txt", w("long_text_files")), &t, BEFORE]);
    run("INSERT INTO turn_times VALUES(?,?,?,1,2,?)", &[a, &format!("run-{s}"), &s, &w("turn_times")]);
    run("INSERT INTO thread_files VALUES(?,?,?,?,?)", &[a, &format!("m-{t}"), &t, &w("thread_files"), BEFORE]);
    run("INSERT INTO watched_runs VALUES(?,?,?,?,?)", &[a, &format!("run-{s}"), &w("watched_runs"), &s, BEFORE]);
    run("INSERT INTO notifications(id,agent,type,thread_id,session_id,preview,state,created_at) VALUES(?,?,'reply',?,?,?,'open',?)",
        &[&format!("n-{t}"), a, &t, &s, &w("notifications"), BEFORE]);
    run("INSERT INTO outbox(id,agent,text,created_at,session_id) VALUES(?,?,?,?,?)",
        &[&format!("o-{t}"), a, &w("outbox"), BEFORE, &s]);
    if c == "main" {
        // of no session: a routine's report, filed in the main conversation
        run("INSERT INTO outbox(id,agent,text,created_at) VALUES(?,?,?,?)",
            &[&format!("report-{a}"), a, &word(a, "report", "outbox"), BEFORE]);
        run("INSERT INTO cron_jobs(agent,job,name) VALUES(?,?,?)", &[a, "j", &word(a, "own", "cron_jobs")]);
    }
    if !table(db, "lab_windows") {
        return;
    }
    run("INSERT INTO lab_windows VALUES(?,?,1,1,?,?)", &[a, &t, &format!("cursor-{t}"), &word(a, "own", &format!("window-{c}"))]);
    run("INSERT INTO lab_requests VALUES(?,?,?,?,?,NULL)", &[a, &t, &format!("c-{t}"), "hash", &word(a, "own", &t)]);
    run("INSERT INTO lab_deletions VALUES(?,?,?,1)", &[a, &t, &format!("m_u-{t}")]);
    run("INSERT INTO lab_uploads VALUES(?,?,'hash',?)", &[a, &t, &word(a, "own", &format!("upload-{c}"))]);
    run("INSERT INTO lab_dispatch(agent,client_id,message_uid,generation,session_id,phase,plan) VALUES(?,?,?,1,?,'accepted',?)",
        &[a, &format!("c-{t}"), &format!("u-{t}"), &s, &w("lab_dispatch")]);
    db.execute("UPDATE thread_sends SET message_id=? WHERE client_id=?", [format!("m_u-{t}"), format!("c-{t}")]).unwrap();
    run("INSERT INTO lab_deliveries(agent,work_key,generation,source_session,source_thread,thread_id,phase,pending) VALUES(?,?,1,?,?,?,'ready',?)",
        &[a, &format!("k-{t}"), &s, &t, &thread(a, "main"), &w("lab_deliveries")]);
    run("INSERT INTO lab_held_cards(id,agent,author,generation,origin_generation,action_hash,snapshot,expires) VALUES(?,?,'owner',1,1,'h',?,9e9)",
        &[&format!("h-{t}"), a, &json!({"held": {"agent": a, "session": s, "command": w("lab_held_cards")}}).to_string()]);
}

fn table(db: &Connection, name: &str) -> bool {
    db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?)", [name], |r| r.get(0)).unwrap()
}

/// `before`: as a version before 1.3.1 wrote it (a row deleted stays readable in the file).
fn fill(root: &Path, before: bool) {
    let data = Data(root.to_path_buf());
    let mut n = 0;
    for agent in ["rose", "lilas"] {
        for conversation in CONVERSATIONS {
            n += 1;
            fill_conversation(&data, agent, conversation, n);
        }
        fill_agent(&data, agent);
        data.text(
            &format!("home/profiles/{agent}/uploads/2026-12/0123456789ab-{}.txt", word(agent, "side", "long_text_files")),
            &word(agent, "side", "long-text"),
        );
    }
    let db = Connection::open(root.join("bridge.db")).unwrap();
    crate::store::durable_writer(&db).unwrap();
    db.pragma_update(None, "secure_delete", if before { "OFF" } else { "ON" }).unwrap();
    for agent in ["rose", "lilas"] {
        for conversation in CONVERSATIONS {
            fill_rows(&db, agent, conversation);
        }
    }
}

/// Every made-up word readable anywhere on the disk: in a file's bytes (`bridge.db`, its journal) or in a name.
fn words(root: &Path) -> BTreeSet<String> {
    fn walk(dir: &Path, out: &mut BTreeSet<String>, found: &regex::bytes::Regex) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let bytes = if path.is_dir() { Vec::new() } else { std::fs::read(&path).unwrap() };
            for text in [name.as_bytes(), &bytes] {
                out.extend(found.find_iter(text).map(|m| String::from_utf8_lossy(m.as_bytes()).into_owned()));
            }
            if path.is_dir() {
                walk(&path, out, found);
            }
        }
    }
    let mut out = BTreeSet::new();
    walk(root, &mut out, &regex::bytes::Regex::new(r"MOT\.[\w.-]+?\.FIN").unwrap());
    out
}

fn of(all: &BTreeSet<String>, whose: &str) -> BTreeSet<String> {
    all.iter().filter(|w| w.starts_with(&format!("MOT.{whose}."))).cloned().collect()
}

/// Every store this list says goes has words of `rose` in it: one added to the list and not filled above says it here.
fn all_filled(root: &Path) {
    let bytes = |path: &Path| {
        let mut out = BTreeSet::new();
        if path.is_dir() {
            out = words(path);
        } else if let Ok(text) = std::fs::read_to_string(path) {
            let re = regex::Regex::new(r"MOT\.rose\.[\w.-]+?\.FIN").unwrap();
            out.extend(re.find_iter(&text).map(|m| m.as_str().to_string()));
        }
        !of(&out, "rose").is_empty()
    };
    // these only name the agent (or change what it is): their modules' own tests say what goes
    let names_only = ["agent-firsts.json", "project-agents.json", "family-agent.json", "health", "calendar.json",
        "reminders.json", "contacts.json", "agent-tools.json"];
    for (name, goes) in FILES {
        if matches!(goes, Both(_) | WithAgent(_) | Forget(_) | With(_)) && !names_only.contains(name) {
            assert!(bytes(&root.join(name)), "fill {name}");
        }
    }
    let db = Connection::open(root.join("bridge.db")).unwrap();
    for (name, rows) in TABLES {
        if matches!(rows, Rows::Go(_)) && table(&db, name) {
            let count: i64 =
                db.query_row(&format!("SELECT count(*) FROM {name} WHERE agent='rose'"), [], |r| r.get(0)).unwrap();
            assert!(count > 0, "fill {name}");
        }
    }
}

// Serving is one process's: these tests each have their own.
fn alone() -> bool {
    const MARK: &str = "BIP_TEST_ERASE_CHILD";
    let thread = std::thread::current();
    let name = thread.name().unwrap();
    if std::env::var(MARK).as_deref() == Ok(name) {
        return true;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .env(MARK, name)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success() && said.contains("1 passed"), "{said}\n{}", String::from_utf8_lossy(&output.stderr));
    false
}

/// A place with `rose` and `lilas`, one of the offer (its conversations served from the profiles) or one at home.
fn place(root: &Path, offer: bool) -> Config {
    let mut config = Config::with_key("test");
    let file = root.join("bridge.toml");
    config.source_path = Some(file.display().to_string());
    config.outbox.db_path = root.join("bridge.db").display().to_string();
    config.hermes.root = root.join("engine").display().to_string();
    config.hermes.home = root.join("home").display().to_string();
    config.hermes.hub_url = "http://127.0.0.1:1".into();
    config.hermes.rust_agent = true;
    config.spaces.root = root.join("own-spaces").display().to_string();
    config.cloud = offer;
    let mut text = format!("cloud = {offer}\n[hermes]\nrust_agent = true\n");
    for name in ["rose", "lilas"] {
        let folder = root.join("home/profiles").join(name);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("SOUL.md"), "Bonjour").unwrap();
        let agent = crate::agents_admin::hub_agent(&config, name, name, "key");
        text.push_str(&format!("\n[agents.{name}]\nhermes_url = \"{}\"\nhermes_key = \"key\"\n", agent.hermes_url));
        config.agents.insert(name.into(), agent);
    }
    std::fs::write(&file, text).unwrap();
    drop(Store::open(&config.outbox.db_path).unwrap());
    if offer {
        let mut db = Connection::open(&config.outbox.db_path).unwrap();
        crate::store::durable_writer(&db).unwrap();
        crate::threads::activation::activate(&config, &mut db).unwrap();
        drop(db);
        std::mem::forget(crate::threads::activation::start(&config).unwrap());
    }
    config
}

fn started(config: &Config) -> AppState {
    AppState(std::sync::Arc::new(crate::app::Services::new(config.clone()).unwrap()))
}

async fn delete(state: &AppState, path: &str) -> u16 {
    use tower::ServiceExt;
    let request = axum::http::Request::delete(path).body(axum::body::Body::empty()).unwrap();
    let router = crate::agents_admin::router().merge(crate::threads::router()).with_state(state.clone());
    let response = router.oneshot(request).await.unwrap();
    let status = response.status().as_u16();
    if status != 204 {
        let body = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
        println!("{path}: {status} {}", String::from_utf8_lossy(&body));
    }
    status
}

#[test]
fn every_table_says_how_it_goes() {
    if !alone() {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let config = place(root.path(), true);
    // what a place makes as it goes, beside its first tables
    crate::threads::activation::retire(&config, "ancien").unwrap();
    let db = Connection::open(&config.outbox.db_path).unwrap();
    let mut statement = db
        .prepare("SELECT name FROM sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%'")
        .unwrap();
    let there: BTreeSet<String> = statement.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
    let known: BTreeSet<String> = TABLES.iter().map(|(name, _)| name.to_string()).collect();
    assert_eq!(known.len(), TABLES.len(), "a table twice in TABLES");
    let missing: Vec<_> = there.difference(&known).collect();
    assert!(missing.is_empty(), "say in erase.rs `TABLES` how these go when an agent is deleted: {missing:?}");
    let unseen: Vec<_> = known.difference(&there).collect();
    assert!(unseen.is_empty(), "no longer in bridge.db: {unseen:?}");
}

/// The rows of replies and reactions in a thread whose id starts so.
fn bubbles(config: &Config, thread: &str) -> [i64; 4] {
    let db = Connection::open(&config.outbox.db_path).unwrap();
    ["bubble_sources", "bubble_quotes", "bubble_signs", "bubble_links"].map(|table| {
        db.query_row(&format!("SELECT count(*) FROM {table} WHERE thread LIKE ?||'%'"), [thread], |r| r.get(0)).unwrap()
    })
}

/// The whole deletion of `rose` by its route, every store full.
async fn an_agent_deleted(offer: bool) {
    let root = tempfile::tempdir().unwrap();
    let config = place(root.path(), offer);
    fill(root.path(), false);
    all_filled(root.path());
    let state = started(&config);
    let before = words(root.path());
    assert!(of(&before, "rose").len() > 90, "{}", before.len());
    assert_eq!(delete(&state, "/agents/rose").await, 204);
    let after = words(root.path());
    assert_eq!(of(&after, "rose"), BTreeSet::new(), "left on the disk");
    assert_eq!((bubbles(&config, "t-rose-"), bubbles(&config, "t-lilas-")), ([0; 4], [3; 4]), "replies and reactions");
    let lost: Vec<_> = of(&before, "lilas").difference(&after).cloned().collect();
    assert!(lost.is_empty(), "the other agent lost {lost:?}");
    // nothing of it stands up again by itself, nor from memory
    round(&state, &mut true).await;
    crate::msg_queue::queues_of(&state).forget_sessions("lilas", &[]);
    assert_eq!(of(&words(root.path()), "rose"), BTreeSet::new());
    let mut free = Vec::new();
    crate::threads::activation::reserve_profile_ids(&state.config(), &mut free).unwrap();
    assert_eq!(free.iter().any(|n| n == "rose"), offer, "the offer's places never give a name twice");
    assert_eq!(names(&state.config()), ["rose"], "its name is not given again before the second sweep");
}

#[tokio::test]
async fn an_agent_deleted_leaves_no_word_on_a_place_of_the_offer() {
    if alone() {
        an_agent_deleted(true).await;
    }
}

#[tokio::test]
async fn an_agent_deleted_leaves_no_word_at_home() {
    if alone() {
        an_agent_deleted(false).await;
    }
}

// -- one conversation -----------------------------------------------------------------------------------------------------

/// `rose`'s conversation `which` deleted by its route: its words go, and only them.
async fn a_conversation_deleted(offer: bool, which: &str) {
    let root = tempfile::tempdir().unwrap();
    let config = place(root.path(), offer);
    fill(root.path(), false);
    let state = started(&config);
    let before = words(root.path());
    assert_eq!(delete(&state, &format!("/threads/{}?agent=rose", thread("rose", which))).await, 204);
    let after = words(root.path());
    let mine = format!("rose.{which}");
    let left: Vec<String> = of(&after, &mine).into_iter().collect();
    let mut stays = vec![word("rose", which, "job-running")]; // a task still at work ends first
    if which == "main" {
        stays.push(word("rose", which, "posted")); // the reports filed there stay, and the agent is still told of them
    }
    assert_eq!(left, stays);
    assert_eq!((bubbles(&config, &thread("rose", which)), bubbles(&config, "t-rose-")), ([0; 4], [2; 4]));
    let lost: Vec<_> = before.difference(&after).filter(|w| !w.starts_with(&format!("MOT.{mine}."))).collect();
    assert!(lost.is_empty(), "not of this conversation: {lost:?}");
    assert!(after.contains(&word("rose", "report", "outbox")), "a routine's report");
    assert!(read(&config).unwrap().conversations.is_empty());
}

#[tokio::test]
async fn a_conversation_deleted_takes_its_words_only_on_a_place_of_the_offer() {
    if alone() {
        a_conversation_deleted(true, "side").await;
        // serving is once per process: `main` below
    }
}

#[tokio::test]
async fn the_main_conversation_deleted_starts_again_empty_on_a_place_of_the_offer() {
    if alone() {
        a_conversation_deleted(true, "main").await;
    }
}

#[tokio::test]
async fn a_conversation_deleted_takes_its_words_only_at_home() {
    if alone() {
        a_conversation_deleted(false, "side").await;
        a_conversation_deleted(false, "main").await;
    }
}

/// A routine's run is a conversation too: deleted, its report filed in the main one stays there.
#[tokio::test]
async fn a_routines_run_deleted_leaves_its_report_in_the_main_conversation() {
    let root = tempfile::tempdir().unwrap();
    let config = place(root.path(), false);
    fill(root.path(), false);
    let state = started(&config);
    let sessions = vec![session("rose", "routine")];
    let of = Conversation { thread: thread("rose", "routine"), kind: "routine".into(), sessions };
    run(&state, &Gone::conversation("rose", of)).await.unwrap();
    let after = words(root.path());
    assert!(after.contains(&word("rose", "routine", "outbox")));
    assert!(!after.contains(&word("rose", "routine", "live-calls")));
}

// -- its shares (read_shares.rs) ---------------------------------------------------------------------------------------------

/// A guichet that answers `status`, and the stop orders it got (« path writer »).
async fn guichet(status: std::sync::Arc<std::sync::atomic::AtomicU16>) -> (String, std::sync::Arc<Mutex<Vec<String>>>) {
    let got = std::sync::Arc::new(Mutex::new(Vec::new()));
    let orders = got.clone();
    let app = axum::Router::new().fallback(move |request: axum::extract::Request| {
        let (orders, status) = (orders.clone(), status.clone());
        async move {
            let writer = request.headers()["authorization"].to_str().unwrap().trim_start_matches("Bearer ").to_string();
            orders.lock().unwrap().push(format!("{} {} {writer}", request.method(), request.uri().path()));
            axum::http::StatusCode::from_u16(status.load(std::sync::atomic::Ordering::SeqCst)).unwrap()
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    (url, got)
}

fn kept(root: &Path, part: &str) -> BTreeSet<String> {
    let all: Value = serde_json::from_slice(&std::fs::read(root.join("read-shares.json")).unwrap()).unwrap();
    all[part].as_object().map(|m| m.keys().cloned().collect()).unwrap_or_default()
}

/// Deleting what it shows ends a share at once here, and at the guichet as soon as it answers: not reached the first
/// time, then the bridge started again. The others go on.
async fn its_shares_end(path: &str, over: &[&str]) {
    use std::sync::atomic::Ordering::SeqCst;
    let root = tempfile::tempdir().unwrap();
    let config = place(root.path(), false);
    fill(root.path(), false);
    let status = std::sync::Arc::new(std::sync::atomic::AtomicU16::new(503));
    let (url, got) = guichet(status.clone()).await;
    let file = root.path().join("read-shares.json");
    std::fs::write(&file, std::fs::read_to_string(&file).unwrap().replace("http://127.0.0.1:1", &url)).unwrap();
    let before = kept(root.path(), "shares");
    let over: BTreeSet<String> = over.iter().map(|id| format!("share-{id}")).collect();
    assert!(over.is_subset(&before) && before.len() == 8, "{before:?}");

    let state = started(&config);
    assert_eq!(delete(&state, path).await, 204);
    let left: BTreeSet<String> = before.difference(&over).cloned().collect();
    assert_eq!(kept(root.path(), "shares"), left, "over here at once");
    assert_eq!(kept(root.path(), "stopping"), over, "the guichet couldn't take it: kept");
    for _ in 0..200 {
        if got.lock().unwrap().len() >= over.len() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let orders: BTreeSet<String> = over.iter().map(|id| format!("DELETE /v1/rshares/{id} writer-{id}")).collect();
    assert_eq!(got.lock().unwrap().iter().cloned().collect::<BTreeSet<_>>(), orders, "asked at once, not a round later");
    assert_eq!(kept(root.path(), "stopping"), over);

    drop(state);
    let again = started(&config);
    got.lock().unwrap().clear();
    status.store(200, SeqCst);
    crate::read_shares::tell_stopped(&again).await;
    assert_eq!(got.lock().unwrap().iter().cloned().collect::<BTreeSet<_>>(), orders);
    assert_eq!((kept(root.path(), "stopping"), kept(root.path(), "shares")), (BTreeSet::new(), left));
    got.lock().unwrap().clear();
    crate::read_shares::tell_stopped(&again).await;
    assert!(got.lock().unwrap().is_empty(), "told once");
}

#[tokio::test]
async fn a_conversation_deleted_ends_its_share() {
    its_shares_end(&format!("/threads/{}?agent=rose", thread("rose", "side")), &["rose-side-false"]).await;
}

#[tokio::test]
async fn the_main_conversation_deleted_ends_the_whole_threads_share_too() {
    its_shares_end(&format!("/threads/{}?agent=rose", thread("rose", "main")), &["rose-main-false", "rose-main-true"]).await;
}

#[tokio::test]
async fn an_agent_deleted_ends_all_its_shares() {
    let all = ["rose-main-false", "rose-main-true", "rose-side-false", "rose-routine-false"];
    its_shares_end("/agents/rose", &all).await;
}

/// What is not a deletion of it leaves a share: another agent's session of the same name, a whole thread shared since
/// its main conversation started again (the deletion taken up again after a stop).
#[test]
fn a_share_made_since_or_of_another_stays() {
    let root = tempfile::tempdir().unwrap();
    let config = place(root.path(), false);
    fill(root.path(), false);
    let mut of = Conversation { thread: "t".into(), kind: "main".into(), sessions: vec![session("lilas", "side")] };
    let before = kept(root.path(), "shares");
    crate::read_shares::erase(&config, &Gone { agent: "rose".into(), of: Some(of.clone()), at: 0.5 }).unwrap();
    assert_eq!(kept(root.path(), "shares"), before);
    of.kind = "routine".into();
    crate::read_shares::erase(&config, &Gone::conversation("rose", of)).unwrap();
    assert_eq!(kept(root.path(), "shares"), before);
}

// -- a stop in the middle -------------------------------------------------------------------------------------------------

fn journal(config: &Config, text: &str) {
    std::fs::write(journal_path(config), text).unwrap();
}

/// Out of the configuration, as a stop right after leaves it.
fn out(config: &mut Config, name: &str) {
    config.agents.shift_remove(name);
    let file = config.source_path.clone().unwrap();
    let text = std::fs::read_to_string(&file).unwrap();
    let kept: Vec<&str> = text.split("\n[").filter(|part| !part.starts_with(&format!("agents.{name}]"))).collect();
    std::fs::write(&file, kept.join("\n[")).unwrap();
}

#[tokio::test]
async fn a_deletion_cut_short_is_finished_at_the_next_start_wherever_it_stopped() {
    for stopped in ["just asked", "folder gone", "out of the configuration", "files gone", "rows half gone", "swept"] {
        let root = tempfile::tempdir().unwrap();
        let mut config = place(root.path(), false);
        fill(root.path(), false);
        let before = words(root.path());
        let phase = match stopped {
            "just asked" | "folder gone" => "asked",
            "swept" => "swept",
            _ => "gone",
        };
        if stopped != "just asked" {
            std::fs::remove_dir_all(root.path().join("home/profiles/rose")).unwrap();
        }
        if phase != "asked" {
            out(&mut config, "rose");
        }
        if stopped == "files gone" {
            files(&config, &Gone::agent("rose")).unwrap();
        }
        if stopped == "rows half gone" {
            let db = Connection::open(&config.outbox.db_path).unwrap();
            db.pragma_update(None, "secure_delete", "ON").unwrap();
            db.execute_batch("DELETE FROM outbox WHERE agent='rose'; DELETE FROM threads WHERE agent='rose'").unwrap();
        }
        journal(&config, &json!({"agents": {"rose": {"phase": phase, "at": 1.0}}, "past": 1.0}).to_string());
        let state = started(&config);
        assert!(crate::agents_admin::plan_agent(&config, &crate::agents_admin::NewAgent {
            name: "Rose".into(), kind: Some("daily".into()), ..Default::default()
        }).is_ok_and(|p| p.profile != "rose"), "{stopped}: a new agent would find its words");
        round(&state, &mut true).await;
        let after = words(root.path());
        assert_eq!(of(&after, "rose"), BTreeSet::new(), "{stopped}");
        assert_eq!(of(&after, "lilas"), of(&before, "lilas"), "{stopped}");
        assert!(!state.config().agents.contains_key("rose"), "{stopped}");
        assert!(!std::fs::read_to_string(config.source_path.as_ref().unwrap()).unwrap().contains("agents.rose"));
        assert!(state.config().agents.contains_key("lilas"), "{stopped}");
        // the second sweep: what a turn still ending wrote meanwhile
        if stopped != "swept" {
            assert_eq!(read(&config).unwrap().agents["rose"].phase, Phase::Swept, "{stopped}");
            Data(root.path().into()).text("queue/rose.json", &word("rose", "main", "late"));
            round(&state, &mut true).await;
            assert_eq!(names(&config), ["rose"], "{stopped}: too soon");
            change(&config, |j| j.agents.get_mut("rose").unwrap().at -= AGAIN_SECONDS + 1.0).unwrap();
            round(&state, &mut true).await;
        }
        assert!(names(&config).is_empty(), "{stopped}");
        assert_eq!(of(&words(root.path()), "rose"), BTreeSet::new(), "{stopped}");
    }
}

#[tokio::test]
async fn an_agent_put_back_by_hand_is_living_whatever_the_journal_says() {
    let root = tempfile::tempdir().unwrap();
    let config = place(root.path(), false);
    fill(root.path(), false);
    let before = words(root.path());
    for phase in ["gone", "swept"] {
        journal(&config, &json!({"agents": {"rose": {"phase": phase, "at": 1.0}}, "past": 1.0}).to_string());
        round(&started(&config), &mut true).await;
        assert_eq!(words(root.path()), before);
        assert!(names(&config).is_empty());
    }
}

#[tokio::test]
async fn a_conversation_cut_short_is_finished_and_what_came_since_stays() {
    let root = tempfile::tempdir().unwrap();
    let config = place(root.path(), false);
    fill(root.path(), false);
    let entry = json!({"agent": "rose", "at": crate::py::time_time(), "of": {"thread": thread("rose", "main"),
        "kind": "main", "sessions": [session("rose", "main")]}});
    journal(&config, &json!({"conversations": [entry], "past": 1.0}).to_string());
    let db = Connection::open(&config.outbox.db_path).unwrap();
    db.execute("INSERT INTO thread_sends VALUES('rose','new',?,?,NULL,NULL,'2099-01-01T00:00:00.000Z')",
        [thread("rose", "main"), word("rose", "since", "thread_sends")]).unwrap();
    round(&started(&config), &mut true).await;
    let after = words(root.path());
    assert_eq!(of(&after, "rose.main").len(), 2, "its task at work and its reports: {after:?}");
    assert!(after.contains(&word("rose", "since", "thread_sends")));
    assert!(read(&config).unwrap().conversations.is_empty());
}

#[tokio::test]
async fn a_journal_that_cant_be_read_erases_nothing() {
    let root = tempfile::tempdir().unwrap();
    let mut config = place(root.path(), false);
    fill(root.path(), false);
    out(&mut config, "rose");
    std::fs::remove_dir_all(root.path().join("home/profiles/rose")).unwrap();
    let before = words(root.path());
    journal(&config, "{\"agents\": {\"ro");
    round(&started(&config), &mut true).await;
    assert_eq!(words(root.path()), before);
}

// -- the agents deleted before ----------------------------------------------------------------------------------------------

/// `rose` deleted by a version before 1.3.1: its folder and its section gone, its words everywhere else.
fn deleted_before(root: &Path, config: &mut Config) {
    fill(root, true);
    out(config, "rose");
    std::fs::remove_dir_all(root.join("home/profiles/rose")).unwrap();
    let db = Connection::open(&config.outbox.db_path).unwrap();
    // a conversation deleted then: its row is gone, its words still in the file
    db.execute("DELETE FROM outbox WHERE id=?", [format!("o-{}", thread("rose", "side"))]).unwrap();
}

#[tokio::test]
async fn what_an_agent_deleted_before_left_is_erased_once() {
    let root = tempfile::tempdir().unwrap();
    let mut config = place(root.path(), false);
    deleted_before(root.path(), &mut config);
    let before = words(root.path());
    assert!(of(&before, "rose").len() > 80);
    round(&started(&config), &mut true).await;
    let after = words(root.path());
    assert_eq!(of(&after, "rose"), BTreeSet::new());
    assert_eq!(of(&after, "lilas"), of(&before, "lilas"));
    assert!(read(&config).unwrap().past.is_some());
    // once: what comes later is not looked at again
    Data(root.path().into()).text("queue/rose.json", &word("rose", "main", "later"));
    round(&started(&config), &mut true).await;
    assert_eq!(of(&words(root.path()), "rose").len(), 1);
}

#[tokio::test]
async fn what_an_agent_deleted_before_left_is_erased_on_a_place_of_the_offer_its_name_kept() {
    if !alone() {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let mut config = place(root.path(), true);
    deleted_before(root.path(), &mut config);
    round(&started(&config), &mut true).await;
    let after = words(root.path());
    assert_eq!(of(&after, "rose"), BTreeSet::new());
    assert!(of(&after, "lilas").len() > 80);
    let mut taken = Vec::new();
    crate::threads::activation::reserve_profile_ids(&config, &mut taken).unwrap();
    assert!(taken.iter().any(|n| n == "rose"));
}

#[tokio::test]
async fn in_doubt_nothing_of_the_past_is_touched() {
    if !alone() {
        return; // it changes HOME
    }
    type Doubt = (&'static str, bool, fn(&Path, &mut Config));
    // (what, whether the pass is over: the name counted as left; else it is looked at again later)
    let doubts: &[Doubt] = &[
        ("its folder is still there", true, |root, _| {
            std::fs::create_dir_all(root.join("home/profiles/rose")).unwrap();
        }),
        ("a space of its own", true, |root, _| std::fs::create_dir_all(root.join("own-spaces/rose")).unwrap()),
        ("written in the configuration since", true, |root, _| {
            let file = root.join("bridge.toml");
            let text = std::fs::read_to_string(&file).unwrap();
            std::fs::write(&file, format!("{text}\n[agents.rose]\nhermes_url = \"x\"\n")).unwrap();
        }),
        ("the configuration can't be read", true, |root, _| std::fs::write(root.join("bridge.toml"), "[agents").unwrap()),
        ("being prepared", true, |root, _| {
            std::fs::write(root.join("agents-preparing.json"), r#"[{"id": "rose"}]"#).unwrap();
        }),
        ("the other agent's folder is out of sight", false, |root, _| {
            std::fs::rename(root.join("home/profiles/lilas"), root.join("home/profiles-lilas")).unwrap();
        }),
        ("the other agent's folder is empty", false, |root, _| {
            std::fs::remove_dir_all(root.join("home/profiles/lilas")).unwrap();
            std::fs::create_dir_all(root.join("home/profiles/lilas")).unwrap();
        }),
        ("a personal Hermes", false, |_, config| config.hermes.coexist_hermes = true),
        ("a Hermes there before", false, |root, _| {
            std::fs::write(root.join("existing-hermes.json"), r#"{"preexisting":true}"#).unwrap();
        }),
        ("set up by hand", false, |_, config| config.hermes = Default::default()),
        ("a restoration", false, |root, config| {
            config.setup_file = Some(root.join("setup/setup.json").display().to_string());
            std::fs::create_dir_all(root.join("setup")).unwrap();
            std::fs::write(root.join("setup/restoring.json"), "{}").unwrap();
        }),
        ("an import", false, |root, _| {
            let folder = root.join("person").join(crate::place_import::FOLDER);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("progress.json"), r#"{"step": "agents"}"#).unwrap();
        }),
    ];
    for (doubt, over, make) in doubts {
        let root = tempfile::tempdir().unwrap();
        // this test's own process
        unsafe { std::env::set_var("HOME", root.path().join("person")) };
        let mut config = place(root.path(), false);
        deleted_before(root.path(), &mut config);
        make(root.path(), &mut config);
        // relatives' agents, spares: never deleted agents
        let db = Connection::open(&config.outbox.db_path).unwrap();
        for name in ["tulipe__cousins", &crate::agent_pool::new_id(), "default", "Pas Un Nom"] {
            db.execute("INSERT INTO outbox(id,agent,text,created_at) VALUES(?1,?1,?2,'x')",
                [name, &word("ailleurs", "own", "outbox")]).unwrap();
        }
        let before = words(root.path());
        round(&started(&config), &mut true).await;
        let mut after = words(root.path());
        // its free space alone was written anew
        after.insert(word("rose", "side", "outbox"));
        assert_eq!(after, before, "{doubt}");
        assert_eq!(read(&config).unwrap().past.is_some(), *over, "{doubt}");
    }
}

#[tokio::test]
async fn while_the_place_moves_nothing_is_erased() {
    if !alone() {
        return; // moving is known once per process
    }
    let root = tempfile::tempdir().unwrap();
    let mut config = place(root.path(), false);
    deleted_before(root.path(), &mut config);
    journal(&config, &json!({"agents": {"rose": {"phase": "gone", "at": 1.0}}}).to_string());
    std::fs::write(root.path().join("place-move.json"), r#"{"state": "draining"}"#).unwrap();
    let before = words(root.path());
    round(&started(&config), &mut true).await;
    assert_eq!(words(root.path()), before);
    assert_eq!(names(&config), ["rose"]);
}
