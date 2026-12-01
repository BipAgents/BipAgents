//! Which models Google's data never goes to (outside_model::endpoint_trainer), model by model.

use std::path::Path;

use crate::outside_model::{endpoint_trainer, Endpoint};

fn trains(provider: &str, base_url: &str) -> Option<String> {
    let e = Endpoint { provider: provider.into(), base_url: base_url.into(), model: "m".into() };
    endpoint_trainer(&e, Path::new("/nonexistent")).map(|t| t.0)
}

/// Google's refusal of 30/11 (DeepSeek's terms let it train), reduced by Alex the same evening (« le problème est
/// DeepSeek »): DeepSeek's own API and OpenRouter only, by name or by address.
#[test]
fn only_deepseek_direct_and_openrouter_are_kept_from_googles_data() {
    for (provider, url, id) in [
        ("deepseek", "", "deepseek"),
        ("custom", "https://api.deepseek.com/v1", "deepseek"),
        ("openrouter", "", "openrouter"),
        ("custom", "https://openrouter.ai/api/v1", "openrouter"),
        // `custom` without its address: Hermes goes to OpenRouter
        ("custom", "", "openrouter"),
    ] {
        assert_eq!(trains(provider, url).as_deref(), Some(id), "{provider} {url}");
    }
    for (provider, url) in [
        ("openai", ""),
        ("custom", "https://api.openai.com/v1"),
        ("anthropic", ""),
        ("xai", ""),
        ("gemini", ""),
        ("custom", "https://generativelanguage.googleapis.com/v1beta/openai"),
        ("mistral", ""),
        ("custom", "https://api.mistral.ai/v1"),
        ("openai-codex", ""),
        ("zai", ""),
        ("auto", ""),
        ("custom", "https://llm.example.org/v1"),
        ("", ""),
        ("custom", "https://api.eurouter.ai/api/v1"),
        ("eurouter", ""),
        ("ollama", ""),
        ("custom", "http://192.168.1.10:8888/v1"),
        ("openrouter", "http://127.0.0.1:4000/v1"),
    ] {
        assert_eq!(trains(provider, url), None, "{provider} {url}");
    }
    let cloud = Endpoint { provider: "ollama".into(), base_url: String::new(), model: "deepseek-v3.1:671b-cloud".into() };
    assert!(endpoint_trainer(&cloud, Path::new("/nonexistent")).is_none(), "Ollama's cloud is not DeepSeek's API");
}

#[test]
fn googles_tools_by_their_keys() {
    assert!(super::is_google_key("google_calendar"));
    assert!(super::is_google_key("drive:google_drive:abc"));
    assert!(!super::is_google_key("drive:dropbox:abc") && !super::is_google_key("calendar"));
    assert!(!super::is_google_key("mail:0123") && !super::is_google_key("contacts"));
}
