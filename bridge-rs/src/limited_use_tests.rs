//! Which providers may train (outside_model::endpoint_trainer), model by model.

use std::path::Path;

use crate::outside_model::{endpoint_trainer, Endpoint};

fn trains(provider: &str, base_url: &str) -> Option<String> {
    let e = Endpoint { provider: provider.into(), base_url: base_url.into(), model: "m".into() };
    endpoint_trainer(&e, Path::new("/nonexistent")).map(|t| t.0)
}

/// Google's refusal of 30/11 (DeepSeek's terms let it train): the list, provider by provider (sources in the module
/// doc of limited_use.rs).
#[test]
fn the_providers_that_may_train_on_what_they_receive() {
    for (provider, url, id) in [
        ("deepseek", "", "deepseek"),
        ("custom", "https://api.deepseek.com/v1", "deepseek"),
        ("openrouter", "", "openrouter"),
        ("custom", "https://openrouter.ai/api/v1", "openrouter"),
        ("gemini", "", "gemini"),
        ("custom", "https://generativelanguage.googleapis.com/v1beta/openai", "gemini"),
        ("mistral", "", "mistral"),
        ("custom", "https://api.mistral.ai/v1", "mistral"),
        ("openai-codex", "", "openai-codex"),
        ("zai", "", "zai"),
        ("auto", "", "auto"),
        ("custom", "", "custom"),
        ("custom", "https://llm.example.org/v1", "custom:llm.example.org"),
        ("", "", "unknown"),
    ] {
        assert_eq!(trains(provider, url).as_deref(), Some(id), "{provider} {url}");
    }
    for (provider, url) in [
        ("openai", ""),
        ("custom", "https://api.openai.com/v1"),
        ("anthropic", ""),
        ("xai", ""),
        ("custom", "https://api.x.ai/v1"),
        ("custom", "https://api.eurouter.ai/api/v1"),
        ("eurouter", ""),
        ("ollama", ""),
        ("lmstudio", ""),
        ("custom", "http://192.168.1.10:8888/v1"),
        ("custom", "http://sparks:8888/v1"),
    ] {
        assert_eq!(trains(provider, url), None, "{provider} {url}");
    }
    // an Ollama cloud model runs at Ollama's
    let cloud = Endpoint { provider: "ollama".into(), base_url: String::new(), model: "deepseek-v3.1:671b-cloud".into() };
    assert!(endpoint_trainer(&cloud, Path::new("/nonexistent")).is_some());
}

#[test]
fn googles_tools_by_their_keys() {
    assert!(super::is_google_key("google_calendar"));
    assert!(super::is_google_key("drive:google_drive:abc"));
    assert!(!super::is_google_key("drive:dropbox:abc") && !super::is_google_key("calendar"));
    assert!(!super::is_google_key("mail:0123") && !super::is_google_key("contacts"));
}
