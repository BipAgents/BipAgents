//! cargo run --manifest-path tools/site-notes/Cargo.toml -- <reviewed bench captures...>
//! Input stays on the bench. Emit only canonical public search shapes.
#[path = "../../src/site_memory/shape.rs"]
#[allow(dead_code)]
mod shape;
use serde_json::Value;
use shape::Vocabulary;
use std::{collections::BTreeSet, fs};
use url::Url;

fn extract(run: &Value, words: &Vocabulary) -> Option<String> {
    if run["reached"] != "oui" || run["price_correct"] != true || !run["excluded"].is_null() {
        return None;
    }
    let screens = run["screens"].as_array()?;
    let mut guest = screens
        .iter()
        .take_while(|s| ["login", "pay", "card", "contact", "denied", "captcha"].iter().all(|k| s[k] == false))
        .filter(|s| s["status"] == 200);
    let source = guest.next()?["host"].as_str()?;
    for page in run["pages"].as_array()? {
        if page[2] != false {
            break;
        }
        let Some(address) = page[1].as_str().filter(|s| s.contains('?')) else { continue };
        let url = Url::parse(&format!("https://{}", address.replace("&amp;", "&"))).ok()?;
        let target = url.host_str()?;
        let approved = include_str!("../../assets/site-hosts.txt");
        if ![source, target].iter().all(|h| approved.lines().any(|a| a == *h)) {
            return None;
        }
        if page[0] != target || !guest.any(|s| s["host"] == target) {
            return None;
        }
        let scope = words.scope(target);
        // Only the offline bench proposes reduced candidates from noisy captures.
        // The separate signer still requires two successful exact guest trials.
        let names = url
            .query_pairs()
            .filter(|(key, _)| scope.known(key))
            .map(|(key, value)| scope.field(&key, &value))
            .collect::<Vec<_>>();
        let route = scope.shape(url.path(), names.iter().map(String::as_str))?;
        let line = format!("{source} {target} {route}");
        words.row(&line)?;
        return Some(line);
    }
    None
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let hosts = include_str!("../../assets/site-hosts.txt").lines().collect::<Vec<_>>();
    let words = Vocabulary::reviewed(include_str!("../../assets/site-vocabulary.txt"), &hosts)
        .ok_or("Invalid bench vocabulary")?;
    let mut notes = BTreeSet::new();
    let mut accepted = 0;
    for file in std::env::args_os().skip(1) {
        if let Some(line) = extract(&serde_json::from_slice(&fs::read(file)?)?, &words) {
            notes.insert(line);
            accepted += 1;
        }
    }
    eprintln!("{accepted} verified runs, {} distinct shapes", notes.len());
    if notes.is_empty() {
        return Err("No verified public results".into());
    }
    for line in notes {
        println!("{line}");
    }
    Ok(())
}
