//! One fixed HTTPS resource per installation. Signature covers magic, sequence and gzip bytes.
use super::shape::{self, host_root, Vocabulary};
use super::{values::Table, watch};
use crate::profile_files;
use flate2::read::GzDecoder;
use ring::signature::{UnparsedPublicKey, ED25519};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::Read,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

const MAX_BYTES: usize = 1_000_000;
const MAX_TEXT: u64 = 4_000_000;
const NOTE_BYTES: usize = 2048;
const REVOCATIONS: &str = "revocations.v1";
const BUNDLE: &str = "catalog.v1";
// Only the offline publisher can sign a bundle. Feed configuration selects a URL, never a new trust root.
const SEED: &[u8] = include_bytes!("../../assets/site-memory.v1");
const PUBLISHER_PIN: &str = "b49e0a8fd1e614c8b250629dc8c52e14dd4e76a51feabe99f9d60d50c2b7e583";

#[derive(Deserialize)]
struct Feed {
    url: String,
    public_key: String,
}
fn settings(dir: &Path) -> Option<Feed> {
    let feed: Feed = serde_json::from_slice(&fs::read(dir.join("feed.json")).ok()?).ok()?;
    trusted(&feed.public_key).then_some(feed)
}

// Only unit tests can exercise publication, delegation and rotation with synthetic keys.
fn trusted(pin: &str) -> bool {
    cfg!(test) || pin == PUBLISHER_PIN
}

#[derive(Default)]
struct Index {
    authority: Option<watch::Authority>,
    vocabulary: bool,
    words: Vocabulary,
    approved: HashSet<String>,
    sources: HashMap<String, Vec<String>>,
    notes: HashMap<String, String>,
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
        // A public source is a suggestion, never permission to observe or learn on this host.
        if let Some(row) = line.strip_prefix('>') {
            let (needs, sites) = row.split_once(' ')?;
            if row.len() > 1024 {
                return None;
            }
            let sites: Vec<_> = sites.split(' ').map(str::to_owned).collect();
            let mut seen = HashSet::new();
            for site in &sites {
                if host_root(site)? != site || !seen.insert(site) {
                    return None;
                }
            }
            for word in needs.split('|') {
                if word.is_empty() || !word.chars().all(char::is_alphabetic)
                    || index.sources.insert(word.to_owned(), sites.clone()).is_some() {
                    return None;
                }
            }
        }
        // How a site is used, in words, for the agent that opens it. Never permission to observe or learn there.
        if let Some(row) = line.strip_prefix('*') {
            let (site, words) = row.split_once(' ')?;
            if row.len() > NOTE_BYTES
                || host_root(site)? != site
                || index.notes.insert(site.into(), words.into()).is_some()
            {
                return None;
            }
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
    if !trusted(pin) || !(76..=MAX_BYTES).contains(&bytes.len()) {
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
    let mut index = parse(&text)?;
    let mut grants = text.lines().filter_map(|s| s.strip_prefix('^'));
    // A signed, undelegated publication has no heartbeat or expiry.
    let Some(grant) = grants.next() else { return Some((version, index)) };
    let fields = grant.split_ascii_whitespace().collect::<Vec<_>>();
    let [key, issued, checksum] = fields.as_slice() else { return None };
    let key: watch::Id = hex::decode(key).ok()?.try_into().ok()?;
    if grants.next().is_some() || key.as_slice() == hex::decode(pin).ok()? || hex::decode(checksum).ok()?.len() != 32 {
        return None;
    }
    let mut authority = watch::Authority {
        version,
        key,
        issued: issued.parse().ok()?,
        hash: Sha256::digest(bytes).into(),
        ..Default::default()
    };
    for (target, route) in index.routes.values() {
        authority.known.insert(watch::id("route", target, route));
    }
    for (target, table) in &index.tables {
        authority.known.extend(table.codes.keys().map(|fp| watch::id("code", target, fp)));
    }
    index.authority = Some(authority);
    Some((version, index))
}

fn now() -> u64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_secs()
}

/// Each file's time and number: two files put in place one after the other can have the same time (a tick of the
/// kernel's clock), and a route withdrawn by the second would go on.
type Stamp = Option<(SystemTime, u64)>;
fn modified(dir: &Path) -> [Stamp; 3] {
    [BUNDLE, REVOCATIONS, "feed.json"].map(|name| {
        let meta = fs::metadata(dir.join(name)).ok()?;
        Some((meta.modified().ok()?, std::os::unix::fs::MetadataExt::ino(&meta)))
    })
}

pub(super) struct Catalog {
    seen: [Stamp; 3],
    index: Index,
    manifest: watch::Manifest,
}
impl Catalog {
    pub fn load(dir: &Path) -> Self {
        let seen = modified(dir);
        let seed = seen[2].is_none();
        let index = if seed {
            verified(SEED, PUBLISHER_PIN)
        } else {
            settings(dir).and_then(|feed| verified(&fs::read(dir.join(BUNDLE)).ok()?, &feed.public_key))
        }
        .map(|(_, i)| i)
        .unwrap_or_default();
        // Keep the high-water mark across a backwards local clock jump. A
        // future stamp cannot be installed or used for hints.
        let manifest = index
            .authority
            .as_ref()
            .and_then(|authority| {
                let bytes = fs::read(dir.join(REVOCATIONS)).ok()?;
                authority.verify(&bytes, u64::MAX).ok()
            })
            .unwrap_or_default();
        Self { seen, index, manifest }
    }
    fn current(&self, time: u64) -> bool {
        self.index.authority.is_none() || self.manifest.fresh(time)
    }
    pub fn allowed(&self, kind: &str, target: &str, item: &str) -> bool {
        let Some(authority) = &self.index.authority else { return true };
        let id = watch::id(kind, target, item);
        !authority.known.contains(&id) || (self.current(now()) && !self.manifest.revoked.contains(&id))
    }
    /// The signed note of a registrable site, whichever of its hosts is open.
    pub fn note(&mut self, dir: &Path, site: &str) -> Option<String> {
        self.approved(dir, site); // reads a new publication
        self.current(now()).then(|| self.index.notes.get(site).cloned())?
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
        self.current(now()).then_some(())?;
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
        self.index
            .routes
            .get(host)
            .filter(|(target, route)| self.allowed("route", target, route))
            .map(|(target, route)| (target.as_str(), route.as_str()))
    }
}

/// The embedded seed never changes within a process. A configured feed must still
/// pass the normal signature and freshness checks, with no fallback to the seed.
pub(crate) fn sources(dir: &Path, words: &str) -> Option<Vec<String>> {
    static BUNDLED: std::sync::LazyLock<Option<Index>> =
        std::sync::LazyLock::new(|| verified(SEED, PUBLISHER_PIN).map(|(_, i)| i));
    let feed;
    let index = if dir.join("feed.json").exists() {
        feed = Catalog::load(dir);
        feed.current(now()).then_some(&feed.index)?
    } else {
        BUNDLED.as_ref().filter(|index| index.authority.is_none())?
    };
    words.split(|c: char| !c.is_alphabetic()).find_map(|w| index.sources.get(w).cloned())
}

pub fn install(dir: &Path, bytes: &[u8], pin: &str) -> anyhow::Result<bool> {
    let (version, index) = verified(bytes, pin).ok_or_else(|| anyhow::anyhow!("invalid site catalog"))?;
    anyhow::ensure!(index.authority.as_ref().is_none_or(|a| a.issued <= now()), "future publication");
    fs::create_dir_all(dir)?;
    let _lock = profile_files::lock(dir)?;
    let path = dir.join(BUNDLE);
    if fs::read(&path).ok().and_then(|previous| verified(&previous, pin)).is_some_and(|(v, _)| v >= version) {
        return Ok(false);
    }
    profile_files::write_atomic_with(&path, bytes, 0o600)?;
    Ok(true)
}

pub fn install_manifest(dir: &Path, bytes: &[u8]) -> anyhow::Result<bool> {
    fs::create_dir_all(dir)?;
    let _lock = profile_files::lock(dir)?;
    let catalog = Catalog::load(dir);
    let authority = catalog.index.authority.as_ref().ok_or_else(|| anyhow::anyhow!("no watch delegation"))?;
    let next = authority.verify(bytes, now())?;
    if !next.extends(&catalog.manifest) {
        return Ok(false);
    }
    profile_files::write_atomic_with(&dir.join(REVOCATIONS), bytes, 0o600)?;
    fs::File::open(dir)?.sync_all()?;
    Ok(true)
}

async fn get(client: &reqwest::Client, url: &str, limit: usize) -> anyhow::Result<Vec<u8>> {
    let mut response = client.get(url).send().await?.error_for_status()?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        anyhow::ensure!(bytes.len() + chunk.len() <= limit, "oversized catalog resource");
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

async fn refresh(dir: &Path, feed: &Feed) -> anyhow::Result<()> {
    let client = reqwest::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(30))
        .build()?;
    let url = format!("{}/revocations", feed.url.trim_end_matches('/'));
    let (a, b) = tokio::join!(get(&client, &feed.url, MAX_BYTES), get(&client, &url, watch::MAX));
    let installed = a.and_then(|bytes| install(dir, &bytes, &feed.public_key));
    if Catalog::load(dir).index.authority.is_some() {
        install_manifest(dir, &b?)?;
    }
    installed?;
    Ok(())
}

pub async fn sync(dir: PathBuf) {
    // An operator must still provision the endpoint explicitly.
    while let Some(feed) = settings(&dir) {
        if refresh(&dir, &feed).await.is_err() {
            tracing::warn!("site catalog unavailable, keeping previous version")
        }
        tokio::time::sleep(Duration::from_secs(12 * 3600)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn offline_publisher_interoperates_with_the_bridge() {
        let pin = PUBLISHER_PIN;
        let bytes = SEED;
        let (version, index) = verified(bytes, pin).unwrap();
        assert_eq!(version, 11);
        let mut text = String::new();
        GzDecoder::new(&bytes[76..]).read_to_string(&mut text).unwrap();
        let rows: Vec<_> = text.lines().filter(|l| l.starts_with('>')).collect();
        assert_eq!(rows.join("\n"), include_str!("../../assets/site-sources.txt").trim_end());
        assert_eq!(index.sources["vols"], ["skyscanner.fr", "kayak.fr", "momondo.fr"]);
        let notes: Vec<_> = text.lines().filter(|l| l.starts_with('*')).collect();
        assert_eq!(notes.join("\n"), include_str!("../../assets/site-notes.txt").trim_end());
        assert_eq!(index.notes.len(), notes.len());
        assert!(index.authority.is_none());
        assert!(index.vocabulary);
        assert_eq!(index.routes.len(), include_str!("../../assets/site-memory.txt").lines().count());
        for line in include_str!("../../assets/site-memory.txt").lines() {
            let (source, target, route) = index.words.row(line).unwrap();
            assert_eq!(index.routes[source], (target.to_owned(), route.to_owned()));
        }
        let hosts = include_str!("../../assets/site-hosts.txt").lines().collect::<Vec<_>>();
        assert_eq!(index.approved.len(), hosts.len());
        assert!(hosts.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(hosts.iter().all(|host| index.approved.contains(*host)));
        let places = include_str!("../../assets/site-places.txt");
        assert_eq!(index.tables.values().map(|t| t.names.len()).sum::<usize>(), places.lines().count());
        for row in places.lines() {
            let (target, fields) = row.split_once(' ').unwrap();
            let (mode, name) = fields.split_once(' ').unwrap();
            let place = &index.tables[target].names[&name.to_lowercase()];
            assert_eq!(place.label, name);
            assert_eq!(mode, if place.code.starts_with('#') { "local" } else { "shared" });
        }
        assert_eq!(
            index.words.manifest(),
            format!("{}\n{}", shape::vocabulary(), include_str!("../../assets/site-vocabulary.txt").trim_end())
        );
        assert!(verified(bytes, &"00".repeat(32)).is_none());
    }
    #[test]
    fn bundled_routes_and_values_never_require_a_test_heartbeat() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(REVOCATIONS), b"stale file").unwrap();
        let mut catalog = Catalog::load(dir.path());
        for time in [0, 1_799_929_999, 1_799_930_000, 1_799_930_001, u64::MAX] {
            assert!(catalog.current(time));
        }
        let source = catalog
            .index
            .routes
            .iter()
            .find(|(_, (target, _))| catalog.index.tables.contains_key(target))
            .unwrap()
            .0
            .clone();
        let target = catalog.lookup(dir.path(), &source).unwrap().0.to_owned();
        assert!(catalog.table(&target).is_some());
        assert!(install_manifest(dir.path(), &[0; 116]).is_err());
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
