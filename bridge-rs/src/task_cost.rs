//! What a background task costs, in euros, counted as the AI credit counts it (Alex, 2026-11-04): a task stopped at
//! « 5 % of the month » while his credit had lost under 3 %. Until then a task's budget was tokens, every token of
//! the prompt counted at the full input price at the `[notebook]` prices (0.50 / 1.50 € per million, « on the high
//! side »), while the router bills the prompt's cache reads at a fraction (GLM-5.3 Flash: 0.10 € fresh, 0.02 € from
//! the cache, 0.35 € out) and the guichet tracks AI usage from the router's readings (see
//! credit_pool.rs). A task's work reads its whole conversation again at each step, nearly all of it from the cache:
//! counted in full it was about two and a half times what the credit lost.
//!
//! Now the task's euros are its calls' real tokens (Hermes patch 0020: fresh input, cache reads, output) at the
//! router's prices for the agent's model, the list the guichet serves the apps (`GET /v1/models?region=`, the same
//! numbers its credit is metered against): fresh input × input price + cache reads × cached price + output × output
//! price. Its budget is in euros (`budget_eur`), its spend too (`eur`); the hub stops its run before a model call
//! that would pass what is left (runs.rs `limit_cost`).
//!
//! The prices: on a place of the offer, the guichet's list (read every ten minutes, the agent's model or the region's
//! default); elsewhere, or the guichet away, `[jobs] price_in / price_cached / price_out` when set, else the
//! `[notebook]` prices.
//!
//! A home install (its own model, the apps show tokens there): a cache read counts `HOME_CACHE_WEIGHT` (10 %) of a
//! fresh input token unless `[jobs] price_cached` says otherwise (Alex, 2026-11-12: his task asked « Continuer » again
//! and again, each step's whole conversation, read again from the cache, counted in full). Why 10 %: a local server
//! (llama.cpp's prompt cache, vLLM's / SGLang's prefix caching, Ollama keeping the context) skips the prefill of a
//! prefix it holds, the costly part of reading a prompt; what is left is reading the KV cache back, a small fraction;
//! the providers a home install may use instead bill a cache read 10 % (Anthropic, DeepSeek, OpenAI's recent models)
//! to 25 % of fresh input. A place of the offer whose guichet is away keeps the cache at the input price (on the
//! high side, as before: there it is the person's credit).

use std::sync::LazyLock;
use std::time::Duration;

use serde_json::{json, Value};

use crate::config::{AgentConfig, Config, SharedConfig};
use crate::runs::RunUsage;
use crate::Dict;

/// How long the guichet's list is kept: the longest a place stays on a model the guichet took back.
pub const REFRESH_SECONDS: f64 = 600.0;

/// Euros per million tokens: fresh input, input read from the router's cache, output.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Prices {
    pub input: f64,
    pub cached: f64,
    pub output: f64,
}

/// The navigation calls within cumulative usage. Carry the price snapshot with
/// the counters so a catalogue refresh or an event replay cannot reprice them.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct NavigationUsage {
    pub prices: Prices,
    pub input: i64,
    pub cached: i64,
    pub output: i64,
    pub last_input: i64,
}

impl NavigationUsage {
    pub fn new(prices: Prices) -> Self {
        Self { prices, input: 0, cached: 0, output: 0, last_input: 0 }
    }

    pub fn read(usage: &Dict) -> Option<Self> {
        serde_json::from_value(usage.get("navigation_usage")?.clone()).ok()
    }
}

impl Prices {
    /// What `input` tokens (cache reads included, as Hermes counts them), `cached` of them read from the cache, and
    /// `output` tokens cost.
    pub fn cost(&self, input: i64, cached: i64, output: i64) -> f64 {
        let (input, output) = (input.max(0), output.max(0));
        let cached = cached.clamp(0, input);
        ((input - cached) as f64 * self.input + cached as f64 * self.cached + output as f64 * self.output) / 1e6
    }

    /// A run's calls so far.
    pub fn of_usage(&self, usage: &RunUsage) -> f64 {
        self.split_cost(usage.input, usage.cached, usage.output, usage.navigation)
    }

    pub fn split_cost(&self, input: i64, cached: i64, output: i64, navigation: Option<NavigationUsage>) -> f64 {
        let Some(nav) = navigation else { return self.cost(input, cached, output) };
        self.cost(input - nav.input, cached - nav.cached, output - nav.output)
            + nav.prices.cost(nav.input, nav.cached, nav.output)
    }

    /// What the run's next call costs at least: it reads what the last one read (from the cache in the same share),
    /// its answer left out.
    pub fn next_call(&self, usage: &RunUsage) -> f64 {
        if let Some(nav) = usage.navigation.filter(|nav| nav.input > 0) {
            // A title or a delegated call on the place model must not shrink this forecast.
            let cached = (nav.last_input as f64 * nav.cached as f64 / nav.input as f64).round() as i64;
            return nav.prices.cost(nav.last_input, cached, 0);
        }
        let share = if usage.input > 0 { (usage.cached as f64 / usage.input as f64).clamp(0.0, 1.0) } else { 0.0 };
        let last = usage.last_input.max(0) as f64;
        (last * (1.0 - share) * self.input + last * share * self.cached) / 1e6
    }

    /// A task's tokens (`{"input", "output", "cached"}`).
    pub fn of_tokens(&self, tokens: Option<&Value>) -> f64 {
        let n = |k: &str| tokens.and_then(|t| t.get(k)).and_then(|v| crate::py::py_int(v).ok()).unwrap_or(0);
        self.cost(n("input"), n("cached"), n("output"))
    }

    /// Tokens of an agent's work for `euros` when none come from the cache (95 % read, 5 % written): what a home
    /// install's screens and its agent are told in tokens.
    pub fn tokens_for(&self, euros: f64) -> i64 {
        let per = (0.95 * self.input + 0.05 * self.output) / 1e6;
        if per <= 0.0 {
            return 0;
        }
        (euros.max(0.0) / per) as i64
    }

    pub fn to_value(self) -> Value {
        json!({"input": self.input, "cached": self.cached, "output": self.output})
    }

    /// The prices a task keeps (`job["prices"]`).
    pub fn of_job(job: &Dict) -> Option<Prices> {
        let p = job.get("prices")?.as_object()?;
        let n = |k: &str| p.get(k).and_then(Value::as_f64).filter(|v| v.is_finite() && *v >= 0.0);
        Some(Prices { input: n("input")?, cached: n("cached")?, output: n("output")? })
    }
}

/// Our European router's prices for the models a place is set up with (EUrouter's list, the one the guichet serves
/// the apps; DeepSeek has no cache price there: its input's), by the model's id without its maker. For a home install's
/// small calls of the bridge (offer_ideas.rs' passes), which has no guichet list: counted at `[notebook]`'s 0.50 / 1.50
/// a pass was counted 5 times what the key paid (bench 1.1: 0.00009 € measured for GLM-5.3 Flash, 0.0004–0.0006 €
/// counted), and the 0.10 € cap stopped them after about 200 passes instead of 1 100.
pub const ROUTER_PRICES: [(&str, Prices); 4] = [
    ("glm-5.3-flash", Prices { input: 0.10, cached: 0.02, output: 0.35 }),
    ("deepseek-v4.1-flash", Prices { input: 0.25, cached: 0.25, output: 0.90 }),
    ("mistral-5-nano", Prices { input: 0.1155, cached: 0.01375, output: 0.33 }),
    ("mistral-5-flash", Prices { input: 0.231, cached: 0.0275, output: 0.66 }),
];

/// `ROUTER_PRICES` for `model` (`deepseek/deepseek-v4.1-flash`, `GLM-5.3-Flash`), None for one not listed.
pub fn router_prices(model: &str) -> Option<Prices> {
    let id = model.trim().rsplit('/').next().unwrap_or("").to_ascii_lowercase();
    ROUTER_PRICES.iter().find(|(known, _)| *known == id).map(|(_, p)| *p)
}

/// What a cache read counts on a home install, as a share of a fresh input token (the module's doc).
pub const HOME_CACHE_WEIGHT: f64 = 0.10;

/// The install's own prices (the module's doc), on a place of the offer or not.
pub fn configured(config: &Config) -> Prices {
    configured_on(config, crate::handover::on_offer())
}

/// `configured`: `[jobs] price_*` when set, else the `[notebook]` ones; cache reads at `[jobs] price_cached` when set,
/// else at `HOME_CACHE_WEIGHT` of the input price at home, at the input price on the offer.
pub fn configured_on(config: &Config, offer: bool) -> Prices {
    let weight = if offer { 1.0 } else { HOME_CACHE_WEIGHT };
    let j = &config.jobs;
    if j.price_in > 0.0 || j.price_out > 0.0 {
        let cached = if j.price_cached > 0.0 { j.price_cached } else { j.price_in * weight };
        return Prices { input: j.price_in, cached, output: j.price_out };
    }
    let n = &config.notebook;
    Prices { input: n.price_in.max(0.0), cached: n.price_in.max(0.0) * weight, output: n.price_out.max(0.0) }
}

/// One model's prices in the guichet's list (`input_eur_per_mtok`, `cached_eur_per_mtok`, `output_eur_per_mtok`);
/// `model` absent or unlisted: the list's default.
pub fn from_catalogue(list: &Value, model: Option<&str>) -> Option<Prices> {
    let models = list.get("models")?.as_array()?;
    let find = |id: &str| models.iter().find(|m| m.get("id").and_then(Value::as_str) == Some(id));
    // the offer's model may not be one of the choices the apps show
    if let Some(offer) = crate::offer_model::read(list).filter(|o| Some(o.id) == model) {
        return Some(offer.prices);
    }
    let item = model
        .and_then(|m| find(m).or_else(|| find(m.rsplit('/').next().unwrap_or(m))))
        .or_else(|| list.get("default").and_then(Value::as_str).and_then(find))?;
    catalogue_prices(item)
}

pub(crate) fn catalogue_prices(item: &Value) -> Option<Prices> {
    let n = |k: &str| item.get(k).and_then(Value::as_f64).filter(|v| v.is_finite() && *v >= 0.0);
    let input = n("input_eur_per_mtok")?;
    Some(Prices { input, cached: n("cached_eur_per_mtok").unwrap_or(input), output: n("output_eur_per_mtok")? })
}

static HTTP: LazyLock<reqwest::Client> =
    LazyLock::new(|| reqwest::Client::builder().timeout(Duration::from_secs(5)).build().unwrap_or_default());

/// The guichet's address, and this place's token there: the model it is given is its own (offer_model.rs).
fn guichet(config: &Config) -> (String, Option<String>) {
    let url = crate::templates::guichet_url(config);
    let token = crate::agent_email::place_token(&crate::place_backup::home())
        .and_then(|(base, token)| (base == url.trim_end_matches('/')).then_some(token));
    (url, token)
}

async fn read_catalogue((url, token): &(String, Option<String>), region: &str) -> Option<Value> {
    let mut request = HTTP.get(format!("{url}/v1/models")).query(&[("region", region)]);
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    let resp = request.send().await.ok()?;
    let list = resp.error_for_status().ok()?.json::<Value>().await.ok()?;
    list.get("models")?.as_array()?;
    list.get("default")?.as_str()?;
    Some(list)
}

/// Whether a new one was read.
async fn refresh(shared: &SharedConfig, from: &(String, Option<String>), now: f64) -> bool {
    let config = shared.get();
    // one read « later » than now: the clock was ahead then, it is read again
    let fresh = |at: f64| (0.0..REFRESH_SECONDS).contains(&(now - at));
    if config.jobs.catalogue.as_ref().is_some_and(|(at, _)| fresh(*at)) {
        return false;
    }
    let Some(mut list) = read_catalogue(from, &config.jobs.region).await else {
        tracing::info!("the guichet's catalogue unread: keeping the last snapshot");
        return false;
    };
    shared.update(|current| {
        if current.jobs.region == config.jobs.region
            && current.jobs.catalogue.as_ref().is_none_or(|(at, _)| !fresh(*at))
        {
            // null: the guichet can't price the offer's model now, the last one stays. No block at all (a guichet of
            // before): each agent's own.
            if list.get("offer_model").is_some() && crate::offer_model::read(&list).is_none() {
                list["offer_model"] = current.jobs.catalogue.as_ref()
                    .and_then(|(_, last)| last.get("offer_model")).cloned().unwrap_or_default();
            }
            current.jobs.catalogue = Some((now, list));
        }
    });
    true
}

async fn refresh_offer(shared: &SharedConfig) {
    if crate::handover::on_offer() && refresh(shared, &guichet(&shared.get()), crate::py::time_time()).await {
        crate::offer_model::keep(&shared.get());
    }
}

/// Refresh existing places too, even if nobody starts a background task.
pub(crate) async fn sync(shared: SharedConfig) {
    loop {
        refresh_offer(&shared).await;
        tokio::time::sleep(Duration::from_secs(60)).await;
    }
}

pub(crate) async fn for_task(shared: &SharedConfig, agent: &AgentConfig) -> Prices {
    refresh_offer(shared).await;
    current_prices(&shared.get(), agent)
}

fn current_prices(config: &Config, agent: &AgentConfig) -> Prices {
    config.jobs.catalogue.as_ref().and_then(|(_, list)| {
        from_catalogue(list, crate::health::model_of(config, agent).as_deref())
    }).unwrap_or_else(|| configured(config))
}

/// The prices of other calls such as offer ideas, using the same regional snapshot.
pub async fn for_agent(config: &Config, agent: &AgentConfig) -> Prices {
    if config.jobs.catalogue.is_none() && crate::handover::on_offer() {
        if let Some(list) = read_catalogue(&guichet(config), &config.jobs.region).await {
            if let Some(prices) = from_catalogue(&list, crate::health::model_of(config, agent).as_deref()) {
                return prices;
            }
        }
    }
    current_prices(config, agent)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GLM: Prices = Prices { input: 0.10, cached: 0.02, output: 0.35 };

    #[tokio::test]
    async fn a_place_follows_the_offers_model_both_ways_and_keeps_the_last_one() {
        use crate::agent_runtime::profile::load_profile;
        use axum::{extract::Request, routing::get, Json, Router};
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("test");
        config.hermes.home = dir.path().to_string_lossy().into_owned();
        config.hermes.rust_agent = true;
        config.outbox.db_path = dir.path().join("bridge.db").to_string_lossy().into_owned();
        config.jobs.region = "eu".into();
        let agent = AgentConfig { name: "default".into(), ..Default::default() };
        let request = crate::cloud_setup::ClaimRequest::from_value(&json!({"model":{"name":"glm-5.3-flash",
            "provider":"custom","base_url":"https://eurouter.test/v1","key":"test-key","vision":true}})).unwrap();
        crate::cloud_setup::write_model_files(dir.path(), &request.model, &[]).unwrap();
        let on_disk = || std::fs::read_to_string(dir.path().join("config.yaml")).unwrap();
        let written = on_disk();
        let shared = SharedConfig::new(config);
        let bare = json!({"default":"glm-5.3-flash","models":[
            {"id":"glm-5.3-flash","input_eur_per_mtok":0.1,"cached_eur_per_mtok":0.02,"output_eur_per_mtok":0.35}]});
        let with = |block: Value| {
            let mut list = bare.clone();
            list["offer_model"] = block;
            list
        };
        let glm = with(json!({"id":"glm-5.3-flash","vision":true,
            "input_eur_per_mtok":0.1,"cached_eur_per_mtok":0.02,"output_eur_per_mtok":0.35}));
        let nano = with(json!({"id":"mistral-5-nano","vision":true,
            "input_eur_per_mtok":0.105,"cached_eur_per_mtok":0.0125,"output_eur_per_mtok":0.3,
            "navigation_model":{"id":"mistral-5-flash","input_eur_per_mtok":0.21,"cached_eur_per_mtok":0.025,"output_eur_per_mtok":0.6}}));
        let replies = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
        let queue = replies.clone();
        let mock = Router::new().route("/v1/models", get(move |request: Request| async move {
            assert_eq!(request.headers()["authorization"], "Bearer the-place");
            assert_eq!(request.uri().query(), Some("region=eu"));
            Json(queue.lock().unwrap().pop().unwrap_or_default()) // {}: not a catalogue
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let from = (format!("http://{}", listener.local_addr().unwrap()), Some("the-place".to_string()));
        let server = tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
        let mut now = 1.0;
        let mut step = async |reply: Option<Value>| {
            replies.lock().unwrap().extend(reply);
            refresh(&shared, &from, now).await;
            now += REFRESH_SECONDS;
            let config = shared.get();
            let turn = load_profile(&config, &agent);
            assert_eq!(turn.model.api_key, "test-key");
            assert_eq!(crate::health::model_of(&config, &agent).as_ref(), Some(&turn.model.model));
            let route = &turn.model.extra_body["provider"];
            assert_eq!((&route["data_collection"], &route["max_retention_days"]), (&json!("deny"), &json!(0)));
            (turn.model.model, turn.model.supports_vision, turn.navigation_model, current_prices(&config, &agent).input)
        };
        let on_glm = ("glm-5.3-flash".to_string(), true, None, 0.1);
        let on_nano = ("mistral-5-nano".to_string(), true, Some("mistral-5-flash".to_string()), 0.105);
        assert_eq!(step(Some(bare.clone())).await, on_glm, "a guichet of before");
        assert_eq!(step(Some(with(Value::Null))).await, on_glm, "never told one");
        assert_eq!(step(Some(glm.clone())).await, on_glm);
        assert_eq!(step(Some(nano.clone())).await, on_nano);
        assert_eq!(step(None).await, on_nano, "not a catalogue");
        assert_eq!(step(Some(with(Value::Null))).await, on_nano, "no price now");
        let mut half = nano.clone();
        half["offer_model"]["navigation_model"] = json!({"id":"mistral-5-flash"});
        assert_eq!(step(Some(half)).await, on_nano, "never half of it");
        // the bridge starts again, the guichet away
        crate::offer_model::keep(&shared.get());
        shared.update(|c| c.jobs.catalogue = None);
        assert_eq!(load_profile(&shared.get(), &agent).model.model, "glm-5.3-flash");
        shared.update(crate::offer_model::restore);
        assert_eq!(step(None).await, on_nano, "the one it had");
        let mut elsewhere = (*shared.get()).clone();
        elsewhere.jobs.catalogue = None;
        elsewhere.jobs.region = "us".into();
        crate::offer_model::restore(&mut elsewhere);
        assert!(elsewhere.jobs.catalogue.is_none(), "another region's");
        // text only, then back
        let mut blind = nano.clone();
        blind["offer_model"]["vision"] = json!(false);
        assert!(!step(Some(blind)).await.1);
        assert_eq!(step(Some(glm.clone())).await, on_glm);
        // a list read while the clock was three days ahead is read again as soon as the clock is right
        shared.update(|c| c.jobs.catalogue.as_mut().unwrap().0 = 1e9);
        assert_eq!(step(Some(nano.clone())).await, on_nano, "the clock set back");
        assert_eq!(step(Some(glm.clone())).await, on_glm);
        assert_eq!(on_disk(), written, "nothing written in the profile");
        // a place claimed on Nano comes back to GLM too, with GLM's thinking floor
        let mut claimed = request.model;
        claimed.name = "mistral-5-nano".into();
        claimed.navigation_model = Some("mistral-5-flash".into());
        crate::cloud_setup::write_model_files(dir.path(), &claimed, &[]).unwrap();
        assert_eq!(step(Some(nano)).await, on_nano);
        assert_eq!(step(Some(glm)).await, on_glm);
        assert_eq!(load_profile(&shared.get(), &agent).model.default_reasoning_effort.as_deref(), Some("low"));
        server.abort();
    }

    #[test]
    fn cache_reads_cost_what_the_router_bills() {
        // Alex's task of 2026-11-04 in its shape: 1.5 M read, 1.35 M of it from the cache, 30 k written
        let real = GLM.cost(1_500_000, 1_350_000, 30_000);
        assert!((real - (0.015 + 0.027 + 0.0105)).abs() < 1e-9, "{real}");
        // what the old count said for the same tokens (everything at 0.50 / 1.50, no cache): fifteen times more
        let old = configured_on(&Config::with_key("k"), true).cost(1_500_000, 1_350_000, 30_000);
        assert!((old - 0.795).abs() < 1e-9, "{old}");
        assert_eq!(GLM.cost(10, 50, -3), 10.0 * 0.02 / 1e6, "cache reads never more than the input, nothing negative");
    }

    #[test]
    fn the_next_call_at_the_last_ones_cache_share() {
        let usage = RunUsage { calls: 3, input: 100_000, output: 2_000, cached: 90_000, last_input: 40_000, navigation: None };
        assert!((GLM.of_usage(&usage) - (0.001 + 0.0018 + 0.0007)).abs() < 1e-9);
        assert!((GLM.next_call(&usage) - (4_000.0 * 0.10 + 36_000.0 * 0.02) / 1e6).abs() < 1e-12);
    }

    #[test]
    fn prices_from_the_guichet_s_list() {
        let list = json!({"default": "glm-5.3-flash", "models": [
            {"id": "glm-5.3-flash", "input_eur_per_mtok": 0.1, "cached_eur_per_mtok": 0.02, "output_eur_per_mtok": 0.35},
            {"id": "deepseek/deepseek-v4.1-flash", "input_eur_per_mtok": 0.25, "output_eur_per_mtok": 0.9},
            {"id": "bare"}]});
        assert_eq!(from_catalogue(&list, Some("glm-5.3-flash")), Some(GLM));
        assert_eq!(from_catalogue(&list, None), Some(GLM), "the default");
        assert_eq!(from_catalogue(&list, Some("unknown")), Some(GLM), "unlisted: the default");
        assert_eq!(
            from_catalogue(&list, Some("deepseek/deepseek-v4.1-flash")),
            Some(Prices { input: 0.25, cached: 0.25, output: 0.9 }),
            "no cache price: the input's"
        );
        assert_eq!(from_catalogue(&list, Some("bare")), None);
        assert_eq!(from_catalogue(&json!({}), None), None);
    }

    #[test]
    fn the_install_s_prices() {
        let mut config = Config::with_key("k");
        // a place of the offer whose guichet is away: as before, cache reads at the input price
        assert_eq!(configured_on(&config, true), Prices { input: 0.50, cached: 0.50, output: 1.50 });
        // a home install: a cache read counts a tenth of a fresh input token
        assert_eq!(configured_on(&config, false), Prices { input: 0.50, cached: 0.05, output: 1.50 });
        config.jobs.price_in = 0.1;
        config.jobs.price_out = 0.35;
        assert_eq!(configured_on(&config, true), Prices { input: 0.1, cached: 0.1, output: 0.35 });
        let home = configured_on(&config, false);
        assert!((home.cached - 0.01).abs() < 1e-12 && home.input == 0.1 && home.output == 0.35, "{home:?}");
        config.jobs.price_cached = 0.02;
        assert_eq!(configured_on(&config, true), GLM);
        assert_eq!(configured_on(&config, false), GLM, "[jobs] price_cached wins at home too");
        assert_eq!(configured_on(&Config::with_key("k"), false).tokens_for(0.20), 363_636);
        let job = json!({"prices": GLM.to_value()});
        assert_eq!(Prices::of_job(job.as_object().unwrap()), Some(GLM));
    }

    #[test]
    fn a_long_task_at_home_counts_its_cache_reads_lightly() {
        // Alex, 2026-11-12, a home install: 40 steps, each reading its 30 k-token conversation again (28.5 k of it from
        // the cache, 1.5 k new), writing 1 k
        let config = Config::with_key("k");
        let (input, cached, output) = (40 * 30_000, 40 * 28_500, 40 * 1_000);
        let before = configured_on(&config, true).cost(input, cached, output);
        let now = configured_on(&config, false).cost(input, cached, output);
        assert!((before - 0.66).abs() < 1e-9, "{before}"); // 3.3 times the small budget (0.20): three « Continuer »
        assert!((now - (0.03 + 0.057 + 0.06)).abs() < 1e-9, "{now}"); // 0.147: within it
    }
}
