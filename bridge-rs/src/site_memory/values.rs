//! Only public labels reviewed by the bench can resolve. A commitment permits local
//! completion without accepting arbitrary identifiers from a URL or the model.
use super::shape::{host_root, Scope};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub fn valid_id(s: &str) -> bool {
    if (1..=12).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit()) {
        return true;
    }
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit() && !b.is_ascii_uppercase()
            }
        })
}

pub fn fingerprint(id: &str) -> String {
    format!("#{}", hex::encode(&Sha256::digest(id)[..16]))
}

#[derive(Debug)]
pub struct Place {
    pub label: String,
    pub country: String,
    pub code: String,
}

#[derive(Default, Debug)]
pub struct Table {
    pub locale: String,
    pub names: BTreeMap<String, Place>,
    pub codes: BTreeMap<String, String>,
}

impl Table {
    pub fn add(&mut self, line: &str, host: &str) -> Option<()> {
        let mut parts = line.strip_prefix('=')?.splitn(5, ' ');
        if parts.next()? != host || host_root(host).is_none() {
            return None;
        }
        let locale = parts.next()?;
        let country = parts.next()?;
        let code = parts.next()?;
        let label = parts.next()?;
        let key = label.to_lowercase();
        let hash = if valid_id(code) {
            fingerprint(code)
        } else {
            let suffix = code.strip_prefix('#')?;
            if suffix.len() != 32 || !suffix.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()) {
                return None;
            }
            code.to_owned()
        };
        if !(2..=8).contains(&locale.len())
            || !locale.bytes().all(|b| b.is_ascii_alphabetic() || b == b'_' || b == b'-')
            || (!self.locale.is_empty() && self.locale != locale)
            || country.len() != 2
            || !country.bytes().all(|b| b.is_ascii_alphabetic())
            || !(1..=80).contains(&label.len())
            || label.trim() != label
            || label.contains("  ")
            || !label.chars().any(char::is_alphabetic)
            || !label.chars().all(|c| c.is_alphabetic() || " -'’".contains(c))
            || self.names.contains_key(&key)
            || self.codes.contains_key(&hash)
        {
            return None;
        }
        self.locale = locale.into();
        self.codes.insert(hash, key.clone());
        self.names.insert(key, Place { label: label.into(), country: country.into(), code: code.into() });
        Some(())
    }
}

pub fn fields<'a>(scope: &Scope, route: &'a str) -> Option<BTreeMap<String, &'a str>> {
    let (_, names) = route.split_once(' ')?;
    let mut fields = BTreeMap::new();
    for word in names.split(' ') {
        let name = word.split(':').next()?;
        let role = scope.role(name)?;
        if fields.insert(role.to_owned(), name).is_some() {
            return None;
        }
    }
    (fields.contains_key("fromId") && fields.contains_key("toId")).then_some(fields)
}
