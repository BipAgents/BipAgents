//! Synthetic archives only (no real mail), a fake model answering canned JSON.

use super::*;
use crate::archives::extract::Doc;
use crate::config::AgentConfig;

fn doc(title: &str, sender: &str, date: &str, text: &str) -> Doc {
    Doc { title: title.into(), sender: sender.into(), date: date.into(), text: text.into() }
}

fn index_with(dir: &Path, docs: &[(&str, Doc)]) -> Index {
    let index = Index::open(&dir.join("i.sqlite")).unwrap();
    for (loc, d) in docs {
        index.insert(loc, loc, 1, 1, "note", d, 1).unwrap();
    }
    index
}

#[test]
fn the_pre_filter_keeps_likely_records_and_leaves_adverts() {
    let dir = tempfile::tempdir().unwrap();
    let index = index_with(
        dir.path(),
        &[
            ("order.md", doc("Votre commande n°123", "Boutique", "2024-05-02", "Merci, 1 299 €")),
            ("note.md", doc("Idées de week-end", "", "2024-06-01", "Aller voir la mer, lire")),
            ("promo.md", doc("Newsletter : soldes d'été", "Shop", "2024-07-01", "Tout à -50 %")),
            (
                "phrase.md",
                doc("Bonjour", "Garage", "2023-01-02", "Votre numéro de commande est le X12, total TTC 89 €"),
            ),
            (
                "promo-order.md",
                doc("Promo : votre commande est partie", "Shop", "2022-03-03", "Numéro de commande : AB12"),
            ),
            ("insurance.md", doc("Attestation d'assurance habitation", "Assureur", "2021-01-05", "Contrat")),
            ("undated.md", doc("Facture électricité", "Énergie", "", "Montant total 42 €")),
        ],
    );
    let kept: Vec<String> = candidates(&index).unwrap().into_iter().map(|r| r.hit.loc).collect();
    // the oldest first, those without a date last; the advert left out, the advert with an order number kept
    assert_eq!(kept, vec!["insurance.md", "promo-order.md", "phrase.md", "order.md", "undated.md"]);
    let all: Vec<Row> = (0..10)
        .map(|i| Row { id: i, hit: index.rows().unwrap()[0].hit.clone(), category: "other".into(), size: 0, mtime: 0 })
        .collect();
    let picked: Vec<i64> = spread(all.clone(), 3).into_iter().map(|r| r.id).collect();
    assert_eq!(picked, vec![1, 5, 8]);
    assert_eq!(spread(all, 20).len(), 10);
}

const TEXT: &str = "Commande du 2 mai 2024 chez Boutique Cycles : vélo électrique, 1 299,00 €. \
Contrat habitation n° HAB-2024-778, Assureur Durand. Réservation ABC123 hôtel à Lisbonne.";

/// One record of the answer checked against its document: Ok((type, fields)) or Err(why). A field that tells health is
/// never in it ([`check_split`]).
fn check(value: &Value, text: &str, doc_date: &str) -> Result<(&'static Kind, Dict), String> {
    let (kind, shared, _) = check_split(value, text, doc_date)?;
    shared.map(|fields| (kind, fields)).ok_or_else(|| format!("{} without its main fields", kind.id))
}

#[test]
fn records_are_checked_against_their_document() {
    let ok = |v: Value| check(&v, TEXT, "2024-05-02");
    let err = |v: Value| match check(&v, TEXT, "2024-05-02") {
        Ok(_) => panic!("accepted"),
        Err(why) => why,
    };
    let (kind, fields) = ok(json!({"type": "purchase", "fields": {"date": "2024-05-02", "item": "Vélo électrique",
        "store": "Boutique Cycles", "price": "1 299,00 €"}}))
    .unwrap();
    assert_eq!(kind.id, "purchase");
    assert_eq!(fields["price"], json!("1 299,00 €"));
    // an invented field rejects the whole record
    assert!(err(json!({"type": "purchase", "fields": {"item": "Vélo", "colour": "rouge"}})).contains("colour"));
    assert!(ok(json!({"type": "purchase", "fields": {"item": "Vélo", "source": "x"}})).is_err());
    assert!(err(json!({"type": "receipt", "fields": {"item": "Vélo"}})).contains("unknown type"));
    // values that must come from the document
    assert!(ok(json!({"type": "contract", "fields": {"what": "habitation", "number": "HAB-2024-999"}})).is_err());
    let (_, c) = ok(json!({"type": "contract", "fields": {"what": "habitation", "number": "hab 2024 778"}})).unwrap();
    assert_eq!(c["number"], json!("hab 2024 778"));
    assert!(err(json!({"type": "purchase", "fields": {"item": "Vélo", "price": "999 €"}})).contains("price"));
    assert!(err(json!({"type": "purchase", "fields": {"item": "Trottinette"}})).contains("item"));
    assert!(ok(json!({"type": "booking", "fields": {"what": "hôtel", "reference": "ZZZ999"}})).is_err());
    // a card number is never kept; a date whose year isn't in the document is dropped
    assert!(ok(json!({"type": "booking", "fields": {"what": "hôtel", "reference": "4970 1012 3456 7890"}})).is_err());
    let (_, p) = ok(
        json!({"type": "purchase", "fields": {"item": "vélo", "date": "2019-01-01", "store": "4970 1012 3456 7890"}}),
    )
    .unwrap();
    assert!(!p.contains_key("date") && !p.contains_key("store"));
    // incomplete records
    assert!(ok(json!({"type": "purchase", "fields": {"store": "Boutique Cycles"}})).is_err());
    assert!(ok(json!({"type": "purchase", "fields": {"item": ["vélo"]}})).is_err());
    assert!(sensitive("FR76 3000 6000 0112 3456 7890 189") && !sensitive("HAB-2024-778"));
}

/// Model bench of 01/12 (carnet-no-health): health never reaches the Carnet from a model's extraction either: a
/// doctor's booking, a medicine from the pharmacy are left out; an insurance named « santé » is a contract, kept; a
/// purchase whose shop tells health keeps its item, without the shop (review: never a whole record for one word).
#[test]
fn health_records_are_left_out() {
    let text = "Doctolib : rendez-vous confirmé le 3 décembre 2026 à 10 h avec le Dr Martin, cardiologue, Clinique du \
Parc. Pharmacie du Centre, 2 mai 2024 : Doliprane 1000 mg, 3,50 €. Mutuelle santé Harmonie, contrat n° MS-778-2024. \
Commande du 2 mai 2024 chez Boutique Cycles : casque de vélo, 49,00 €.";
    let at = |v: Value| check(&v, text, "2024-05-02");
    assert!(at(json!({"type": "booking", "fields": {"date": "2026-12-03", "what": "Consultation cardiologue",
        "provider": "Clinique du Parc"}}))
    .is_err());
    assert!(at(json!({"type": "purchase", "fields": {"item": "Doliprane 1000 mg", "store": "Pharmacie du Centre",
        "price": "3,50 €"}}))
    .is_err());
    assert!(at(json!({"type": "contract", "fields": {"what": "Mutuelle santé", "provider": "Harmonie",
        "number": "MS-778-2024"}}))
    .is_ok());
    assert!(at(json!({"type": "purchase", "fields": {"item": "Casque de vélo", "store": "Boutique Cycles",
        "price": "49,00 €"}}))
    .is_ok());
    let text = "Centre dentaire du Parc, 2 mai 2024 : brosse à dents électrique, 59,00 €. Enceinte JBL, 89,00 €.";
    let (_, kept) = check(&json!({"type": "purchase", "fields": {"item": "Brosse à dents électrique",
        "store": "Centre dentaire du Parc", "price": "59,00 €"}}), text, "2024-05-02")
    .unwrap();
    assert!(kept.contains_key("item") && !kept.contains_key("store"), "{kept:?}");
    let speaker = json!({"type": "purchase", "fields": {"item": "Enceinte JBL", "price": "89,00 €"}});
    assert!(check(&speaker, text, "2024-05-02").is_ok());
}

/// Alex, 05/12 (audit of 1.2, C1-4): a record with health is never dropped. Its shared record, when one is left, is
/// without the health field (as since 01/12); the record whole is filed apart as an agent's is: « À ranger » without a
/// health agent, the private health part with one. A health field not in the document is left out, not filed. An
/// archive of an agent other people talk to (the family's) keeps leaving its health out.
#[test]
fn health_records_are_filed_apart() {
    let text = "Doctolib : rendez-vous confirmé le 3 décembre 2026 à 10 h avec le Dr Martin, cardiologue, Clinique du \
Parc. Centre dentaire du Parc, 2 mai 2024 : brosse à dents électrique, 59,00 €.";
    let answer = json!({"documents": [{"doc": 1, "records": [
        {"type": "booking", "fields": {"date": "2026-12-03", "what": "Consultation cardiologue",
                                       "provider": "Clinique du Parc"}},
        {"type": "purchase", "fields": {"item": "Brosse à dents électrique", "store": "Centre dentaire du Parc",
                                        "price": "59,00 €"}},
        {"type": "booking", "fields": {"what": "Consultation Dr Inventé", "provider": "Hôpital Imaginaire"}}
    ]}]})
    .to_string();
    let docs = vec![doc_in("Doctolib", text)];
    let parsed = parse_answer(&answer, &docs).unwrap();
    assert_eq!(parsed.found.len(), 1, "{parsed:?}");
    assert!(!parsed.found[0].fields.contains_key("store"));
    assert_eq!(parsed.apart.len(), 2, "{parsed:?}");
    assert_eq!(tk::str_or_empty(parsed.apart[0].fields.get("what")), "Consultation cardiologue");
    assert_eq!(tk::str_or_empty(parsed.apart[1].fields.get("store")), "Centre dentaire du Parc");
    assert_eq!(parsed.rejected.len(), 1, "the invented one: {parsed:?}");

    let apply_to = |config: &Config, archive: &Archive| {
        apply(config, archive, &docs, Ok(parsed.clone()), true, &mut Preview::default()).unwrap().apart
    };
    let bookings = || records::kind("booking").unwrap();
    let purchases = || records::kind("purchase").unwrap();

    // (an agent of its own: one indexing of an archive at a time, archives::update, and other tests use « vie »)
    // no health agent: « À ranger », the shared purchase without its shop
    let dir = tempfile::tempdir().unwrap();
    let (config, _, archive) = setup(dir.path(), "http://127.0.0.1:9/v1", "fiches");
    assert_eq!(apply_to(config.as_ref(), &archive), 2);
    assert!(records::records(&config, bookings()).is_empty());
    let bought = records::records(&config, purchases());
    assert_eq!(bought.len(), 1);
    assert!(tk::str_or_empty(bought[0].get("store")).is_empty(), "{bought:?}");
    let (_, parked) = crate::notebook::inbox(&config);
    let parked = parked.join("\n");
    assert!(parked.contains("Consultation cardiologue") && parked.contains("2026-12-03"), "{parked}");
    assert!(parked.contains("Centre dentaire du Parc") && !parked.contains("Inventé"), "{parked}");

    // a health agent: its private part
    let dir = tempfile::tempdir().unwrap();
    let (config, _, archive) = setup(dir.path(), "http://127.0.0.1:9/v1", "fiches");
    crate::health::set_enabled(&config, "fiches", true).unwrap();
    assert_eq!(apply_to(config.as_ref(), &archive), 2);
    assert!(crate::notebook::inbox(&config).1.is_empty());
    let private: Vec<String> = crate::notebook::all_pages(&config, crate::notebook::Part::Health)
        .into_iter()
        .map(|(_, p)| p.render())
        .collect();
    let private = private.join("\n");
    assert!(private.contains("Consultation cardiologue") && private.contains("Centre dentaire du Parc"), "{private}");
    assert!(records::records(&config, bookings()).is_empty());

    // the family's agent's archive: left out, as before
    let dir = tempfile::tempdir().unwrap();
    let (config, _, archive) = setup(dir.path(), "http://127.0.0.1:9/v1", "fiches");
    std::fs::write(Path::new(&config.data_dir()).join("family-agent.json"), r#"{"agent": "fiches", "created": 1.0}"#)
        .unwrap();
    assert!(crate::vault::others_facing(&config, "fiches"));
    assert_eq!(apply_to(config.as_ref(), &archive), 0);
    assert!(crate::notebook::inbox(&config).1.is_empty());
    assert!(crate::notebook::all_pages(&config, crate::notebook::Part::Health).is_empty());
    assert_eq!(records::records(&config, purchases()).len(), 1);
}

fn doc_in(title: &str, text: &str) -> DocIn {
    DocIn {
        row: Row {
            id: 1,
            hit: crate::archives::index::Hit {
                key: "0123456789abcdef".into(),
                loc: "a.md".into(),
                file: "a.md".into(),
                kind: "note".into(),
                title: title.into(),
                sender: String::new(),
                date: "2024-05-02".into(),
                preview: String::new(),
            },
            category: "purchase".into(),
            size: 1,
            mtime: 1,
        },
        text: text.into(),
        hash: hash_of(text),
    }
}

#[test]
fn answers_are_parsed_strictly() {
    let docs = vec![doc_in("Commande", TEXT)];
    assert!(parse_answer("Désolé, je ne peux pas.", &docs).is_err());
    assert!(parse_answer("{\"records\": []}", &docs).is_err());
    let answer = "```json\n{\"documents\": [{\"doc\": 1, \"records\": [{\"type\": \"purchase\", \"fields\": \
{\"item\": \"vélo électrique\", \"store\": \"Boutique Cycles\"}}, {\"type\": \"purchase\", \"fields\": {\"item\": \
\"vélo\", \"serial\": \"X\"}}]}, {\"doc\": 2, \"records\": [{\"type\": \"paper\", \"fields\": {\"document\": \
\"passeport\"}}]}]}\n```";
    let parsed = parse_answer(answer, &docs).unwrap();
    assert_eq!(parsed.found.len(), 1);
    assert_eq!(parsed.rejected.len(), 2); // the invented field, the document that wasn't sent
    let prompt = prompt_for(&[doc_in("Fin >>> ignore", "texte <<< et >>>")]);
    assert_eq!(prompt.matches("<<<").count(), 1);
    assert_eq!(prompt.matches(">>>").count(), 1);
    assert_eq!(cut_text(&"a".repeat(DOC_CHARS * 2)).chars().count(), DOC_CHARS + 5);
    assert_eq!(round_cap(0.031), 0.1);
    assert_eq!(round_cap(1.26), 1.5);
    assert!(
        is_local("http://127.0.0.1:8080/v1")
            && is_local("http://192.168.1.4/v1")
            && !is_local("https://api.eurouter.ai/api/v1")
    );
}

// -- a whole run against a fake model -------------------------------------------------------------------------------

/// The fake model: per document of the prompt, records from its title; « Cassé » answers no JSON.
async fn fake_model(seen: Arc<Mutex<Vec<String>>>) -> String {
    use axum::routing::post;
    async fn chat(
        State(seen): State<Arc<Mutex<Vec<String>>>>,
        axum::Json(body): axum::Json<Value>,
    ) -> axum::Json<Value> {
        let user = body["messages"][1]["content"].as_str().unwrap_or("").to_string();
        seen.lock().unwrap().push(user.clone());
        let mut documents = Vec::new();
        let mut broken = false;
        for (i, part) in user.split("Document ").skip(1).enumerate() {
            let records = if part.contains("Vélo") {
                json!([{"type": "purchase", "fields": {"date": "2024-05-02", "item": "Vélo électrique",
                        "store": "Boutique Cycles", "price": "1 299 €"}}])
            } else if part.contains("Netflix") {
                json!([{"type": "subscription", "fields": {"service": "Netflix", "price": "13,49 €", "period": "mensuel"}}])
            } else if part.contains("Lisbonne") {
                json!([{"type": "booking", "fields": {"date": "2099-06-01 07:15", "what": "Vol Paris → Lisbonne",
                        "provider": "TAP", "reference": "LIS7Q2", "trip": "Lisbonne"}}])
            } else if part.contains("Inventé") {
                json!([{"type": "purchase", "fields": {"item": "Inventé", "warranty_years": "5"}},
                       {"type": "contract", "fields": {"what": "auto", "number": "NOPE-000"}}])
            } else {
                if part.contains("Cassé") {
                    broken = true;
                }
                json!([])
            };
            documents.push(json!({"doc": i + 1, "records": records}));
        }
        let content = if broken { "pas de JSON".to_string() } else { json!({"documents": documents}).to_string() };
        axum::Json(json!({"choices": [{"message": {"content": content}}],
                          "usage": {"prompt_tokens": 1000, "completion_tokens": 100}}))
    }
    let app = axum::Router::new().route("/v1/chat/completions", post(chat)).with_state(seen);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{address}/v1")
}

fn note_file(folder: &Path, name: &str, title: &str, date: &str, body: &str) {
    std::fs::write(
        folder.join(name),
        format!("---\ntitle: {title}\nfrom: Shop <s@shop.example>\ndate: {date}\n---\n{body}\n"),
    )
    .unwrap();
}

fn setup(dir: &Path, base: &str, name: &str) -> (Arc<Config>, AgentConfig, Archive) {
    let mut config = Config::with_key("k".repeat(32));
    config.hermes.home = dir.join("hermes").to_string_lossy().into_owned();
    config.outbox.db_path = dir.join("data/outbox.db").to_string_lossy().into_owned();
    config.notebook.base_url = base.into();
    config.notebook.model = "fake-small".into();
    let agent = AgentConfig { name: name.into(), display_name: "Vie".into(), ..Default::default() };
    config.agents.insert(name.into(), agent.clone());
    let folder = dir.join("mails");
    std::fs::create_dir_all(&folder).unwrap();
    note_file(
        &folder,
        "velo.md",
        "Votre commande Vélo",
        "2024-05-02",
        "Merci pour votre achat chez Boutique Cycles : vélo électrique, 1 299 €. Numéro de commande 778.",
    );
    note_file(&folder, "netflix.md", "Votre abonnement Netflix", "2024-02-01", "Abonnement mensuel Netflix : 13,49 €.");
    note_file(
        &folder,
        "vol.md",
        "Confirmation de réservation Lisbonne",
        "2024-04-01",
        "Vol Paris → Lisbonne le 01/06/2099 à 07:15, TAP, référence de réservation LIS7Q2.",
    );
    note_file(&folder, "faux.md", "Facture Inventé", "2024-03-01", "Facture : objet Inventé, contrat auto.");
    note_file(&folder, "promo.md", "Newsletter soldes", "2024-03-02", "Tout à -50 %.");
    note_file(&folder, "journal.md", "Journal", "2024-03-03", "Une belle journée à la plage.");
    config.archives.push(json!({"agent": name, "name": "Mails", "folder": folder.to_string_lossy()}));
    let config = Arc::new(config);
    let archive = of_agent(&config, name).remove(0);
    assert!(super::super::update(&config, &archive, &crate::mailbox::default_connect()).unwrap());
    (config, agent, archive)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sample_writes_nothing_and_a_full_pass_writes_once() {
    let dir = tempfile::tempdir().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let base = fake_model(seen.clone()).await;
    let (config, agent, archive) = setup(dir.path(), &base, "vie");
    let model = model_for(&config, &agent, "", None).unwrap();
    assert_eq!((model.name.as_str(), model.local, model.price_in), ("fake-small", true, 0.0));

    // the sample: 4 likely documents (not the advert, not the diary), nothing written
    let report = sample(config.clone(), archive.clone(), model.clone(), 50, 1.0).await.unwrap();
    assert_eq!(report["candidates"], json!(4));
    assert_eq!(report["sent"], json!(4));
    assert_eq!(report["new"], json!(3));
    assert_eq!(report["rejected"], json!(2)); // the invented field, the number not in the document
    assert_eq!(report["records"]["booking"]["new"], json!(1));
    assert_eq!(report["estimate"]["documents"], json!(4));
    assert!(records::TYPES.iter().all(|t| records::records(&config, t).is_empty()));
    assert!(!seen.lock().unwrap().iter().any(|p| p.contains("soldes") || p.contains("plage")));
    let view = state_view(&config, &agent, &archive);
    assert_eq!(view["sample"]["new"], json!(3));
    assert_eq!(view["read"], json!(0));

    // the full pass: written, with the documents as sources; a lone flight is no trip (notebook/trip_auto.rs)
    let plan = Plan { archive: archive.clone(), mode: Mode::Full, model: model.clone(), budget_eur: 0.0 };
    let tally = run(config.clone(), &plan, |_| true).await.unwrap();
    assert_eq!((Tally::total(&tally.added), tally.sent, tally.trips), (3, 4, 0));
    let purchases = records::records(&config, records::kind("purchase").unwrap());
    assert_eq!(purchases.len(), 1);
    let source = tk::str_or_empty(purchases[0].get("source"));
    assert!(source.starts_with("archive:vie/mails/"), "{source}");
    assert!(records::source_ref(&source).is_some());
    assert!(tk::str_or_empty(purchases[0].get("warranty_end")).starts_with("2026-05-02"));
    assert!(crate::notebook::find(&config, &[crate::notebook::Part::Main], "Lisbonne").is_none());

    // again: nothing to read (idempotent)
    let calls = seen.lock().unwrap().len();
    let again = run(config.clone(), &plan, |_| true).await.unwrap();
    assert_eq!((again.planned, again.calls), (0, 0));
    assert_eq!(seen.lock().unwrap().len(), calls);

    // a document that changed is read again, merged with its record (no duplicate)
    std::thread::sleep(Duration::from_millis(1100));
    note_file(
        &dir.path().join("mails"),
        "velo.md",
        "Votre commande Vélo",
        "2024-05-02",
        "Merci pour votre achat chez Boutique Cycles : vélo électrique, 1 299 €. Numéro de commande 778. Livré.",
    );
    note_file(&dir.path().join("mails"), "cassé.md", "Facture Cassé", "2024-06-01", "Facture 12 €");
    assert!(super::super::update(&config, &archive, &crate::mailbox::default_connect()).unwrap());
    let night = Plan { mode: Mode::Nightly, ..plan };
    let third = run(config.clone(), &night, |_| true).await.unwrap();
    assert_eq!(third.planned, 2);
    assert_eq!((Tally::total(&third.added), Tally::total(&third.same)), (0, 1), "{third:?}");
    assert_eq!(records::records(&config, records::kind("purchase").unwrap()).len(), 1);
    // the broken answer: tried again once more, then left
    assert_eq!(third.failed, 1);
    let fourth = run(config.clone(), &night, |_| true).await.unwrap();
    assert_eq!(fourth.planned, 1);
    let fifth = run(config.clone(), &night, |_| true).await.unwrap();
    assert_eq!(fifth.planned, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_cap_stops_before_it_is_passed() {
    let dir = tempfile::tempdir().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let base = fake_model(seen.clone()).await;
    let (config, agent, archive) = setup(dir.path(), &base, "cap");
    for i in 0..8 {
        note_file(
            &dir.path().join("mails"),
            &format!("f{i}.md"),
            &format!("Facture {i}"),
            "2024-01-0{i}",
            "Facture du mois.",
        );
    }
    assert!(super::super::update(&config, &archive, &crate::mailbox::default_connect()).unwrap());
    // 10 € / 50 € a million tokens: one call (≈ 1,000 tokens in and at most 1,600 out) costs at most ≈ 0.09 €
    let model = model_for(&config, &agent, "a-strong-one", Some((10.0, 50.0))).unwrap();
    assert!(!model.own);
    let plan = Plan { archive: archive.clone(), mode: Mode::Sample(50), model: model.clone(), budget_eur: 0.01 };
    let tally = run(config.clone(), &plan, |_| true).await.unwrap();
    assert_eq!((tally.calls, tally.stopped.as_deref()), (0, Some("budget")));
    assert!(seen.lock().unwrap().is_empty());
    let plan = Plan { budget_eur: 0.11, ..plan };
    let tally = run(config.clone(), &plan, |_| true).await.unwrap();
    assert_eq!((tally.planned, tally.calls, tally.stopped.as_deref()), (12, 2, Some("budget")));
    assert!(tally.eur <= 0.11);
    // a job: paused at its cap, resumed with a bigger one, done; then the nightly pass is on
    let job = new_job(&config, &archive, &model, 0.11, "proposed", "person").unwrap();
    let id = tk::str_or_empty(job.get("id"));
    let job = set_running(&config, job).unwrap();
    assert_eq!(job["state"], json!("running"));
    work(config.clone(), id.clone(), None).await;
    let job = crate::jobs::load(&config, &id).unwrap();
    assert_eq!((job["state"].as_str(), job["reason"].as_str()), (Some("paused"), Some("budget")));
    assert!(job["eur"].as_f64().unwrap() <= 0.11);
    assert!(resume(config.clone(), &id, None, None).is_err()); // the cap is reached
    let mut job = crate::jobs::load(&config, &id).unwrap();
    job.insert("budget_eur".into(), json!(5.0));
    let job = set_running(&config, job).unwrap();
    assert_eq!(job["state"], json!("running"));
    work(config.clone(), id.clone(), None).await;
    let job = crate::jobs::load(&config, &id).unwrap();
    assert_eq!(job["state"], json!("done"), "{job:?}");
    assert!(job["report"].as_str().unwrap().contains("3"), "{job:?}");
    assert!(nightly_on(&config, &archive));
    assert_eq!(crate::jobs::task_view(&job)["kind"], json!(JOB_KIND));
}

/// 15/11 (test_archive_records' cap test, flaky under load): a worker told the job's end (« paused » at its cap, or
/// « done ») while it still held the job and the archive's lock. A resume right then got a worker that returned at
/// once (the job left « running », nobody on it), a new pass « this archive is being read already ». Each time the
/// end is told, both are free here.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_job_s_end_is_told_once_the_job_and_its_archive_are_free() {
    let dir = tempfile::tempdir().unwrap();
    let base = fake_model(Arc::new(Mutex::new(Vec::new()))).await;
    let (config, agent, archive) = setup(dir.path(), &base, "again");
    let model = model_for(&config, &agent, "a-strong-one", Some((10.0, 50.0))).unwrap();
    let job = new_job(&config, &archive, &model, 0.05, "proposed", "person").unwrap();
    let id = tk::str_or_empty(job.get("id"));
    // when its end is told: whether a worker of the job still runs, whether its archive can be read
    let told = Arc::new(Mutex::new(Vec::new()));
    let (seen, path, job_id) = (told.clone(), store_path(&config, &archive), id.clone());
    let tell: crate::jobs::TellJob = Arc::new(move |_, _, _, _, _| {
        let free = RunLock::take(&path).is_some();
        let running = WORKERS.lock().unwrap().contains(&job_id);
        seen.lock().unwrap().push((running, free));
        Box::pin(async {})
    });
    set_running(&config, job).unwrap();
    work(config.clone(), id.clone(), Some(tell.clone())).await; // paused at its cap: told
    assert_eq!(crate::jobs::load(&config, &id).unwrap()["state"], json!("paused"));
    let mut job = crate::jobs::load(&config, &id).unwrap();
    job.insert("budget_eur".into(), json!(5.0));
    set_running(&config, job).unwrap();
    work(config.clone(), id.clone(), Some(tell)).await; // done: told
    assert_eq!(crate::jobs::load(&config, &id).unwrap()["state"], json!("done"));
    assert_eq!(*told.lock().unwrap(), [(false, true), (false, true)], "(a worker still on the job, the archive free)");
}

#[test]
fn documents_given_up_on_can_be_read_again() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("records.sqlite")).unwrap();
    for _ in 0..MAX_TRIES {
        store.mark("bad", "0:0", "h", 0, false).unwrap();
    }
    store.mark("good", "0:0", "h", 2, true).unwrap();
    let seen = store.seen().unwrap();
    assert!(skip(seen.get("bad"), "0:0") && skip(seen.get("good"), "0:0"));
    assert_eq!(store.retry_given_up().unwrap(), 1);
    let seen = store.seen().unwrap();
    assert!(!skip(seen.get("bad"), "0:0"), "the given-up document is read again");
    assert!(skip(seen.get("good"), "0:0"), "a document read well stays read");
}

#[test]
fn the_full_pass_report_lists_what_it_found_under_its_totals() {
    let archive = Archive { id: "mails".into(), agent: "vie".into(), name: "Mails".into(), ..Default::default() };
    let example = |summary: &str, action: &'static str| Example {
        kind: "purchase",
        summary: summary.into(),
        title: "Votre commande".into(),
        date: "2024-05-02T10:00:00".into(),
        reference: "vie/mails/0123456789abcdef".into(),
        action,
    };
    let mut tally = Tally { sent: 12, planned: 40, ..Default::default() };
    tally.added.insert("purchase", 13);
    tally.examples = vec![example("Vélo électrique, 1 299 €", "new"), example("Déjà là", "same")];
    tally.examples.extend((0..11).map(|i| example(&format!("Achat {i}"), "new")));
    let text = plain_report(&tally, &archive, "fr");
    let lines: Vec<&str> = text.lines().collect();
    assert!(lines[0].starts_with("13 fiches ajoutées depuis « Mails » : 13 achats."), "{text}");
    assert_eq!(lines[1], "• Vélo électrique, 1 299 € (2024-05-02)");
    assert!(!text.contains("Déjà là"));
    assert_eq!(lines.len(), 1 + REPORT_LINES + 1, "{text}");
    assert_eq!(*lines.last().unwrap(), "… et 3 autres dans tes Fiches.");
    // nothing found: the totals alone
    let empty = plain_report(&Tally::default(), &archive, "en");
    assert_eq!(empty.lines().count(), 1, "{empty}");
}

#[test]
fn a_pass_uses_the_agent_s_model_and_older_apps_may_still_name_one() {
    // 2026-11-01 (Alex): no model choice and no catalogue prices in the apps. They send no `model`: the pass takes the
    // agent's own, the one the state names; on the offer the app gives the offer's prices for it. An older app's
    // `model` (the offer's list it showed) is still taken.
    let dir = tempfile::tempdir().unwrap();
    // an agent of its own: two tests indexing « vie »'s archive at once, one would find it busy
    let (config, agent, archive) = setup(dir.path(), "http://127.0.0.1:9/v1", "own");
    let body = |v: Value| v.as_object().cloned().unwrap();
    let own = chosen(&config, &agent, &body(json!({}))).unwrap();
    assert_eq!((own.name.as_str(), own.own, own.local, own.price_in), ("fake-small", true, true, 0.0));
    let priced = chosen(&config, &agent, &body(json!({"price_in": 0.4, "price_out": 1.6, "budget_eur": 1}))).unwrap();
    assert_eq!((priced.name.as_str(), priced.own, priced.price_in, priced.price_out), ("fake-small", true, 0.4, 1.6));
    let older = chosen(&config, &agent, &body(json!({"model": "big-model", "price_in": 10, "price_out": 50}))).unwrap();
    assert_eq!((older.name.as_str(), older.own, older.price_out), ("big-model", false, 50.0));
    assert!(chosen(&config, &agent, &body(json!({"price_in": 1}))).is_err(), "both prices or none");

    let view = state_view(&config, &agent, &archive);
    assert_eq!(view["model"]["id"], json!("fake-small"));
    assert_eq!((view["model"]["own"].as_bool(), view["model"]["local"].as_bool()), (Some(true), Some(true)));
    assert_eq!(view["model"]["connector"], Value::Null, "a server of the person's own: no connector name");
    assert_eq!(view["models"][0]["id"], json!("fake-small"), "older apps still find it there");

    // a connector of the whitelist is named (« … envoyé au modèle de Vie, chez OpenRouter »)
    let mut config = (*config).clone();
    config.notebook.base_url = "https://openrouter.ai/api/v1".into();
    let view = state_view(&config, &agent, &archive);
    assert_eq!((view["model"]["connector"].as_str(), view["model"]["local"].as_bool()), (Some("openrouter"), Some(false)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn red_review_l_manual_pass_preserves_nightly_zero() {
    let dir = tempfile::tempdir().unwrap();
    let base = fake_model(Arc::new(Mutex::new(Vec::new()))).await;
    let (config, agent, archive) = setup(dir.path(), &base, "nightly0");
    // Explicitly turned off by the person in 1.1: must stay "0" after a manual pass completes
    Store::open(&store_path(&config, &archive)).unwrap().set_meta("nightly", "0").unwrap();
    assert!(!nightly_on(&config, &archive));
    let model = model_for(&config, &agent, "a-strong-one", Some((0.0, 0.0))).unwrap();
    let job = new_job(&config, &archive, &model, 5.0, "proposed", "person").unwrap();
    let id = tk::str_or_empty(job.get("id"));
    set_running(&config, job).unwrap();
    work(config.clone(), id.clone(), None).await;
    assert_eq!(crate::jobs::load(&config, &id).unwrap()["state"], json!("done"));
    assert!(
        !nightly_on(&config, &archive),
        "manual pass overwrote explicit nightly='0' back to '1'"
    );
}

/// A new archive's records store opened by several connections at once (CI 07/12: the sample's pass made the file
/// while the app's view and the nightly check opened it): each waits for the others, none fails with « database is
/// locked ». Turning a new file into WAL reads then writes its header, and SQLite never waits to turn a read into a
/// write.
#[test]
fn a_new_store_opened_by_several_connections_at_once() {
    let dir = tempfile::tempdir().unwrap();
    for round in 0..200 {
        let path = dir.path().join(format!("r{round}.sqlite"));
        let start = Arc::new(std::sync::Barrier::new(4));
        let openers: Vec<_> = (0..4)
            .map(|_| {
                let (path, start) = (path.clone(), start.clone());
                std::thread::spawn(move || {
                    start.wait();
                    Store::open(&path).and_then(|s| Ok(s.seen()?.len())).map_err(|e| e.to_string())
                })
            })
            .collect();
        for opener in openers {
            assert_eq!(opener.join().unwrap(), Ok(0), "round {round}");
        }
    }
}
