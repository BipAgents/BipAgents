//! Synthetic group experiment. The only caller is the test harness, never a browser or a real place.
use super::group::{Day, Directory, Key, Member, Policy, Roster, Submission, CELLS, MAX_DIRECTORY, SIZE, WIDTH};
use crate::profile_files;
use anyhow::{ensure, Result};
use chacha20::{
    cipher::{KeyIvInit, StreamCipher},
    ChaCha20,
};
use ed25519_dalek::{SigningKey, VerifyingKey};
use hkdf::Hkdf;
use rand::{rngs::OsRng, seq::IteratorRandom, Rng};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};
use x25519_dalek::{PublicKey, ReusableSecret};
use zeroize::Zeroizing;

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Journal {
    // Seen on the local calendar. No age supplied by the coordinator is trusted.
    first_seen: BTreeMap<String, Day>,
    sealed: Option<Day>,
    attempted: BTreeSet<String>,
    pending: BTreeSet<(String, bool)>,
    enabled: bool,
}

fn transaction<T>(dir: &Path, change: impl FnOnce(&mut Journal) -> Result<T>) -> Result<T> {
    // Tests provide an existing private place directory. Never recreate lost state on send.
    ensure!(dir.is_dir(), "missing place directory");
    let _guard = profile_files::lock(dir)?;
    let path = dir.join("group-test.json");
    let mut state: Journal = match fs::read(&path) {
        Ok(b) => serde_json::from_slice(&b)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Journal::default(),
        Err(e) => return Err(e.into()),
    };
    let result = change(&mut state)?;
    profile_files::write_registry(&path, &serde_json::to_vec(&state)?)?;
    Ok(result)
}

fn enable(dir: &Path, on: bool) -> Result<()> {
    transaction(dir, |j| {
        j.enabled = on;
        if !on {
            j.pending.clear();
        }
        Ok(())
    })
}

// A signed enrollment snapshot is observed on the local UTC clock. Do not silently
// forget an eligible participant just because a later directory omits them.
fn remember(dir: &Path, today: Day, directory: &Directory, issuer: &VerifyingKey) -> Result<()> {
    directory.verify(today, issuer)?;
    transaction(dir, |j| {
        ensure!(j.enabled);
        for id in &directory.identities {
            j.first_seen.entry(hex::encode(id)).or_insert(today);
        }
        ensure!(j.first_seen.len() <= MAX_DIRECTORY, "directory capacity exceeded");
        Ok(())
    })
}

fn site_id(line: &str) -> Option<String> {
    let (source, _) = line.split_once(' ')?;
    let site = super::shape::host_root(source)?;
    Some(hex::encode(Sha256::digest(site)))
}

// Keep proofs separate so queue updates never rewrite three months of signed rosters.
// Only public proof material goes here. The private journal is already durable on entry.
fn archive(dir: &Path, today: Day, roster: &Roster) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if let Some(day) = name.to_str().and_then(|s| s.strip_prefix("mix-proof-")).and_then(|d| d.parse::<Day>().ok())
        {
            if today.saturating_sub(day) >= 90 {
                fs::remove_file(entry.path())?;
            }
        }
    }
    profile_files::write_registry(&dir.join(format!("mix-proof-{today}")), &roster.proof())?;
    Ok(())
}

// Never evict spent fingerprints. At capacity, send only padding.
const MAX_SPENT: usize = 40_000;

fn queue(dir: &Path, line: &str, broken: bool) -> Result<()> {
    enqueue(dir, &super::shape::Vocabulary::default(), line, broken)
}

fn enqueue(dir: &Path, words: &super::shape::Vocabulary, line: &str, broken: bool) -> Result<()> {
    if words.row(line).is_none() {
        return Ok(());
    }
    transaction(dir, |j| {
        if j.enabled
            && j.attempted.len() < MAX_SPENT
            && j.pending.len() < 128
            && site_id(line).is_some_and(|id| !j.attempted.contains(&id))
        {
            j.pending.insert((line.into(), broken));
        }
        Ok(())
    })
}

fn exchange(secret: &ReusableSecret, peer: Key) -> Result<x25519_dalek::SharedSecret> {
    let shared = secret.diffie_hellman(&PublicKey::from(peer));
    ensure!(shared.was_contributory(), "all-zero shared secret");
    Ok(shared)
}

fn draw(rng: &mut impl Rng) -> Option<usize> {
    rng.gen_bool(0.5).then(|| rng.gen_range(0..CELLS))
}

struct Participant {
    private: Box<ReusableSecret>,
    member: Member,
}

impl Participant {
    fn join(today: Day, policy: &Policy, identity: &SigningKey) -> Self {
        let private = Box::new(ReusableSecret::random_from_rng(OsRng));
        let member = Member::signed(today, policy, identity, PublicKey::from(private.as_ref()).to_bytes());
        Self { private, member }
    }

    fn send(
        self,
        dir: &Path,
        today: Day,
        policy: &Policy,
        identity: &SigningKey,
        issuer: &VerifyingKey,
        roster: &Roster,
    ) -> Result<Submission> {
        let mut rng = OsRng;
        self.prepare(dir, today, policy, identity, issuer, roster, draw(&mut rng))
    }

    // Only tests force the random outcome to exercise collisions deterministically.
    #[allow(clippy::too_many_arguments)]
    fn prepare(
        self,
        dir: &Path,
        today: Day,
        policy: &Policy,
        identity: &SigningKey,
        issuer: &VerifyingKey,
        roster: &Roster,
        slot: Option<usize>,
    ) -> Result<Submission> {
        ensure!(identity.verifying_key().to_bytes() == self.member.identity);
        let own = self.member.ephemeral;
        let context = roster.id();
        let data = transaction(dir, |j| {
            ensure!(j.enabled && j.sealed.is_none_or(|last| last < today), "disabled or consumed round");
            let known: BTreeMap<Key, Day> = roster
                .members
                .iter()
                .filter_map(|m| j.first_seen.get(&hex::encode(m.identity)).map(|d| (m.identity, *d)))
                .collect();
            roster.verify(today, policy, &known, issuer)?;
            let expected = j
                .first_seen
                .iter()
                .filter(|(_, first)| today.saturating_sub(**first) >= 30)
                .map(|(key, _)| key.as_str());
            ensure!(
                expected.eq(roster.directory.identities.iter().map(hex::encode)),
                "directory differs from local enrollment"
            );
            ensure!(
                roster.members.iter().any(|m| m.identity == self.member.identity && m.ephemeral == own),
                "missing own key"
            );
            let mut data = vec![0u8; SIZE];
            for peer in roster.members.iter().filter(|m| m.identity != self.member.identity) {
                let shared = exchange(&self.private, peer.ephemeral)?;
                let info =
                    [b"Bip/site-mix/pair".as_slice(), &own.min(peer.ephemeral), &own.max(peer.ephemeral)].concat();
                let mut stream_key = Zeroizing::new([0u8; 32]);
                Hkdf::<Sha256>::new(Some(&context), shared.as_bytes())
                    .expand(&info, &mut *stream_key)
                    .map_err(|_| anyhow::anyhow!("HKDF length"))?;
                // One key per unordered pair, transcript and round. The stream starts at byte zero once.
                ChaCha20::new((&*stream_key).into(), &Default::default()).apply_keystream(&mut data);
            }
            if let Some(slot) = slot {
                ensure!(slot < CELLS);
                // Only canonical names count. Never key the spent set by version, indices or parameter order.
                let pick = j
                    .pending
                    .iter()
                    .filter_map(|(line, broken)| {
                        let id = site_id(line)?;
                        if j.attempted.len() >= MAX_SPENT || j.attempted.contains(&id) {
                            return None;
                        }
                        Some((id, policy.cell(line, *broken)?))
                    })
                    .choose(&mut OsRng);
                if let Some((id, cell)) = pick {
                    j.attempted.insert(id);
                    // Even a retest would reveal the same site again. One lifetime attempt covers both.
                    j.pending.retain(|(line, _)| site_id(line).is_some_and(|k| !j.attempted.contains(&k)));
                    for (dst, b) in data[slot * WIDTH..][..WIDTH].iter_mut().zip(cell) {
                        *dst ^= b;
                    }
                }
            }
            j.sealed = Some(today);

            Ok(data)
        })?;
        // File and parent directory are synced before any bytes can leave. No retry or response parser.
        archive(dir, today, roster)?;
        Ok(Submission::sign(identity, context, data))
    }
}

use super::group::{Coordinator, Round};
use tempfile::TempDir;
const NOTE: &str = "www.example.org www.example.org /search q";
const OTHER: &str = "www.example.org www.example.org /find term";

struct Lab {
    server: Coordinator,
    issuer: SigningKey,
    clients: Vec<(TempDir, SigningKey)>,
    policy: Policy,
}

impl Lab {
    fn new() -> Result<Self> {
        Ok(regression::lab_n(16, Policy::synthetic(OTHER)?))
    }
    fn members(&self, day: Day) -> Vec<Participant> {
        self.clients.iter().map(|(_, key)| Participant::join(day, &self.policy, key)).collect()
    }
    fn start(&mut self, day: Day) -> Result<(Round, Vec<Participant>)> {
        let participants = self.members(day);
        let roster = participants.iter().map(|p| p.member.clone()).collect();
        Ok((self.server.open(day, &self.policy, roster, &self.issuer)?, participants))
    }
    fn block(&self, p: Participant, idx: usize, roster: &Roster, slot: Option<usize>) -> Result<Submission> {
        let (dir, key) = &self.clients[idx];
        p.prepare(dir.path(), roster.day, &self.policy, key, &self.issuer.verifying_key(), roster, slot)
    }
}

#[test]
fn sixteen_places_absence_no_retry_collision_and_verified_retest() -> Result<()> {
    let mut lab = Lab::new()?;
    let first = lab.clients[0].0.path().to_owned();
    queue(&first, NOTE, false)?;
    // A duplicated or malformed flag cannot publish. One sender is missing after committing its attempt.
    let (mut round, participants) = lab.start(31)?;
    for (i, p) in participants.into_iter().enumerate() {
        let s = lab.block(p, i, round.roster(), Some(7))?;
        assert_eq!(s.block.len(), 32768);
        if i != 0 {
            round.receive(s)?;
        }
    }
    assert!(round.close().is_none());
    // Simulate process restart and a dishonest failure message by offering the same candidate again.
    queue(&first, NOTE, false)?;
    let (mut round, participants) = lab.start(32)?;
    for (i, p) in participants.into_iter().enumerate() {
        round.receive(lab.block(p, i, round.roster(), Some(7))?)?;
    }
    assert!(round.close().unwrap().is_empty());
    for idx in [1, 2] {
        queue(lab.clients[idx].0.path(), NOTE, false)?;
    }
    queue(lab.clients[3].0.path(), OTHER, true)?;
    let (mut round, participants) = lab.start(33)?;
    for (i, p) in participants.into_iter().enumerate() {
        round.receive(lab.block(p, i, round.roster(), Some(if i == 3 { 500 } else { 7 }))?)?;
    }
    assert_eq!(round.close().unwrap(), BTreeSet::from([(OTHER.to_string(), true)]));
    // A single note is visible only in the complete sum. A published positive and a private host are ignored.
    queue(lab.clients[4].0.path(), NOTE, false)?;
    queue(lab.clients[5].0.path(), OTHER, false)?;
    queue(lab.clients[6].0.path(), "shop.alexdupont.fr shop.alexdupont.fr /search q", false)?;
    let (mut round, participants) = lab.start(34)?;
    for (i, p) in participants.into_iter().enumerate() {
        let s = lab.block(p, i, round.roster(), Some(11))?;
        assert_ne!(&s.block[11 * WIDTH..12 * WIDTH], lab.policy.cell(NOTE, false).unwrap());
        round.receive(s)?;
    }
    assert_eq!(round.close().unwrap(), BTreeSet::from([(NOTE.to_string(), false)]));
    Ok(())
}

#[test]
fn sixteen_places_reject_mixed_versions_forks_replay_and_short_membership() -> Result<()> {
    let mut lab = Lab::new()?;
    assert!(lab.start(30).is_err());
    let (mut round, mut participants) = lab.start(31)?;
    let roster = round.roster().clone();
    assert!(lab.start(31).is_err());
    let mut alternative = Coordinator::default();
    for m in &roster.members {
        alternative.enroll(m.identity, 1);
    }
    assert!(alternative.open(31, &lab.policy, roster.members[..7].to_vec(), &lab.issuer).is_err());
    let mut duplicate = roster.members.clone();
    duplicate[1] = duplicate[0].clone();
    assert!(alternative.open(31, &lab.policy, duplicate, &lab.issuer).is_err());
    let mut duplicate = roster.members.clone();
    duplicate[1].ephemeral = duplicate[0].ephemeral;
    assert!(alternative.open(31, &lab.policy, duplicate, &lab.issuer).is_err());
    let mut invalid = roster.members.clone();
    let mut low = [0; 32];
    low[0] = 1;
    let pos = invalid.iter().position(|m| m.identity == participants[1].member.identity).unwrap();
    invalid[pos] = Member::signed(31, &lab.policy, &lab.clients[1].1, low);
    assert!(alternative.open(31, &lab.policy, invalid, &lab.issuer).is_err());
    let last = participants.pop().unwrap();
    assert!(exchange(&last.private, low).is_err());
    let mut altered = lab.policy.clone();
    altered.version += 1;
    let (dir, key) = &lab.clients[14];
    assert!(participants
        .pop()
        .unwrap()
        .send(dir.path(), 31, &altered, key, &lab.issuer.verifying_key(), &roster)
        .is_err());
    let mut altered = lab.policy.clone();
    altered.published.clear();
    assert_ne!(altered.fingerprint(), lab.policy.fingerprint());
    let mut altered = lab.policy.clone();
    altered.sites.clear();
    assert_ne!(altered.fingerprint(), lab.policy.fingerprint());
    let block = lab.block(participants.remove(0), 0, &roster, Some(12))?;
    let replay = Submission::sign(&lab.clients[0].1, roster.id(), block.block.clone());
    round.receive(block)?;
    assert!(round.receive(replay).is_err());
    // A separately signed, otherwise valid second roster cannot obtain a second block.
    lab.server = Coordinator::default();
    for m in &roster.members {
        lab.server.enroll(m.identity, 1);
    }
    let (fork, mut second) = lab.start(31)?;
    assert_ne!(fork.roster().id(), roster.id());
    assert!(lab.block(second.remove(0), 0, fork.roster(), Some(9)).is_err());
    Ok(())
}

#[test]
fn sixteen_places_empty_blocks_coin_and_revocation() -> Result<()> {
    let mut lab = Lab::new()?;
    let dir = lab.clients[0].0.path().to_owned();
    queue(&dir, NOTE, false)?;
    let (mut round, participants) = lab.start(31)?;
    for (i, p) in participants.into_iter().enumerate() {
        let (d, key) = &lab.clients[i];
        let s = if i == 0 {
            lab.block(p, i, round.roster(), None)?
        } else {
            p.send(d.path(), 31, &lab.policy, key, &lab.issuer.verifying_key(), round.roster())?
        };
        assert_eq!(s.block.len(), SIZE);
        round.receive(s)?;
    }
    assert!(round.close().unwrap().is_empty());
    assert_eq!(transaction(&dir, |j| Ok(j.pending.len()))?, 1);
    enable(&dir, false)?;
    assert_eq!(transaction(&dir, |j| Ok(j.pending.len()))?, 0);
    let (round, mut participants) = lab.start(32)?;
    assert!(lab.block(participants.remove(0), 0, round.roster(), Some(1)).is_err());
    Ok(())
}

#[test]
fn public_sites_are_compiled_separately_from_test_fixtures() {
    let policy = Policy::reviewed("", Default::default()).unwrap();
    assert!(policy.cell(NOTE, false).is_none());
    assert!(policy.cell("shop.alexdupont.fr shop.alexdupont.fr /search q", false).is_none());
}

mod regression;

#[test]
fn reviewed_cells_use_the_verified_dictionary_and_no_unlisted_words() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let catalog = super::catalog::Catalog::load(dir.path());
    let published = include_str!("../../assets/site-memory.txt");
    let policy = Policy::reviewed(published, catalog.words().clone())?;
    let other = Policy::reviewed("", Default::default())?;
    let same_list = Policy::reviewed("", catalog.words().clone())?;
    assert_ne!(other.fingerprint(), same_list.fingerprint());
    let mut shared = 0;
    let mut private = 0;
    for line in published.lines() {
        let (source, target, route) = policy.words.row(line).unwrap();
        assert!(policy.cell(line, false).is_none());
        let cell = policy.cell(line, true);
        if [source, target].iter().all(|h| policy.sites.iter().any(|s| s == h)) {
            let block = cell.unwrap();
            assert_eq!(block.len(), WIDTH);
            assert_eq!(usize::from(block[4] & 127), route.split_whitespace().count() - 1);
            shared += 1;
        } else {
            assert!(cell.is_none());
            private += 1;
        }
    }
    assert!(shared > 0 && private > 0);
    let line =
        published.lines().find(|line| policy.cell(line, true).is_some() && other.cell(line, false).is_none()).unwrap();
    let unknown = format!("{line} unseen");
    assert!(policy.cell(&unknown, false).is_none());
    enable(dir.path(), true)?;
    enqueue(dir.path(), &policy.words, &unknown, false)?;
    assert!(transaction(dir.path(), |j| Ok(j.pending.is_empty()))?);
    Ok(())
}
