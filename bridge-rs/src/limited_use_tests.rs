//! Which models Google's data goes to (outside_model::endpoint_trainer), model by model: an allow list (Alex 09/12).

use std::path::Path;

use crate::outside_model::{endpoint_trainer, profile_trainer, Endpoint};

fn kept_id(provider: &str, base_url: &str) -> Option<String> {
    let e = Endpoint { provider: provider.into(), base_url: base_url.into(), model: "m".into() };
    endpoint_trainer(&e, Path::new("/nonexistent")).map(|t| t.0)
}

fn kept(provider: &str, base_url: &str) -> bool {
    kept_id(provider, base_url).is_some()
}

fn yaml(text: &str) -> serde_json::Map<String, serde_json::Value> {
    match crate::agents_admin::pyyaml::to_json(&crate::agents_admin::pyyaml::load(text).unwrap()) {
        serde_json::Value::Object(map) => map,
        _ => serde_json::Map::new(),
    }
}

/// A folder whose `.env` holds `text` (an API key's variable, never a real key).
fn env_folder(text: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(".env"), text).unwrap();
    dir
}

fn kept_in(provider: &str, base_url: &str, folder: &Path) -> bool {
    let e = Endpoint { provider: provider.into(), base_url: base_url.into(), model: "m".into() };
    endpoint_trainer(&e, folder).is_some()
}

/// The allow list (Alex 09/12, after a check of the providers' terms): OpenAI's, Anthropic's and xAI's APIs, EUrouter,
/// by Hermes' name or by their address.
#[test]
fn the_apis_that_commit_not_to_train_get_googles_data() {
    let key = env_folder("ANTHROPIC_API_KEY=sk-ant-api-test\n");
    for (provider, url) in [
        ("custom", "https://api.eurouter.ai/api/v1"),
        ("eurouter", ""),
        ("openai-api", ""),
        ("custom", "https://api.openai.com/v1"),
        ("openai", "https://api.openai.com/v1"),
        ("anthropic", ""),
        ("custom", "https://api.anthropic.com/v1"),
        ("anthropic", "https://api.anthropic.com"),
        ("xai", ""),
        ("grok", ""),
        ("custom", "https://api.x.ai/v1"),
        ("xai", "https://api.x.ai/v1"),
    ] {
        assert!(!kept_in(provider, url, key.path()), "{provider} {url}: kept");
    }
}

/// Alex 09/12: a personal account's sign-in trains by default (ChatGPT/Codex, Claude, Gemini's « solstice »), Gemini's
/// free tier trains outside the EEA/CH/UK (free and paid can't be told apart), Mistral's default is unclear: all kept.
#[test]
fn sign_ins_gemini_and_mistral_are_kept_from_googles_data() {
    for provider in [
        "openai-codex", "codex", "chatgpt", "claude", "claude-oauth", "claude-code", "solstice", "solstice-oauth",
        "gemini", "google", "google-ai-studio", "mistral", "xai-oauth",
    ] {
        assert!(kept(provider, ""), "{provider}: not kept");
    }
    for url in [
        "https://chatgpt.com/backend-api/codex",
        "https://generativelanguage.googleapis.com/v1beta/openai",
        "https://api.mistral.ai/v1",
    ] {
        assert!(kept("custom", url), "{url}: not kept");
    }
    // Hermes' `anthropic` signs in with a Claude account unless the profile holds an API key (and no OAuth token)
    assert!(kept("anthropic", ""), "no API key: Claude's sign-in");
    assert!(kept_in("anthropic", "", env_folder("CLAUDE_CODE_OAUTH_TOKEN=x\nANTHROPIC_API_KEY=y\n").path()));
    assert!(kept_in("anthropic", "", env_folder("ANTHROPIC_TOKEN=sk-ant-oat01-x\nANTHROPIC_API_KEY=y\n").path()));
    // any ANTHROPIC_TOKEN: Hermes then seeds its OAuth grants into the pool beside the key
    assert!(kept_in("anthropic", "", env_folder("ANTHROPIC_TOKEN=sk-ant-api-x\nANTHROPIC_API_KEY=y\n").path()));
    assert!(kept_in("anthropic", "", env_folder("ANTHROPIC_API_KEY=sk-ant-oat01-x\n").path()), "an OAuth token as the key");
}

/// A provider kept by name keeps its credentials at an allowed address: xAI's and Claude's sign-ins at their APIs' hosts,
/// any other named provider; `custom` at Anthropic's address only with an API key.
#[test]
fn an_allowed_address_beside_a_kept_provider_is_kept() {
    let key = env_folder("ANTHROPIC_API_KEY=sk-ant-api-test\n");
    for (provider, url) in [
        ("xai-oauth", "https://api.x.ai/v1"),
        ("grok-oauth", "https://api.x.ai/v1"),
        ("claude", "https://api.anthropic.com"),
        ("claude-code", "https://api.anthropic.com"),
        ("openai-codex", "https://api.openai.com/v1"),
        ("gemini", "https://api.openai.com/v1"),
        ("deepseek", "https://api.openai.com/v1"),
        ("openrouter", "https://api.x.ai/v1"),
        ("anthropic", "http://api.anthropic.com.evil.com/v1"),
        ("openai-api", "https://api.openai.com.evil.com/v1"),
        ("xai", "https://x.ai.example.com/v1"),
        ("custom", "https://api.openai.com@evil.com/v1"),
        ("custom", "https://openai.example.com/v1"),
        ("custom", "https://evil-local.example.com/v1"),
        ("custom", "https://example.local.evil.com/v1"),
        ("custom", "http://[2001:db8::1]:8080/v1"),
        ("custom", "http://[::ffff:8.8.8.8]:8080/v1"),
        ("custom", "http://100.63.255.255:8080/v1"),
        ("custom", "http://100.128.0.1:8080/v1"),
    ] {
        assert!(kept_in(provider, url, key.path()), "{provider} {url}: not kept");
    }
    assert!(kept("custom", "https://api.anthropic.com/v1"), "Anthropic's address without an API key");
    assert!(!kept("", "https://api.openai.com/v1"), "no provider named, OpenAI's address");
    assert!(!kept("custom", "http://[fd12:3456::1]:8080/v1"), "IPv6 unique local");
}

/// Hermes' credential pool: an Anthropic OAuth row in the profile's `auth.json`, or in the install's that a profile
/// borrows, may be used beside the API key.
#[test]
fn an_anthropic_oauth_row_in_the_pool_is_a_sign_in() {
    let root = tempfile::tempdir().unwrap();
    let profile = root.path().join("profiles").join("a");
    std::fs::create_dir_all(&profile).unwrap();
    std::fs::write(profile.join(".env"), "ANTHROPIC_API_KEY=sk-ant-api-test\n").unwrap();
    let api_rows = r#"{"credential_pool": {"anthropic": [{"auth_type": "api_key", "source": "env:ANTHROPIC_API_KEY"}]}}"#;
    let oauth_rows = r#"{"credential_pool": {"anthropic": [{"auth_type": "oauth", "source": "manual:x"}]}}"#;
    assert!(!kept_in("anthropic", "", &profile), "an API key alone");
    std::fs::write(profile.join("auth.json"), api_rows).unwrap();
    assert!(!kept_in("anthropic", "", &profile), "API key rows");
    std::fs::write(root.path().join("auth.json"), oauth_rows).unwrap();
    assert!(kept_in("anthropic", "", &profile), "the install's OAuth row");
    std::fs::remove_file(root.path().join("auth.json")).unwrap();
    std::fs::write(profile.join("auth.json"), oauth_rows).unwrap();
    assert!(kept_in("anthropic", "", &profile), "the profile's OAuth row");
    std::fs::write(profile.join("auth.json"), "not json").unwrap();
    assert!(kept_in("anthropic", "", &profile), "an auth.json it can't read");
}

/// The person's own machine or network: loopback, private ranges, link-local, Tailscale, *.local, *.ts.net (the
/// owner's own DeepSeek on his network included).
#[test]
fn the_person_s_own_machine_and_network_get_googles_data() {
    for url in [
        "http://127.0.0.1:8080/v1",
        "http://localhost:11434/v1",
        "http://[::1]:8080/v1",
        "http://[fe80::1]:8080/v1",
        "http://10.0.0.5:8000/v1",
        "http://172.16.4.2:8000/v1",
        "http://172.31.255.1:8000/v1",
        "http://192.168.1.123:8888/v1",
        "http://169.254.10.10:8000/v1",
        "http://100.64.0.1:8888/v1",
        "http://100.91.112.69:8888/v1",
        "http://100.127.255.254:8888/v1",
        "http://gx10-0430.local:8888/v1",
        "http://spark.tail1234.ts.net:8888/v1",
    ] {
        assert!(!kept("custom", url), "{url}: kept");
    }
    for provider in ["ollama", "lmstudio", "lm-studio", "llamacpp", "vllm"] {
        assert!(!kept(provider, ""), "{provider}: kept");
    }
    assert!(!kept("lmstudio", "http://127.0.0.1:1234/v1"), "LM Studio at its default address");
    // a provider of the list through a proxy at home
    assert!(!kept("anthropic", "http://127.0.0.1:4000/v1"));
    assert!(!kept("openrouter", "http://127.0.0.1:4000/v1"), "openrouter's name with a proxy at home");
}

/// Everything else: DeepSeek's API, OpenRouter, any other router, a public custom server, anything unknown.
#[test]
fn everything_else_is_kept_from_googles_data() {
    for (provider, url, id) in [
        ("deepseek", "", "deepseek"),
        ("custom", "https://api.deepseek.com/v1", "deepseek"),
        ("openrouter", "", "openrouter"),
        ("custom", "https://openrouter.ai/api/v1", "openrouter"),
        // `custom` without its address: Hermes goes to OpenRouter
        ("custom", "", "openrouter"),
    ] {
        assert_eq!(kept_id(provider, url).as_deref(), Some(id), "{provider} {url}");
    }
    for (provider, url) in [
        // a public address nobody here can identify
        ("custom", "https://llm.example.org/v1"),
        ("custom", "http://100.200.1.1:8888/v1"),
        ("custom", "http://172.32.0.1:8000/v1"),
        ("custom", "https://proxy.example.com/api.openai.com/v1"),
        ("custom", "https://api.openai.com.example.net/v1"),
        // Vertex, Bedrock, Azure: not the official APIs of the list
        ("custom", "https://europe-west4-aiplatform.googleapis.com/v1"),
        ("vertex", ""),
        ("bedrock", ""),
        ("azure-foundry", ""),
        // other routers, aggregators and providers
        ("nous", ""),
        ("copilot", ""),
        ("groq", ""),
        ("together", ""),
        ("fireworks", ""),
        ("huggingface", ""),
        ("ai-gateway", ""),
        ("kilocode", ""),
        ("opencode-zen", ""),
        ("novita", ""),
        ("deepinfra", ""),
        ("zai", ""),
        ("kimi-coding", ""),
        ("minimax", ""),
        ("qwen-oauth", ""),
        ("xai-oauth", ""),
        ("ollama-cloud", ""),
        // Hermes' `openai` without OpenAI's address is its old name for OpenRouter, not OpenAI's API
        ("openai", ""),
        // anything unknown
        ("auto", ""),
        ("somethingnew", ""),
        ("", ""),
        // a provider of the list sent to a public address nobody here knows
        ("anthropic", "https://claude-proxy.example.com/v1"),
        // a provider kept by name whatever address is beside it
        ("deepseek", "http://192.168.1.5:8000/v1"),
    ] {
        assert!(kept(provider, url), "{provider} {url}: not kept");
    }
    let cloud = Endpoint { provider: "ollama".into(), base_url: String::new(), model: "deepseek-v3.1:671b-cloud".into() };
    assert!(endpoint_trainer(&cloud, Path::new("/nonexistent")).is_some(), "Ollama's cloud runs at Ollama's");
}

/// `custom` without its address follows where Hermes goes: the profile's CUSTOM_BASE_URL, then OPENROUTER_BASE_URL.
#[test]
fn a_custom_server_without_its_address_follows_the_profile() {
    let dir = tempfile::tempdir().unwrap();
    let e = Endpoint { provider: "custom".into(), base_url: String::new(), model: "m".into() };
    assert!(endpoint_trainer(&e, dir.path()).is_some(), "OpenRouter");
    std::fs::write(dir.path().join(".env"), "CUSTOM_BASE_URL=http://192.168.1.20:11434/v1\n").unwrap();
    assert!(endpoint_trainer(&e, dir.path()).is_none(), "the person's own");
    std::fs::write(dir.path().join(".env"), "OPENROUTER_BASE_URL=https://api.eurouter.ai/api/v1\n").unwrap();
    assert!(endpoint_trainer(&e, dir.path()).is_none(), "EUrouter");
    std::fs::write(dir.path().join(".env"), "CUSTOM_BASE_URL=https://llm.example.org/v1\n").unwrap();
    assert!(endpoint_trainer(&e, dir.path()).is_some(), "a public server");
}

/// Every model the prompt may go to counts, one is enough: fallbacks, the tasks' helpers, delegation, the cheap model.
#[test]
fn fallbacks_and_helpers_count() {
    let dir = tempfile::tempdir().unwrap();
    let eurouter = "model:\n  provider: custom\n  base_url: https://api.eurouter.ai/api/v1\n  default: glm-5.3\n";
    assert!(profile_trainer(&yaml(eurouter), dir.path()).is_none(), "an offer place's agent");
    // the helpers on the main model (Hermes' defaults, an offer place's) change nothing
    let defaults = format!("{eurouter}auxiliary:\n  vision:\n    provider: auto\n    model: ''\n  compression:\n    provider: main\ndelegation:\n  provider: ''\n  model: ''\n");
    assert!(profile_trainer(&yaml(&defaults), dir.path()).is_none());
    for extra in [
        "fallback_providers:\n  - provider: groq\n    model: x\n",
        "fallback_model:\n  provider: deepseek\n  model: deepseek-chat\n",
        "auxiliary:\n  compression:\n    provider: custom\n    base_url: https://llm.example.org/v1\n",
        "delegation:\n  provider: nous\n  model: hermes-5\n",
        "smart_model_routing:\n  enabled: true\n  cheap_model:\n    provider: openrouter\n    model: x\n",
    ] {
        assert!(profile_trainer(&yaml(&format!("{eurouter}{extra}")), dir.path()).is_some(), "{extra}");
    }
    // helpers of the list leave it allowed
    let fine = format!("{eurouter}fallback_model:\n  provider: openai-api\n  model: gpt\nauxiliary:\n  vision:\n    provider: xai\n    model: g\n");
    assert!(profile_trainer(&yaml(&fine), dir.path()).is_none());
}

#[test]
fn googles_tools_by_their_keys() {
    assert!(super::is_google_key("google_calendar"));
    assert!(super::is_google_key("drive:google_drive:abc"));
    assert!(!super::is_google_key("drive:dropbox:abc") && !super::is_google_key("calendar"));
    assert!(!super::is_google_key("mail:0123") && !super::is_google_key("contacts"));
}

/// The person's lines in every language of the apps (Alex 09/12: very short, plain words).
#[test]
fn the_lines_in_every_language() {
    let two = vec!["Vie".to_string(), "Wellness".to_string()];
    let one = vec!["Vie".to_string()];
    for (lang, many, single, locked) in [
        ("fr", "Ces agents resteront isolés, même si tu déconnectes Google : Vie, Wellness.",
         "Cet agent restera isolé, même si tu déconnectes Google : Vie.",
         "Son modèle peut garder ce qu’il reçoit, et Google a été connecté ici : il reste isolé."),
        ("en", "These agents will stay isolated, even if you disconnect Google: Vie, Wellness.",
         "This agent will stay isolated, even if you disconnect Google: Vie.",
         "Its model may keep what it receives, and Google was connected here: it stays isolated."),
        ("de", "Diese Agenten bleiben isoliert, auch wenn du Google trennst: Vie, Wellness.",
         "Dieser Agent bleibt isoliert, auch wenn du Google trennst: Vie.",
         "Sein Modell kann behalten, was es erhält, und Google war hier verbunden: Er bleibt isoliert."),
        ("es", "Estos agentes seguirán aislados, aunque desconectes Google: Vie, Wellness.",
         "Este agente seguirá aislado, aunque desconectes Google: Vie.",
         "Su modelo puede guardar lo que recibe y Google se conectó aquí: sigue aislado."),
        ("nl", "Deze agents blijven geïsoleerd, ook als je Google loskoppelt: Vie, Wellness.",
         "Deze agent blijft geïsoleerd, ook als je Google loskoppelt: Vie.",
         "Zijn model kan bewaren wat het ontvangt en Google was hier verbonden: hij blijft geïsoleerd."),
    ] {
        assert_eq!(super::stays_isolated_text(lang, &two), many, "{lang}");
        assert_eq!(super::stays_isolated_text(lang, &one), single, "{lang}");
        assert_eq!(super::locked_text(lang), locked, "{lang}");
    }
}
