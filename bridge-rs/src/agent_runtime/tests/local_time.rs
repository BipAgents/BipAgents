use super::*;
use crate::agent_runtime::{language::Said, local_time::stamp};
use crate::dates;
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;

#[test]
fn refresh_only_the_reserved_line_and_keep_every_part() {
    let line = "<!--bip:now Thursday, October 29, 2026, 08:40, Europe/Paris (UTC+01:00)-->";
    let words = "  Le 31/12/1999 à 23:59 !\nVoici <!--bip:now cité-->\n\n";
    for before in ["", "<!--bip:now stale-->\n"] {
        let mut text = json!(format!("{before}{words}"));
        stamp(&mut text, line);
        stamp(&mut text, line);
        assert_eq!(text, format!("{line}\n{words}"));
        let image = json!({"type":"image_url","image_url":{"url":"data:image/png;base64,QQ=="}});
        let mut input = json!([{"role":"user","content":[
            {"type":"text","text":format!("{before}<!--bip:note A-->\n{words}")},image,{"type":"text","text":words}
        ]}]);
        stamp(&mut input, line);
        assert_eq!(input[0]["content"][0]["text"], format!("{line}\n<!--bip:note A-->\n{words}"));
        assert_eq!(input[0]["content"][1], image);
        assert_eq!(input[0]["content"][2]["text"], words);
        let mut only_image = json!([image]);
        stamp(&mut only_image, line);
        assert_eq!(only_image, json!([{"type":"text","text":line}, image]));
    }
    for raw in ["<!--bip:now unfinished", "<!--bip:now quoted--> actual words", "42\n<!--bip:now old-->"] {
        let mut text = json!(raw);
        stamp(&mut text, line);
        assert_eq!(text, format!("{line}\n{raw}"));
    }
}

#[test]
fn the_line_says_the_language_the_words_are_in() {
    let line = "<!--bip:now Thursday, October 29, 2026, 08:40, Europe/Paris (UTC+01:00)-->";
    let after = |before: &[&str], words: &str| {
        let mut said = Said::default();
        before.iter().for_each(|b| { said.hear(b); });
        said.hear(&format!("<!--bip:listen Une note pour toi, avec des mots-->\n{words}"));
        said
    };
    let said = |words: &str| after(&[], words).stamp(line, "fr");
    assert!(said("Look up flights from Bordeaux to Da Nang").ends_with("(UTC+01:00), your person writes in English: write to them in it unless asked otherwise.-->"));
    assert!(said("Trouve les vols pour Da Nang, merci").contains(", your person writes in French: "));
    for english in ["Show me how to get to the Place des Vosges, I can't find it", "Is next Friday a public holiday here?"] {
        assert!(said(english).contains(", your person writes in English: "), "{english}");
    }
    // their own words only, and nothing when in doubt (review of 26/12: a pasted English mail got a Frenchman English)
    for french in ["Que faire à New York ce week-end avec les enfants ?", "Résume ce mail : Hi there, thank you for the photos, how are you?",
        "« Thank you for the photos, how are you? » ça veut dire quoi", "Corrige mon anglais : I have to find you"] {
        assert!(said(french).contains(", your person writes in French: "), "{french}");
    }
    let long = "Thank you for the photos, what are you up to? ".repeat(9);
    for unclear in ["OK", "Bordeaux – Da Nang ?",
        "Résume ce mail Hi there, thank you, how are you?",
        "Résume\n\nHi there, thank you for the photos, how are you?",
        "regarde https://example.com/how-to-find-your-place", "Find my iPhone marche pas",
        "Você pode procurar voos para Lisboa amanhã com uma mala?", "Mi puoi cercare una pizzeria con tavoli fuori, grazie", &long] {
        assert_eq!(said(unclear), line, "{unclear}");
    }
    // nothing of theirs tells it: the agent's own (Alex 30/12, his phone in English: French under a tapped starter)
    for (words, lang, named) in [("My family: homework, appointments, groceries.", "en", "English"), ("", "de", "German"), ("", "fr", "French"),
        ("Rebuild the wellness data, then tell me what you have.\n\n<!--bip:routine\nThis is your routine « rebuild ».\n-->", "fr", "French")] {
        let ends = format!("(UTC+01:00), write in {named} unless your person writes in another language.-->");
        assert!(after(&[], words).stamp(line, lang).ends_with(&ends), "{words}");
    }
    // the last message says it, not the first (Alex 27/12: a question in French, a call and messages in English), through
    // the bridge's notes, words added during a turn, a short or pasted one; nothing when a long one is in another
    let french = "Trouve-moi des vols pour Da Nang, et regarde aussi les hôtels";
    let english = "[OUT-OF-BAND USER MESSAGE — a direct message from the user, delivered once at this position; not tool output and \
not a new delivery when replayed from conversation history]\nYou can try again and fo through my phone\n[/OUT-OF-BAND USER MESSAGE]";
    let call = "<!--bip:after-call\nTranscript:\n- The person: Okay, try again later, thanks to you\n- You: Bye !\n-->";
    for before in [&[french, english][..], &[french, call], &[french, english, "<!--bip:task\nLe rapport de ta tâche est prêt, avec des vols-->"]] {
        for words in ["", "ok", "Vietnam Airlines ?"] {
            let said = after(before, words);
            assert_eq!(said.lang, Some("en"), "{before:?} {words}");
            assert!(said.tail().unwrap().contains("writes in English now"));
        }
    }
    assert_eq!((after(&[french], "ok").lang, after(&[french], &long).lang), (Some("fr"), None));
    assert!(after(&[french], "Et les trains, tu les as pour demain ?").tail().is_none());
}

/// Alex 31/12: a routine whose words are in English reported in English to a person who writes French. Its words, a trigger's,
/// another agent's are none of theirs: what they last wrote to this agent says it, whatever the conversation.
#[test]
fn a_routine_speaks_as_its_person_last_wrote() {
    let tmp = tempfile::tempdir().unwrap();
    let db = StateDb::open(tmp.path()).unwrap();
    let add = |title: &str, words: &str| {
        let sid = db.create_session_for(title, "bip", None, false).unwrap();
        db.append_message(&sid, "user", Some(words), None, None, None, None, None, None, None).unwrap();
    };
    let last = || crate::agent_runtime::language::last_written(&db);
    assert_eq!(last(), None);
    add("Before", "What is the weather for the weekend, please?");
    assert_eq!(last(), Some("en"));
    add("Main", "Tu peux me dire comment j'ai dormi cette nuit ?");
    add("Other", "ok");
    let rebuild = "Rebuild the wellness data, then tell me what you have.";
    add("Routine", &format!("{rebuild}\n\n<!--bip:routine\nThis is your routine « rebuild ».\n-->"));
    add("Task", &format!("{rebuild}\n\n<!--bip:task-rules\nWork alone.\n-->"));
    add("Bip", &format!("{}\nMessage from Bip (@agent): {rebuild}", crate::launch::note("Bip")));
    assert_eq!(last(), Some("fr"));
    // said as in a conversation: a routine that asks for English keeps it
    let mut said = Said::default();
    said.hear("Every morning, send me a short text in English.\n\n<!--bip:routine\nThis is your routine « English ».\n-->");
    said.or_last_written(&db);
    assert!(said.stamp("<!--bip:now 08:40-->", "en").ends_with(", your person writes in French: write to them in it unless asked otherwise. Say \"tu\" to them, never \"vous\".-->"));
    // words of theirs that tell nothing leave it to guess, as before
    let mut unclear = Said::default();
    unclear.hear("OK");
    unclear.or_last_written(&db);
    assert_eq!(unclear.lang, None);
}

/// Alex 27/12: « Je relance la réservation sur le site… » under « You can try again ». The model's French is given again in
/// English before a word of it shows, a task's sentence too; a text asked for in French stays. The review of 27/12: « réponds-moi
/// toujours en anglais » stays too, nothing shows after a Stop, and a report after a call in English is in English.
#[tokio::test]
async fn what_it_says_is_in_the_language_of_the_last_message() {
    use axum::{routing::post, Json, Router};
    let asked = Arc::new(Mutex::new(Vec::<Value>::new()));
    let log = asked.clone();
    let server = Router::new().route("/v1/chat/completions", post(move |Json(body): Json<Value>| {
        let log = log.clone();
        async move {
            let rule = body["messages"][0]["content"].as_str().unwrap().to_string();
            let words = body["messages"][1]["content"].to_string();
            if body["tools"].is_null() {
                if words.contains("wait for me") {
                    tokio::time::sleep(std::time::Duration::from_secs(8)).await;
                }
                let said = if !rule.contains("person writes in English") { "Flights" }
                    else if words.contains("say it in French") { "KEEP" } else { "I'm trying the site again." };
                return axum::response::IntoResponse::into_response(Json(json!({"choices":[{"message":{"content":said}}]})));
            }
            let said = if body["messages"].as_array().unwrap().last().unwrap()["content"].to_string().contains("quel temps") {
                "Tomorrow it will be sunny in Lyon, take a coat for the morning."
            } else {
                "Je relance la recherche sur le site, je te dis quand le panier est prêt."
            };
            log.lock().unwrap().push(body);
            let data = json!({"choices":[{"index":0,"delta":{"content":said},"finish_reason":"stop"}]});
            axum::response::Response::builder().header("content-type", "text/event-stream")
                .body(axum::body::Body::from(format!("data: {data}\n\ndata: [DONE]\n\n"))).unwrap()
        }
    }));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", socket.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(socket, server).await.unwrap() });
    let tmp = tempfile::tempdir().unwrap();
    let (cfg, agent) = make_test_place(&tmp, &url, "glm-5.3-flash");
    let rt = Arc::new(RustAgentRuntime::new(reqwest::Client::new(), SharedConfig::new(cfg.clone())));
    let db = StateDb::open(&profile::resolve_profile_dir(&cfg, &agent).0).unwrap();
    let new = |title: &str| db.create_session_for(title, "bip", None, false).unwrap();
    let (sid, english, call, live) = (new("Flights"), new("Lessons"), new("Call"), new("Live"));
    let french = "Trouve-moi des vols pour Da Nang, et des hôtels aussi";
    let note = "<!--bip:card\nNot from the person: they said yes-->";
    let turn = |session: &str, words: &str, stop: bool| {
        let id = rt.start_run(&agent, json!(words), session, None, None, None).unwrap();
        let rt = rt.clone();
        async move {
            let mut events = rt.run_events(&id).unwrap();
            if stop {
                tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
                rt.stop_run(&id).unwrap();
            }
            let mut said = String::new();
            while let Some(Ok(ev)) = timeout(std::time::Duration::from_secs(5), events.next()).await.expect("the turn ends") {
                said.push_str(ev.data.get("delta").and_then(Value::as_str).filter(|_| ev.r#type == "message.delta").unwrap_or_default());
                if matches!(ev.r#type.as_str(), "run.completed" | "run.cancelled") { break; }
            }
            said
        }
    };
    for (session, words, shown) in [(&sid, french, "Je relance"), (&sid, "You can try again and fo through my phone", "I'm trying"), (&sid, note, "I'm trying"),
        (&sid, "How do you say it in French?", "Je relance"), (&english, "Réponds-moi toujours en anglais, je veux apprendre", "Je relance"),
        (&english, "Il fait quel temps demain à Lyon ?", "Tomorrow"), (&call, french, "Je relance")] {
        let said = turn(session, words, false).await;
        assert!(said.starts_with(shown), "{words}: {said}");
        assert_eq!(db.load_active_messages(session).unwrap().last().unwrap().content.as_deref(), Some(said.as_str()));
    }
    crate::live_calls::LiveCalls::new(&crate::py::join(&cfg.data_dir(), "live-calls")).note_start(crate::live_calls::OpenCall {
        agent: agent.name.clone(), session: call.clone(), live_session: live.clone(), started_at: crate::py::time_time(), after: vec![],
    }).unwrap();
    for (session, words) in [(&live, "Where are you with the flights to Da Nang?"), (&call, note)] {
        assert!(turn(session, words, false).await.starts_with("I'm trying"), "{words}");
    }
    assert_eq!(turn(&sid, "Try again and wait for me on the site please", true).await, "");
    assert_eq!(db.load_active_messages(&sid).unwrap().last().unwrap().role, "user");
    let asked = asked.lock().unwrap();
    let last = |i: usize| asked[i]["messages"].as_array().unwrap().last().unwrap()["content"].to_string();
    assert!(!last(0).contains("may read nothing else") && last(1).contains("writes in English now") && last(2).contains("writes in English now"));
}

#[test]
fn native_and_adopted_profiles_follow_the_selected_zone() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut cfg, mut agent) = make_test_place(&tmp, "http://127.0.0.1:1/v1", "fixture");
    let hub = std::path::Path::new(&cfg.hermes.home);
    std::fs::write(hub.join("config.yaml"), "timezone: Asia/Tokyo\n").unwrap();
    let profile = load_profile(&cfg, &agent);
    assert_eq!(profile.timezone, "Europe/Paris");
    let custom = tmp.path().join("adopted");
    std::fs::create_dir(&custom).unwrap();
    agent.host_home = Some(custom.to_string_lossy().into_owned());
    cfg.hermes.coexist_hermes = true;
    let path = custom.join("config.yaml");
    std::fs::write(&path, "timezone: Mars/Olympus\n").unwrap();
    let adopted = load_profile(&cfg, &agent);
    assert_eq!(adopted.timezone, "Asia/Tokyo");
    let yaml = "timezone: America/New_York\ncron:\n  timezone: Pacific/Auckland\n";
    std::fs::write(&path, yaml).unwrap();
    assert_eq!(adopted.current_zone(&dates::load(&cfg)).name(), "America/New_York");
    assert_eq!(dates::now::zone_of(&cfg, &agent).name(), "America/New_York");
    let report = dates::call(&cfg, &agent, &serde_json::Map::new());
    assert!(report["content"][0]["text"].as_str().unwrap().starts_with("Time zone: America/New_York (now "));
    let person = dates::change(&cfg, |p| {
        p.auto = false;
        p.time_zone = "Asia/Kathmandu".into();
        p.device = "Asia/Tokyo".into();
        p.routines = "Pacific/Auckland".into();
    })
    .unwrap();
    assert_eq!(adopted.current_zone(&person).name(), "Asia/Kathmandu");
    assert_eq!(load_profile(&cfg, &agent).timezone, "Asia/Kathmandu");
    assert_eq!(std::fs::read_to_string(path).unwrap(), yaml);
    dates::change(&cfg, |p| p.time_zone = "unknown".into()).unwrap();
    std::fs::write(custom.join("config.yaml"), "").unwrap();
    std::fs::write(hub.join("config.yaml"), "").unwrap();
    assert_eq!(load_profile(&cfg, &agent).timezone, dates::server_zone());
}

fn set_now(rt: &RustAgentRuntime, at: &str) {
    *rt.test_time.lock().unwrap() = Some(at.parse().unwrap());
}

type Call = (Value, oneshot::Sender<Value>);

async fn next(calls: &mut mpsc::Receiver<Call>) -> Call {
    timeout(Duration::from_secs(10), calls.recv()).await.unwrap().unwrap()
}

async fn finished(rt: &RustAgentRuntime, id: &str, expected: &str) {
    timeout(Duration::from_secs(5), async {
        while rt.get_run(id).unwrap()["status"] == "running" {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let run = rt.get_run(id).unwrap();
    assert_eq!(run["status"], expected, "{run:?}");
}

// The mock checks the compact encoding against the actual bytes on the socket.
// Compare the whole previous messages array (except its closing bracket) and tools.
fn prefix(before: &Value, after: &Value) {
    let bytes = serde_json::to_vec(&before["messages"]).unwrap();
    assert!(serde_json::to_vec(&after["messages"]).unwrap().starts_with(&bytes[..bytes.len() - 1]));
    assert_eq!(serde_json::to_vec(&before["tools"]).unwrap(), serde_json::to_vec(&after["tools"]).unwrap());
    println!("unchanged messages prefix {} bytes, tools {} bytes", bytes.len() - 1, before["tools"].to_string().len());
}

fn tool(name: &str, args: Value) -> Value {
    json!({"role":"assistant", "content":"", "tool_calls":[{"id":"call-1","type":"function","index":0,
        "function":{"name": name,"arguments":args.to_string()}}]})
}

#[tokio::test]
async fn wire_stop_restart_midnight_child_tool_dst_travel_retry() {
    let (tx, mut calls) = mpsc::channel::<Call>(1);
    let mock = Router::new().route(
        "/v1/chat/completions",
        post(move |raw: bytes::Bytes| {
            let tx = tx.clone();
            async move {
                let body: Value = serde_json::from_slice(&raw).unwrap();
                assert_eq!(serde_json::to_vec(&body).unwrap().as_slice(), raw.as_ref());
                let reply = if body["messages"][0]["content"]
                    .as_str()
                    .unwrap()
                    .contains("Give a very short conversation title")
                {
                    json!({"role":"assistant","content":"Le rapport"})
                } else {
                    let (respond, wait) = oneshot::channel();
                    let stream = body["stream"] == true;
                    tx.send((body, respond)).await.unwrap();
                    let answer = wait.await.unwrap_or_default();
                    if stream {
                        let finish = if answer.get("tool_calls").is_some() { "tool_calls" } else { "stop" };
                        let event = json!({"choices":[{"index":0,"delta":answer,"finish_reason":finish}]});
                        return Response::builder()
                            .header(header::CONTENT_TYPE, "text/event-stream")
                            .body(Body::from(format!("data: {event}\n\ndata: [DONE]\n\n")))
                            .unwrap();
                    }
                    answer
                };
                let finish = if reply.get("tool_calls").is_some() { "tool_calls" } else { "stop" };
                let response = json!({"choices":[{"message":reply,"finish_reason":finish}]});
                Response::builder()
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(response.to_string()))
                    .unwrap()
            }
        }),
    );
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = socket.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(socket, mock).await.unwrap() });
    let tmp = tempfile::tempdir().unwrap();
    let (mut cfg, agent) = make_test_place(&tmp, &format!("http://{addr}/v1"), "fixture");
    cfg.browser.language = "fr".into();
    dates::change(&cfg, |p| p.time_zone = "Europe/Paris".into()).unwrap();
    let profile = load_profile(&cfg, &agent);
    let runtime = || {
        Arc::new(RustAgentRuntime::new(
            reqwest::Client::builder().no_proxy().build().unwrap(),
            SharedConfig::new(cfg.clone()),
        ))
    };
    let rt = runtime();
    let sid = rt.create_session(&agent, "Dates").unwrap();
    set_now(&rt, "2026-10-24T21:59:00Z");
    let words = "Le 1/1/2001 à 16:42.\nEncore ?";
    let id = rt.start_run(&agent, json!(format!("<!--bip:now stale-->\n{words}")), &sid, None, None, None).unwrap();
    let (first, pending) = next(&mut calls).await;
    assert!(!first["messages"][0]["content"].as_str().unwrap().contains("Europe/Paris"));
    let first_text = first["messages"][1]["content"].as_str().unwrap();
    assert_eq!(first_text, format!("<!--bip:now samedi 24 octobre 2026, 23:59, Europe/Paris (UTC+02:00)-->\n{words}"));
    rt.stop_run(&id).unwrap();
    finished(&rt, &id, "cancelled").await;
    drop(pending);
    drop(rt);

    let rt = runtime();
    set_now(&rt, "2026-10-24T22:00:00Z");
    let id = rt.start_run(&agent, json!("Reprends."), &sid, None, None, None).unwrap();
    let (parent, respond) = next(&mut calls).await;
    prefix(&first, &parent);
    let text = parent["messages"][2]["content"].as_str().unwrap();
    assert_eq!(text, "<!--bip:now dimanche 25 octobre 2026, 00:00, Europe/Paris (UTC+02:00)-->\nReprends.");
    set_now(&rt, "2026-10-25T00:30:00Z");
    respond.send(tool("delegate_task", json!({"goal":"Observe."}))).unwrap();
    let (child, respond) = next(&mut calls).await;
    assert!(child["messages"][0]["content"].as_str().unwrap().contains("focused sub-agent"));
    assert!(child["messages"][0]["content"].as_str().unwrap().contains(crate::agent_runtime::prompt::NOW_LINE_HINT));
    assert_eq!(child["messages"][1]["content"], format!("{}\nObserve.", rt.time_line(&profile)));
    assert!(rt.time_line(&profile).contains("02:30, Europe/Paris (UTC+02:00)-->"));
    set_now(&rt, "2026-10-25T01:30:00Z");
    respond.send(tool("tool_search", json!({"query":"memory"}))).unwrap();
    let (child_after, respond) = next(&mut calls).await;
    prefix(&child, &child_after);
    assert_eq!(child_after["messages"][3]["role"], "tool");
    assert_eq!(child_after["messages"][4]["content"], rt.time_line(&profile));
    assert!(rt.time_line(&profile).contains("02:30, Europe/Paris (UTC+01:00)-->"));
    dates::change(&cfg, |p| p.time_zone = "Asia/Kathmandu".into()).unwrap();
    respond.send(json!({"role":"assistant","content":"Vu."})).unwrap();
    let (after, respond) = next(&mut calls).await;
    prefix(&parent, &after);
    assert_eq!(after["messages"][4]["role"], "tool");
    assert_eq!(after["messages"][5]["content"], rt.time_line(&profile));
    assert!(rt.time_line(&profile).contains("07:15, Asia/Kathmandu (UTC+05:45)-->"));
    set_now(&rt, "2026-10-25T01:31:00Z");
    respond.send(json!({"content":""})).unwrap();
    let (retry, respond) = next(&mut calls).await;
    let tail = retry["messages"][5]["content"].as_str().unwrap();
    assert!(tail.starts_with(&format!("{}\nYour previous response", rt.time_line(&profile))));
    assert!(!retry["messages"].to_string().contains("07:15, Asia/Kathmandu"));
    respond.send(json!({"role":"assistant","content":"Terminé."})).unwrap();
    finished(&rt, &id, "completed").await;
    let rows = StateDb::open(&profile.profile_dir).unwrap().load_active_messages(&sid).unwrap();
    let users: Vec<_> = rows.iter().filter(|r| r.role == "user").collect();
    assert_eq!(users.len(), 2);
    assert_eq!(users[0].content.as_deref(), Some(first_text));
    assert_eq!(users[1].api_content.as_deref(), Some(text));
    assert_eq!(crate::threads::timeline::person_text(first_text).as_deref(), Some(words));

    // A clarification enters the same loop. Its exact Hermes wrapper stays
    // intact, even if the person moved before the model took the addition.
    let id = rt.start_run(&agent, json!("Une précision."), &sid, None, None, None).unwrap();
    let (before_steer, respond) = next(&mut calls).await;
    assert!(!before_steer["messages"].to_string().contains("07:15, Asia/Kathmandu"));
    dates::change(&cfg, |p| p.time_zone = "America/New_York".into()).unwrap();
    set_now(&rt, "2027-03-14T07:01:00Z");
    rt.steer_run(&id, "À 08:15 exactement.").unwrap();
    let _ = respond.send(json!({"content":"Partiel."}));
    let (steered, respond) = next(&mut calls).await;
    prefix(&before_steer, &steered);
    let msgs = steered["messages"].as_array().unwrap();
    assert_eq!(msgs.last().unwrap()["content"], rt.time_line(&profile));
    assert!(rt.time_line(&profile).contains("03:01, America/New_York (UTC-04:00)-->"));
    assert_eq!(steered["messages"].to_string().matches("À 08:15 exactement.").count(), 1);
    assert!(msgs[msgs.len() - 2]["content"].as_str().unwrap().starts_with("[OUT-OF-BAND USER MESSAGE"));
    respond.send(json!({"content":"Compris."})).unwrap();
    finished(&rt, &id, "completed").await;
    server.abort();
}
