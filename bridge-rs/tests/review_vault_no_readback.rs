//! Review of vault-no-readback (16/11): what the selector rule lets through. A hidden field's « value » attribute is
//! its value (the guard can't empty it before a tool, as it does a mirrored attribute), and click_element's
//! `text_match` is a DevTools search (DOM.performSearch: text, CSS selector and XPath) the real server runs as is. The
//! Chrome tests are bridge/tests_blackbox/test_review_vault_no_readback_chrome.py.

use bipbridge::browser_mcp::{call_selectors, selector_tests_value};
use serde_json::json;

#[test]
fn an_xpath_doing_sums_on_the_value_attribute_is_refused() {
    // a numeric code (a bank's, a PIN) one digit per call: no starts-with, no comparison, no function the rule knows
    for selector in [
        "//input[floor(@value div 100000)=4]",
        "//input[@value mod 10 = 5]",
        "//input[round(@value div 1000) = 483]",
        "//input[ceiling(@value div 100000)=5]",
        "//input[floor(attribute::value div 10) mod 10 = 1]",
    ] {
        assert!(selector_tests_value(selector), "not refused: {selector}");
    }
}

#[test]
fn click_elements_text_match_is_checked_as_a_selector() {
    // nodriver's tab.find(text_match): DOM.performSearch takes it as a CSS selector and as an XPath too
    for text_match in [r#"body:has(input[value^="WnE3"]) h1"#, "//h1[//input[starts-with(@value,'WnE3')]]"] {
        let args = json!({"instance_id": "i", "selector": "h1", "text_match": text_match});
        let args = args.as_object().unwrap();
        assert!(call_selectors(args).iter().any(|s| selector_tests_value(s)), "not checked: {text_match}");
    }
}

#[test]
fn the_composed_calls_selectors_are_checked_too() {
    // review 08/12 (speed-combined): type_text / select_option `fields`, and `then_click` as a text, a selector or a
    // list: each « not found » answered the same question, up to twenty in one call
    let probe = r#"input[value^="WnE3"]"#;
    for args in [
        json!({"fields": [{"selector": "#email", "text": "x"}, {"selector": probe, "text": "y"}]}),
        json!({"fields": [{"selector": probe, "select": "France"}], "then_click": "Continue"}),
        json!({"selector": "#q", "text": "x", "then_click": probe}),
        json!({"text_match": "Blue", "then_click": ["M", probe]}),
        json!({"url": "https://shop.example/", "screenshot": false, "then_click": probe}),
    ] {
        assert!(call_selectors(args.as_object().unwrap()).iter().any(|s| selector_tests_value(s)), "not checked: {args}");
    }
    let plain = json!({"fields": [{"selector": "#email", "text": "x"}], "then_click": ["Add to Cart"]});
    assert!(!call_selectors(plain.as_object().unwrap()).iter().any(|s| selector_tests_value(s)));
}

#[test]
fn get_instance_state_is_never_relayed() {
    // confirmation (16/11): it gives the site's whole localStorage and sessionStorage (a site's own copy of a
    // password) and its cookies, as the `/state` and `/cookies` resources the proxy never relays (fix review 11/11, R5);
    // Hermes doesn't offer it today (browsers.rs `mcp_server`, `tools.exclude`), for another reason
    let call = json!({"name": "get_instance_state", "arguments": {"instance_id": "i"}});
    assert!(bipbridge::browser_mcp::never_relayed("tools/call", Some(&call)).is_some());
}
