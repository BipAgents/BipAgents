//! Shared offline protocol harness. Identical in the bridge and guichet trees.
//! No route or scheduler is registered. Inputs are synthetic bench records only.
use super::shape;
use anyhow::{ensure, Result};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub const CELLS: usize = 1024;
pub const WIDTH: usize = 32;
pub const SIZE: usize = CELLS * WIDTH;
pub type Key = [u8; 32];
/// Complete days since the Unix epoch, in UTC.
pub type Day = u64;
pub const MAX_DIRECTORY: usize = 40_000;
pub const VERSION: u16 = 1;

#[derive(Clone, Debug)]
pub struct Policy {
    pub version: u16,
    pub sites: Vec<String>,
    pub published: BTreeSet<String>,
    pub words: shape::Vocabulary,
}

impl Policy {
    pub fn synthetic(published: &str) -> Result<Self> {
        Self::new("www.example.org", published, shape::Vocabulary::default())
    }
    pub fn reviewed(published: &str, words: shape::Vocabulary) -> Result<Self> {
        Self::new(include_str!("site-shareable.txt"), published, words)
    }
    fn new(list: &str, published: &str, words: shape::Vocabulary) -> Result<Self> {
        let sites = list.lines().map(String::from).collect::<Vec<_>>();
        ensure!(
            sites.len() <= 40_000
                && sites.windows(2).all(|p| p[0] < p[1])
                && sites.iter().all(|h| shape::host_root(h).is_some()),
            "invalid sites"
        );
        let published = published.lines().map(String::from).collect::<BTreeSet<_>>();
        ensure!(published.iter().all(|line| words.row(line).is_some()), "invalid catalog");
        Ok(Self { version: VERSION, sites, published, words })
    }
    pub fn fingerprint(&self) -> Key {
        let mut h = Sha256::new();
        h.update(b"Bip/site-mix/policy");
        h.update(self.version.to_be_bytes());
        for value in [
            self.words.manifest(),
            self.sites.join("\n"),
            self.published.iter().cloned().collect::<Vec<_>>().join("\n"),
        ] {
            h.update((value.len() as u64).to_be_bytes());
            h.update(value.as_bytes());
        }
        h.finalize().into()
    }
    fn hosts(&self) -> Vec<&str> {
        self.sites.iter().map(String::as_str).collect()
    }
    // The high bit of the count distinguishes a request to retest a published entry.
    pub fn cell(&self, line: &str, broken: bool) -> Option<Key> {
        if self.published.contains(line) != broken {
            return None;
        }
        let mut record = self.words.encode(&self.hosts(), line)?;
        if broken {
            record[4] |= 128
        }
        let mut cell = [0; WIDTH];
        cell[..record.len()].copy_from_slice(&record);
        let check = Sha256::digest(&cell[..25]);
        cell[25..].copy_from_slice(&check[..7]);
        Some(cell)
    }
    fn read(&self, data: &[u8]) -> Option<(String, bool)> {
        let mut cell: Key = data.try_into().ok()?;
        let broken = cell[4] & 128 != 0;
        cell[4] &= 127;
        let line = self.words.decode(&self.hosts(), cell.get(..5 + 2 * cell[4] as usize)?)?;
        (self.cell(&line, broken)? == data).then_some((line, broken))
    }
}

#[derive(Clone)]
pub struct Member {
    pub identity: Key,
    pub ephemeral: Key,
    signature: Signature,
}

fn announcement(day: Day, policy: Key, ephemeral: Key) -> Vec<u8> {
    [b"Bip/site-mix/join".as_slice(), &day.to_be_bytes(), &policy, &ephemeral].concat()
}
impl Member {
    pub fn signed(day: Day, policy: &Policy, identity: &SigningKey, ephemeral: Key) -> Self {
        Self {
            identity: identity.verifying_key().to_bytes(),
            ephemeral,
            signature: identity.sign(&announcement(day, policy.fingerprint(), ephemeral)),
        }
    }
}

/// A single, signed snapshot shared by all groups. Day is the UTC Unix day, taken
/// from the participant's clock. Only durable, mix-specific identities are ranked.
#[derive(Clone)]
pub struct Directory {
    pub day: Day,
    pub version: u16,
    pub identities: Vec<Key>,
    pub signature: Signature,
}

impl Directory {
    pub fn signed(day: Day, version: u16, mut identities: Vec<Key>, issuer: &SigningKey) -> Self {
        identities.sort_unstable();
        let mut directory = Self { day, version, identities, signature: Signature::from_bytes(&[0; 64]) };
        directory.signature = issuer.sign(&directory.id());
        directory
    }

    fn id(&self) -> Key {
        let mut h = Sha256::new();
        h.update(b"Bip/site-mix/directory");
        h.update(self.version.to_be_bytes());
        h.update(self.day.to_be_bytes());
        h.update((self.identities.len() as u64).to_be_bytes());
        for key in &self.identities {
            h.update(key);
        }
        h.finalize().into()
    }

    pub fn verify(&self, today: Day, issuer: &VerifyingKey) -> Result<()> {
        ensure!(self.version == VERSION && self.day == today, "stale directory");
        ensure!(
            self.identities.len() <= MAX_DIRECTORY && self.identities.windows(2).all(|p| p[0] < p[1]),
            "invalid directory"
        );
        ensure!(self.identities.binary_search(&issuer.to_bytes()).is_err(), "issuer is a member");
        issuer.verify_strict(&self.id(), &self.signature)?;
        Ok(())
    }

    // Public, deterministic partition. No signature bytes, session keys, server seed, activity
    // or other server-supplied tie breaker. Divide the permutation into balanced groups.
    pub fn groups(&self) -> Vec<BTreeSet<Key>> {
        let n = self.identities.len();
        if n < 8 {
            return Vec::new();
        }
        let context = self.id();
        let mut order = self.identities.clone();
        order.sort_by_cached_key(|key| {
            let mut h = Sha256::new();
            h.update(b"Bip/site-mix/rank");
            h.update(context);
            h.update(key);
            (Key::from(h.finalize()), *key)
        });
        let count = n.div_ceil(32);
        let mut keys = order.into_iter();
        (0..count).map(|i| keys.by_ref().take(n / count + usize::from(i < n % count)).collect()).collect()
    }
}

// The four nonzero canonical low-order inputs, in little endian. Retain the
// independent all-zero shared-secret check in the participant as well.
fn valid_ephemeral(key: Key) -> bool {
    let mut prime = [255; 32];
    prime[0] = 237;
    prime[31] = 127;
    let mut minus_one = prime;
    minus_one[0] -= 1;
    let mut one = [0; 32];
    one[0] = 1;
    key.iter().rev().lt(prime.iter().rev())
        && ![[0; 32], one, minus_one].contains(&key)
        && !matches!(
            hex::encode(key).as_str(),
            "e0eb7a7c3b41b8ae1656e3faf19fc46ada098deb9c32b1fd866205165f49b800"
                | "5f9c95bca3508c24b1d0b1559c83ef5b04445cc4581c8e86d8224eddd09f1157"
        )
}

#[derive(Clone)]
pub struct Roster {
    pub directory: std::sync::Arc<Directory>,
    pub day: Day,
    pub policy: Key,
    pub members: Vec<Member>,
    pub signature: Signature,
}
impl Roster {
    fn transcript(day: Day, policy: Key, directory: Key, members: &[Member]) -> Key {
        let mut h = Sha256::new();
        h.update(b"Bip/site-mix/roster");
        h.update(day.to_be_bytes());
        h.update(policy);
        h.update(directory);
        h.update((members.len() as u16).to_be_bytes());
        for m in members {
            h.update(m.identity);
            h.update(m.ephemeral);
        }
        h.finalize().into()
    }
    pub fn id(&self) -> Key {
        Self::transcript(self.day, self.policy, self.directory.id(), &self.members)
    }
    pub fn proof(&self) -> Vec<u8> {
        let mut bytes = self.day.to_be_bytes().to_vec();
        bytes.extend(self.policy);
        bytes.extend(self.directory.id());
        bytes.extend(self.directory.signature.to_bytes());
        bytes.push(self.members.len() as u8);
        for m in &self.members {
            bytes.extend(m.identity);
            bytes.extend(m.ephemeral);
            bytes.extend(m.signature.to_bytes());
        }
        bytes.extend(self.signature.to_bytes());
        bytes
    }
    fn validate(&self, day: Day, policy: &Policy, known: &BTreeMap<Key, Day>, issuer: &VerifyingKey) -> Result<()> {
        ensure!(self.day == day && self.policy == policy.fingerprint() && policy.version == VERSION, "wrong round");
        ensure!((8..=32).contains(&self.members.len()), "wrong group size");
        ensure!(self.members.windows(2).all(|w| w[0].identity < w[1].identity), "unordered members");
        issuer.verify_strict(&self.id(), &self.signature)?;
        self.directory.verify(day, issuer)?;
        let mut keys = BTreeSet::new();
        for m in &self.members {
            ensure!(
                known.get(&m.identity).is_some_and(|first| day.saturating_sub(*first) >= 30),
                "unknown or recent member"
            );
            ensure!(keys.insert(m.identity) && keys.insert(m.ephemeral), "duplicate key");
            ensure!(valid_ephemeral(m.ephemeral), "invalid X25519 key");
            VerifyingKey::from_bytes(&m.identity)?
                .verify_strict(&announcement(day, self.policy, m.ephemeral), &m.signature)?;
        }
        let actual = self.members.iter().map(|m| m.identity).collect::<BTreeSet<_>>();
        ensure!(self.directory.groups().contains(&actual), "not the assigned group");
        Ok(())
    }
    pub fn verify(&self, day: Day, policy: &Policy, known: &BTreeMap<Key, Day>, issuer: &VerifyingKey) -> Result<()> {
        self.validate(day, policy, known, issuer)
    }
}

/// One authenticated, fixed-size block per member. No slot identifier or receipt.
#[derive(Debug)]
pub struct Submission {
    pub identity: Key,
    pub roster: Key,
    pub block: Vec<u8>,
    pub signature: Signature,
}
impl Submission {
    pub fn sign(identity: &SigningKey, roster: Key, block: Vec<u8>) -> Self {
        let signature = identity.sign(&[b"Bip/site-mix/block".as_slice(), &roster, &block].concat());
        Self { identity: identity.verifying_key().to_bytes(), roster, block, signature }
    }
}

/// Test guichet. The directory is initialized by the lab's own clock and trusted enrollment.
/// An incomplete round never exports its accumulator. Dropping it abandons the whole round.
#[derive(Default)]
pub struct Coordinator {
    enrolled: BTreeMap<Key, Day>,
    sealed: Option<Day>,
}
impl Coordinator {
    pub fn enroll(&mut self, identity: Key, today: Day) {
        self.enrolled.entry(identity).or_insert(today);
    }
    pub fn open(&mut self, day: Day, policy: &Policy, members: Vec<Member>, issuer: &SigningKey) -> Result<Round> {
        ensure!(members.len() <= 32, "use open_all for multiple groups");
        Ok(self.open_all(day, policy, members, issuer)?.remove(0))
    }

    /// Seal every group from the same directory in one operation. Missing or extra
    /// announcements never cause participants to be reassigned to a smaller pool.
    pub fn open_all(
        &mut self,
        day: Day,
        policy: &Policy,
        members: Vec<Member>,
        issuer: &SigningKey,
    ) -> Result<Vec<Round>> {
        ensure!(self.sealed.is_none_or(|last| last < day), "round already sealed");
        let eligible =
            self.enrolled.iter().filter(|(_, first)| day.saturating_sub(**first) >= 30).map(|(key, _)| *key).collect();
        let directory = std::sync::Arc::new(Directory::signed(day, policy.version, eligible, issuer));
        directory.verify(day, &issuer.verifying_key())?;
        ensure!(directory.identities.len() >= 8 && members.len() == directory.identities.len(), "incomplete directory");
        let mut by_key = members.into_iter().map(|m| (m.identity, m)).collect::<BTreeMap<_, _>>();
        let mut rounds = Vec::new();
        for group in directory.groups() {
            let members = group
                .into_iter()
                .map(|id| by_key.remove(&id).ok_or_else(|| anyhow::anyhow!("missing announcement")))
                .collect::<Result<Vec<_>>>()?;
            let mut roster = Roster {
                day,
                policy: policy.fingerprint(),
                directory: directory.clone(),
                members,
                signature: Signature::from_bytes(&[0; 64]),
            };
            roster.signature = issuer.sign(&roster.id());
            roster.validate(day, policy, &self.enrolled, &issuer.verifying_key())?;
            rounds.push(Round {
                roster,
                received: BTreeSet::new(),
                accumulator: vec![0; SIZE],
                policy: policy.clone(),
            });
        }
        self.sealed = Some(day);
        Ok(rounds)
    }
}

pub struct Round {
    roster: Roster,
    received: BTreeSet<Key>,
    accumulator: Vec<u8>,
    policy: Policy,
}
impl Round {
    pub fn roster(&self) -> &Roster {
        &self.roster
    }
    pub fn receive(&mut self, s: Submission) -> Result<()> {
        ensure!(s.block.len() == SIZE && s.roster == self.roster.id(), "wrong block");
        ensure!(self.roster.members.iter().any(|m| m.identity == s.identity), "unknown member");
        VerifyingKey::from_bytes(&s.identity)?
            .verify_strict(&[b"Bip/site-mix/block".as_slice(), &s.roster, &s.block].concat(), &s.signature)?;
        ensure!(self.received.insert(s.identity), "duplicate submission");
        for (total, byte) in self.accumulator.iter_mut().zip(s.block) {
            *total ^= byte;
        }
        Ok(())
    }
    /// The bench receives only distinct test requests, never participant lists or individual slots.
    pub fn close(self) -> Option<BTreeSet<(String, bool)>> {
        if self.received.len() != self.roster.members.len() {
            return None;
        }
        let mut requests = BTreeSet::new();
        let mut occupied = 0;
        for cell in self.accumulator.as_chunks::<WIDTH>().0.iter().filter(|c| c.iter().any(|b| *b != 0)) {
            occupied += 1;
            if occupied > self.received.len() {
                return None;
            }
            if let Some(request) = self.policy.read(cell) {
                requests.insert(request);
            }
        }
        Some(requests)
    }
}
