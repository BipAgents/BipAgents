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
//! - **A purchase keeps its one card, the payment** (owner 09/12): inside a purchase already under way on that site, no
//!   card here. Under way: the agent's browser clicked a cart or buy button there (« Ajouter au panier », « Acheter »,
//!   « Réserver », « Commander », « Checkout »…, `cart_action`) within `CART_SECONDS` (`CART_FILE`, written by the browser
//!   proxy, its tasks' browsers too) — never words in the page's address (second review: `evil.example/checkout` got the
//!   details with no card, Shopify's `/checkouts/` a second card). The browser notes the site and what went to it
//!   (`GIVEN_NOTE`); the payment card (card_pay.rs) says it in one short line (` Details given to <site>: email,
//!   address.`, after « Approve in the BipAgents app… »: an older app reads nothing of it); the site is remembered as
//!   given only once that payment card is answered yes.
//! - Given up: details typed key by key (`press_key`) or set by a page script are not seen here; a purchase started with
//!   no button of `cart_action` (a timetable's « Choisir ») asks the card beside the payment's.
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
    if DIGITS_IN.find_iter(typed).filter_map(|m| phone_key(m.as_str())).any(|p| has(PHONE, &p)) {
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
/// « Réserver », « Commander », « Passer commande », « Valider mon panier », « Add to bag », « Buy now », « Book »,
/// « Checkout », « In den Warenkorb », « Jetzt kaufen », « Zur Kasse », « Añadir al carrito », « Comprar », « Reservar »,
/// « Tramitar pedido », « In winkelwagen », « Afrekenen »…
static CART: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(
        r"(?i)^\s*(ajouter (au panier|à la commande|a la commande)|acheter|commander|passer (la |ma |une )?commande|valider (le |mon )?panier|r[ée]server|payer|add to (cart|bag|basket|order|trolley)|buy|book( now)?|reserve|order now|place (my |your )?order|proceed to (checkout|payment)|go to checkout|check ?out|in den (warenkorb|einkaufswagen)|jetzt kaufen|kaufen|buchen|reservieren|bestellen|zur kasse|a[ñn]adir (al carrito|a la cesta)|comprar|reservar|tramitar pedido|realizar pedido|in (de )?winkel(wagen|mand)|afrekenen|boeken|reserveren)\b",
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

/// A purchase under way on `site` (`CART_FILE` at `path`): a cart or buy click there within `CART_SECONDS`.
pub fn in_purchase(path: &Path, site: &str, now: f64) -> bool {
    read_rows(path, now, CART_SECONDS).iter().any(|r| r.get("s").and_then(Value::as_str) == Some(site))
}

/// The rows of a note file (`[{t, …}]`) within `keep` seconds before `now`.
fn read_rows(path: &Path, now: f64, keep: f64) -> Vec<Value> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<Vec<Value>>(&t).ok())
        .unwrap_or_default()
        .into_iter()
        .filter(|r| r.get("t").and_then(Value::as_f64).is_some_and(|t| t <= now && now - t < keep))
        .collect()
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
fn folder(config: &Config, agent: &str) -> PathBuf {
    crate::browsers::folder(config, agent)
}

fn write_private(path: &Path, value: &Value) {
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

/// The payment card's line(s) for `agent` (card_pay.rs): each site its browser gave the person's details to inside a
/// purchase within the hour, ` Details given to <site>: email, address.`, and those sites: remembered as given only
/// once that card is answered yes (`give_all`, second review). Empty: none.
pub fn payment_note(config: &Config, agent: &str, now: f64) -> (String, Vec<String>) {
    let path = folder(config, agent).join(GIVEN_NOTE);
    let rows: Vec<Value> = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str::<Vec<Value>>(&t).ok())
        .unwrap_or_default();
    let (mut out, mut sites) = (String::new(), Vec::new());
    for row in rows.iter().filter(|r| r.get("t").and_then(Value::as_f64).is_some_and(|t| t <= now && now - t < NOTE_SECONDS)) {
        let site = row.get("s").and_then(Value::as_str).unwrap_or("");
        let kinds: Vec<&str> = row
            .get("k")
            .and_then(Value::as_array)
            .map(|k| k.iter().filter_map(Value::as_str).filter(|k| [EMAIL, PHONE, ADDRESS].contains(k)).collect())
            .unwrap_or_default();
        if site.is_empty() || kinds.is_empty() || !site.chars().all(|c| c.is_ascii_alphanumeric() || ".-".contains(c)) {
            continue;
        }
        out.push_str(&format!(" Details given to {site}: {}.", kinds.join(", ")));
        sites.push(site.to_string());
    }
    if !out.is_empty() {
        write_private(&path, &json!([])); // said once, on this payment's card
    }
    (out, sites)
}

/// The sites a payment card named (`payment_note`), answered yes: remembered as given.
pub fn give_all(config: &Config, agent: &str, sites: &[String]) {
    for site in sites {
        give(config, agent, site);
    }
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
pub fn card_words(lang: &str, who: &str, site: &str) -> (String, String) {
    match crate::names::names(lang).lang {
        "fr" => (format!("Donner tes coordonnées à {site} ?"), format!("{who} veut y saisir ton e-mail, ton téléphone ou ton adresse.")),
        "de" => (format!("Deine Kontaktdaten an {site} geben?"), format!("{who} möchte dort deine E-Mail, Telefonnummer oder Adresse eingeben.")),
        "es" => (format!("¿Dar tus datos de contacto a {site}?"), format!("{who} quiere escribir allí tu correo, tu teléfono o tu dirección.")),
        _ => (format!("Give your contact details to {site}?"), format!("{who} wants to type your e-mail, phone or address there.")),
    }
}

pub async fn call(state: &AppState, agent: &AgentConfig, arguments: &Dict) -> Dict {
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
    let (summary, detail) = card_words(lang, &who, &site);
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
                      "Añadir al carrito", "Comprar", "In winkelwagen", "Afrekenen", "  commander  "] {
            assert!(cart_action(words), "{words}");
        }
        for words in ["Se connecter", "S'inscrire à la newsletter", "Envoyer", "Rechercher", "Bookmarks", "Ordre du jour",
                      "Buyer's guide", "Mes commandes"] {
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
        let (line, sites) = payment_note(&config, "vie", now);
        assert_eq!(line, " Details given to boutique.example: email, address.");
        assert!(!given_sites(&config, "vie").contains(&"boutique.example".to_string()), "not before the payment's yes");
        assert_eq!(payment_note(&config, "vie", now).0, "", "said once");
        give_all(&config, "vie", &sites);
        assert!(given_sites(&config, "vie").contains(&"boutique.example".to_string()));
        assert_eq!((site_of("www.Shop.example."), site_of("pay.shop.fr"), site_of("127.0.0.1")),
                   ("shop.example".into(), "shop.fr".into(), "127.0.0.1".into()));
        let said = refusal("shop.example", &[EMAIL, ADDRESS]);
        assert!(said.starts_with(REFUSED_START) && said.contains("(email, address)") && said.contains(TOOL), "{said}");
    }
}
