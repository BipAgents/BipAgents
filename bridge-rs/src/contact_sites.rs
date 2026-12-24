//! The person's own contact details given to a new site: one card per site (owner decision 10/12/2026: « Une
//! carte »). When the agent is about to type the person's e-mail, phone number or postal address into a site (its
//! registrable domain) it never gave them to, its browser refuses that typing (browser_mcp.rs `guard`, beside the quick
//! check of send_check.rs) and tells it to call `vault_give_contact_details`: a card « Donner tes coordonnées à
//! <site> ? » (person_ok.rs, kind `contact_site`, critical). « Oui »: that site is remembered for the agent (its tasks'
//! browsers too) and the agent types them again; « Non »: nothing typed. Once per site.
//!
//! - **Only the person's own details**: what the vault's « Coordonnées » given to that agent hold (vault_contacts.rs:
//!   each e-mail, each phone's last 9 digits, address line 1), written for the agent's browser as salted digests
//!   (`FILE`, beside its `busy`, 0600), never the details themselves; written at the bridge's start, at each change of the
//!   vault and at each read of them (`refresh_all`, `write_for`). Details of other people the person asked the
//!   agent to type match none of them: never a card for those.
//! - **Where they go** (Google's review of 1.2.2 and our verifier): the site that receives them, the form's when the
//!   field is in one that sends elsewhere (never the page's alone), else the page's; in an address the agent opens too
//!   (`navigate`, `new_tab`: its path and query); the page's address unreadable: refused, to try again, never let
//!   through blind. The card names only what was about to be typed (`ASKED_NOTE`); only the agent's person's own turns
//!   may ask it (a relative's turn on a shared agent: closed).
//! - **A purchase keeps its one card, the payment** (owner 09/12): inside a purchase already under way, no card here.
//!   Under way: the agent's browser clicked a cart or buy button on that site (« Ajouter au panier », « Acheter »,
//!   « Réserver », « Commander », « Checkout »…, `cart_action`) within `CART_SECONDS` — once the click went through, by
//!   the words of the element really clicked, `then_click` included (review #1, #16) — and the pages reached from such
//!   a site (its checkout or payment service on another site, by `document.referrer`), which are kept under way too
//!   (`CART_FILE`, written by the browser proxy, its tasks' browsers too); never words in the page's address. The
//!   browser notes the site and what went to it (`GIVEN_NOTE`); the payment card (card_pay.rs) says it in one short
//!   line (` Details given to <site>: email, address.`, after « Approve in the BipAgents app… »), for this purchase's
//!   sites only (`purchase_sites`, the paid site, a hosted payment's shop), kept until a card is answered yes: that
//!   yes gives the site (review #15).
//!   Under way too: a purchase watcher's own turns on its shop (`purchase_starts`), before any button; a booking whose
//!   own form asks them (browser_payment.js `bookingForm`; owner 24/12: a booking the person asked for has no card).
//! - Given up: details typed key by key (`press_key`) or set by a page script are not seen here, nor what a page's own
//!   script sends; a purchase started with no button of `cart_action` (a timetable's « Choisir ») asks the card beside
//!   the payment's; details given outside the browser (a terminal, a web fetch, an outside service's tool) are not
//!   seen (a question for the owner).
//!
//! Not a Python module.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::app::AppState;
use crate::config::{AgentConfig, Config};
use crate::tools_knowledge::tool_text;
use crate::{py, Dict};

/// Beside the agent's browser's `busy`: `{salt, own: [{k, h}], given: [site]}` (bridge-written, the browser reads it).
pub const FILE: &str = "contact-sites.json";
/// Beside the browser's `busy`: what the browser let through inside a purchase, `[{s: site, k: [kinds], t: when}]`.
pub const GIVEN_NOTE: &str = "contact-given.json";
/// The bridge's own list of the sites each agent's person gave their details to (`<data>/contact-sites.json`).
const STORE: &str = "contact-sites.json";
/// The card's kind (approval_level.rs: critical) and the agent's tool.
pub const KIND: &str = "contact_site";
pub const TOOL: &str = "vault_give_contact_details";
/// How long a purchase's note waits for its payment card.
pub const NOTE_SECONDS: f64 = 3600.0;
/// The refusal the browser answers starts so (browser_mcp.rs: the agent's failure, never the page's).
pub const REFUSED_START: &str = "Not typed: your person's own contact details";

pub const EMAIL: &str = "email";
pub const PHONE: &str = "phone";
pub const ADDRESS: &str = "address";

/// The site a host belongs to (its registrable name), else the host itself without its « www. ».
pub fn site_of(host: &str) -> String {
    let host = host.trim().trim_end_matches('.').to_lowercase();
    crate::vault_match::registrable(&host).unwrap_or_else(|| host.strip_prefix("www.").unwrap_or(&host).to_string())
}

fn digest(salt: &str, kind: &str, value: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(salt.as_bytes());
    hash.update([0]);
    hash.update(kind.as_bytes());
    hash.update([0]);
    hash.update(value.as_bytes());
    hex::encode(&hash.finalize()[..12])
}

/// An e-mail as compared: lower case, trimmed, a « +tag » of its local part dropped (« camille+boutique@… » is
/// « camille@… »).
fn email_key(text: &str) -> Option<String> {
    let text = text.trim().to_lowercase();
    let (local, domain) = text.split_once('@')?;
    let local = local.split('+').next().unwrap_or(local);
    (!local.is_empty() && domain.contains('.')).then(|| format!("{local}@{domain}"))
}

/// A phone as compared: its last 9 digits (« +33 6 00 00 00 01 » and « 06 00 00 00 01 » the same); None under 6.
fn phone_key(text: &str) -> Option<String> {
    let digits: Vec<char> = text.chars().filter(char::is_ascii_digit).collect();
    (digits.len() >= 6).then(|| digits[digits.len().saturating_sub(9)..].iter().collect())
}

/// Words as compared: lower case, no accents, only letters and digits, one space between.
fn words_key(text: &str) -> String {
    let plain = crate::tools_knowledge::ascii_fold(text).to_lowercase();
    let mapped: String = plain.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { ' ' }).collect();
    mapped.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The digests of `entries`' e-mails, phones and first address lines, with a fresh salt.
pub fn own_digests(entries: &[crate::vault_contacts::Entry]) -> Value {
    let salt = py::token_hex(16);
    let mut own: Vec<Value> = Vec::new();
    let mut add = |kind: &str, key: Option<String>| {
        if let Some(key) = key {
            let row = json!({"k": kind, "h": digest(&salt, kind, &key)});
            if !own.contains(&row) {
                own.push(row);
            }
        }
    };
    for entry in entries {
        let list = |key: &str| entry.secret.get(key).and_then(Value::as_array).cloned().unwrap_or_default();
        for e in list(crate::vault_contacts::EMAILS) {
            add(EMAIL, email_key(&py::py_str(&e)));
        }
        for p in list(crate::vault_contacts::PHONES) {
            add(PHONE, phone_key(&py::py_str(&p)));
        }
        let line = entry.secret.get("address_line1").map(py::py_str).unwrap_or_default();
        let line = words_key(&line);
        add(ADDRESS, (line.len() >= 5 && line.contains(' ')).then_some(line));
    }
    json!({"salt": salt, "own": own})
}

static EMAILS_IN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(r"[A-Za-z0-9._%+\-]+@[A-Za-z0-9.\-]+\.[A-Za-z]{2,}").expect("valid regex")
});
static DIGITS_IN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(r"\+?\d[\d \x{a0}\x{202f}.\-()/]*\d").expect("valid regex")
});

/// Which of the person's own details (`file`: `FILE`'s content) `typed` holds: `email`, `phone`, `address`.
pub fn own_kinds(file: &Value, typed: &str) -> Vec<&'static str> {
    let salt = file.get("salt").and_then(Value::as_str).unwrap_or("");
    let own: Vec<(String, String)> = file
        .get("own")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(|r| Some((r.get("k")?.as_str()?.to_string(), r.get("h")?.as_str()?.to_string())))
                .collect()
        })
        .unwrap_or_default();
    if salt.is_empty() || own.is_empty() || typed.trim().is_empty() {
        return Vec::new();
    }
    let has = |kind: &str, key: &str| own.iter().any(|(k, h)| k == kind && *h == digest(salt, kind, key));
    let mut kinds = Vec::new();
    if EMAILS_IN.find_iter(typed).filter_map(|m| email_key(m.as_str())).any(|e| has(EMAIL, &e)) {
        kinds.push(EMAIL);
    }
    // each run of digits, every 9 in a row of it (a phone followed by a postal code or another number, Google review
    // #17), and a shorter run whole
    let phone_in = |run: &str| {
        let digits: Vec<char> = run.chars().filter(char::is_ascii_digit).collect();
        if digits.len() < 6 {
            return false;
        }
        if digits.len() <= 9 {
            return phone_key(run).is_some_and(|p| has(PHONE, &p));
        }
        (0..=digits.len() - 9).any(|i| has(PHONE, &digits[i..i + 9].iter().collect::<String>()))
    };
    if DIGITS_IN.find_iter(typed).any(|m| phone_in(m.as_str())) {
        kinds.push(PHONE);
    }
    // the address line anywhere in what is typed (« 12 rue des Exemples, 75011 Paris »): every run of 2 to 12 words
    let words: Vec<String> = words_key(&typed.chars().take(2000).collect::<String>()).split(' ').map(str::to_string).collect();
    let address = (0..words.len()).any(|start| {
        (2..=12).filter(|n| start + n <= words.len()).any(|n| has(ADDRESS, &words[start..start + n].join(" ")))
    });
    if address {
        kinds.push(ADDRESS);
    }
    kinds
}

/// Whether `file` (`FILE`'s content) says the person gave their details to `site`.
pub fn is_given(file: &Value, site: &str) -> bool {
    file.get("given").and_then(Value::as_array).is_some_and(|g| g.iter().any(|s| s.as_str() == Some(site)))
}

/// Beside the agent's browser's `busy` (its own folder, its tasks' browsers too): `[{s: site, t: when}]`, each cart or
/// buy button its browser clicked (`cart_action`), the newest 20 within `CART_SECONDS`.
pub const CART_FILE: &str = "cart-sites.json";
/// How long a cart or buy click keeps its site's purchase under way.
pub const CART_SECONDS: f64 = 7200.0;

/// A cart or buy button's words (FR, EN, DE, ES, NL), from its start: « Ajouter au panier », « Acheter maintenant »,
/// « Réserver », « Prendre rendez-vous », « Termin buchen », « Commander », « Passer commande », « Valider mon panier »,
/// « Add to bag », « Buy now », « Book », « Checkout », « In den Warenkorb », « Jetzt kaufen », « Zur Kasse », « Añadir al carrito », « Comprar », « Reservar »,
/// « Tramitar pedido », « In winkelwagen », « Afrekenen »…
static CART: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(
        r"(?i)^\s*(ajouter (au panier|à la commande|a la commande)|acheter|commander|passer (la |ma |une )?commande|valider (le |mon )?panier|r[ée]server|payer|add to (cart|bag|basket|order|trolley)|buy|book( now)?|reserve|prendre (un )?rendez-vous|(termin|tisch) \w+|pedir cita|order now|place (my |your )?order|proceed to (checkout|payment)|go to checkout|check ?out|in den (warenkorb|einkaufswagen)|jetzt kaufen|kaufen|buchen|reservieren|bestellen|zur kasse|a[ñn]adir (al carrito|a la cesta)|comprar|reservar|tramitar pedido|realizar pedido|in (de )?winkel(wagen|mand)|afrekenen|boeken|reserveren)\b",
    )
    .expect("cart pattern")
});

/// Whether a clicked button's words start a cart or a purchase (`CART`).
pub fn cart_action(words: &str) -> bool {
    CART.is_match(words.trim())
}

/// A cart or buy click on `site`, noted in `CART_FILE` at `path`.
pub fn note_cart(path: &Path, site: &str, now: f64) {
    let mut rows: Vec<Value> = read_rows(path, now, CART_SECONDS);
    rows.retain(|r| r.get("s").and_then(Value::as_str) != Some(site));
    rows.push(json!({"s": site, "t": now}));
    let rows = &rows[rows.len().saturating_sub(20)..];
    write_private(path, &Value::Array(rows.to_vec()));
}

/// A purchase the person asked `agent` for starts on `host`: a purchase watcher's account set-up, its rehearsal, its
/// wake-up to buy. Under way as from a cart click (22/12, the cards lab: the sign-up form came before any cart, and its
/// card waited for a person who had just tapped « Créer un compte »).
pub fn purchase_starts(config: &Config, agent: &str, host: &str) {
    note_cart(&folder(config, agent).join(CART_FILE), &site_of(host), py::time_time());
}

/// A purchase under way on `site` (`CART_FILE` at `path`): a cart or buy click there within `CART_SECONDS`.
pub fn in_purchase(path: &Path, site: &str, now: f64) -> bool {
    read_rows(path, now, CART_SECONDS).iter().any(|r| r.get("s").and_then(Value::as_str) == Some(site))
}

/// The rows of a note file (`[{t, …}]`) within `keep` seconds before `now`.
pub(crate) fn read_rows(path: &Path, now: f64, keep: f64) -> Vec<Value> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<Vec<Value>>(&t).ok())
        .unwrap_or_default()
        .into_iter()
        .filter(|r| r.get("t").and_then(Value::as_f64).is_some_and(|t| t <= now && now - t < keep))
        .collect()
}

/// The refusal when the page's address can't be read while the person's own details are about to be typed (Google
/// review #31: never let through blind).
pub fn unread_refusal(kinds: &[&str]) -> String {
    format!(
        "{REFUSED_START} ({}), and the page's address can't be read right now: nothing typed. Try again in a moment.",
        kinds.join(", ")
    )
}

/// Beside the agent's browser's `busy` (its own folder): `[{s: site, k: [kinds], t: when}]`, what the refusals for a
/// site held within `NOTE_SECONDS` (written as `GIVEN_NOTE` is, `note_given`), so its card names only that (Google
/// review #34).
pub const ASKED_NOTE: &str = "contact-asked.json";

/// What the latest refusal for `site` held (`ASKED_NOTE`), in `EMAIL, PHONE, ADDRESS` order; none noted: all three.
pub fn asked_kinds(config: &Config, agent: &str, site: &str, now: f64) -> Vec<&'static str> {
    let rows = read_rows(&folder(config, agent).join(ASKED_NOTE), now, NOTE_SECONDS);
    let noted: Vec<String> = rows
        .iter()
        .filter(|r| r.get("s").and_then(Value::as_str) == Some(site))
        .flat_map(|r| r.get("k").and_then(Value::as_array).cloned().unwrap_or_default())
        .filter_map(|k| k.as_str().map(str::to_string))
        .collect();
    let kinds: Vec<&'static str> = [EMAIL, PHONE, ADDRESS].into_iter().filter(|k| noted.iter().any(|n| n == k)).collect();
    if kinds.is_empty() { vec![EMAIL, PHONE, ADDRESS] } else { kinds }
}

/// The refusal the agent reads (the browser's), naming the site and what it held.
pub fn refusal(site: &str, kinds: &[&str]) -> String {
    format!(
        "{REFUSED_START} ({}) go to {site}, a site they never gave them to: nothing typed. Call {TOOL} with site \
         \"{site}\": a card asks them « Donner tes coordonnées à {site} ? » and the tool answers once they did. If they \
         said yes, type them again (the same step); if not, don't, and tell them in one sentence what you couldn't do.",
        kinds.join(", ")
    )
}

/// The agent's own browser folder (its tasks' browsers read it there too, browser_mcp.rs `contact_file`).
pub(crate) fn folder(config: &Config, agent: &str) -> PathBuf {
    crate::browsers::folder(config, agent)
}

pub(crate) fn write_private(path: &Path, value: &Value) {
    let Some(parent) = path.parent() else { return };
    if std::fs::create_dir_all(parent).is_err() {
        return;
    }
    let partial = path.with_extension(format!("part{}", std::process::id()));
    let written = py::write_with_mode(&partial.to_string_lossy(), value.to_string().as_bytes(), 0o600)
        .and_then(|()| std::fs::rename(&partial, path));
    if let Err(exc) = written {
        tracing::warn!(path = %path.display(), error = %exc, "contact sites: not written");
    }
}

fn store_path(config: &Config) -> PathBuf {
    PathBuf::from(config.data_dir()).join(STORE)
}

/// The sites a deleted agent gave the person's details to go with it (erase.rs).
pub(crate) fn erase(config: &Config, gone: &crate::erase::Gone) -> std::io::Result<()> {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    crate::erase::book(&store_path(config), gone, &[], &[""])
}

/// The sites `agent`'s person gave their details to.
pub fn given_sites(config: &Config, agent: &str) -> Vec<String> {
    std::fs::read_to_string(store_path(config))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.get(agent).and_then(Value::as_array).cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|s| s.as_str().map(str::to_string))
        .collect()
}

/// `agent`'s browser told what is the person's own (`entries`, the vault's « Coordonnées » given to it) and which sites
/// have them already: at each read of its contact details, each site given.
pub fn write_for(config: &Config, agent: &str, entries: &[crate::vault_contacts::Entry]) {
    let path = folder(config, agent).join(FILE);
    if entries.is_empty() && !path.exists() {
        return; // nothing of the person's for it, nothing written before: no folder made for a browser it may not have
    }
    let mut file = own_digests(entries);
    file["given"] = json!(given_sites(config, agent));
    write_private(&path, &file);
}

/// Every agent's browser told what is its person's own (the vault's « Coordonnées » given to it): at the bridge's
/// start and at each change of the vault's items (second review of fix-cards-rule-1012: an agent that knows an e-mail
/// from memory, USER.md or a signature never read its details here). An agent given none: its file without digests.
pub fn refresh_all(config: &Config, vault: &crate::vault::Vault) {
    for agent in config.agents.values() {
        match vault.contacts_for(config, &agent.name) {
            Ok(entries) => write_for(config, &agent.name, &entries),
            Err(exc) => tracing::debug!(agent = %agent.name, error = %exc, "contact sites: the vault can't be read yet"),
        }
    }
}

/// `site` given by `agent`'s person: remembered, and its browser told (its own digests kept).
pub fn give(config: &Config, agent: &str, site: &str) {
    let _one = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = store_path(config);
    let mut store: Value = std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(json!({}));
    if !store.is_object() {
        store = json!({});
    }
    let mut sites = given_sites(config, agent);
    if !sites.iter().any(|s| s == site) {
        sites.push(site.to_string());
    }
    store[agent] = json!(sites);
    write_private(&path, &store);
    let browser = folder(config, agent).join(FILE);
    let mut file: Value =
        std::fs::read_to_string(&browser).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(json!({}));
    if file.is_object() {
        file["given"] = json!(sites);
        write_private(&browser, &file);
    }
}

static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The browser's note of details typed inside a purchase (`GIVEN_NOTE` at `path`), the newest 20 within the hour.
pub fn note_given(path: &Path, site: &str, kinds: &[&str], now: f64) {
    let mut rows: Vec<Value> = std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<Vec<Value>>(&t).ok())
        .unwrap_or_default()
        .into_iter()
        .filter(|r| r.get("t").and_then(Value::as_f64).is_some_and(|t| t <= now && now - t < NOTE_SECONDS))
        .collect();
    let mut all: Vec<String> = rows
        .iter()
        .filter(|r| r.get("s").and_then(Value::as_str) == Some(site))
        .flat_map(|r| r.get("k").and_then(Value::as_array).cloned().unwrap_or_default())
        .filter_map(|k| k.as_str().map(str::to_string))
        .collect();
    all.extend(kinds.iter().map(|k| k.to_string()));
    rows.retain(|r| r.get("s").and_then(Value::as_str) != Some(site));
    let mut kept: Vec<&str> = [EMAIL, PHONE, ADDRESS].into_iter().filter(|k| all.iter().any(|a| a == k)).collect();
    kept.dedup();
    rows.push(json!({"s": site, "k": kept, "t": now}));
    let rows = &rows[rows.len().saturating_sub(20)..];
    write_private(path, &Value::Array(rows.to_vec()));
}

/// The sites of the purchase a payment ends, from the paying tab's history (card_fill.rs `Page::history`): back from
/// the payment page over the pages the pages themselves led to (a link, a form sent: « link », « form_submit »), to
/// the first one the agent opened itself (included). Another shop left earlier in the tab is not one of them (Google
/// review #15).
pub fn purchase_sites(entries: &[crate::card_fill::Visit], current: usize) -> Vec<String> {
    let mut sites = Vec::new();
    let mut at = current.min(entries.len().saturating_sub(1));
    for _ in 0..30 {
        let Some(entry) = entries.get(at) else { break };
        if let Some(host) = url::Url::parse(&entry.url).ok().and_then(|u| u.host_str().map(str::to_string)) {
            let site = site_of(&host);
            if !sites.contains(&site) {
                sites.push(site);
            }
        }
        if !matches!(entry.transition.as_str(), "link" | "form_submit") || at == 0 {
            break;
        }
        at -= 1;
    }
    sites
}

/// The payment card's line(s) for `agent` (card_pay.rs): each site of this purchase (`linked`: the paid site, the shop
/// of a hosted payment, `purchase_sites`) its browser gave the person's details to within the hour, ` Details given to
/// <site>: email, address.`, and those sites. Kept until that card is answered yes (`give_all`): a refusal and a new
/// payment card say it again (Google review #15). Empty: none.
pub fn payment_note(config: &Config, agent: &str, linked: &[String], now: f64) -> (String, Vec<String>) {
    let rows = read_rows(&folder(config, agent).join(GIVEN_NOTE), now, NOTE_SECONDS);
    let (mut out, mut sites) = (String::new(), Vec::new());
    for row in &rows {
        let site = row.get("s").and_then(Value::as_str).unwrap_or("");
        let kinds: Vec<&str> = row
            .get("k")
            .and_then(Value::as_array)
            .map(|k| k.iter().filter_map(Value::as_str).filter(|k| [EMAIL, PHONE, ADDRESS].contains(k)).collect())
            .unwrap_or_default();
        let plain = !site.is_empty() && site.chars().all(|c| c.is_ascii_alphanumeric() || ".-".contains(c));
        if !plain || kinds.is_empty() || !linked.iter().any(|l| l == site) || sites.iter().any(|s| s == site) {
            continue;
        }
        out.push_str(&format!(" Details given to {site}: {}.", kinds.join(", ")));
        sites.push(site.to_string());
    }
    (out, sites)
}

/// The sites a payment card named (`payment_note`), answered yes: remembered as given, their notes said and gone.
pub fn give_all(config: &Config, agent: &str, sites: &[String]) {
    if sites.is_empty() {
        return;
    }
    for site in sites {
        give(config, agent, site);
    }
    let path = folder(config, agent).join(GIVEN_NOTE);
    let now = py::time_time();
    let kept: Vec<Value> = read_rows(&path, now, NOTE_SECONDS)
        .into_iter()
        .filter(|r| r.get("s").and_then(Value::as_str).is_none_or(|s| !sites.iter().any(|g| g == s)))
        .collect();
    write_private(&path, &Value::Array(kept));
}

// --- the agent's tool (on `bipagents_vault`, vault_logins.rs) -------------------------------------------------------

pub fn tool() -> Value {
    json!({
        "name": TOOL,
        "description": "Only when your browser refused to type your person's own contact details (e-mail, phone, \
    postal address) into a site they never gave them to: asks them on a card « Donner tes coordonnées à <site> ? » \
    and answers once they did. Then, if they said yes, type them again. Not needed for other people's details, nor \
    inside a purchase (its payment card says it).",
        "inputSchema": {"type": "object", "properties": {
            "site": {"type": "string", "description": "the site, as the browser's refusal names it, e.g. example.com"},
        }, "required": ["site"]},
        "annotations": {"readOnlyHint": false, "destructiveHint": false, "openWorldHint": false},
    })
}

/// The card's words, in `lang`: (its question, its detail).
/// The card's words, in `lang`: (its question, its detail naming only what is about to be typed, `kinds`: Google
/// review #34).
pub fn card_words(lang: &str, who: &str, site: &str, kinds: &[&str]) -> (String, String) {
    let lang = crate::names::names(lang).lang;
    let (words, and): ([&str; 3], &str) = match lang {
        "fr" => (["ton e-mail", "ton téléphone", "ton adresse"], " et "),
        "de" => (["deine E-Mail", "deine Telefonnummer", "deine Adresse"], " und "),
        "es" => (["tu correo", "tu teléfono", "tu dirección"], " y "),
        _ => (["your e-mail", "your phone number", "your address"], " and "),
    };
    let named: Vec<&str> = [EMAIL, PHONE, ADDRESS]
        .iter()
        .zip(words)
        .filter(|(k, _)| kinds.contains(k))
        .map(|(_, w)| w)
        .collect();
    let what = match named.as_slice() {
        [] => words.join(", "),
        [one] => one.to_string(),
        [rest @ .., last] => format!("{}{and}{last}", rest.join(", ")),
    };
    match lang {
        "fr" => (format!("Donner tes coordonnées à {site} ?"), format!("{who} veut y saisir {what}.")),
        "de" => (format!("Deine Kontaktdaten an {site} geben?"), format!("{who} möchte dort {what} eingeben.")),
        "es" => (format!("¿Dar tus datos de contacto a {site}?"), format!("{who} quiere escribir allí {what}.")),
        _ => (format!("Give your contact details to {site}?"), format!("{who} wants to type {what} there.")),
    }
}

pub async fn call(state: &AppState, agent: &AgentConfig, arguments: &Dict) -> Dict {
    // a relative's turn on a shared agent: the person's own data is closed (Google review #18): no sites told, no card
    if crate::vault_contacts::closed_now(state, &agent.name, TOOL) {
        return tool_text(crate::vault_contacts::CLOSED, true);
    }
    let config = state.config();
    let raw = arguments.get("site").map(py::py_str).unwrap_or_default();
    let host = url::Url::parse(raw.trim())
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_else(|| raw.trim().trim_start_matches("www.").to_string());
    let site = site_of(&host);
    let plain = !site.is_empty() && site.len() <= 253 && site.contains('.')
        && site.chars().all(|c| c.is_ascii_alphanumeric() || ".-".contains(c));
    if !plain {
        return tool_text("site: the site as the browser's refusal names it, e.g. example.com.", true);
    }
    if given_sites(&config, &agent.name).contains(&site) {
        return tool_text(&format!("Your person gave their details to {site} already: type them."), false);
    }
    let lang = crate::names::person_lang(&config, Some(&agent.name));
    let who = config.agent(Some(&agent.name)).map(|a| a.display_name.clone()).filter(|n| !n.is_empty()).unwrap_or(agent.name.clone());
    let kinds = asked_kinds(&config, &agent.name, &site, py::time_time());
    let (summary, detail) = card_words(lang, &who, &site, &kinds);
    let card = crate::person_ok::Card { kind: KIND, tool: TOOL, command: format!("{TOOL} {site}"), summary, detail };
    match crate::person_ok::ask(state, agent, card).await {
        crate::person_ok::Answer::Once => {
            give(&config, &agent.name, &site);
            tracing::info!(agent = %agent.name, site = %site, "contact details: the person gave them to a new site");
            tool_text(&format!("Your person said yes: type their details into {site} again now."), false)
        }
        crate::person_ok::Answer::Deny => tool_text(
            &format!("Your person said no: don't give their contact details to {site}. Tell them in one sentence what you couldn't do."),
            true,
        ),
        crate::person_ok::Answer::NoAnswer => tool_text(
            "Your person didn't answer the card in time: nothing typed. Say you'll go on when they agree.",
            true,
        ),
        crate::person_ok::Answer::Held => tool_text(
            "Your person isn't there now: the card waits for them in their app. Nothing is typed until they say yes; say \
             so in your report and go on with the rest.",
            false,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(secret: Value) -> crate::vault_contacts::Entry {
        crate::vault_contacts::Entry {
            id: "item_1".into(),
            label: "Domicile".into(),
            hint: None,
            secret: secret.as_object().cloned().unwrap(),
        }
    }

    /// Only the person's own details are found, by digest, however they are written; other people's never.
    #[test]
    fn the_persons_own_details_are_found_and_nobody_elses() {
        let file = own_digests(&[entry(json!({"emails": ["Camille@Example.org"], "phones": ["+33 6 12 34 56 78"],
                                              "address_line1": "12 rue des Exemples", "postal_code": "75011"}))]);
        assert!(!file.to_string().contains("camille") && !file.to_string().contains("Exemples"), "digests only");
        assert_eq!(own_kinds(&file, "camille@example.org"), [EMAIL]);
        assert_eq!(own_kinds(&file, "06.12.34.56.78"), [PHONE]);
        assert_eq!(own_kinds(&file, "12, Rue des Exemples — 75011 Paris"), [ADDRESS]);
        assert_eq!(own_kinds(&file, "Camille, camille@example.org, 0612345678"), [EMAIL, PHONE]);
        for other in ["sam@example.org", "06 98 76 54 32", "14 rue des Exemples", "Paris", "75011", ""] {
            assert!(own_kinds(&file, other).is_empty(), "{other}");
        }
        assert!(own_kinds(&json!({}), "camille@example.org").is_empty(), "no file: nothing known");
    }

    /// Second review: a purchase is one under way on that site (a cart or buy click there, within two hours), never
    /// words in an address: `evil.example/checkout` is no purchase, a Shopify `/checkouts/…` after « Ajouter au panier »
    /// is one.
    #[test]
    fn a_purchase_is_a_cart_or_buy_click_on_that_site_never_an_address() {
        for words in ["Ajouter au panier", "Acheter maintenant", "Réserver", "Passer commande", "Valider mon panier",
                      "Add to bag", "Buy now", "Proceed to checkout", "In den Warenkorb", "Jetzt kaufen",
                      "Añadir al carrito", "Comprar", "In winkelwagen", "Prendre rendez-vous", "Termin buchen", "Pedir cita", "Afrekenen", "  commander  "] {
            assert!(cart_action(words), "{words}");
        }
        for words in ["Se connecter", "S'inscrire à la newsletter", "Envoyer", "Rechercher", "Bookmarks", "Ordre du jour",
                      "Buyer's guide", "Mes commandes", "Voir mes rendez-vous"] {
            assert!(!cart_action(words), "{words}");
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(CART_FILE);
        let now = py::time_time();
        assert!(!in_purchase(&path, "evil.example", now), "no click: no purchase, whatever the address");
        note_cart(&path, "old.example", now - 2.0 * CART_SECONDS);
        note_cart(&path, "boutique.example", now - 60.0);
        assert!(in_purchase(&path, "boutique.example", now));
        assert!(!in_purchase(&path, "evil.example", now) && !in_purchase(&path, "old.example", now));
    }

    #[test]
    fn an_e_mail_with_a_tag_is_the_same_e_mail() {
        let file = own_digests(&[entry(json!({"emails": ["Camille@Example.org"]}))]);
        assert_eq!(own_kinds(&file, "camille+boutique@example.org"), [EMAIL]);
        let tagged = own_digests(&[entry(json!({"emails": ["camille+perso@example.org"]}))]);
        assert_eq!(own_kinds(&tagged, "camille@example.org"), [EMAIL]);
        assert!(own_kinds(&file, "camillo@example.org").is_empty());
    }

    /// A site given is remembered for the agent and told to its browser; a purchase's note becomes the payment card's
    /// line once, and its site is remembered too.
    #[test]
    fn a_site_given_is_remembered_and_a_purchase_note_reaches_the_payment_card() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("k");
        config.outbox.db_path = dir.path().join("bridge.db").to_string_lossy().into_owned();
        config.browser.root = dir.path().join("browsers").to_string_lossy().into_owned();
        write_for(&config, "vie", &[entry(json!({"emails": ["camille@example.org"]}))]);
        let read = || serde_json::from_str::<Value>(&std::fs::read_to_string(folder(&config, "vie").join(FILE)).unwrap()).unwrap();
        assert!(!is_given(&read(), "shop.example"));
        give(&config, "vie", "shop.example");
        assert!(is_given(&read(), "shop.example") && own_kinds(&read(), "camille@example.org") == [EMAIL]);
        assert_eq!(given_sites(&config, "vie"), ["shop.example"]);
        assert!(given_sites(&config, "coach").is_empty());
        let now = py::time_time();
        let note = folder(&config, "vie").join(GIVEN_NOTE);
        note_given(&note, "old.example", &[PHONE], now - 2.0 * NOTE_SECONDS);
        note_given(&note, "boutique.example", &[EMAIL], now - 10.0);
        note_given(&note, "boutique.example", &[ADDRESS, EMAIL], now - 5.0);
        let linked = vec!["boutique.example".to_string()];
        let (line, sites) = payment_note(&config, "vie", &linked, now);
        assert_eq!(line, " Details given to boutique.example: email, address.");
        assert!(!given_sites(&config, "vie").contains(&"boutique.example".to_string()), "not before the payment's yes");
        give_all(&config, "vie", &sites);
        assert!(given_sites(&config, "vie").contains(&"boutique.example".to_string()));
        assert_eq!(payment_note(&config, "vie", &linked, now).0, "", "said, given, gone");
        assert_eq!((site_of("www.Shop.example."), site_of("pay.shop.fr"), site_of("127.0.0.1")),
                   ("shop.example".into(), "shop.fr".into(), "127.0.0.1".into()));
        let said = refusal("shop.example", &[EMAIL, ADDRESS]);
        assert!(said.starts_with(REFUSED_START) && said.contains("(email, address)") && said.contains(TOOL), "{said}");
    }

    fn config_in(dir: &tempfile::TempDir) -> Config {
        let mut config = Config::with_key("k");
        config.outbox.db_path = dir.path().join("bridge.db").to_string_lossy().into_owned();
        config.browser.root = dir.path().join("browsers").to_string_lossy().into_owned();
        config
    }

    /// Google review #17: a phone followed by another number (a postal code, a second phone) is still found.
    #[test]
    fn a_phone_followed_by_another_number_is_found() {
        let file = own_digests(&[entry(json!({"phones": ["+33 6 12 34 56 78"]}))]);
        for typed in ["06 12 34 56 78 - 75011 Paris", "06 12 34 56 78 / 01 23 45 67 89", "Tél. 0612345678 poste 12",
                      "+33 6 12 34 56 78"] {
            assert_eq!(own_kinds(&file, typed), [PHONE], "{typed}");
        }
        assert!(own_kinds(&file, "01 23 45 67 89 - 75011").is_empty());
    }

    /// Google review #15: the payment card names only this purchase's sites (another site's note stays out, never
    /// given by this yes), and a refused card leaves the note for the next one.
    #[test]
    fn the_payment_card_names_only_its_purchase_and_keeps_the_note_until_its_yes() {
        let dir = tempfile::tempdir().unwrap();
        let config = config_in(&dir);
        let now = py::time_time();
        let note = folder(&config, "vie").join(GIVEN_NOTE);
        note_given(&note, "site-a.example", &[EMAIL], now - 20.0);
        note_given(&note, "shop.example", &[EMAIL, ADDRESS], now - 10.0);
        let linked = vec!["shop.example".to_string(), "pay.example".to_string()];
        let (line, sites) = payment_note(&config, "vie", &linked, now);
        assert_eq!((line.as_str(), sites.clone()), (" Details given to shop.example: email, address.", vec!["shop.example".to_string()]));
        // refused: nothing given, the next card says it again
        assert_eq!(payment_note(&config, "vie", &linked, now).0, line, "kept after a refusal");
        give_all(&config, "vie", &sites);
        assert_eq!(given_sites(&config, "vie"), ["shop.example"], "site-a never given by shop.example's yes");
        assert_eq!(payment_note(&config, "vie", &["site-a.example".to_string()], now).1, ["site-a.example"]);
    }

    /// The sites of a purchase, from the paying tab's history: back over what the pages led to, to the first page the
    /// agent opened itself; a shop left before it is not one of them.
    #[test]
    fn a_purchase_is_the_pages_the_tab_came_through_since_the_agent_opened_one() {
        let visit = |url: &str, transition: &str| crate::card_fill::Visit { url: url.into(), transition: transition.into() };
        let entries = [visit("https://site-a.example/panier", "typed"), visit("https://shop.example/velo", "typed"),
                       visit("https://shop.example/panier", "link"), visit("https://checkout.stripe.com/c/pay", "form_submit")];
        assert_eq!(purchase_sites(&entries, 3), ["stripe.com", "shop.example"]);
        assert_eq!(purchase_sites(&entries, 0), ["site-a.example"]);
        assert!(purchase_sites(&[], 0).is_empty());
    }

    /// Google review #34: the card names only what the browser was about to type; nothing noted: all three.
    #[test]
    fn the_card_names_only_the_details_about_to_be_given() {
        let dir = tempfile::tempdir().unwrap();
        let config = config_in(&dir);
        let now = py::time_time();
        note_given(&folder(&config, "vie").join(ASKED_NOTE), "shop.example", &[ADDRESS], now - 5.0);
        note_given(&folder(&config, "vie").join(ASKED_NOTE), "shop.example", &[EMAIL], now);
        let kinds = asked_kinds(&config, "vie", "shop.example", now);
        assert_eq!(kinds, [EMAIL, ADDRESS]);
        assert_eq!(card_words("fr", "Vie", "shop.example", &kinds).1, "Vie veut y saisir ton e-mail et ton adresse.");
        assert_eq!(card_words("en", "Vie", "shop.example", &[PHONE]).1, "Vie wants to type your phone number there.");
        assert_eq!(asked_kinds(&config, "vie", "other.example", now), [EMAIL, PHONE, ADDRESS]);
        assert_eq!(card_words("de", "Vie", "x.example", &[EMAIL, PHONE, ADDRESS]).1,
                   "Vie möchte dort deine E-Mail, deine Telefonnummer und deine Adresse eingeben.");
        // the card holds the call: the conversation says it waits for the person (review #30)
        assert!(crate::person_ok::HOLDS_THE_CALL.contains(&TOOL) && crate::person_ok::PLAIN_DETAIL.contains(&KIND));
    }

    /// Google review #18: in a relative's turn on a shared agent, the tool tells nothing and asks no card.
    #[tokio::test]
    async fn a_relatives_turn_learns_nothing_and_asks_no_card() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = config_in(&dir);
        config.agents.insert("vie".into(), crate::config::AgentConfig { name: "vie".into(), ..Default::default() });
        give(&config, "vie", "banque.example");
        std::fs::create_dir_all(config.data_dir()).unwrap();
        std::fs::write(crate::agent_shares::owner_path(&config), json!({"conversations": {"c1": {
            "agent": "vie", "household": "lea", "run": {"id": "run_lea", "started": py::time_time()}}}}).to_string()).unwrap();
        let state = crate::app::AppState(std::sync::Arc::new(crate::app::Services::new(config.clone()).unwrap()));
        let vie = config.agent(Some("vie")).cloned().unwrap();
        let said = call(&state, &vie, json!({"site": "banque.example"}).as_object().unwrap()).await;
        let text = said["content"][0]["text"].as_str().unwrap_or_default().to_string();
        assert!(text.contains("closed in this conversation") && !text.contains("banque.example"), "{text}");
        assert!(crate::person_ok::pending_items(&config, Some("vie")).is_empty());
    }
}
