//! Independent review of card-guards (97121f670 + int-release-next cf04b8217), 14/11: each test states what the
//! branch should do; all failed on it (the reviewer's run), kept here as they were written, before the fixes.
//! Only published test numbers (Visa 4242…) and synthetic IBAN / NIR values with valid check digits.

use bipbridge::browser_mcp::refused_address;
use bipbridge::card_details::{hide_card_numbers, shows_card_number};
use serde_json::{json, Value};

fn dict(v: Value) -> serde_json::Map<String, Value> {
    v.as_object().cloned().unwrap()
}

/// R2. False positives: a French IBAN written as usual (groups of 4) holds a « card number » in ~15 % of cases (a
/// Diners/Mir/Maestro-looking run of whole groups); a man's NIR (French social security number, 15 digits starting
/// with 1) in ~10 % (UATP). Both are masked in what the agent reads and refused or erased when typed (the IBAN even
/// in a field labelled « IBAN »: guard_after has no « other number » exception; see the Chrome test).
#[test]
fn rv2_an_iban_or_a_social_security_number_is_no_card_number() {
    for text in [
        "FR98 0378 3840 1165 3551 5752 774", // synthetic FR IBAN, valid mod-97 check digits
        "IBAN : FR98 0378 3840 1165 3551 5752 774 — BIC AGRIFRPP",
        "1 48 10 09 262 121 10",              // synthetic NIR, valid key (97 - n mod 97)
        "148100926212110",
    ] {
        // second review of 14/11: UATP (a NIR's look) is a card's number when typed, never in what the agent reads
        assert!(!shows_card_number(text), "taken for a card number: {text:?} -> {:?}", hide_card_numbers(text));
    }
}

/// R3. navigate / new_tab with a javascript: address runs a script in the page with none of the guard's checks
/// (navigate is not in GUARDED: no look before, no catch-up after): see the Chrome test, where
/// it writes a card's number into the shop's card field.
#[test]
fn rv3_a_javascript_address_is_refused_like_a_script() {
    for url in [
        "javascript:void(document.getElementById('numero').value='4242424242424242')",
        " JavaScript:void(0)",
        "java\tscript:void(0)",
    ] {
        for tool in ["navigate", "new_tab"] {
            assert!(refused_address(tool, &dict(json!({"url": url}))).is_some(), "{tool} {url:?} not refused");
        }
    }
}
