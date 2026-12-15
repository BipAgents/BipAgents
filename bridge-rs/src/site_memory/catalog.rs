//! One fixed HTTPS resource per installation. Signature covers magic, sequence and gzip bytes.
use super::shape::{self, host_root, Vocabulary};
use super::values::Table;
use crate::profile_files;
use flate2::read::GzDecoder;
use ring::signature::{UnparsedPublicKey, ED25519};
use serde::Deserialize;
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::Read,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

const MAX_BYTES: usize = 1_000_000;
const MAX_TEXT: u64 = 4_000_000;
const BUNDLE: &str = "catalog.v1";
// This pin authenticates the bundled, offline bench snapshot only. It never authorizes a network update.
const SEED: &[u8] = include_bytes!("../../assets/site-memory.v1");
const SEED_PIN: &str = "f4b93530a0a8c62e4e92d5c7b80d859fc07973a775b1acf050653f05c55086b2";

#[derive(Deserialize)]
struct Feed {
    url: String,
    public_key: String,
}
fn settings(dir: &Path) -> Option<Feed> {
    serde_json::from_slice(&fs::read(dir.join("feed.json")).ok()?).ok()
}

#[derive(Default)]
struct Index {
    vocabulary: bool,
    words: Vocabulary,
    approved: HashSet<String>,
    values: HashMap<String, String>,
    tables: HashMap<String, Table>,
    routes: HashMap<String, (String, String)>,
}
fn parse(text: &str) -> Option<Index> {
    let mut index = Index::default();
    let vocabulary = shape::vocabulary();
    for line in text.lines() {
        if line == vocabulary {
            index.vocabulary = true;
        }
        if let Some(host) = line.strip_prefix('@').filter(|h| host_root(h).is_some()) {
            index.approved.insert(host.to_owned());
            if index.approved.len() > 40_000 {
                return None;
            }
        }
    }
    if !text.is_empty() && index.approved.is_empty() {
        return None;
    }
    let mut hosts = index.approved.iter().map(String::as_str).collect::<Vec<_>>();
    hosts.sort_unstable();
    if index.vocabulary {
        for line in text.lines().filter(|l| l.starts_with('+')) {
            // Unknown extension syntax affects only the unsupported host.
            let _ = index.words.add(line, &hosts);
        }
    }
    for line in text.lines() {
        let decoded;
        let line = if let Some(record) = line.strip_prefix('~') {
            if !index.vocabulary || record.len() > 50 {
                continue;
            }
            let Some(value) = hex::decode(record).ok().and_then(|b| index.words.decode(&hosts, &b)) else { continue };
            decoded = value;
            &decoded
        } else {
            line
        };
        let Some((source, target, route)) = index.words.row(line) else { continue };
        if !index.approved.contains(source) || !index.approved.contains(target) {
            continue;
        }
        if index.routes.insert(source.into(), (target.into(), route.into())).is_some() || index.routes.len() > 20_000 {
            return None;
        }
    }
    if index.vocabulary {
        // An unsupported or ambiguous value disables only its target table.
        // Never keep an arbitrary first match for a duplicated public name.
        let mut rejected = HashSet::new();
        for row in text.lines().filter(|l| l.starts_with('=')) {
            let Some((host, _)) = row[1..].split_once(' ') else { continue };
            if index.approved.contains(host)
                && !rejected.contains(host)
                && index.tables.entry(host.into()).or_default().add(row, host).is_none()
            {
                rejected.insert(host);
                index.tables.remove(host);
            }
        }
    }
    for (target, route) in index.routes.values() {
        if index.tables.contains_key(target)
            && super::values::fields(index.words.scope(target), route).is_some()
            && index.values.insert(target.clone(), route.clone()).is_some_and(|r| r != *route)
        {
            return None;
        }
    }
    Some(index)
}

fn verified(bytes: &[u8], pin: &str) -> Option<(u64, Index)> {
    if !(76..=MAX_BYTES).contains(&bytes.len()) {
        return None;
    }
    let (signature, body) = bytes.split_at(64);
    UnparsedPublicKey::new(&ED25519, hex::decode(pin).ok()?).verify(body, signature).ok()?;
    let payload = body.strip_prefix(b"BSM1")?;
    let version = u64::from_be_bytes(payload.get(..8)?.try_into().ok()?);
    if version == 0 {
        return None;
    }
    let mut text = String::new();
    GzDecoder::new(&payload[8..]).take(MAX_TEXT + 1).read_to_string(&mut text).ok()?;
    if text.len() as u64 > MAX_TEXT {
        return None;
    }
    Some((version, parse(&text)?))
}

fn modified(dir: &Path) -> Option<SystemTime> {
    fs::metadata(dir.join(BUNDLE)).ok()?.modified().ok()
}

pub(super) struct Catalog {
    seen: Option<SystemTime>,
    index: Index,
}
impl Catalog {
    pub fn load(dir: &Path) -> Self {
        let seen = modified(dir);
        let index = settings(dir)
            .and_then(|feed| verified(&fs::read(dir.join(BUNDLE)).ok()?, &feed.public_key))
            .or_else(|| verified(SEED, SEED_PIN))
            .map(|(_, i)| i)
            .unwrap_or_default();
        Self { seen, index }
    }
    pub fn scope(&self, host: &str) -> &shape::Scope {
        self.index.words.scope(host)
    }
    pub fn value_route(&self, host: &str) -> Option<&String> {
        self.index.values.get(host)
    }
    pub fn pair(&self, host: &str) -> Option<[&str; 4]> {
        let route = self.value_route(host)?;
        let fields = super::values::fields(self.scope(host), route)?;
        let (path, names) = route.split_once(' ')?;
        let date = names.split(' ').find(|word| word.contains(':')).unwrap_or_default();
        Some([path, fields["fromId"], fields["toId"], date])
    }
    pub fn table(&self, host: &str) -> Option<&Table> {
        self.index.tables.get(host)
    }
    pub fn has_dictionary(&self) -> bool {
        self.index.vocabulary
    }
    pub fn declared(&self, host: &str, path: &str, name: &str) -> Option<String> {
        self.index.vocabulary.then_some(())?;
        self.scope(host).declared(path, name)
    }
    #[cfg(test)]
    pub(super) fn words(&self) -> &Vocabulary {
        &self.index.words
    }
    pub fn approved(&mut self, dir: &Path, host: &str) -> bool {
        if modified(dir) != self.seen {
            *self = Self::load(dir)
        }
        self.index.approved.contains(host)
    }
    pub fn lookup(&mut self, dir: &Path, host: &str) -> Option<(&str, &str)> {
        if !self.approved(dir, host) {
            return None;
        }
        self.index.routes.get(host).map(|(target, route)| (target.as_str(), route.as_str()))
    }
}

pub fn install(dir: &Path, bytes: &[u8], pin: &str) -> anyhow::Result<bool> {
    let (version, _) = verified(bytes, pin).ok_or_else(|| anyhow::anyhow!("invalid site catalog"))?;
    fs::create_dir_all(dir)?;
    let _lock = profile_files::lock(dir)?;
    let path = dir.join(BUNDLE);
    if fs::read(&path).ok().and_then(|previous| verified(&previous, pin)).is_some_and(|(v, _)| v >= version) {
        return Ok(false);
    }
    profile_files::write_atomic_with(&path, bytes, 0o600)?;
    Ok(true)
}

async fn refresh(dir: &Path, feed: &Feed) -> anyhow::Result<()> {
    let client = reqwest::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(30))
        .build()?;
    let mut response = client.get(&feed.url).send().await?.error_for_status()?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        anyhow::ensure!(bytes.len() + chunk.len() <= MAX_BYTES, "oversized catalog");
        bytes.extend_from_slice(&chunk);
    }
    install(dir, &bytes, &feed.public_key)?;
    Ok(())
}

pub async fn sync(dir: PathBuf) {
    // No production endpoint or signing pin until explicitly provisioned by the operator.
    while let Some(feed) = settings(&dir) {
        if refresh(&dir, &feed).await.is_err() {
            tracing::warn!("site catalog unavailable, keeping previous version")
        }
        tokio::time::sleep(Duration::from_secs(86400)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn offline_publisher_interoperates_with_the_bridge() {
        // A disposable test key signed this sample using the separate offline guichet CLI.
        let pin = SEED_PIN;
        let bytes = SEED;
        let (version, index) = verified(bytes, pin).unwrap();
        assert_eq!(version, 5);
        assert!(index.vocabulary);
        assert_eq!(index.routes.len(), include_str!("../../assets/site-memory.txt").lines().count());
        for line in include_str!("../../assets/site-memory.txt").lines() {
            let (source, target, route) = index.words.row(line).unwrap();
            assert_eq!(index.routes[source], (target.to_owned(), route.to_owned()));
        }
        assert_eq!(index.approved.len(), include_str!("../../assets/site-hosts.txt").lines().count());
        assert_eq!(
            index.words.manifest(),
            format!("{}\n{}", shape::vocabulary(), include_str!("../../assets/site-vocabulary.txt").trim_end())
        );
        assert!(verified(bytes, &"00".repeat(32)).is_none());
    }
    #[test]
    fn unsupported_rows_leave_other_entries_usable() {
        let index = parse(
            "@example.org\n@example.net\nexample.org example.org /search q\nexample.net example.net /future term",
        )
        .unwrap();
        assert_eq!(index.routes.len(), 1);
        assert!(index.routes.contains_key("example.org"));
    }

    #[test]
    fn reject_unreviewed_hosts_even_if_syntactically_valid() {
        assert!(parse("@www.example.org\nshop.alexdupont.fr shop.alexdupont.fr /search q").unwrap().routes.is_empty());
        assert!(parse("@www.example.org\nwww.example.org shop.example.org /search q").unwrap().routes.is_empty());
    }
}
