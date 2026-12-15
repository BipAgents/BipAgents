//! B can only sign a cumulative, sorted set of 32-byte IDs already in A's catalog.
//! No operation field, free-form rows, URL, code or replacement data exist on this wire.
use anyhow::{ensure, Result};
use ring::signature::{UnparsedPublicKey, ED25519};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

pub const MAX: usize = 4_000_000;
pub const MONTH: u64 = 30 * 86400;
pub type Id = [u8; 32];

pub fn id(kind: &str, host: &str, item: &str) -> Id {
    Sha256::digest(format!("{kind} {host} {item}")).into()
}

#[derive(Default)]
pub struct Authority {
    pub key: Id,
    pub issued: u64,
    pub version: u64,
    pub hash: Id,
    pub known: BTreeSet<Id>,
}

#[derive(Default)]
pub struct Manifest {
    pub stamp: u64,
    pub revoked: BTreeSet<Id>,
}

impl Manifest {
    pub fn fresh(&self, now: u64) -> bool {
        self.stamp != 0 && self.stamp <= now && now - self.stamp < MONTH
    }
    pub fn extends(&self, old: &Self) -> bool {
        self.stamp > old.stamp && self.revoked.is_superset(&old.revoked)
    }
}

impl Authority {
    pub fn verify(&self, bytes: &[u8], now: u64) -> Result<Manifest> {
        ensure!((116..=MAX).contains(&bytes.len()) && (bytes.len() - 116).is_multiple_of(32), "bad manifest size");
        let (sig, body) = bytes.split_at(64);
        UnparsedPublicKey::new(&ED25519, self.key)
            .verify(body, sig)
            .map_err(|_| anyhow::anyhow!("bad watch signature"))?;
        ensure!(
            &body[..4] == b"BSR1" && body[4..12] == self.version.to_be_bytes() && body[12..44] == self.hash,
            "wrong publication"
        );
        let stamp = u64::from_be_bytes(body[44..52].try_into()?);
        ensure!(stamp >= self.issued && stamp <= now, "invalid watch date");
        let mut revoked = BTreeSet::new();
        for entry in body[52..].as_chunks::<32>().0 {
            ensure!(self.known.contains(entry) && revoked.last().is_none_or(|last| last < entry), "invalid revocation");
            revoked.insert(*entry);
        }
        Ok(Manifest { stamp, revoked })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};
    #[test]
    fn exact_boundaries_and_monotonic_withdrawals() {
        let old = Manifest { stamp: 30, revoked: [[1; 32]].into() };
        assert!(old.fresh(30));
        assert!(old.fresh(30 + 20 * 86400));
        assert!(old.fresh(30 + 30 * 86400 - 1));
        assert!(!old.fresh(30 + 30 * 86400));
        assert!(!old.fresh(30 + 31 * 86400));
        assert!(!old.fresh(29));
        assert!(!Manifest::default().fresh(10));
        for (stamp, set, ok) in
            [(31, vec![1, 2], true), (30, vec![1, 2], false), (29, vec![1], false), (31, vec![2], false)]
        {
            let new = Manifest { stamp, revoked: set.into_iter().map(|n| [n; 32]).collect() };
            assert_eq!(new.extends(&old), ok);
        }
    }

    #[test]
    fn only_a_canonical_current_subset_from_the_pinned_key() {
        let key = Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
        let authority = Authority {
            key: key.public_key().as_ref().try_into().unwrap(),
            version: 9,
            hash: [8; 32],
            issued: 99,
            known: [[1; 32], [2; 32]].into(),
        };
        let mut body = b"BSR1".to_vec();
        body.extend(9u64.to_be_bytes());
        body.extend([8; 32]);
        let sign = |body: &[u8]| [key.sign(body).as_ref(), body].concat();
        for (stamp, ok) in [(98u64, false), (99, true), (100, true), (101, false)] {
            let data = [body.as_slice(), &stamp.to_be_bytes()].concat();
            assert_eq!(authority.verify(&sign(&data), 100).is_ok(), ok);
        }
        body.extend(100u64.to_be_bytes());
        let verify = |b: &[u8]| authority.verify(&sign(b), 100);
        for at in [0, 11, 12] {
            let mut altered = body.clone();
            altered[at] ^= 1;
            assert!(verify(&altered).is_err());
        }
        let mut bad = sign(&body);
        bad[0] ^= 1;
        assert!(authority.verify(&bad, 100).is_err());
        assert!(authority.verify(&[0; 115], 100).is_err());
        assert!(verify(&[body.clone(), vec![1]].concat()).is_err());
        assert!(verify(&[body.clone(), vec![0; 4_000_000]].concat()).is_err());
        for ids in [vec![2, 1], vec![1, 1], vec![3]] {
            let mut data = body.clone();
            for id in ids {
                data.extend([id; 32]);
            }
            assert!(verify(&data).is_err());
        }
        body.extend([1; 32]);
        body.extend([2; 32]);
        assert_eq!(verify(&body).unwrap().revoked, authority.known);
    }
}
