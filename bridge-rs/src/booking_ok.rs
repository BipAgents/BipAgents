//! A booking with nothing to pay now (a table, a visit, an appointment): its person says yes to it first, whatever the
//! page says of its price; a price to pay, a card or a payment step: a payment like any other (browser_payment.js
//! `bookingCost`). The agent's browser refuses the press and tells it to call `confirm_booking`: a card « Confirmer la
//! réservation sur <site> ? » (person_ok.rs, kind `booking`, critical) with the prices seen on the page in its
//! question. « Oui »: one press of that button, on that page while it shows those same prices, within ten minutes. Two
//! files in the agent's browser folder, as contact_sites.rs has: `ASKED`, written by its browser, and `OK`, written by
//! the bridge.

use std::path::Path;

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::app::AppState;
use crate::config::AgentConfig;
use crate::contact_sites::{folder, read_rows, site_of, write_private};
use crate::{py, Dict};

/// The card's kind (person_ok.rs, approval_level.rs: critical).
pub const KIND: &str = "booking";
pub const TOOL: &str = "confirm_booking";
/// How the browser's refusal starts.
pub const REFUSED_START: &str = "Not done: this button confirms a booking and your person hasn't said yes to it";
/// The booking its browser refused last: `[{s: site, u: page, p: [prices], t: when}]`.
const ASKED: &str = "booking-asked.json";
/// The booking the person said yes to: `[{u, p, t}]`, gone with its press.
const OK: &str = "booking-ok.json";
const ASKED_SECONDS: f64 = 3600.0;
const OK_SECONDS: f64 = 600.0;
/// The prices a card names; every one of the page is compared.
const SHOWN: usize = 6;

/// A refused booking noted for its card; its site, None for a page with none.
pub fn note_asked(folder: &Path, url: &str, prices: &Value, now: f64) -> Option<String> {
    let host = url::Url::parse(url).ok()?.host_str()?.to_string();
    let site = site_of(&host);
    write_private(&folder.join(ASKED), &json!([{"s": site, "u": url, "p": prices, "t": now}]));
    Some(site)
}

/// The booking that may be pressed now, `{u, p}`.
pub fn given(folder: &Path, now: f64) -> Option<Value> {
    let row = read_rows(&folder.join(OK), now, OK_SECONDS).pop()?;
    Some(json!({"u": row["u"], "p": row["p"]}))
}

/// That yes is used; false when it was already, is too old or can't be: no press then.
pub fn spend(folder: &Path, now: f64) -> bool {
    given(folder, now).is_some() && std::fs::remove_file(folder.join(OK)).is_ok()
}

/// What the agent reads when its browser refuses the press.
pub fn refusal(site: &str) -> String {
    format!(
        "{REFUSED_START}: not pressed. Call {TOOL} with site \"{site}\": a card asks your person, and the tool answers \
         once they did. If they said yes, press it again (the same step, once). If you don't have {TOOL}, they finish it \
         themselves in the browser (« Prendre la main »)."
    )
}

pub fn tool() -> Value {
    json!({
        "name": TOOL,
        "description": "Only when your browser refused to confirm a booking without your person's yes: asks them on a \
    card and answers once they did. Then, if they said yes, press the button again. Never for a booking to pay \
    (pay_with_card).",
        "inputSchema": {"type": "object", "properties": {
            "site": {"type": "string", "description": "the site, as the browser's refusal names it, e.g. example.com"},
        }, "required": ["site"]},
        "annotations": {"readOnlyHint": false, "destructiveHint": false, "openWorldHint": true},
    })
}

/// The card's question, in `lang`, with the prices the page shows: the apps fold the detail behind its « i » and a
/// notification has none.
fn card_words(lang: &str, site: &str, prices: &[String]) -> String {
    let more = if prices.len() > SHOWN { "…" } else { "." };
    let list = prices.iter().take(SHOWN).cloned().collect::<Vec<_>>().join(", ");
    let (ask, none, found) = match lang {
        "fr" => (format!("Confirmer la réservation sur {site} ?"), "Aucun prix trouvé sur la page.", "Prix sur la page :"),
        "de" => (format!("Buchung auf {site} bestätigen?"), "Kein Preis auf der Seite gefunden.", "Preise auf der Seite:"),
        "es" => (format!("¿Confirmar la reserva en {site}?"), "Ningún precio en la página.", "Precios en la página:"),
        "nl" => (format!("Reservering op {site} bevestigen?"), "Geen prijs op de pagina gevonden.", "Prijzen op de pagina:"),
        _ => (format!("Confirm the booking on {site}?"), "No price found on the page.", "Prices on the page:"),
    };
    if prices.is_empty() { format!("{ask} {none}") } else { format!("{ask} {found} {list}{more}") }
}

pub async fn call(state: &AppState, agent: &AgentConfig, arguments: &Dict) -> Dict {
    let config = state.config();
    let folder = folder(&config, &agent.name);
    let raw = arguments.get("site").map(py::py_str).unwrap_or_default();
    let host = url::Url::parse(raw.trim()).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or(raw);
    let site = site_of(&host);
    let asked = read_rows(&folder.join(ASKED), py::time_time(), ASKED_SECONDS).pop().filter(|r| r["s"] == site.as_str());
    let Some(asked) = asked else {
        return answer("No booking is waiting on that site: press its button in your browser first.", true);
    };
    let prices: Vec<String> =
        asked["p"].as_array().into_iter().flatten().filter_map(|p| p.as_str().map(str::to_string)).collect();
    let lang = crate::names::agent_language(&config, &agent.name);
    // two bookings on one site are two cards: a yes to one never presses the other
    let which = hex::encode(&Sha256::digest(json!([asked["u"], asked["p"]]).to_string())[..8]);
    let page = asked["u"].as_str().unwrap_or_default().split(['?', '#']).next().unwrap_or_default();
    let card = crate::person_ok::Card {
        kind: KIND,
        tool: TOOL,
        command: format!("{TOOL} {site} {which}"),
        summary: card_words(&lang, &site, &prices),
        detail: page.chars().take(200).collect(),
    };
    match crate::person_ok::ask(state, agent, card).await {
        crate::person_ok::Answer::Once => {
            write_private(&folder.join(OK), &json!([{"u": asked["u"], "p": asked["p"], "t": py::time_time()}]));
            tracing::info!(agent = %agent.name, site = %site, "booking: the person said yes");
            answer("Your person said yes: press the booking's button again now, once.", false)
        }
        crate::person_ok::Answer::Deny => answer("Your person said no: don't confirm this booking.", true),
        crate::person_ok::Answer::NoAnswer => {
            answer("Your person didn't answer in time: nothing is booked. Say you'll go on when they agree.", true)
        }
        crate::person_ok::Answer::Held => answer(
            "Your person isn't there now: the card waits for them in their app. Nothing is booked until they say yes; say \
             so and go on with the rest.",
            false,
        ),
    }
}

fn answer(text: &str, error: bool) -> Dict {
    crate::tools_knowledge::tool_text(text, error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_yes_is_for_the_booking_that_was_refused_once_and_not_for_long() {
        let dir = tempfile::tempdir().unwrap();
        let (page, now) = ("https://www.resto-essai.example/book?d=4", 1000.0);
        assert_eq!(note_asked(dir.path(), page, &json!(["35 €"]), now).as_deref(), Some("resto-essai.example"));
        assert_eq!(note_asked(dir.path(), "about:blank", &json!([]), now), None);
        assert_eq!(given(dir.path(), now), None, "asked is not a yes");
        assert!(!spend(dir.path(), now));
        write_private(&dir.path().join(OK), &json!([{"u": page, "p": ["35 €"], "t": now}]));
        assert_eq!(given(dir.path(), now + 599.0), Some(json!({"u": page, "p": ["35 €"]})));
        assert!(given(dir.path(), now + 601.0).is_none() && !spend(dir.path(), now + 601.0));
        assert!(spend(dir.path(), now) && !spend(dir.path(), now), "used once");
        assert_eq!(given(dir.path(), now), None);
    }

    #[test]
    fn the_card_says_the_site_and_the_prices_in_the_persons_language() {
        let prices: Vec<String> = (1..=7).map(|n| format!("{n}0 €")).collect();
        let ask = "Confirmer la réservation sur a.example ?";
        assert_eq!(card_words("fr", "a.example", &[]), format!("{ask} Aucun prix trouvé sur la page."));
        assert_eq!(card_words("fr", "a.example", &prices[..2]), format!("{ask} Prix sur la page : 10 €, 20 €."));
        assert!(card_words("fr", "a.example", &prices).ends_with("50 €, 60 €…"), "more than the card names");
        let mut seen: Vec<String> = ["fr", "en", "es", "nl", "de"].iter().map(|l| card_words(l, "a.example", &[])).collect();
        seen.dedup();
        assert_eq!(seen.len(), 5);
        assert!(refusal("a.example").starts_with(REFUSED_START) && !refusal("a.example").contains("pay_with_card"));
    }
}
