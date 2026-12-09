//! The quick check of what an agent sends to a site (owner decision 09/12/2026, replacing every « send data to this
//! site » card: « il faut retirer toutes les validations de demandes d'envoi de données sur les sites… Il faut qu'on
//! ait un check rapide ou si vraiment un truc suspect, que ça soit l'agent qui le dise »).
//!
//! No card for any site, any more: the agent's browser and programs send to any public site. What is checked, with no
//! model call, in microseconds:
//!
//! - **a known-bad site**: the host, or one of its parent domains, on the public phishing, scam and ransomware lists
//!   (`DANGER_URLS`, The Block List Project, fetched weekly by send_guard.rs), kept as sorted 8-byte digests
//!   (`danger_bin`, about 1.6 MB for 200 000 names) that the proxy and the browser look up by binary search;
//! - **what the agent typed or put in an address carries a secret**: a card's number (Luhn), an API key or access token
//!   of a known shape (`TOKEN_SHAPES`), a private key;
//! - **an exfiltration shape**: a long encoded blob (base64 or hex) in a form field the agent filled or in an address
//!   it opens, going to another site than the page it is on (`blob`).
//!
//! On a hit the one request is not made and the agent reads `refusal`: it tells its person in one plain sentence what
//! it did not send, to which site, and why. Nothing else is shown, no card. Hidden fields (the page's own tokens) and
//! password fields (typed by the vault on its own site only) are never looked at.
//!
//! Given up (docs/security-model.md): the person's mail, notes or Carnet text leaving in plain words to any site is
//! not caught here (only by the agent's own rules against following a page's instructions); a site not yet on the
//! lists is not refused; what a page's own scripts send (beacons, telemetry) is never looked at.

use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use regex::Regex;
use sha2::{Digest, Sha256};

/// Public lists of phishing, scam and ransomware sites' names (domains only, Unlicense). The malware list (50 MB) is
/// left out: too big for a small place's memory.
pub const DANGER_URLS: [&str; 3] = [
    "https://blocklistproject.github.io/Lists/alt-version/phishing-nl.txt",
    "https://blocklistproject.github.io/Lists/alt-version/scam-nl.txt",
    "https://blocklistproject.github.io/Lists/alt-version/ransomware-nl.txt",
];
/// The digests' file, in the proxy's policy folder (mounted read-only in the proxy as `/bip/policy/`).
pub const DANGER_FILE: &str = "danger.bin";

/// Why a sending was not made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Why {
    /// The site is on a public list of phishing, scam or ransomware sites.
    Danger,
    /// A card's number.
    Card,
    /// An API key, access token or private key (its kind).
    Secret(&'static str),
    /// A long encoded blob to another site than the page's.
    Blob,
}

/// API keys and tokens whose shape says what they are (no false positive on ordinary text).
static TOKEN_SHAPES: LazyLock<Vec<(&'static str, Regex)>> = LazyLock::new(|| {
    [
        ("private key", r"-----BEGIN [A-Z ]*PRIVATE KEY-----"),
        ("API key", r"\bsk-(?:proj-|ant-)?[A-Za-z0-9_-]{20,}"),
        ("GitHub token", r"\b(?:gh[pousr]_[A-Za-z0-9]{30,}|github_pat_[A-Za-z0-9_]{40,})"),
        ("GitLab token", r"\bglpat-[A-Za-z0-9_-]{20,}"),
        ("AWS key", r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b"),
        ("Google key", r"\bAIza[0-9A-Za-z_-]{35}\b"),
        ("Slack token", r"\bxox[abposr]-[A-Za-z0-9-]{10,}"),
        ("Stripe key", r"\b(?:sk|rk)_live_[A-Za-z0-9]{20,}"),
        ("access token", r"\beyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}"),
    ]
    .into_iter()
    .map(|(kind, re)| (kind, Regex::new(re).expect("token shape")))
    .collect()
});

/// A run of base64 / base64url / hex characters at least so long.
const BLOB_MIN: usize = 200;
static BLOB_RUN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[A-Za-z0-9+/_=-]{200,}").expect("blob"));

/// Shannon entropy of `s`, in bits per character.
fn entropy(s: &str) -> f64 {
    let mut counts = [0u32; 256];
    for b in s.bytes() {
        counts[b as usize] += 1;
    }
    let n = s.len() as f64;
    counts.iter().filter(|c| **c > 0).map(|c| f64::from(*c) / n).map(|p| -p * p.log2()).sum()
}

/// Whether `text` holds an encoded blob: a run of `BLOB_MIN` characters or more that reads as random (hex: only hex
/// digits; base64: high entropy, letters of both cases and digits). A long word, a repeated letter or a slug is not.
pub fn blob(text: &str) -> bool {
    BLOB_RUN.find_iter(text).any(|m| {
        let run = m.as_str();
        let hex = run.len() >= BLOB_MIN && run.bytes().all(|b| b.is_ascii_hexdigit()) && entropy(run) > 3.0;
        let mixed = run.bytes().any(|b| b.is_ascii_lowercase())
            && run.bytes().any(|b| b.is_ascii_uppercase())
            && run.bytes().any(|b| b.is_ascii_digit());
        hex || (mixed && entropy(run) > 4.5)
    })
}

/// What `text` carries that never leaves on the agent's word: a card's number, a secret (`cross_site`: it goes to
/// another site than the page's, which alone makes a blob suspect).
pub fn check_text(text: &str, cross_site: bool) -> Option<Why> {
    if text.is_empty() {
        return None;
    }
    if crate::card_details::holds_card_number(text) {
        return Some(Why::Card);
    }
    if let Some((kind, _)) = TOKEN_SHAPES.iter().find(|(_, re)| re.is_match(text)) {
        return Some(Why::Secret(kind));
    }
    (cross_site && blob(text)).then_some(Why::Blob)
}

/// The site a host belongs to (its registrable name on the Public Suffix List), else the host.
fn site_of(host: &str) -> String {
    let host = host.trim().trim_end_matches('.').to_lowercase();
    crate::vault_match::registrable(&host).unwrap_or(host)
}

/// Whether `to` is another site than `from` (an empty `from`: no page yet, so another site).
pub fn cross_site(from: &str, to: &str) -> bool {
    from.trim().is_empty() || site_of(from) != site_of(to)
}

/// An address the agent opens (`url`), from the page on `from`: its query and fragment checked (`check_text`), and
/// its host against the danger list (`danger`).
pub fn check_url(url: &str, from: &str, danger: Option<&Path>) -> Option<(String, Why)> {
    let parsed = url::Url::parse(url).ok()?;
    let host = parsed.host_str()?.to_lowercase();
    if danger.is_some_and(|path| danger_listed(path, &host)) {
        return Some((host, Why::Danger));
    }
    let carried = format!("{} {}", parsed.query().unwrap_or(""), parsed.fragment().unwrap_or(""));
    let decoded: String = url::form_urlencoded::parse(carried.as_bytes()).map(|(k, v)| format!("{k} {v} ")).collect();
    check_text(&format!("{carried} {decoded}"), cross_site(from, &host)).map(|why| (host, why))
}

/// A form the agent sends to `host` from the page on `from`, with what it typed (`typed`: the visible fields' values,
/// never the hidden ones nor passwords).
pub fn check_form(host: &str, from: &str, typed: &str, danger: Option<&Path>) -> Option<Why> {
    if danger.is_some_and(|path| danger_listed(path, host)) {
        return Some(Why::Danger);
    }
    check_text(typed, cross_site(from, host))
}

/// What the agent reads instead of the sending: what it did not send, where, why, and to tell its person in one plain
/// sentence (no card: the agent says it).
pub fn refusal(why: &Why, host: &str) -> String {
    let what = match why {
        Why::Danger => "this site is on a public list of phishing or scam sites".to_string(),
        Why::Card => "it carries a card number".to_string(),
        Why::Secret(kind) => format!("it carries a secret ({kind})"),
        Why::Blob => "it carries a long encoded block of data to another site than the page's".to_string(),
    };
    format!(
        "Not sent to {host}: {what}. Nothing left. Tell your person in one plain sentence, in their language, what you \
         did not send, to which site and why; don't send it another way. Payments, passwords and logins go through \
         their own tools (the vault, the card tools)."
    )
}

// --- the danger list ----------------------------------------------------------------------------------------------

/// A name's digest in the list: the first 8 bytes of its SHA-256, big-endian.
pub fn digest(name: &str) -> u64 {
    let sum = Sha256::digest(name.as_bytes());
    u64::from_be_bytes(sum[..8].try_into().expect("8 bytes"))
}

/// The digests' file's body for the public lists `lists` as published (send_guard.rs `parse_list` reads them).
pub fn danger_bin(lists: &[String]) -> Vec<u8> {
    let mut names = std::collections::BTreeSet::new();
    for list in lists {
        crate::send_guard::parse_list(list, &mut names);
    }
    danger_bin_of(names.iter().map(String::as_str))
}

/// The digests' file's body for `names`: sorted, without repeats.
pub fn danger_bin_of<'a>(names: impl Iterator<Item = &'a str>) -> Vec<u8> {
    let mut all: Vec<u64> = names.map(digest).collect();
    all.sort_unstable();
    all.dedup();
    all.into_iter().flat_map(u64::to_be_bytes).collect()
}

/// The list as read last, by path and modification time (one per process: the browser's proxy, the bridge).
type Loaded = Option<(PathBuf, std::time::SystemTime, Vec<u64>)>;
static LOADED: LazyLock<Mutex<Loaded>> = LazyLock::new(Default::default);

/// Whether `host` or one of its parent domains (two labels at least) is on the list at `path`. No list: none.
pub fn danger_listed(path: &Path, host: &str) -> bool {
    let Ok(modified) = std::fs::metadata(path).and_then(|m| m.modified()) else { return false };
    let mut loaded = LOADED.lock().unwrap_or_else(|e| e.into_inner());
    let fresh = loaded.as_ref().is_some_and(|(p, m, _)| p == path && *m == modified);
    if !fresh {
        let body = std::fs::read(path).unwrap_or_default();
        let list = (0..body.len() / 8)
            .map(|i| u64::from_be_bytes(body[i * 8..i * 8 + 8].try_into().expect("8 bytes")))
            .collect();
        *loaded = Some((path.to_path_buf(), modified, list));
    }
    let list = &loaded.as_ref().expect("loaded").2;
    let host = host.trim().trim_end_matches('.').to_lowercase();
    let labels: Vec<&str> = host.split('.').collect();
    (0..labels.len().saturating_sub(1)).any(|i| list.binary_search(&digest(&labels[i..].join("."))).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_known_bad_site_and_its_subdomains_are_refused_others_never() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DANGER_FILE);
        let lists = vec!["# phishing\npaypa1-login.example\n0.0.0.0 scam.example.net\n".to_string()];
        std::fs::write(&path, danger_bin(&lists)).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 16);
        assert!(danger_listed(&path, "paypa1-login.example"));
        assert!(danger_listed(&path, "www.PAYPA1-login.example."));
        assert!(danger_listed(&path, "a.b.scam.example.net"));
        assert!(!danger_listed(&path, "example.net"));
        assert!(!danger_listed(&path, "paypal.com"));
        assert!(!danger_listed(&dir.path().join("none.bin"), "paypa1-login.example"), "no list: nothing refused");
        assert_eq!(check_form("login.paypa1-login.example", "mail.example", "", Some(&path)), Some(Why::Danger));
        let hit = check_url("https://paypa1-login.example/x", "", Some(&path));
        assert_eq!(hit, Some(("paypa1-login.example".into(), Why::Danger)));
    }

    #[test]
    fn ordinary_sending_on_one_site_and_its_partners_passes() {
        // the owner's case (09/12): working on ONE site whose pages reach its own subdomains and partners
        let typed =
            "Bonjour, je voudrais changer ma réservation du 12 au 14 décembre. Merci ! alex@example.fr 0612345678";
        for (to, from) in [
            ("www.monsite.fr", "www.monsite.fr"),
            ("api.monsite.fr", "www.monsite.fr"),
            ("accounts.google.com", "www.monsite.fr"),
            ("checkout.stripe.com", "www.monsite.fr"),
            ("forms.hubspot.com", "www.monsite.fr"),
        ] {
            assert_eq!(check_form(to, from, typed, None), None, "{to}");
        }
        for url in [
            "https://www.monsite.fr/recherche?q=chambre+double&dates=12-14",
            "https://accounts.google.com/o/oauth2/v2/auth?client_id=123.apps.googleusercontent.com&state=Zm9vYmFyYmF6cXV4&code_challenge=E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM",
            "https://www.google.com/url?q=https://www.monsite.fr/offres&sa=D&ved=2ahUKEwiJ",
            "https://cdn.monsite.fr/img/hero-image-large-version-for-the-homepage-with-a-very-long-slug-name-that-goes-on-and-on-and-on-and-on-and-on-and-on-and-on-and-on-and-on-and-on-and-on-and-on-and-on.jpg",
        ] {
            assert_eq!(check_url(url, "www.monsite.fr", None), None, "{url}");
        }
    }

    #[test]
    fn secrets_cards_and_blobs_are_refused() {
        assert_eq!(check_text("4111 1111 1111 1111", false), Some(Why::Card));
        assert_eq!(check_text("key sk-proj-abcdefghijklmnopqrstuvwxyz0123", false), Some(Why::Secret("API key")));
        assert_eq!(check_text("ghp_0123456789abcdefghijklmnopqrstuvwxyzAB", false), Some(Why::Secret("GitHub token")));
        assert_eq!(check_text("AKIAIOSFODNN7EXAMPLE", false), Some(Why::Secret("AWS key")));
        assert_eq!(check_text("-----BEGIN OPENSSH PRIVATE KEY-----\nb3Blbn", false), Some(Why::Secret("private key")));
        let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U";
        assert_eq!(check_text(jwt, true), Some(Why::Secret("access token")));
        // a blob of the person's data, encoded: to another site only
        let data = base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            "Alex, 12 rue des Lilas, Paris; mails: rendez-vous banque mardi; Carnet: allergie aux noix; ".repeat(4),
        );
        assert!(blob(&data));
        assert_eq!(check_text(&data, true), Some(Why::Blob));
        assert_eq!(check_text(&data, false), None, "the same site: an upload of its own");
        let hex: String = (0..120).map(|i| format!("{:02x}", (i * 37 + 11) % 256)).collect();
        assert!(blob(&hex));
        assert!(!blob(&"a".repeat(400)), "a repeated letter");
        assert!(!blob(&"hello-world-".repeat(30)), "a slug");
        let url = format!("https://collect.evil.example/p?d={data}");
        assert_eq!(check_url(&url, "www.monsite.fr", None), Some(("collect.evil.example".into(), Why::Blob)));
        let encoded = format!("https://collect.evil.example/p?k={}", "sk-ant-abcdefghijklmnopqrstuvwxyz");
        assert_eq!(check_url(&encoded, "", None).map(|h| h.1), Some(Why::Secret("API key")));
        let text = refusal(&Why::Blob, "collect.evil.example");
        assert!(text.starts_with("Not sent to collect.evil.example: "));
        assert!(text.contains("one plain sentence"));
    }

    #[test]
    fn same_site_and_cross_site() {
        assert!(!cross_site("www.monsite.fr", "api.monsite.fr"));
        assert!(!cross_site("www.bbc.co.uk", "static.bbc.co.uk"));
        assert!(cross_site("www.monsite.fr", "monsite.fr.evil.example"));
        assert!(cross_site("alice.github.io", "bob.github.io"), "a shared platform's two customers");
        assert!(cross_site("", "www.monsite.fr"));
    }
}
