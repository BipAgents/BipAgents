//! Provider routing at EUrouter (2026-10-26): every model call names the providers to try first, so the provider's
//! prompt cache works. Unpinned, EUrouter picks one of seven EU providers per call: the agent's instructions and tools
//! (≈ 17k tokens) were never read from a cache and calls cost ≈ $0.20/M input. Pinned (Entrim), the next calls with the
//! same prefix read ≈ 99 % of it from the cache at 17.5 % of the input price. A person must stay with ONE provider:
//! the cache is the provider's, so every call served elsewhere pays its prefix in full (up to 2.5× the price).
//!
//! The order, GLM-5.3 Flash per provider (2026-10-31, `allow_fallbacks: false`, two calls on a 9.7k-token prefix,
//! reasoning « low »; uncached input, then the cached part of the second call):
//! - Entrim: $0.10/M, cache 9 664/9 702 billed ≈ 17.5 % of that ($0.0175/M), the best;
//! - GreenPT: ≈ €0.11/M, cache 9 472 at ≈ 20 % (€0.022/M), the second;
//! - Inceptron: $0.15/M, cache 8 960 at ≈ 47 % ($0.07/M), the third;
//! - left out: Lyceum ($0.20/M, partial cache), Tensorix ($0.20/M, no cache), Berget (€0.25/M, reports a cache but
//!   bills it in full), and Melious, which refuses GLM with a reasoning field (HTTP 400 « does not support
//!   reasoning ») when the bridge always sends one (agents_admin::keeps_thinking_on): it was second until then, so
//!   when Entrim failed the calls spread over any provider, with no cache.
//!
//! `allow_fallbacks`: when the three named are all down, EUrouter still picks another one (availability wins).
//!
//! The order is the bridge's setting `[model] provider_order` (default [`DEFAULT_ORDER`]; `[]` turns pinning off).
//! It reaches:
//! - Hermes, through each agent profile's `providers:` entry for the router's address (Hermes 517b5e10f merges a
//!   custom endpoint's `extra_body` into every request to it, the auxiliary ones included: no patch needed). Hermes
//!   uses the FIRST entry whose address matches, so the thinking entry (agents_admin.rs, `THINKING_PROVIDER`) carries
//!   the routing too and the routing entry is then left out. Written at each start for every agent (`agent_tools::
//!   register`, which also routes an agent just cloned), at a claim, and when the person changes the model or the
//!   thinking level. The hub's own config.yaml (agents are cloned from it) only at a claim or a new AI key;
//! - the bridge's own calls (Carnet, rooms' router, records, mail scan, WhatsApp import): [`add_to_body`].
//!
//! Privacy (2026-11-10, Alex): every call to EUrouter also asks for no training on it and zero retention
//! ([`privacy`]: `data_collection: "deny"`, `max_retention_days: 0`, EUrouter docs « Routing › Data controls »), even
//! with pinning off: the `provider` object is then that alone. Benched 2026-11-10 (GLM-5.3 Flash on Entrim, DeepSeek
//! V4.1 Flash on GreenPT, 12 calls each, before/after): every call answered, same provider, same cache (99.8 % / ≈ 95-98
//! %), same latency and cost; Entrim, GreenPT and Inceptron all serve with it and `allow_fallbacks: false`.

use serde_json::{json, Value};

use crate::agents_admin::pyyaml::Yaml;

/// Entrim, then GreenPT, then Inceptron: the three that cache GLM best (measured 2026-10-31, see the module's doc).
pub const DEFAULT_ORDER: [&str; 3] = ["entrim", "greenpt", "inceptron"];

/// The `providers:` entry holding the routing when the thinking entry doesn't.
pub const ROUTE_PROVIDER: &str = "bipagents-route";

/// Whether calls to `base_url` are routed: EUrouter only (another router or server ignores or refuses the field).
pub fn pins(base_url: &str) -> bool {
    url::Url::parse(base_url.trim())
        .ok()
        .and_then(|u| u.host_str().map(str::to_lowercase))
        .is_some_and(|host| host.split('.').any(|part| part == "eurouter"))
}

/// Models with an order of their own, by a part of their name, the first that matches.
/// - DeepSeek 1214, the offer's browsing model (24/12: 8 of its 10 hosts tried): Inceptron (FI, $0.12 in / 0.003 cached /
///   0.50 out per million), then Tensorix (FI, IE, $0.33 / 0.066 / 1.32). They train on nothing and keep no prompt;
///   Entrim, Lyceum and Scaleway may keep some, GreenPT costs three times Inceptron. The router lists the model at
///   Verda's price (€0.067 / 0.003 / 0.27): a task's limit counts about 1.5 times less than Inceptron bills.
/// - The other DeepSeeks: GreenPT, which caches them (Verda and Inceptron don't serve the undated V4.1 Flash).
/// - Mistral 5: Mistral alone today; named, so a second host at the router never splits its cache.
pub const MODEL_ORDERS: [(&str, &[&str]); 3] = [("deepseek-v4.1-flash-1214", &["inceptron", "tensorix"]),
    ("deepseek", &["greenpt"]), ("mistral-5", &["mistral"])];

/// The providers to try for `model`: its own order ([`MODEL_ORDERS`], by a part of its name), else the place's
/// (`[]`, pinning off, stays off).
pub fn order_for(order: &[String], model: &str) -> Vec<String> {
    let model = model.to_lowercase();
    match MODEL_ORDERS.iter().find(|(part, _)| model.contains(part)) {
        Some((_, own)) if !order.is_empty() => own.iter().map(|p| p.to_string()).collect(),
        _ => order.to_vec(),
    }
}

/// The place's order for `agent`'s own calls. On the offer (its guichet's list read), an agent with « Santé » on never
/// goes through Entrim, whose cache may stay seven days on disk (Alex, 24/12): `!entrim`, that [`routing`] writes as
/// the router's `ignore`, its fallbacks included. GreenPT is then first: about a third more an exchange, calculated.
pub fn order_of(config: &crate::config::Config, agent: &str) -> Vec<String> {
    let mut order = config.model_provider_order.clone();
    if (config.jobs.catalogue.is_some() || crate::handover::on_offer()) && crate::health::enabled(config, agent) {
        order.retain(|p| p != "entrim");
        order.push("!entrim".into());
    }
    order
}

/// What every call to EUrouter asks, pinned or not: no training on it, zero retention (EUrouter then routes only to
/// the providers whose terms say so; a request can't loosen it, an account rule can only make it stricter).
pub fn privacy() -> Value {
    json!({"data_collection": "deny", "max_retention_days": 0})
}

/// The request's `provider` object for `model` at `base_url`, or None (not EUrouter): the order to try when one is
/// set, and always the privacy settings ([`privacy`]).
pub fn routing(order: &[String], base_url: &str, model: &str) -> Option<Value> {
    if !pins(base_url) {
        return None;
    }
    let (never, order): (Vec<String>, Vec<String>) = order.iter().cloned().partition(|p| p.starts_with('!'));
    let order = order_for(&order, model);
    let mut provider = if order.is_empty() { json!({}) } else { json!({"order": order, "allow_fallbacks": true}) };
    if !never.is_empty() {
        provider["ignore"] = never.iter().map(|p| &p[1..]).collect();
    }
    if let (Some(map), Value::Object(extra)) = (provider.as_object_mut(), privacy()) {
        map.extend(extra);
    }
    Some(provider)
}

/// `body["provider"]` set for a call to `base_url` (left alone when it isn't routed), and GLM's thinking floor
/// ([`add_thinking_floor`]).
pub fn add_to_body(order: &[String], base_url: &str, body: &mut Value) {
    add_thinking_floor(base_url, body);
    let model = body.get("model").and_then(Value::as_str).unwrap_or("").to_string();
    if let (Some(route), Some(map)) = (routing(order, base_url, &model), body.as_object_mut()) {
        map.insert("provider".into(), route);
    }
}

/// Mistral's own API (a person's key at home): a flat `reasoning_effort`, and no router's field.
pub(crate) fn mistral_api(base: &str) -> bool {
    url::Url::parse(base.trim()).ok().and_then(|u| u.host_str().map(str::to_lowercase))
        .is_some_and(|host| host == "mistral.ai" || host.ends_with(".mistral.ai"))
}

/// Routers take an effort, whereas local chat templates use their own switches.
pub(crate) fn routes_effort(base: &str) -> bool {
    pins(base) || mistral_api(base) || url::Url::parse(base).is_ok_and(|url| url.host_str() == Some("openrouter.ai"))
}

/// For short prompts that otherwise routinely exhaust the cap, ask for "none" where available.
pub fn no_thinking(base: &str, body: &mut Value) {
    if mistral_short(base, body) {
        return;
    }
    if !routes_effort(base) {
        body["chat_template_kwargs"] = json!({"enable_thinking": false, "thinking": false});
    } else {
        let model = body["model"].as_str().unwrap_or("");
        let floor = crate::agents_admin::keeps_thinking_on(model, base) || crate::agent_runtime::llm::is_glm_model(model);
        body["reasoning_effort"] = if floor { json!(crate::agents_admin::GLM_THINKING) } else { json!("none") };
    }
}

/// Room for Mistral 5's thinking before a short call's answer, over the tokens the call allows: it can't be switched
/// off, and at 400 tokens one waiting sentence in three came back empty, all of them spent thinking (« length »).
const THINKING_ROOM: i64 = 1200;

/// The tokens a short call to `model` may write over its own allowance: [`THINKING_ROOM`], or none.
pub(crate) fn thinking_room(base: &str, model: &str) -> i64 {
    use crate::agent_runtime::llm::{is_mistral5, mistral_effort};
    let thinks = is_mistral5(model) && routes_effort(base)
        || mistral_api(base) && mistral_effort(model, None).is_some_and(|effort| effort != "none");
    if thinks { THINKING_ROOM } else { 0 }
}

/// A Mistral model's lowest level for a short call, with its room to think. False: not one of theirs.
fn mistral_short(base: &str, body: &mut Value) -> bool {
    use crate::agent_runtime::llm::{is_mistral5, mistral_effort};
    let model = body["model"].as_str().unwrap_or("").to_owned();
    if !mistral_api(base) && !(is_mistral5(&model) && routes_effort(base)) {
        return false;
    }
    if let Some(effort) = mistral_effort(&model, None) {
        body["reasoning_effort"] = json!(effort);
        // a model that thinks chooses its own
        body.as_object_mut().map(|map| map.remove("temperature"));
        if let Some(most) = body["max_tokens"].as_i64() {
            body["max_tokens"] = json!(most + thinking_room(base, &model));
        }
    }
    true
}

/// Keep bounded calls from spending the whole allowance on default reasoning. At home, none at all: a server told nothing
/// thinks at its own level (« high » on Alex's Sparks, 29/12), to be sent with [`post_short`].
/// Don't add a router-specific parameter to an arbitrary OpenAI-compatible server.
pub(crate) fn short_effort(base: &str, body: &mut Value) {
    if mistral_short(base, body) {
    } else if routes_effort(base) {
        body["reasoning_effort"] = json!("low");
    } else if crate::outside_model::own_address(base) {
        no_thinking(base, body);
    }
}

/// A short call sent; once more without the template's switches to a server that refuses them.
pub(crate) async fn post_short(request: reqwest::RequestBuilder, body: &Value) -> reqwest::Result<reqwest::Response> {
    let again = request.try_clone();
    let response = request.json(body).send().await?;
    let refused = matches!(response.status().as_u16(), 400 | 422) && body.get("chat_template_kwargs").is_some();
    let Some(again) = again.filter(|_| refused) else { return Ok(response) };
    let mut body = body.clone();
    body.as_object_mut().map(|map| map.remove("chat_template_kwargs"));
    again.json(&body).send().await
}

/// Drop only the template's thinking switches, including ones from an older profile.
pub(crate) fn remove_thinking_switches(body: &mut serde_json::Map<String, Value>) {
    if let Some(kwargs) = body.get_mut("chat_template_kwargs").and_then(Value::as_object_mut) {
        kwargs.remove("enable_thinking");
        kwargs.remove("thinking");
        if kwargs.is_empty() {
            body.remove("chat_template_kwargs");
        }
    }
}

/// A missing reasoning history, invalid parameter or content refusal must never trigger this retry.
pub(crate) fn mandatory_reasoning(status: u16, error: &str) -> bool {
    if status != 400 {
        return false;
    }
    let envelope = serde_json::from_str::<Value>(error).ok();
    let text = match &envelope {
        Some(json) => json.pointer("/error/message").or_else(|| json.get("message")).or_else(|| json.get("error"))
            .unwrap_or(json).as_str().unwrap_or_default(),
        None => error,
    };
    let text = text.to_ascii_lowercase();
    text.contains("reasoning is mandatory")
        || text.contains("reasoning cannot be disabled")
        || text.contains("reasoning is required and cannot be disabled")
}

/// Change only an explicit opt-out. Keep the route, privacy controls, tools and other profile options.
pub(crate) fn enable_low(body: &mut Value) -> bool {
    let Some(map) = body.as_object_mut() else { return false };
    let flat = map.get("reasoning_effort").is_some_and(|effort| effort == "none");
    let nested = map.get("reasoning").is_some_and(|r| r["enabled"] == false || r["effort"] == "none");
    if !flat && !nested {
        return false;
    }
    if flat {
        map.insert("reasoning_effort".into(), json!("low"));
    }
    if let Some(reasoning) = map.get_mut("reasoning").and_then(Value::as_object_mut).filter(|_| nested) {
        reasoning.remove("enabled");
        reasoning.insert("effort".into(), json!("low"));
    }
    remove_thinking_switches(map);
    true
}

/// Non-streaming short calls that ask for "none". Retry only the explicit refusal, once.
pub(crate) async fn send_short(
    request: reqwest::RequestBuilder,
    body: &Value,
) -> reqwest::Result<(u16, Value)> {
    async fn send(request: reqwest::RequestBuilder, body: &Value) -> reqwest::Result<(u16, bytes::Bytes)> {
        let response = request.json(body).send().await?;
        Ok((response.status().as_u16(), response.bytes().await?))
    }
    let retry = request.try_clone();
    let (mut status, mut raw) = send(request, body).await?;
    if let Some(request) = retry.filter(|_| status == 400 && mandatory_reasoning(status, &String::from_utf8_lossy(&raw))) {
        let mut retry_body = body.clone();
        if enable_low(&mut retry_body) {
            (status, raw) = send(request, &retry_body).await?;
        }
    }
    let mut data = serde_json::from_slice(&raw).unwrap_or(Value::Null);
    plain_answer(&mut data);
    Ok((status, data))
}

/// An answer given as a list of chunks (Mistral's own API) read as the others' plain string.
pub(crate) fn plain_answer(data: &mut Value) {
    if let Some(message) = data.pointer_mut("/choices/0/message") {
        crate::agent_runtime::llm::plain_content(message);
    }
}

pub(crate) fn cut_before_answer(data: &Value) -> bool {
    let choice = &data["choices"][0];
    choice["finish_reason"] == "length"
        && choice["message"]["content"].as_str().is_none_or(|s| s.trim().is_empty())
}

/// GLM through EUrouter needs a floor even when the caller supplied no level.
pub fn add_thinking_floor(base_url: &str, body: &mut Value) {
    let model = body.get("model").and_then(Value::as_str).unwrap_or("");
    if !crate::agents_admin::keeps_thinking_on(model, base_url) {
        return;
    }
    if let Some(map) = body.as_object_mut() {
        map.entry("reasoning_effort").or_insert_with(|| json!(crate::agents_admin::GLM_THINKING));
    }
}

/// A Hermes config with the routing for its model's address (`model.provider: custom`), or None when nothing changes.
/// GLM through EUrouter also gets its thinking floor there (agents_admin::with_thinking_floor): every path that
/// writes a profile's model passes here. `chosen`: the level the person chose for that profile
/// (agents_admin::chosen_thinking), None when they never did.
pub fn with_routing(data: &Yaml, order: &[String], chosen: Option<&str>) -> Option<Yaml> {
    let floored = crate::agents_admin::with_thinking_floor(data, chosen);
    let data = floored.as_ref().unwrap_or(data);
    let routed = with_routing_only(data, order);
    routed.or(floored)
}

fn with_routing_only(data: &Yaml, order: &[String]) -> Option<Yaml> {
    let model = data.get("model").filter(|m| m.is_map());
    let custom = model.and_then(|m| m.get("provider")).and_then(Yaml::as_str) == Some("custom");
    let base = model.and_then(|m| m.get("base_url")).and_then(Yaml::as_str).unwrap_or("").to_string();
    let name = model.and_then(|m| m.get("default")).and_then(Yaml::as_str).unwrap_or("");
    let route = if custom { routing(order, &base, name) } else { None };
    let mut out = data.clone();
    let mut providers = out.get("providers").filter(|p| p.is_map()).cloned().unwrap_or_else(Yaml::map);
    let thinking = providers.get(crate::agents_admin::THINKING_PROVIDER).is_some_and(Yaml::is_map);
    if thinking {
        if let Some(entry) = providers.get_mut(crate::agents_admin::THINKING_PROVIDER) {
            let extra = entry.entry_map("extra_body");
            match (&route, extra) {
                (Some(route), Some(extra)) if extra.is_map() => extra.insert("provider", crate::agents_admin::pyyaml::from_json(route)),
                (None, Some(extra)) => {
                    extra.remove("provider");
                }
                _ => {}
            }
        }
    }
    match &route {
        Some(route) if !thinking => {
            let mut extra = Yaml::map();
            extra.insert("provider", crate::agents_admin::pyyaml::from_json(route));
            let mut entry = Yaml::map();
            entry.insert("api", Yaml::str(&base));
            entry.insert("extra_body", extra);
            providers.insert(ROUTE_PROVIDER, entry);
        }
        _ => {
            providers.remove(ROUTE_PROVIDER);
        }
    }
    if providers.truthy() {
        out.insert("providers", providers);
    } else {
        out.remove("providers");
    }
    (out != *data).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents_admin::pyyaml;

    fn order() -> Vec<String> {
        DEFAULT_ORDER.iter().map(|s| s.to_string()).collect()
    }

    const EU: &str = "model:\n  provider: custom\n  default: glm-5.3-flash\n  base_url: https://api.eurouter.ai/api/v1\n";

    #[test]
    fn short_calls_keep_router_fields_out_of_local_templates() {
        for base in ["https://openrouter.ai/api/v1", "https://api.eurouter.ai/api/v1"] {
            for (model, expected) in [("glm-5.3-flash", "low"), ("deepseek-v4.1-flash", "none"), ("new", "none")] {
                let mut body = json!({"model":model});
                no_thinking(base, &mut body);
                assert_eq!(body["reasoning_effort"], expected);
                assert!(body.get("chat_template_kwargs").is_none());
            }
        }
        let mut local = json!({"model":"local"});
        short_effort("http://localhost/v1", &mut local);
        assert!(local.get("reasoning_effort").is_none() && local["chat_template_kwargs"]["enable_thinking"] == false);
        let mut cloud = json!({"model":"gpt"});
        short_effort("https://api.openai.com/v1", &mut cloud);
        assert_eq!(cloud, json!({"model":"gpt"}));
        assert!(!mandatory_reasoning(400, r#"{"error":{"message":"invalid tools","input":"reasoning is mandatory"}}"#));
    }

    #[tokio::test]
    async fn a_server_that_refuses_the_template_switches_still_answers() {
        use axum::{http::StatusCode, routing::post, Json, Router};
        let app = Router::new()
            .route("/strict", post(|Json(body): Json<Value>| async move {
                if body.get("chat_template_kwargs").is_some() { StatusCode::BAD_REQUEST } else { StatusCode::OK }
            }))
            .route("/broken", post(|| async { StatusCode::BAD_REQUEST }));
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", socket.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
        let mut body = json!({"model":"local"});
        short_effort(&url, &mut body);
        let http = reqwest::Client::new();
        for (path, status) in [("strict", 200), ("broken", 400)] {
            assert_eq!(post_short(http.post(format!("{url}/{path}")), &body).await.unwrap().status(), status, "{path}");
        }
    }

    #[test]
    fn empty_length_is_distinct_from_an_intentionally_empty_pass() {
        for (reason, content, cut) in [("length", "  ", true), ("stop", "", false), ("length", "partial", false)] {
            let data = json!({"choices":[{"finish_reason":reason,"message":{"content":content}}]});
            assert_eq!(cut_before_answer(&data), cut);
        }
        assert!(cut_before_answer(&json!({"choices":[{"finish_reason":"length"}]})));
    }

    #[test]
    fn only_eurouter_is_routed() {
        assert!(pins("https://api.eurouter.ai/api/v1"));
        assert!(pins("https://api.eurouter.example/v1"));
        assert!(!pins("https://openrouter.ai/api/v1"));
        assert!(!pins("http://gpu:8888/v1"));
        assert!(!pins("not a url"));
        // pinning off: the privacy settings alone
        assert_eq!(routing(&[], "https://api.eurouter.ai/api/v1", "m"), Some(privacy()));
        let mut body = json!({"model": "m"});
        add_to_body(&order(), "https://api.eurouter.ai/api/v1", &mut body);
        assert_eq!(
            body["provider"],
            json!({"order": ["entrim", "greenpt", "inceptron"], "allow_fallbacks": true,
                   "data_collection": "deny", "max_retention_days": 0})
        );
        let mut other = json!({"model": "m"});
        add_to_body(&order(), "http://gpu:8888/v1", &mut other);
        assert!(other.get("provider").is_none());
    }

    /// Each model on the provider that caches it: GLM keeps the place's order, DeepSeek its own (cache audit #4).
    #[test]
    fn deepseek_has_its_own_order_and_glm_keeps_the_places() {
        let eu = "https://api.eurouter.ai/api/v1";
        assert_eq!(routing(&order(), eu, "glm-5.3-flash").unwrap()["order"], json!(["entrim", "greenpt", "inceptron"]));
        let deepseek =
            json!({"order": ["greenpt"], "allow_fallbacks": true, "data_collection": "deny", "max_retention_days": 0});
        assert_eq!(routing(&order(), eu, "deepseek/deepseek-v4-flash").unwrap(), deepseek);
        assert_eq!(routing(&order(), eu, "DeepSeek-V4").unwrap(), deepseek);
        assert_eq!(routing(&[], eu, "deepseek-v4"), Some(privacy())); // pinning off stays off, privacy stays on
        let profile = pyyaml::load(&EU.replace("glm-5.3-flash", "deepseek-v4-flash")).unwrap();
        let routed = pyyaml::dump(&with_routing(&profile, &order(), None).unwrap());
        assert!(routed.contains("- greenpt\n") && !routed.contains("entrim"), "{routed}");
    }

    /// The cases the installer's copy of this rule is tested on too (installer/bipinstall/routing.py writes the hub's
    /// routing and routes its model check; installer/tests/test_routing.py): the place's order, the privacy settings,
    /// a model's order, pinned or not. A change here is a change there.
    #[test]
    fn the_shared_cases_hold() {
        let golden: Value = serde_json::from_str(include_str!("../tests/golden/model_orders.json")).unwrap();
        let place: Vec<String> = serde_json::from_value(golden["place_order"].clone()).unwrap();
        assert_eq!(place, order());
        assert_eq!(golden["privacy"], privacy());
        let eu = "https://api.eurouter.ai/api/v1";
        let cases = golden["cases"].as_array().unwrap();
        assert!(cases.len() >= 5);
        for case in cases {
            let model = case["model"].as_str().unwrap();
            assert_eq!(json!(order_for(&place, model)), case["order"], "{model}");
            let mut want = json!({"order": case["order"], "allow_fallbacks": true});
            want.as_object_mut().unwrap().extend(privacy().as_object().unwrap().clone());
            assert_eq!(routing(&place, eu, model), Some(want), "{model}");
        }
        for model in golden["pinning_off"].as_array().unwrap() {
            assert_eq!(routing(&[], eu, model.as_str().unwrap()), Some(privacy()));
        }
    }

    /// GLM through EUrouter thinks at « low » (agents_admin::keeps_thinking_on).
    const LOW: &str = "agent:\n  reasoning_effort: low\n";
    /// Pinning off: the router's entry with the privacy settings alone.
    const PRIV: &str = "providers:\n  bipagents-route:\n    api: https://api.eurouter.ai/api/v1\n    extra_body:\n      provider:\n        data_collection: deny\n        max_retention_days: 0\n";

    /// No training, zero retention: on every call to EUrouter, pinned or not, its thinking entry included; never
    /// elsewhere.
    #[test]
    fn every_call_to_eurouter_asks_for_no_training_and_zero_retention() {
        let eu = "https://api.eurouter.ai/api/v1";
        for order in [order(), vec![]] {
            for model in ["glm-5.3-flash", "deepseek/deepseek-v4.1-flash", "anything"] {
                let p = routing(&order, eu, model).unwrap();
                assert_eq!((p["data_collection"].as_str(), p["max_retention_days"].as_i64()), (Some("deny"), Some(0)));
                let mut body = json!({"model": model});
                add_to_body(&order, eu, &mut body);
                assert_eq!(body["provider"]["data_collection"], "deny", "{model}");
            }
            assert_eq!(routing(&order, "http://gpu:8888/v1", "glm-5.3"), None);
        }
        let text = format!(
            "{EU}providers:\n  bipagents-thinking:\n    api: https://api.eurouter.ai/api/v1\n    extra_body:\n      chat_template_kwargs:\n        enable_thinking: false\n"
        );
        let routed = with_routing(&pyyaml::load(&text).unwrap(), &[], None).unwrap();
        let provider = routed.get("providers").and_then(|p| p.get("bipagents-thinking")).and_then(|e| e.get("extra_body")).and_then(|e| e.get("provider")).unwrap();
        assert_eq!(provider.get("max_retention_days"), Some(&Yaml::Int(0)));
        assert_eq!(provider.get("data_collection").and_then(Yaml::as_str), Some("deny"));
    }

    #[test]
    fn a_profile_gets_one_entry_for_the_router_and_keeps_it() {
        let data = pyyaml::load(EU).unwrap();
        let routed = with_routing(&data, &order(), None).unwrap();
        assert_eq!(
            pyyaml::dump(&routed),
            format!(
                "{EU}{LOW}providers:\n  bipagents-route:\n    api: https://api.eurouter.ai/api/v1\n    extra_body:\n      provider:\n        order:\n        - entrim\n        - greenpt\n        - inceptron\n        allow_fallbacks: true\n        data_collection: deny\n        max_retention_days: 0\n"
            )
        );
        assert_eq!(with_routing(&routed, &order(), None), None); // nothing more to do
        // a profile routed with the old order (entrim, melious, before 2026-10-31) gets the new one at the next start
        let old = pyyaml::dump(&routed).replace("- greenpt\n        - inceptron\n", "- melious\n");
        let again = with_routing(&pyyaml::load(&old).unwrap(), &order(), None).unwrap();
        assert_eq!(pyyaml::dump(&again), pyyaml::dump(&routed));
        // pinning turned off: the entry keeps the privacy settings only; GLM's floor stays
        assert_eq!(pyyaml::dump(&with_routing(&routed, &[], None).unwrap()), format!("{EU}{LOW}{PRIV}"));
    }

    #[test]
    fn glm_through_the_router_never_goes_below_low() {
        // nothing chosen, or « none » (GLM answers nothing to it there): « low »; pinning off changes nothing to that
        // (the router's entry then holds the privacy settings alone: PRIV)
        for effort in ["", "agent:\n  reasoning_effort: none\n", "agent:\n  reasoning_effort: false\n"] {
            let data = pyyaml::load(&format!("{EU}{effort}")).unwrap();
            assert_eq!(pyyaml::dump(&with_routing(&data, &[], None).unwrap()), format!("{EU}{LOW}{PRIV}"), "{effort}");
        }
        // Hermes' template « medium » is no choice (real-day bench 2026-10-28): « low » too, unless the person chose it
        let medium = pyyaml::load(&format!("{EU}agent:\n  reasoning_effort: medium\n{PRIV}")).unwrap();
        assert_eq!(pyyaml::dump(&with_routing(&medium, &[], None).unwrap()), format!("{EU}{LOW}{PRIV}"));
        assert_eq!(with_routing(&medium, &[], Some("medium")), None);
        // a chosen level a rewrite lost comes back; « none » chosen is written « low »
        let low = pyyaml::load(&format!("{EU}{LOW}{PRIV}")).unwrap();
        let back = with_routing(&low, &[], Some("high")).unwrap();
        assert_eq!(pyyaml::dump(&back), format!("{EU}agent:\n  reasoning_effort: high\n{PRIV}"));
        assert_eq!(with_routing(&low, &[], Some("none")), None);
        assert_eq!(pyyaml::dump(&with_routing(&medium, &[], Some("none")).unwrap()), format!("{EU}{LOW}{PRIV}"));
        // a level above that only a person writes, another model or another server: untouched
        for text in [
            format!("{EU}agent:\n  reasoning_effort: high\n{PRIV}"),
            format!("{}{PRIV}", EU.replace("glm-5.3-flash", "deepseek/deepseek-v4.1-flash")),
            EU.replace("https://api.eurouter.ai/api/v1", "http://sparks:8000/v1"),
            format!("{}agent:\n  reasoning_effort: none\n", EU.replace("https://api.eurouter.ai/api/v1", "http://sparks:8000/v1")),
        ] {
            assert_eq!(with_routing(&pyyaml::load(&text).unwrap(), &[], None), None, "{text}");
        }
    }

    #[test]
    fn the_bridges_own_calls_to_glm_ask_for_low() {
        let mut body = json!({"model": "glm-5.3-flash", "max_tokens": 20});
        add_to_body(&order(), "https://api.eurouter.ai/api/v1", &mut body);
        assert_eq!(body["reasoning_effort"], "low");
        assert_eq!(body["provider"]["allow_fallbacks"], true); // all three down: EUrouter still answers
        let mut set = json!({"model": "GLM-5.3", "reasoning_effort": "high"});
        add_thinking_floor("https://api.eurouter.ai/api/v1", &mut set);
        assert_eq!(set["reasoning_effort"], "high");
        for (model, base) in [
            ("deepseek/deepseek-v4.1-flash", "https://api.eurouter.ai/api/v1"),
            ("glm-5.3", "http://sparks:8000/v1"),
            ("z-ai/glm-5.3", "https://openrouter.ai/api/v1"),
        ] {
            let mut other = json!({"model": model});
            add_to_body(&order(), base, &mut other);
            assert!(other.get("reasoning_effort").is_none(), "{model} {base}");
        }
    }

    #[test]
    fn the_thinking_entry_carries_the_routing() {
        let text = format!(
            "{EU}providers:\n  bipagents-route:\n    api: https://api.eurouter.ai/api/v1\n  bipagents-thinking:\n    api: https://api.eurouter.ai/api/v1\n    extra_body:\n      chat_template_kwargs:\n        enable_thinking: false\n"
        );
        let routed = with_routing(&pyyaml::load(&text).unwrap(), &order(), None).unwrap();
        let providers = routed.get("providers").unwrap();
        assert!(providers.get(ROUTE_PROVIDER).is_none());
        let extra = providers.get("bipagents-thinking").and_then(|e| e.get("extra_body")).unwrap();
        assert!(extra.get("chat_template_kwargs").is_some());
        assert_eq!(extra.get("provider").and_then(|p| p.get("allow_fallbacks")), Some(&Yaml::Bool(true)));
    }

    #[test]
    fn other_models_are_left_alone() {
        for text in [
            "model:\n  provider: custom\n  base_url: http://gpu:8888/v1\n",
            "model:\n  provider: openrouter\n  default: x\n",
            "agent:\n  max_turns: 60\n",
        ] {
            assert_eq!(with_routing(&pyyaml::load(text).unwrap(), &order(), None), None, "{text}");
        }
    }
}
