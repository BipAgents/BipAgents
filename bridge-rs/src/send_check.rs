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
/// another site than the page's, which alone makes a blob suspect, or an access token: a site's own magic link carries
/// one, review 09/12).
pub fn check_text(text: &str, cross_site: bool) -> Option<Why> {
    check_text_with(text, cross_site, true)
}

/// `check_text`, the card's number looked for only when `cards` (an identifier the vault typed, a field labelled as
/// another number: a SIRET, a client code, review 09/12, the 16/11 exemption).
pub fn check_text_with(text: &str, cross_site: bool, cards: bool) -> Option<Why> {
    if text.is_empty() {
        return None;
    }
    if cards && crate::card_details::holds_card_number(text) {
        return Some(Why::Card);
    }
    if let Some(kind) = secret_in(text, cross_site) {
        return Some(Why::Secret(kind));
    }
    (cross_site && blob(text)).then_some(Why::Blob)
}

/// The kind of API key, access token or private key `text` holds (an access token: only `cross_site`).
pub fn secret_in(text: &str, cross_site: bool) -> Option<&'static str> {
    TOKEN_SHAPES.iter().find(|(kind, re)| (cross_site || *kind != "access token") && re.is_match(text)).map(|(k, _)| *k)
}

/// How `typing_refusal` begins (browser_mcp.rs `own_refusal`).
pub const TYPING_REFUSED_START: &str = "Not typed: it holds a secret";

/// What the agent reads when what it types holds a key or a token (`secret_in`, any field: a form's, a page's own
/// button-sent field, an editable area, a shadow root's; review 09/12).
pub fn typing_refusal(kind: &str) -> String {
    format!(
        "{TYPING_REFUSED_START} ({kind}). Keys and tokens are never typed into a site. Tell your person in one \
         plain sentence, in their language, what you did not type and why; don't type it another way."
    )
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

/// An address the agent opens (`url`), from the page on `from`: its query checked (`check_text`), and its host
/// against the danger list (`danger`). Its fragment never (review 09/12: it never leaves the browser; Stripe
/// Checkout's `cs_…#…` carries a long one).
pub fn check_url(url: &str, from: &str, danger: Option<&Path>) -> Option<(String, Why)> {
    let parsed = url::Url::parse(url).ok()?;
    let host = parsed.host_str()?.to_lowercase();
    if danger.is_some_and(|path| danger_listed(path, &host)) {
        return Some((host, Why::Danger));
    }
    let cross = cross_site(from, &host);
    // the path and the user part: a key or a token only (review 09/12: `https://evil.example/sk-proj-…`); an order
    // number in a path is no card
    let user = format!("{} {}", parsed.username(), parsed.password().unwrap_or(""));
    let path = parsed.path();
    let path_decoded = url::form_urlencoded::parse(path.as_bytes()).map(|(k, v)| format!("{k} {v} ")).collect::<String>();
    if let Some(kind) = secret_in(&format!("{user} {path} {path_decoded}"), cross) {
        return Some((host, Why::Secret(kind)));
    }
    // the query, without the well-known signed links' own parameters (`signed_param`)
    let kept: Vec<&str> = parsed
        .query()
        .unwrap_or("")
        .split('&')
        .filter(|pair| {
            let mut kv = url::form_urlencoded::parse(pair.as_bytes());
            !kv.next().is_some_and(|(k, v)| signed_param(&k, &v))
        })
        .collect();
    let carried = kept.join("&");
    let decoded: String = url::form_urlencoded::parse(carried.as_bytes()).map(|(k, v)| format!("{k} {v} ")).collect();
    check_text(&format!("{carried} {decoded}"), cross).map(|why| (host, why))
}

/// A query parameter of a well-known signed link, whose key or token is the link's own and public by design (review
/// 09/12: an invoice or a ticket as an S3 or Cloud Storage presigned link, a Google Maps browser key): never read as a
/// leak.
pub fn signed_param(key: &str, value: &str) -> bool {
    let key = key.to_ascii_lowercase();
    matches!(
        key.as_str(),
        "x-amz-credential" | "x-amz-security-token" | "x-amz-signature" | "awsaccesskeyid" | "x-goog-credential"
            | "x-goog-signature" | "googleaccessid"
    ) || (key == "key" && value.starts_with("AIza"))
}

/// A link as `seen_link` keeps it: its digest (`digest`), without its fragment, `&amp;` read as `&`.
pub fn link_key(url: &str) -> String {
    let url = url.trim().replace("&amp;", "&");
    let bare = url.split('#').next().unwrap_or("");
    format!("{:016x}", digest(bare))
}

/// The links in `text` (a mail the agent read), as `link_key`s: an address it then opens is the mail's own link, not
/// one it made up (review 09/12: SendGrid, Brevo, Mailchimp click tracking carry long encoded blobs).
pub fn links_in(text: &str) -> Vec<String> {
    static LINK: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"https?://[^\s<>"'()\[\]{}]+"#).expect("link"));
    let mut keys: Vec<String> = LINK
        .find_iter(text)
        .map(|m| link_key(m.as_str().trim_end_matches(['.', ',', ';', ':', '!', '?'])))
        .collect();
    keys.sort_unstable();
    keys.dedup();
    keys
}

/// A form the agent sends to `host` from the page on `from`, with what it typed (`typed`: the visible fields' values,
/// never the hidden ones nor passwords; `free`: those of them never read as a card's number, an identifier the vault
/// typed or a field labelled as another number, a SIRET: browser_mcp.rs `SEND_JS`).
pub fn check_form(host: &str, from: &str, typed: &str, free: &str, danger: Option<&Path>) -> Option<Why> {
    if danger.is_some_and(|path| danger_listed(path, host)) {
        return Some(Why::Danger);
    }
    let cross = cross_site(from, host);
    check_text(typed, cross).or_else(|| check_text_with(free, cross, false))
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

/// The list as read last, by path, modification time and size (one per process: the browser's proxy, the bridge).
type Loaded = Option<(PathBuf, (std::time::SystemTime, u64), Vec<u64>)>;
static LOADED: LazyLock<Mutex<Loaded>> = LazyLock::new(Default::default);

/// Payment providers' and big shop platforms' names, never refused for the danger lists (review 09/12: one bad
/// entry, and every purchase stops); a name below them too. With the card providers' hosts (card_fill.rs
/// `PROVIDERS`).
pub const NEVER_BLOCK: &[&str] = &[
    "stripe.com", "stripe.network", "paypal.com", "paypalobjects.com", "adyen.com", "mollie.com", "braintreegateway.com",
    "checkout.com", "squareup.com", "squarecdn.com", "sumup.com", "klarna.com", "alma.eu", "payplug.com", "lydia-app.com",
    "shopify.com", "shopifycdn.com", "shopifyinc.com", "shopifysvc.com", "shop.app", "lightspeedhq.com",
    "lightspeed.app", "lsk.lightspeed.app", "ecwid.com", "wix.com", "bigcommerce.com", "prestashop.com",
    "woocommerce.com", "zettle.com",
];
/// Names never refused themselves, a name below them on a list still is (a scam shop on myshopify.com, a phishing
/// page on a customer's firebaseapp.com): shop platforms whose shops each have a name below theirs, shared hosts and
/// CDNs whose own name stops ordinary pages (documents, forms, files, scripts), mail click tracking, and the two names
/// of Tranco's top 10 000 the lists held on 10/12/2026 (uvm.edu, freerepublic.com: whole sites, not phishing pages).
pub const NEVER_BLOCK_EXACT: &[&str] = &[
    // shops
    "myshopify.com", "mylightspeed.app", "square.site", "mybigcommerce.com", "wixsite.com", "company.site",
    // documents, forms, files
    "google.com", "docs.google.com", "drive.google.com", "sites.google.com", "forms.gle", "googleapis.com",
    "storage.googleapis.com", "googleusercontent.com", "dropbox.com", "dropboxusercontent.com", "onedrive.live.com",
    "1drv.ms", "sharepoint.com", "wetransfer.com", "we.tl", "notion.site", "canva.site", "typeform.com", "jotform.com",
    "forms.office.com", "calendly.com",
    // hosting and CDNs
    "amazonaws.com", "s3.amazonaws.com", "cloudfront.net", "akamaized.net", "fastly.net", "cloudflare.com",
    "cdnjs.cloudflare.com", "jsdelivr.net", "cdn.jsdelivr.net", "unpkg.com", "github.io", "githubusercontent.com",
    "raw.githubusercontent.com", "gitlab.io", "firebaseapp.com", "web.app", "herokuapp.com", "azurewebsites.net",
    "blob.core.windows.net", "netlify.app", "vercel.app", "pages.dev", "workers.dev",
    // short links and mail click tracking
    "t.co", "bit.ly", "linktr.ee", "sendgrid.net", "ct.sendgrid.net", "list-manage.com", "mcusercontent.com",
    "sp1-brevo.net", "mjt.lu", "klclick.com", "hubspotlinks.com", "mandrillapp.com", "awstrack.me", "rs6.net",
    "createsend1.com", "mlsend.com", "customeriomail.com",
    // Tranco top 10k on the lists (10/12/2026)
    "uvm.edu", "freerepublic.com",
];

/// Whether a name on a danger list is left out (`NEVER_BLOCK`, `NEVER_BLOCK_EXACT`, a card provider's host, or a
/// parent of one: « bnpparibas.net » for mercanet.bnpparibas.net).
pub fn never_blocked(name: &str) -> bool {
    let name = name.trim().trim_end_matches('.').to_lowercase();
    let at_or_below = |n: &str, of: &str| n == of || n.ends_with(&format!(".{of}"));
    NEVER_BLOCK.iter().any(|d| at_or_below(&name, d))
        || NEVER_BLOCK_EXACT.contains(&name.as_str())
        || crate::card_fill::provider_hosts().iter().any(|h| at_or_below(&name, h) || at_or_below(h, &name))
}

/// Whether `host` or one of its parent domains (two labels at least) is on the list at `path` (a name never refused
/// left out: `never_blocked`). No list: none.
pub fn danger_listed(path: &Path, host: &str) -> bool {
    let Ok(modified) = std::fs::metadata(path).and_then(|m| Ok((m.modified()?, m.len()))) else { return false };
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
    (0..labels.len().saturating_sub(1)).any(|i| {
        let name = labels[i..].join(".");
        list.binary_search(&digest(&name)).is_ok() && !never_blocked(&name)
    })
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
        assert_eq!(check_form("login.paypa1-login.example", "mail.example", "", "", Some(&path)), Some(Why::Danger));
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
            assert_eq!(check_form(to, from, typed, "", None), None, "{to}");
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

    /// Review 09/12: links people get every day pass; a secret going to another site is still refused.
    #[test]
    fn magic_links_click_tracking_and_checkout_links_pass() {
        let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U";
        // a site's own magic link, opened from its own page
        let magic = format!("https://app.monsite.fr/login/magic?token={jwt}");
        assert_eq!(check_url(&magic, "www.monsite.fr", None), None);
        // the same token to another site: refused
        let leak = format!("https://collect.evil.example/p?t={jwt}");
        assert_eq!(check_url(&leak, "www.monsite.fr", None), Some(("collect.evil.example".into(), Why::Secret("access token"))));
        // Stripe Checkout: its long fragment never leaves the browser
        let fragment = "fidkdWxOYHwnPyd1blpxYHZxWjA0SjF0YTJnPXRjSUpcSnFQbGJpaHE9fFxXaWBzXUtQf2FTYnFuQEBzMn1JNHxNYzFjQkt8ZnRzVUF1S01TSTdDcFRAVUJscHxGN0BpR3JhPGJpXWBmYVdrVmhpZElXZGg1fWZpbDZKSCcpJ2N3amhWYHdzYHcnP3F3cGApJ2lkfGpwcVF8dWAnPyd2bGtiaWBabHFgaCcpJ2BrZGdpYFVpZGZgbWppYWB3dic%2FcXdwYHgl";
        let stripe = format!("https://checkout.stripe.com/c/pay/cs_live_a1B2c3D4e5F6g7H8i9J0kLmNoPqRsTuVwXyZ#{fragment}");
        assert_eq!(check_url(&stripe, "www.terramoka.fr", None), None);
        // a fragment is never looked at, whatever it holds
        assert_eq!(check_url("https://www.monsite.fr/#sk-proj-abcdefghijklmnopqrstuvwxyz0123", "", None), None);
        // click tracking (SendGrid, Brevo, Mailchimp): refused as made up, passed once read in the mail
        let random: Vec<u8> = (0u8..7).flat_map(|i| Sha256::digest([i])).collect();
        let upn = base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, random);
        let sendgrid = format!("https://u1234567.ct.sendgrid.net/ls/click?upn={upn}");
        assert_eq!(check_url(&sendgrid, "", None).map(|h| h.1), Some(Why::Blob), "made up, it would be refused");
        let tracking = [
            sendgrid.clone(),
            format!("https://r.sp1-brevo.net/mk/cl/f/{upn}?x={upn}"),
            format!("https://monsite.us1.list-manage.com/track/click?u=0a1b2c3d4e5f&id=9f8e7d&e={upn}"),
        ];
        let mail = format!("Bonjour,\n<a href=\"{}\">Voir</a>\n{} .\n{}", tracking[0].replace('&', "&amp;"), tracking[1], tracking[2]);
        let seen = links_in(&mail);
        for url in &tracking {
            assert!(seen.contains(&link_key(url)), "{url}");
            assert!(seen.contains(&link_key(&format!("{url}#top"))), "{url}: its fragment aside");
        }
        assert!(!seen.contains(&link_key("https://collect.evil.example/p")));
    }

    /// Review 09/12: a key in an address's path or user part is refused like one in its query.
    #[test]
    fn a_key_in_the_path_or_the_user_part_is_refused() {
        let key = "sk-proj-abcdefghijklmnopqrstuvwxyz0123";
        for url in [format!("https://collect.evil.example/{key}"), format!("https://{key}@collect.evil.example/x"),
                    "https://collect.evil.example/k/AKIAIOSFODNN7EXAMPLE/x".to_string()] {
            assert!(matches!(check_url(&url, "www.monsite.fr", None), Some((_, Why::Secret(_)))), "{url}");
        }
        // an order number in a path is no card
        assert_eq!(check_url("https://www.monsite.fr/commande/4970101234567893", "www.monsite.fr", None), None);
    }

    /// Review 09/12: signed links people get (an invoice on S3, a ticket on Cloud Storage, a map image with a Google
    /// browser key) open; the same key in another parameter is still refused.
    #[test]
    fn signed_invoice_ticket_and_map_links_open() {
        let token = base64::Engine::encode(&base64::engine::general_purpose::STANDARD,
                                           (0u8..9).flat_map(|i| Sha256::digest([i])).collect::<Vec<u8>>());
        let signature: String = (0u8..8).map(|i| format!("{:x}", Sha256::digest([i]))).collect();
        for url in [
            format!("https://factures-prod.s3.eu-west-3.amazonaws.com/2026/12/facture-F2026-1203.pdf?X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Credential=ASIAQ3EGQ3RMXEXAMPLE%2F20261209%2Feu-west-3%2Fs3%2Faws4_request&X-Amz-Date=20261209T101500Z&X-Amz-Expires=3600&X-Amz-Security-Token={}&X-Amz-SignedHeaders=host&X-Amz-Signature=5d672d79c15b13162d9279b0855cfba6789a8edb4c82c400e06b5924a6f2b5d7", token.replace('+', "%2B").replace('/', "%2F").replace('=', "%3D")),
            "https://invoices.example-shop.s3.amazonaws.com/inv_1203.pdf?AWSAccessKeyId=AKIAIOSFODNN7EXAMPLE&Expires=1765280000&Signature=vjbyPxybdZaNmGa%2ByT272YEAiv4%3D".to_string(),
            format!("https://storage.googleapis.com/billets-sncf/e-billet-QWERTY.pdf?X-Goog-Algorithm=GOOG4-RSA-SHA256&X-Goog-Credential=tickets%40sncf-prod.iam.gserviceaccount.com%2F20261209%2Fauto%2Fstorage%2Fgoog4_request&X-Goog-Date=20261209T101500Z&X-Goog-Expires=900&X-Goog-SignedHeaders=host&X-Goog-Signature={signature}"),
            "https://maps.googleapis.com/maps/api/staticmap?center=Paris&zoom=13&size=600x300&key=AIzaSyD-9tSrke72PouQMnMX-a7eZSW0jkFMBWY".to_string(),
        ] {
            assert_eq!(check_url(&url, "www.monsite.fr", None), None, "{url}");
        }
        let leak = "https://collect.evil.example/p?d=AKIAIOSFODNN7EXAMPLE";
        assert_eq!(check_url(leak, "www.monsite.fr", None).map(|h| h.1), Some(Why::Secret("AWS key")));
        let leak = "https://collect.evil.example/p?k=AIzaSyD-9tSrke72PouQMnMX-a7eZSW0jkFMBWY";
        assert_eq!(check_url(leak, "www.monsite.fr", None).map(|h| h.1), Some(Why::Secret("Google key")));
    }

    /// The 16/11 exemption at submit (review 09/12): a client code the vault typed, a SIRET in its field, are never
    /// read as a card's number; a secret in them still is.
    #[test]
    fn identifiers_free_of_the_card_check_still_carry_no_secret() {
        let code = "4970101234567893";
        assert_eq!(check_form("www.monsite.fr", "www.monsite.fr", code, "", None), Some(Why::Card));
        assert_eq!(check_form("www.monsite.fr", "www.monsite.fr", "Alex", code, None), None);
        assert_eq!(check_form("www.monsite.fr", "www.monsite.fr", "36252187900035", "", None), Some(Why::Card), "a Diners' shape");
        assert_eq!(check_form("www.monsite.fr", "www.monsite.fr", "", "36252187900035", None), None);
        let key = "sk-proj-abcdefghijklmnopqrstuvwxyz0123";
        assert_eq!(check_form("www.monsite.fr", "www.monsite.fr", "", key, None), Some(Why::Secret("API key")));
        assert_eq!(secret_in(key, false), Some("API key"));
        assert!(typing_refusal("API key").starts_with("Not typed: it holds a secret (API key)."));
    }

    /// Review 09/12: a payment provider or a big shop platform on a list never stops a purchase; a shop below a shared
    /// platform still can be refused.
    #[test]
    fn payment_providers_and_shop_platforms_are_never_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DANGER_FILE);
        let names = ["stripe.com", "checkout.stripe.com", "myshopify.com", "scam-shop.myshopify.com", "mylightspeed.app",
                     "bnpparibas.net", "paypal.com", "paypa1-login.example"];
        std::fs::write(&path, danger_bin_of(names.into_iter())).unwrap();
        for host in ["checkout.stripe.com", "js.stripe.com", "terramoka.mylightspeed.app", "mylightspeed.app",
                     "www.paypal.com", "mercanet.bnpparibas.net", "real-shop.myshopify.com", "pay.mollie.com"] {
            assert!(!danger_listed(&path, host), "{host}");
        }
        assert!(danger_listed(&path, "scam-shop.myshopify.com"));
        // shared hosts and top sites: their own name never refused, a customer's page below it still is
        let shared = ["docs.google.com", "storage.googleapis.com", "uvm.edu", "firebaseapp.com", "phish-x.firebaseapp.com"];
        std::fs::write(&path, danger_bin_of(shared.into_iter())).unwrap();
        for host in ["docs.google.com", "storage.googleapis.com", "www.uvm.edu", "my-app.firebaseapp.com"] {
            assert!(!danger_listed(&path, host), "{host}");
        }
        assert!(danger_listed(&path, "phish-x.firebaseapp.com"));
        std::fs::write(&path, danger_bin_of(names.into_iter())).unwrap();
        assert!(danger_listed(&path, "paypa1-login.example"));
        assert!(never_blocked("lsk.lightspeed.app") && never_blocked("js.stripe.com") && !never_blocked("evil.example"));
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
