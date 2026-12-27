//! Exercise the same public interface the browser and the background updater use, with no network.
use crate::site_memory::{catalog, Memory};
use flate2::{write::GzEncoder, Compression};
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{fs, io::Write};
use tempfile::tempdir;

fn approve(dir: &std::path::Path) -> usize {
    let key = Ed25519KeyPair::from_seed_unchecked(&[8; 32]).unwrap();
    let pin = hex::encode(key.public_key().as_ref());
    fs::write(dir.join("feed.json"), json!({"url":"https://example.net/list","public_key":pin}).to_string()).unwrap();
    let text = format!("{}\n@www.example.org\n@example.org\n", crate::site_memory::shape::vocabulary());
    install(dir, &signed(&key, 1, &text), &pin).unwrap();
    fs::read_dir(dir).unwrap().count()
}

fn landing(host: &str) -> Value {
    json!({"host":host,"path":"/","keys":[],"status":200,"guest":true})
}
fn results(host: &str) -> Value {
    json!({"host":host,"path":"/search","keys":["q","date:dd.mm.yyyy"],"status":200,"guest":true,"results":true})
}

#[test]
fn public_results_survive_restart_only_for_the_exact_host_and_disappear_after_two_misses() {
    let dir = tempdir().unwrap();
    let initial = approve(dir.path());
    let host = "www.example.org";
    let mut memory = Memory::new(dir.path().into());
    let mut failed = results(host);
    failed["status"] = json!(404);
    failed["results"] = json!(false);
    memory.observe(&failed, true);
    assert!(memory.observe(&landing(host), true).is_none());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), initial);
    memory.observe(&results(host), false);
    let mut memory = Memory::new(dir.path().into());
    for name in ["example.org", "shop.example.org", "www.example.org.evil.com"] {
        assert!(memory.observe(&landing(name), true).is_none());
    }
    assert!(memory.observe(&landing(host), false).is_none());
    let line = memory.observe(&landing(host), true).unwrap();
    assert_eq!(line, "Optional search hint: https://www.example.org/search?date={dd.mm.yyyy}&q={text}");
    for file in fs::read_dir(dir.path()).unwrap().flatten() {
        if file.file_name().len() != 64 {
            continue;
        }
        let text = fs::read_to_string(file.path()).unwrap();
        for secret in ["Alice", "2026", "tracking", "user_id", "email", "www.example.org"] {
            assert!(!text.contains(secret))
        }
    }
    let mut redirected = results(host);
    redirected["keys"] = json!(["query"]);
    memory.observe(&redirected, true);
    memory.observe(&redirected, false);
    assert_eq!(memory.observe(&landing(host), true), Some(line.clone()));
    memory.observe(&failed, true);
    memory.observe(&failed, false); // a read of the same error is not another attempt
    let mut memory = Memory::new(dir.path().into());
    assert_eq!(memory.observe(&landing(host), true), Some(line));
    memory.observe(&failed, true);
    assert!(Memory::new(dir.path().into()).observe(&landing(host), true).is_none());
}

#[test]
fn absent_or_private_evidence_never_learns() {
    let dir = tempdir().unwrap();
    let initial = approve(dir.path());
    let mut memory = Memory::new(dir.path().into());
    memory.observe(&results("shop.alexdupont.fr"), true);
    for (field, value) in [
        ("guest", json!(false)),
        ("guest", Value::Null),
        ("path", json!("/account")),
        ("results", json!(false)),
        ("status", json!(503)),
        ("empty", json!(true)),
        ("path", json!("/payment")),
    ] {
        let mut page = results("example.org");
        page[field] = value;
        memory.observe(&page, true);
    }
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), initial);
}

fn signed(key: &Ed25519KeyPair, v: u64, text: &str) -> Vec<u8> {
    signed_by(key, v, text, 91)
}
pub(crate) fn signer(seed: u8) -> Ed25519KeyPair {
    Ed25519KeyPair::from_seed_unchecked(&[seed; 32]).unwrap()
}
fn signed_by(key: &Ed25519KeyPair, v: u64, text: &str, delegate: u8) -> Vec<u8> {
    let text = format!("^{} 1 {}\n{text}", hex::encode(signer(delegate).public_key().as_ref()), "00".repeat(32));
    signed_text(key, v, &text)
}
pub(crate) fn signed_text(key: &Ed25519KeyPair, v: u64, text: &str) -> Vec<u8> {
    let mut body = b"BSM1".to_vec();
    body.extend(v.to_be_bytes());
    let mut gzip = GzEncoder::new(body, Compression::fast());
    gzip.write_all(text.as_bytes()).unwrap();
    let body = gzip.finish().unwrap();
    [key.sign(&body).as_ref(), &body].concat()
}

fn now() -> u64 {
    std::time::UNIX_EPOCH.elapsed().unwrap().as_secs()
}
fn manifest(catalog: &[u8], seed: u8, stamp: u64, ids: &[&str]) -> Vec<u8> {
    let mut body = b"BSR1".to_vec();
    body.extend_from_slice(&catalog[68..76]);
    body.extend(Sha256::digest(catalog));
    body.extend(stamp.to_be_bytes());
    for id in ids {
        body.extend(Sha256::digest(id.as_bytes()));
    }
    [signer(seed).sign(&body).as_ref(), &body].concat()
}
fn install(dir: &std::path::Path, bytes: &[u8], pin: &str) -> anyhow::Result<bool> {
    let ok = catalog::install(dir, bytes, pin)?;
    if ok {
        assert!(catalog::install_manifest(dir, &manifest(bytes, 91, now() - 100, &[]))?);
    }
    Ok(ok)
}
fn fresh_seed(dir: &std::path::Path) {
    use std::io::Read;
    let mut raw = String::new();
    flate2::read::GzDecoder::new(&include_bytes!("../../assets/site-memory.v1")[76..])
        .read_to_string(&mut raw)
        .unwrap();
    let text = raw.lines().filter(|l| !l.starts_with('^')).collect::<Vec<_>>().join("\n");
    approve(dir);
    let key = signer(8);
    install(dir, &signed(&key, 2, &text), &hex::encode(key.public_key().as_ref())).unwrap();
}

#[test]
fn updates_are_whole_signed_monotonic_and_suppressed_after_two_failures() {
    let dir = tempdir().unwrap();
    let key = Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
    let pin = hex::encode(key.public_key().as_ref());
    fs::write(dir.path().join("feed.json"), json!({"url":"https://example.net/list","public_key":pin}).to_string())
        .unwrap();
    let mut memory = Memory::new(dir.path().into());
    let text = "@www.example.org\n@shop.example.org\n@example.net\nwww.example.org shop.example.org /search q\nexample.net example.net /s term\n";
    let mut bytes = signed(&key, 2, text);
    assert!(install(dir.path(), &bytes, &pin).unwrap());
    assert!(!install(dir.path(), &signed(&key, 1, "@example.org\n"), &pin).unwrap());
    bytes[3] ^= 1;
    assert!(install(dir.path(), &bytes, &pin).is_err());
    assert!(install(dir.path(), &signed(&key, 3, "example.net evil.org /search q"), &pin).is_err());
    let home = landing("www.example.org");
    assert!(memory.observe(&landing("example.net"), true).unwrap().ends_with("/s?term={text}"));
    for _ in 0..2 {
        assert!(memory.observe(&home, true).unwrap().ends_with("shop.example.org/search?q={text}"));
        memory
            .observe(&json!({"host":"shop.example.org","path":"/search","keys":["q"],"status":410,"guest":true}), true);
    }
    assert!(Memory::new(dir.path().into()).observe(&home, true).is_none());
}

#[test]
fn signed_vocabulary_only_on_public_landings_and_existing_hints_even_when_signed_in() {
    let dir = tempdir().unwrap();
    let key = Ed25519KeyPair::from_seed_unchecked(&[8; 32]).unwrap();
    let pin = hex::encode(key.public_key().as_ref());
    fs::write(dir.path().join("feed.json"), json!({"url":"https://example.net/list","public_key":pin}).to_string())
        .unwrap();
    install(dir.path(), &signed(&key, 1, "@example.org\n"), &pin).unwrap();
    let mut m = Memory::new(dir.path().into());
    let mut home = landing("example.org");
    home["declared"] = json!(["/search", "q"]);
    assert!(m.observe(&home, true).is_none());
    m.observe(&results("example.org"), true);
    assert!(m.observe(&home, true).is_none());
    let text = format!("{}\n@example.org\n", crate::site_memory::shape::vocabulary());
    install(dir.path(), &signed(&key, 2, &text), &hex::encode(key.public_key().as_ref())).unwrap();
    assert!(m.observe(&home, true).unwrap().ends_with("/search?q={text}"));
    home["declared"] = json!(["/search", "q=Alice"]);
    assert!(m.observe(&home, true).is_none());
    home["declared"] = json!(["/orders", "q"]);
    assert!(m.observe(&home, true).is_none());
    m.observe(&results("example.org"), false);
    let mut m = Memory::new(dir.path().into());
    home["guest"] = json!(false);
    assert!(m.observe(&home, true).unwrap().ends_with("q={text}"));
}

#[test]
fn unknown_fields_never_create_a_partial_route_and_unapproved_sites_get_no_probe() {
    let dir = tempdir().unwrap();
    let initial = approve(dir.path());
    let mut m = Memory::new(dir.path().into());
    assert!(m.probe_navigation("other.example.org", "guard()", None).is_none());
    let probe = m.probe_navigation("example.org", "guard()", None).unwrap();
    assert!(probe.contains(r#"location.hostname==="example.org"?"#));
    let mut page = results("example.org");
    page["keys"] = json!(["q", "Alice", "user_id", "email", "next", "17.12.2026", "tracking"]);
    m.observe(&page, true);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), initial);
    assert!(m.observe(&landing("example.org"), true).is_none());
}

mod review {
    use super::*;
    use crate::site_memory::shape;
    fn setup(dir: &std::path::Path, text: &str) -> (Ed25519KeyPair, String) {
        let key = Ed25519KeyPair::from_seed_unchecked(&[9; 32]).unwrap();
        let pin = hex::encode(key.public_key().as_ref());
        fs::write(dir.join("feed.json"), json!({"url":"https://example.net/list","public_key":pin}).to_string())
            .unwrap();
        install(dir, &signed(&key, 1, text), &pin).unwrap();
        (key, pin)
    }
    fn landing(host: &str, guest: bool) -> Value {
        json!({"host":host,"path":"/","keys":[],"status":200,"guest":guest})
    }
    fn failed(host: &str, guest: bool) -> Value {
        json!({"host":host,"path":"/search","keys":["q"],"status":404,"guest":guest})
    }

    #[test]
    fn a_declared_search_that_fails_twice_is_no_longer_offered() {
        let dir = tempdir().unwrap();
        setup(dir.path(), &format!("{}\n@example.org\n", shape::vocabulary()));
        let mut m = Memory::new(dir.path().into());
        let mut home = landing("example.org", true);
        home["declared"] = json!(["/search", "q"]);
        for _ in 0..2 {
            assert!(m.observe(&home, true).is_some());
            m.observe(&failed("example.org", true), true);
        }
        let mut m = Memory::new(dir.path().into());
        assert!(m.observe(&home, true).is_none(), "declared route still offered after two 404");
        home["declared"] = json!(["/find", "q"]);
        assert!(m.observe(&home, true).unwrap().ends_with("/find?q={text}"));
    }

    #[test]
    fn a_hint_that_fails_twice_while_signed_in_is_dropped() {
        let dir = tempdir().unwrap();
        setup(dir.path(), "@example.org\nexample.org example.org /search q\n");
        let mut m = Memory::new(dir.path().into());
        for _ in 0..2 {
            assert!(m.observe(&landing("example.org", false), true).is_some());
            m.observe(&failed("example.org", false), true);
        }
        assert!(m.observe(&landing("example.org", false), true).is_none(), "signed-in failures never counted");
    }

    #[test]
    fn a_flipped_signature_byte_is_refused_and_the_previous_list_kept() {
        let dir = tempdir().unwrap();
        let (key, pin) = setup(dir.path(), "@example.org\nexample.org example.org /search q\n");
        let mut bad = signed(&key, 5, "@example.org\nexample.org example.org /s q\n");
        bad[3] ^= 1;
        assert!(install(dir.path(), &bad, &pin).is_err());
        let mut m = Memory::new(dir.path().into());
        assert!(m.observe(&landing("example.org", true), true).unwrap().ends_with("/search?q={text}"));
    }

    #[test]
    fn an_unknown_dictionary_keeps_hosts_and_plain_rows() {
        let dir = tempdir().unwrap();
        setup(
            dir.path(),
            "!2 future dictionary\n@example.org\n~0000000000\nexample.org example.org /search q\nfuture line\n",
        );
        let mut m = Memory::new(dir.path().into());
        assert!(m.observe(&landing("example.org", true), true).unwrap().ends_with("/search?q={text}"));
    }
}

#[test]
fn signed_seed_restores_the_verified_cross_host_template() {
    let dir = tempdir().unwrap();
    fresh_seed(dir.path());
    let mut m = Memory::new(dir.path().into());
    let script = m.probe_navigation("www.flixbus.fr", "guard()", None).unwrap();
    assert!(script.contains(r#"["/search","departureCity","arrivalCity","rideDate:dd.mm.yyyy"]"#));
    assert_eq!(script.matches("document.readyState").count(), 1);
    let home = landing("www.flixbus.fr");
    let trip = json!({"from":"grenoble","to":"Lyon","date":"2026-12-17","adults":1});
    assert!(m.observe(&home, true).is_none());
    let line = m.observe_trip(&home, true, Some(&trip)).unwrap();
    assert_eq!(line,"Optional search hint: https://shop.flixbus.fr/search?_locale=fr&adult=1&arrivalCity=40df89c1-8646-11e6-9066-549f350fcb0c&arrivalCountryCode=FR&departureCity=40dfef30-8646-11e6-9066-549f350fcb0c&departureCountryCode=FR&rideDate=17.12.2026&route=Grenoble-Lyon");
    assert_eq!(line.lines().count(), 1);
    assert!(m.observe_trip(&home, false, Some(&trip)).is_none());
    for host in ["shop.flixbus.fr", "www.flixbus.com", "evil.fr"] {
        assert!(m.observe_trip(&landing(host), true, Some(&trip)).is_none());
    }
    for (k, v) in [
        ("from", json!("Unknown")),
        ("to", json!("Marseille")),
        ("to", json!("Grenoble")),
        ("date", json!("2026-02-29")),
        ("from", json!("Lyon&foo=evil")),
        ("adults", json!(0)),
        ("adults", json!(10)),
        ("extra", json!("unknown")),
    ] {
        let mut bad = trip.clone();
        bad[k] = v;
        assert!(m.observe_trip(&home, true, Some(&bad)).is_none());
    }
    assert!(fs::read_dir(dir.path()).unwrap().flatten().all(|e| e.file_name().len() != 64));
    let failed = json!({"host":"shop.flixbus.fr","path":"/search","keys":["_locale","adult","arrivalCity","arrivalCountryCode","departureCity","departureCountryCode","rideDate:dd.mm.yyyy","route"],"status":404,"guest":false});
    for _ in 0..2 {
        assert!(m.observe_trip(&home, true, Some(&trip)).is_some());
        m.observe(&failed, true);
    }
    assert!(m.observe_trip(&home, true, Some(&trip)).is_none());
}

#[test]
fn scoped_declarations_do_not_cross_approved_hosts() {
    let dir = tempdir().unwrap();
    approve(dir.path());
    let key = signer(8);
    let text = format!(
        "{}\n@example.org\n@example.net\n+example.org /catalog needle:term\n",
        crate::site_memory::shape::vocabulary()
    );
    install(dir.path(), &signed(&key, 2, &text), &hex::encode(key.public_key().as_ref())).unwrap();
    let mut m = Memory::new(dir.path().into());
    let mut home = landing("example.org");
    assert!(m.observe(&home, true).is_none());
    home["declared"] = json!(["/catalog", "needle"]);
    assert_eq!(m.observe(&home, true).unwrap(), "Optional search hint: https://example.org/catalog?needle={text}");
    home["host"] = json!("example.net");
    assert!(m.observe(&home, true).is_none());
}

#[test]
fn only_signed_updates_change_words_and_withdrawals_invalidate_local_copies() {
    use crate::site_memory::shape;
    let dir = tempdir().unwrap();
    approve(dir.path());
    let key = Ed25519KeyPair::from_seed_unchecked(&[8; 32]).unwrap();
    let pin = hex::encode(key.public_key().as_ref());
    let base = format!("{}\n@example.org\n@www.example.org\n", shape::vocabulary());
    let update = format!("{base}+example.org /catalog/list.aspx needle:term travelDay:date\n");
    let mut home = landing("example.org");
    home["declared"] = json!(["/catalog/list.aspx", "needle"]);
    let mut m = Memory::new(dir.path().into());
    assert!(m.observe(&home, true).is_none());
    let mut corrupt = signed(&key, 2, &update);
    corrupt[7] ^= 1;
    assert!(install(dir.path(), &corrupt, &pin).is_err());
    assert!(m.observe(&home, true).is_none());
    assert!(install(dir.path(), &signed(&key, 2, &update), &pin).unwrap());
    assert!(m.observe(&home, true).unwrap().ends_with("/catalog/list.aspx?needle={text}"));
    let mut wrong = home.clone();
    wrong["host"] = json!("www.example.org");
    assert!(m.observe(&wrong, true).is_none());
    let mut page = results("example.org");
    page["path"] = json!("/catalog/list.aspx");
    page["keys"] = json!(["needle", "travelDay:yyyy-mm-dd"]);
    m.observe(&page, true);
    let mut m = Memory::new(dir.path().into());
    assert!(m.observe(&landing("example.org"), true).unwrap().ends_with("needle={text}&travelDay={yyyy-mm-dd}"));
    assert!(install(dir.path(), &signed(&key, 3, &base), &pin).unwrap());
    assert!(m.observe(&home, true).is_none());
    assert!(Memory::new(dir.path().into()).observe(&home, true).is_none());
}

#[test]
fn public_codes_need_a_verified_guest_success_and_current_signed_commitments() {
    use crate::site_memory::shape;
    use sha2::{Digest, Sha256};
    let dir = tempdir().unwrap();
    let key = Ed25519KeyPair::from_seed_unchecked(&[8; 32]).unwrap();
    let pin = hex::encode(key.public_key().as_ref());
    approve(dir.path());
    let prefix = format!(
        "{}\n@example.org\n@www.example.org\n+example.org /depart start:fromId end:toId day:date\n\
         www.example.org example.org /depart day:yyyy-mm-dd end start\n",
        shape::vocabulary()
    );
    let code = "901234";
    let commitment = hex::encode(&Sha256::digest(code)[..16]);
    let catalog =
        format!("{prefix}=example.org en GB #{commitment} Central Station\n=example.org en FR 456 Gare du Nord\n");
    install(dir.path(), &signed(&key, 2, &catalog), &pin).unwrap();
    let home = landing("www.example.org");
    let trip = json!({"from":"Central Station","to":"Gare du Nord","date":"2027-03-01","adults":1});
    let good = json!({"guest":true,"host":"example.org","status":200,"path":"/depart","keys":["start","end","day:yyyy-mm-dd"],"codes":[code,"456"],"results":true});
    let mut m = Memory::new(dir.path().into());
    assert!(m.observe_trip(&home, true, Some(&trip)).is_none());
    for (field, value) in [
        ("guest", json!(false)),
        ("results", json!(false)),
        ("empty", json!(true)),
        ("status", json!(404)),
        ("host", json!("www.example.org")),
        ("path", json!("/account")),
        ("keys", json!(["start", "end", "day:yyyy-mm-dd", "token"])),
        ("keys", json!(["start", "end", "day:yyyy-mm-dd", "end"])),
        ("codes", json!(["Alice", "456"])),
        ("codes", json!(["999999", "456"])),
        ("codes", json!([code, "987654"])),
        ("codes", json!([code, code])),
    ] {
        let mut bad = good.clone();
        bad[field] = value;
        m.observe(&bad, false);
        assert!(m.observe_trip(&home, true, Some(&trip)).is_none(), "{field}");
    }
    m.observe(&good, false);
    let mut m = Memory::new(dir.path().into());
    let hint = m.observe_trip(&home, true, Some(&trip)).unwrap();
    assert_eq!(hint, "Optional search hint: https://example.org/depart?day=2027-03-01&end=456&start=901234");
    let path = dir.path().join(hex::encode(Sha256::digest("example.org")));
    let data = fs::read_to_string(&path).unwrap();
    assert!(data.contains(code));
    for secret in ["Alice", "Central Station", "Gare du Nord", "2027", "987654", "999999", "?"] {
        assert!(!data.contains(secret));
    }
    fs::write(&path, data.replace(code, "100000")).unwrap();
    assert!(m.observe_trip(&home, true, Some(&trip)).is_none());
    fs::write(&path, data).unwrap();
    let mut tampered = signed(&key, 3, &catalog);
    tampered[99] ^= 1;
    assert!(install(dir.path(), &tampered, &pin).is_err());
    assert_eq!(m.observe_trip(&home, true, Some(&trip)), Some(hint));
    // After the duplicate, two valid rows would rebuild a complete working table
    // if the parser merely cleared it and forgot to quarantine this host.
    let ambiguous = format!(
        "{catalog}=example.org en GB 123 central station\n\
         =example.org en GB 789 Central Station\n=example.org en FR 456 Gare du Nord\n"
    );
    assert!(install(dir.path(), &signed(&key, 3, &ambiguous), &pin).unwrap());
    assert!(m.observe_trip(&home, true, Some(&trip)).is_none());
    assert!(install(dir.path(), &signed(&key, 4, &prefix), &pin).unwrap());
    assert!(m.observe_trip(&home, true, Some(&trip)).is_none());
}

#[test]
fn the_257th_verified_commitment_evicts_one_local_code() {
    use crate::site_memory::shape;
    use sha2::{Digest, Sha256};
    use std::fmt::Write as _;
    let dir = tempdir().unwrap();
    approve(dir.path());
    let key = Ed25519KeyPair::from_seed_unchecked(&[8; 32]).unwrap();
    let pin = hex::encode(key.public_key().as_ref());
    let mut catalog = format!(
        "{}\n@example.org\nexample.org example.org /search date:yyyy-mm-dd fromCity toCity\n\
         =example.org en GB 9999 Common Station\n",
        shape::vocabulary()
    );
    for i in 0..257 {
        let hash = hex::encode(&Sha256::digest((1000 + i).to_string())[..16]);
        let a = char::from(b'A' + (i / 26) as u8);
        let b = char::from(b'A' + (i % 26) as u8);
        writeln!(catalog, "=example.org en GB #{hash} Station {a}{b}").unwrap();
    }
    install(dir.path(), &signed(&key, 2, &catalog), &pin).unwrap();
    let mut m = Memory::new(dir.path().into());
    let mut page = results("example.org");
    page["keys"] = json!(["fromCity", "toCity", "date:yyyy-mm-dd"]);
    let path = dir.path().join(hex::encode(Sha256::digest("example.org")));
    for i in 0..257 {
        let code = (1000 + i).to_string();
        page["codes"] = json!([code, "9999"]);
        m.observe(&page, false);
        if i >= 255 {
            let saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            let codes = saved["codes"].as_object().unwrap();
            assert_eq!(codes.len(), 256);
            assert!(codes.values().any(|id| id == &code));
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn the_generated_probe_never_reads_an_unrelated_document_after_redirect() {
    let dir = tempdir().unwrap();
    fresh_seed(dir.path());
    let mut memory = Memory::new(dir.path().into());
    let script = memory.probe_navigation("www.flixbus.fr", r#"JSON.stringify({clear:true})"#, None).unwrap();
    let test = r#"
const assert=require('node:assert/strict');
const vm=require('node:vm');
const script=process.argv[1];
for(const host of ['www.flixbus.fr','shop.flixbus.fr','www.amazon.fr','shop.flixbus.fr.example.org']) {
    let touched=false;
    const context={location:new URL('https://'+host+'/'),URL,URLSearchParams,
        performance:{getEntriesByType:()=>[{responseStatus:200}]},
        get document() {
            touched=true;
            return {readyState:'complete',body:{innerText:''},querySelector:()=>null,querySelectorAll:()=>[]};
        }};
    const result=JSON.parse(vm.runInNewContext(script,context));
    assert.equal(result.clear,true);
    if(host==='www.flixbus.fr'||host==='shop.flixbus.fr'){
        assert.equal(result.siteMemory.host,host);
        assert.equal(touched,true);
    }else{
        assert.equal(result.siteMemory,null);
        assert.equal(touched,false);
    }
}
"#;
    let output = std::process::Command::new("node").args(["-e", test, &script]).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
}

#[test]
fn the_pair_separator_comes_from_the_signed_role() {
    use crate::site_memory::shape;
    let dir = tempdir().unwrap();
    approve(dir.path());
    let key = Ed25519KeyPair::from_seed_unchecked(&[8; 32]).unwrap();
    let pin = hex::encode(key.public_key().as_ref());
    let trip = json!({"from":"North","to":"South","adults":1,"date":"2027-01-03"});
    for (version, join) in [(2, "_"), (3, ",")] {
        let catalog = format!(
            "{}\n@example.org\n+example.org /depart a:fromId b:toId day:date label:pair{join}\n\
             example.org example.org /depart a b day:yyyy-mm-dd label\n\
             =example.org en GB 123 North\n=example.org en GB 456 South\n",
            shape::vocabulary()
        );
        install(dir.path(), &signed(&key, version, &catalog), &pin).unwrap();
        let mut memory = Memory::new(dir.path().into());
        let line = memory.observe_trip(&landing("example.org"), true, Some(&trip)).unwrap();
        let url = url::Url::parse(line.strip_prefix("Optional search hint: ").unwrap()).unwrap();
        let pair = url.query_pairs().find(|(k, _)| k == "label").unwrap().1;
        assert_eq!(pair, format!("North{join}South"));
    }
}

const DAY: u64 = 86400;
const SIMPLE: &str = "@example.org\n@example.net\nexample.org example.org /search q\nexample.net example.net /s term\n";
fn publish(dir: &std::path::Path, v: u64, seed: u8, text: &str) -> Vec<u8> {
    let key = signer(8);
    let bytes = signed_by(&key, v, text, seed);
    assert!(catalog::install(dir, &bytes, &hex::encode(key.public_key().as_ref())).unwrap());
    bytes
}
#[test]
fn nightly_revocation_is_scoped_cumulative_and_only_a_can_rotate_b() {
    let dir = tempdir().unwrap();
    let d = dir.path();
    approve(d);
    let bytes = publish(d, 2, 91, SIMPLE);
    let mut m = Memory::new(d.into());
    let home = landing("example.org");
    assert!(m.observe(&home, true).is_none());
    let t = now() - DAY - 10;
    let accept = |stamp, ids: &[&str]| catalog::install_manifest(d, &manifest(&bytes, 91, stamp, ids));
    assert!(accept(t, &[]).unwrap());
    assert!(m.observe(&home, true).is_some());
    let ids = ["route example.org /search q"];
    assert!(accept(t + DAY, &ids).unwrap());
    assert!(m.observe(&home, true).is_none());
    assert!(m.observe(&landing("example.net"), true).is_some());
    assert!(!accept(t + DAY - 1, &ids).unwrap());
    assert!(!accept(t + DAY, &ids).unwrap());
    assert!(!accept(t + DAY + 1, &[]).unwrap());
    assert!(accept(now() + 3600, &ids).is_err());
    assert!(accept(now(), &["route example.org /s q"]).is_err());
    let forged = signed(&signer(91), 3, "@example.org\nexample.org example.org /s q\n");
    assert!(catalog::install(d, &forged, &hex::encode(signer(8).public_key().as_ref())).is_err());
    assert!(Memory::new(d.into()).observe(&home, true).is_none());
    let rotated = publish(d, 3, 92, SIMPLE);
    assert!(m.observe(&home, true).is_none());
    assert!(catalog::install_manifest(d, &manifest(&rotated, 91, now(), &[])).is_err());
    assert!(catalog::install_manifest(d, &manifest(&bytes, 91, now(), &[])).is_err());
    assert!(catalog::install_manifest(d, &manifest(&rotated, 92, now(), &[])).unwrap());
    assert!(m.observe(&home, true).is_some());
}

#[test]
fn twenty_days_of_outage_keep_hints_but_thirty_one_disable_even_a_learned_copy() {
    for days in [20, 31] {
        let dir = tempdir().unwrap();
        let d = dir.path();
        approve(d);
        let text = format!("{}\n{SIMPLE}", crate::site_memory::shape::vocabulary());
        let bytes = publish(d, 2, 91, &text);
        assert!(catalog::install_manifest(d, &manifest(&bytes, 91, now() - DAY * days, &[])).unwrap());
        let mut m = Memory::new(d.into());
        let mut page = results("example.org");
        page["keys"] = json!(["q"]);
        m.observe(&page, false);
        let home = landing("example.org");
        assert_eq!(m.observe(&home, true).is_some(), days == 20);
        assert!(catalog::install_manifest(d, &manifest(&bytes, 91, now(), &["route example.org /search q"])).unwrap());
        assert!(m.observe(&home, true).is_none());
    }
}

fn trips(dir: &std::path::Path) -> Vec<u8> {
    approve(dir);
    let text=format!("{}\n@example.org\nexample.org example.org /search date:yyyy-mm-dd fromCity toCity\n=example.org en GB 123 North\n=example.org en GB 456 South\n=example.org en GB 789 West\n",crate::site_memory::shape::vocabulary());
    let raw = publish(dir, 2, 91, &text);
    assert!(catalog::install_manifest(dir, &manifest(&raw, 91, now() - 100, &[])).unwrap());
    raw
}
fn journey(m: &mut Memory, from: &str) -> Option<String> {
    m.observe_trip(
        &landing("example.org"),
        true,
        Some(&json!({"from":from,"to":"South","date":"2027-01-03","adults":1})),
    )
}

#[test]
fn a_bad_city_never_suspends_the_route_or_other_cities() {
    for local in [false, true] {
        let dir = tempdir().unwrap();
        let raw = trips(dir.path());
        let mut m = Memory::new(dir.path().into());
        if local {
            for _ in 0..2 {
                journey(&mut m, "North").unwrap();
                let page = json!({"host":"example.org","guest":true,"status":200,"results":true,"path":"/search","keys":["date:yyyy-mm-dd","fromCity","toCity"],"meaning":{"state":"wrong-city","index":0}});
                m.observe(&page, true);
                m.observe(&page, false);
            }
        } else {
            let code = format!("code example.org #{}", hex::encode(&Sha256::digest("123")[..16]));
            assert!(catalog::install_manifest(dir.path(), &manifest(&raw, 91, now(), &[&code])).unwrap());
        }
        let mut m = Memory::new(dir.path().into());
        assert!(journey(&mut m, "North").is_none());
        journey(&mut m, "West").unwrap();
    }
}

#[test]
fn silent_errors_only_count_once_per_followed_offer() {
    for kind in ["redirect", "wrong-day", "wrong-count", "wrong-route"] {
        let dir = tempdir().unwrap();
        trips(dir.path());
        let mut m = Memory::new(dir.path().into());
        let mut page = json!({"host":"example.org","guest":true,"status":200,"results":true,"path":"/search","keys":["date:yyyy-mm-dd","fromCity","toCity"]});
        match kind {
            "redirect" => {
                page = landing("example.org");
                page["redirected"] = json!(true);
            }
            _ => page["meaning"] = json!({"state":kind}),
        }
        for _ in 0..2 {
            journey(&mut m, "North").unwrap();
            m.observe(&page, true);
            m.observe(&page, false);
        }
        assert!(journey(&mut m, "North").is_none(), "{kind}");
    }
}

#[test]
fn real_isolated_probe_distinguishes_redirect_city_day_count_and_empty() {
    let dir = tempdir().unwrap();
    trips(dir.path());
    let mut m = Memory::new(dir.path().into());
    let line = journey(&mut m, "North").unwrap();
    let url = line.strip_prefix("Optional search hint: ").unwrap();
    let js = m.probe_navigation("example.org", "JSON.stringify({clear:true})", Some(url)).unwrap();
    let script = r#"
const assert=require('node:assert/strict'), vm=require('node:vm');
const [js,url]=process.argv.slice(1);
function page(title,body='1 adult 24 €',address=url,state='complete',listed=body.includes('€')?2:0){
 const document={title,readyState:state,querySelector:()=>null,querySelectorAll:()=>[],
   body:{innerText:body,querySelectorAll:q=>q.includes('result-item') ?
     Array.from({length:listed},()=>({getClientRects:()=>[1],querySelector:()=>true})):[]}};
 const ctx={location:new URL(address),URL,URLSearchParams,document,performance:{getEntriesByType:()=>[{responseStatus:200}]}};
 return JSON.parse(vm.runInNewContext(js,ctx)).siteMemory;
}
const title='North to South 3 Jan 2027';
assert.equal(page(title).meaning.state,'ok');
assert.equal(page('North to South 4 Jan 2027').meaning.state,'wrong-day');
assert.equal(page('North to South 3 Jan 2028').meaning.state,'wrong-day');
assert.equal(page('South to North 3 Jan 2027').meaning.state,'wrong-route');
assert.equal(page('West to South 3 Jan 2027').meaning.index,0);
assert.equal(page('North to West 3 Jan 2027').meaning.index,1);
assert.equal(page(title,'2 adults 24 €').meaning.state,'wrong-count');
assert.equal(page(title,'24 €').meaning.state,'unconfirmed');
assert.equal(page(title,'').empty,false);
for (const label of ['Aucun trajet disponible à cette date','Complet','Complète','Sold out']) {
 const text='1 adult\n'+label;
 assert.equal(page(title,text)?.empty,true);
 assert.equal(page('North to South 4 Jan 2027',text).empty,false);
 assert.equal(page('West to South 3 Jan 2027',text).empty,false);
 assert.equal(page(title,'2 adults\n'+label).empty,false);
 assert.equal(page(title,label).empty,false); // Unverified passenger count.
}
assert.equal(page(title,'1 adult\nComplete your booking').empty,false);
assert.equal(page(title,'1 adult\nComplet',url,'complete',1).empty,false);
assert.equal(page(title,'1 adult\nComplet\n24 €',url,'complete',0).empty,false);
const badDay = 'North to South 4 Jan 2027';
for (const label of ['Complet','Complete your booking']) {
 const text='1 adult\n'+label+'\n24 €';
 assert.equal(page(badDay,text)?.meaning?.state,'wrong-day');
 assert.equal(page(badDay,text).empty,false);
 assert.equal(page(title,text).results,true);
}
process.stdout.write(JSON.stringify([page(badDay,'1 adult\nComplet\n24 €'),
 page(title,'1 adult\nComplete your booking'),page(badDay,'1 adult\nComplete your booking\n24 €')]));
assert.equal(page('North to South').meaning.state,'unconfirmed');
assert.equal(page('Filters').meaning.state,'unknown');
assert.equal(page(title,'loading').pending,true);
assert.equal(page(title,'Verify you are human'),null);
assert.equal(page(title,'1 adult 24 €',url,'interactive').pending,true);
assert.equal(page('welcome','','https://example.org/').redirected,true);
assert.equal(page('welcome','','https://other.example.org/'),null);
"#;
    let out = std::process::Command::new("node").args(["-e", script, &js, url]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let mismatched = m
        .probe_navigation(
            "example.org",
            "guard()",
            Some("https://example.org/search?date=2027-01-03&fromCity=789&toCity=456"),
        )
        .unwrap();
    assert!(mismatched.contains("const following=false"));
    assert!(!mismatched.contains("North"));
    let attempts: [Value; 3] = serde_json::from_slice(&out.stdout).unwrap();
    // An English prompt between two wrong days must not clear the first miss.
    for attempt in attempts {
        journey(&mut m, "North").unwrap();
        m.observe(&attempt, true);
    }
    assert!(journey(&mut m, "North").is_none());
}

#[test]
fn only_a_valid_single_delegation_starts_the_watch() {
    let dir = tempdir().unwrap();
    let d = dir.path();
    approve(d);
    let key = signer(8);
    let pin = hex::encode(key.public_key().as_ref());
    let sign = |header: &str| signed_text(&key, 2, &format!("{header}{SIMPLE}"));
    let grant = |key: &str, time| format!("^{key} {time} {}\n", "00".repeat(32));
    let b = hex::encode(signer(91).public_key().as_ref());
    let line = grant(&b, 1);
    for header in [grant(&pin, 1), line.repeat(2), grant(&b, now() + DAY), "^invalid\n".to_owned()] {
        assert!(catalog::install(d, &sign(&header), &pin).is_err());
    }
    let raw = sign("");
    assert!(catalog::install(d, &raw, &pin).unwrap());
    assert!(catalog::install_manifest(d, &manifest(&raw, 91, now(), &[])).is_err());
    assert!(Memory::new(d.into()).observe(&landing("example.org"), true).is_some());
}

#[test]
fn no_feed_never_disables_the_bundled_trip() {
    let dir = tempdir().unwrap();
    let mut m = Memory::new(dir.path().into());
    for day in ["2027-01-14", "2027-01-15", "2099-12-30"] {
        let request = json!({"from":"Grenoble","to":"Lyon","date":day,"adults":1});
        assert!(m.observe_trip(&landing("www.flixbus.fr"), true, Some(&request)).is_some());
    }
}

#[test]
fn actual_probe_does_not_penalize_empty_inventory_or_partial_results() {
    let dir = tempdir().unwrap();
    let d = dir.path();
    approve(d);
    let bytes = publish(d, 2, 91, SIMPLE);
    assert!(catalog::install_manifest(d, &manifest(&bytes, 91, now(), &[])).unwrap());
    let mut m = Memory::new(d.into());
    let home = landing("example.org");
    let url = "https://example.org/search?q=train";
    m.observe(&home, true).unwrap();
    let js = m.probe_navigation("example.org", "JSON.stringify({clear:true})", Some(url)).unwrap();
    let script = r#"
const vm=require('node:vm');
const [js,url]=process.argv.slice(1);
const assert=require('node:assert/strict');
function page(text,status=200,busy=false,address=url,footer='',state='complete') {
 const main={innerText:text,getClientRects:()=>[1],querySelectorAll:q=>q.includes('aria-busy') ?
  (busy?[{getClientRects:()=>busy==='hidden'?[]:[1]}]:[]) :
  text.includes('24')?[1,2].map(()=>({getClientRects:()=>[1],querySelector:()=>true})):[]};
 const document={title:'Search',readyState:state,querySelector:q=>q.startsWith('main')?main:null,
  querySelectorAll:()=>[],body:{innerText:text+footer,querySelectorAll:()=>[]}};
 const ctx={location:new URL(address),URL,URLSearchParams,document,performance:{getEntriesByType:()=>[{responseStatus:status}]}};
 return JSON.parse(vm.runInNewContext(js,ctx)).siteMemory;
}
const error=page('Loading offers',404,true);
const home=page('Bornes de chargement',200,true,'https://example.org/');
assert.equal(error.status,404);
assert.equal(home.redirected,true);
assert.equal(page('Loading',404,false,url,'','interactive').status,404);
assert.equal(page('Not found',404,'hidden').status,404);
assert.equal(page('24 €',200,true).pending,true);
assert.equal(page('24 €',200,'hidden').results,true);
assert.equal(page('24 €',200,false,url,' Loading offers').results,true);
assert.equal(page('Filters',200,false,url,' Sold out').empty,false);
process.stdout.write(JSON.stringify([page("Aucun résultat pour train"),page("Complet"),page(""),
 page("Filtres Trier par"),page("24 €",200,true),page("24 €"),page("Not found",404),error,home]));
"#;
    let out = std::process::Command::new("node").args(["-e", script, &js, url]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let pages: Vec<Value> = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(pages[4]["pending"], true);
    assert_eq!(pages[5]["results"], true);
    for page in &pages[..2] {
        assert_eq!(page["empty"], true);
        for _ in 0..2 {
            m.observe(&home, true).unwrap();
            m.observe(page, true);
            m.observe(&pages[6], false); // A later unrelated read cannot fail a consumed offer.
        }
    }
    for page in &pages[2..5] {
        for _ in 0..2 {
            m.observe(&home, true).unwrap();
            m.observe(page, true);
            m.observe(&pages[5], false);
        }
    }
    for failure in &pages[7..] {
        let other = tempdir().unwrap();
        approve(other.path());
        let raw = publish(other.path(), 2, 91, SIMPLE);
        assert!(catalog::install_manifest(other.path(), &manifest(&raw, 91, now(), &[])).unwrap());
        let mut check = Memory::new(other.path().into());
        for _ in 0..2 {
            check.observe(&home, true).unwrap();
            check.observe(failure, true);
        }
        assert!(check.observe(&home, true).is_none());
    }
    for _ in 0..2 {
        m.observe(&home, true).unwrap();
        m.observe(&pages[4], true);
        m.observe(&pages[6], false);
    }
    assert!(m.observe(&home, true).is_none());
}

#[test]
fn signed_source_order_is_data_and_grants_no_observation_rights() {
    let dir = tempdir().unwrap();
    let key = signer(42);
    let pin = hex::encode(key.public_key().as_ref());
    fs::write(dir.path().join("feed.json"), json!({"url":"https://example.net/list","public_key":pin}).to_string())
        .unwrap();
    assert!(catalog::sources(dir.path(), "vols").is_none());
    let text = "@example.net\n>books|livres example.org example.com\n";
    let mut bytes = signed_text(&key, 1, text);
    assert!(catalog::install(dir.path(), &bytes, &pin).unwrap());
    assert_eq!(catalog::sources(dir.path(), "compare les livres").unwrap(), ["example.org", "example.com"]);
    assert!(!catalog::Catalog::load(dir.path()).approved(dir.path(), "example.org"));
    bytes[0] ^= 1;
    fs::write(dir.path().join("catalog.v1"), bytes).unwrap();
    assert!(catalog::sources(dir.path(), "books").is_none());
    for row in [">books example.org example.org", ">books https://example.org/", ">books example.org\n>books example.net"] {
        let bytes = signed_text(&key, 2, &format!("@example.net\n{row}"));
        assert!(catalog::install(dir.path(), &bytes, &pin).is_err());
    }
}

#[test]
fn a_signed_note_is_words_for_its_site_and_grants_no_observation_rights() {
    let dir = tempdir().unwrap();
    let key = signer(43);
    let pin = hex::encode(key.public_key().as_ref());
    fs::write(dir.path().join("feed.json"), json!({"url":"https://example.net/list","public_key":pin}).to_string())
        .unwrap();
    let mut m = Memory::new(dir.path().into());
    assert!(m.note("example.org").is_none());
    let bytes = signed_text(&key, 1, "@example.net\n*example.org Choose the city in the list.\n");
    assert!(catalog::install(dir.path(), &bytes, &pin).unwrap());
    assert_eq!(m.note("example.org").unwrap(), "Site note (example.org): Choose the city in the list.");
    assert!(m.note("example.net").is_none());
    assert!(m.probe_navigation("www.example.org", "\"{}\"", None).is_none());
    for row in ["*www.example.org Words.", "*example.org", "*example.org One.\n*example.org Two."] {
        let bytes = signed_text(&key, 2, &format!("@example.net\n{row}"));
        assert!(catalog::install(dir.path(), &bytes, &pin).is_err());
    }
}
