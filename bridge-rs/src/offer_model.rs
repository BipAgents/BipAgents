//! The model of the offer's agents, as the guichet says it now (2026-12-22): the `offer_model` block of its catalogue
//! (task_cost.rs), with that model's prices, whether it reads photos, and its browsing model. One snapshot, so nothing
//! changes by half; a turn keeps the one it started with. The guichet switches a place to another model, or back, by
//! changing this block: nothing is written in the agents' profiles, an older bridge finds them as they were.
//!
//! Left on their profile's model: an agent with a model of its own (chosen in the app, or another than the ones the
//! offer gave, [`OFFERED`]), one with its own space, isolated, shared with the family or a project's, set up by hand,
//! on Hermes, and every agent at home (no catalogue there).

use std::path::Path;

use serde_json::Value;

use crate::agents_admin::pyyaml::{self, Yaml};
use crate::config::{AgentConfig, Config};
use crate::task_cost::{catalogue_prices, Prices};
use crate::Dict;

/// The models the offer wrote in the profiles at a claim: an agent on one of them follows the offer's.
const OFFERED: [&str; 2] = ["glm-5.3-flash", "mistral-5-nano"];

pub(crate) struct Offer<'a> {
    pub id: &'a str,
    pub vision: bool,
    pub prices: Prices,
    pub navigation: Option<(&'a str, Prices)>,
}

/// The catalogue's block, whole or not at all.
pub(crate) fn read(list: &Value) -> Option<Offer<'_>> {
    fn model(item: &Value) -> Option<(&str, Prices)> {
        let id = item.get("id")?.as_str()?;
        let sound = !id.is_empty() && id.chars().count() <= 200 && !id.chars().any(char::is_whitespace);
        Some((id, sound.then(|| catalogue_prices(item))??))
    }
    let block = list.get("offer_model")?;
    let (id, prices) = model(block)?;
    let navigation = match block.get("navigation_model") {
        None | Some(Value::Null) => None,
        Some(item) => Some(model(item)?),
    };
    Some(Offer { id, vision: block.get("vision")?.as_bool()?, prices, navigation })
}

pub(crate) fn current(config: &Config) -> Option<Offer<'_>> {
    read(&config.jobs.catalogue.as_ref()?.1)
}

/// `agent`'s Hermes config in `folder` with the offer's model in it, or as it is on disk.
pub(crate) fn config_of(config: &Config, agent: &AgentConfig, folder: &Path) -> anyhow::Result<Yaml> {
    let data = crate::agents_admin::load_or_empty(&folder.join("config.yaml"))?;
    Ok(followed(config, agent, folder, &data).unwrap_or(data))
}

/// [`config_of`] as `shares::profile_config` gives it.
pub(crate) fn profile_config(config: &Config, agent: &AgentConfig, folder: &Path) -> Dict {
    match config_of(config, agent, folder).map(|d| pyyaml::to_json(&d)) {
        Ok(Value::Object(map)) => map,
        _ => Dict::new(),
    }
}

/// `data` with the offer's model, None when it stays as it is.
fn followed(config: &Config, agent: &AgentConfig, folder: &Path, data: &Yaml) -> Option<Yaml> {
    let offer = current(config)?;
    let own_home = [&agent.space, &agent.host_home].into_iter().flatten().any(|path| !path.is_empty());
    if agent.isolated || own_home || !crate::agent_runtime::is_enabled(Some(config), &agent.name) {
        return None;
    }
    // what the profile leaves out is the hub's, as the turn reads it (profile.rs `load_profile`)
    let hub = Path::new(&crate::agents_admin::install_home(config)).join("config.yaml");
    let hub = crate::agents_admin::load_or_empty(&hub).unwrap_or_else(|_| Yaml::map());
    let mut model = data.get("model").filter(|m| m.is_map()).cloned().unwrap_or_else(Yaml::map);
    if let Some(shared) = hub.get("model").filter(|m| m.is_map()) {
        for key in ["provider", "default", "base_url", "key_env", "api_key", "supports_vision"] {
            if let Some(value) = shared.get(key).filter(|_| model.get(key).is_none()) {
                model.insert(key, value.clone());
            }
        }
        let address = |m: &Yaml| m.get("base_url").and_then(Yaml::as_str).map(str::to_string);
        if address(shared).is_some_and(|url| Some(url) != address(&model)) {
            return None;
        }
    }
    let text = |key: &str| model.get(key).and_then(Yaml::as_str).unwrap_or("");
    let bare = text("default").rsplit('/').next().unwrap_or("").to_lowercase();
    if text("provider") != "custom"
        || !crate::model_route::pins(text("base_url"))
        || !OFFERED.contains(&bare.as_str())
        || (text("default") == offer.id && model.get("supports_vision").is_some_and(Yaml::truthy) == offer.vision)
        || crate::model_choice::chosen_in(folder).is_some()
        || crate::family_agent::is_family(config, &agent.name)
        || crate::project_agent::is_project(config, &agent.name)
    {
        return None;
    }
    model.insert("default", Yaml::str(offer.id));
    model.insert("supports_vision", Yaml::Bool(offer.vision));
    let mut out = data.clone();
    out.insert("model", model);
    // the providers' order and the thinking floor are the model's too
    let chosen = crate::agents_admin::chosen_thinking(folder);
    Some(crate::model_route::with_routing(&out, &config.model_provider_order, chosen.as_deref()).unwrap_or(out))
}

/// Where the last catalogue is kept: a bridge started while the guichet is away follows the model it had.
fn kept(config: &Config) -> std::path::PathBuf {
    Path::new(&config.data_dir()).join("offer-catalogue.json")
}

pub(crate) fn keep(config: &Config) {
    let Some((_, list)) = &config.jobs.catalogue else { return };
    let text = serde_json::json!({"region": config.jobs.region, "list": list}).to_string();
    let path = kept(config);
    if std::fs::read_to_string(&path).is_ok_and(|old| old == text) {
        return;
    }
    if let Err(error) = crate::profile_files::write_atomic(&path, text.as_bytes()) {
        tracing::warn!(%error, "the guichet's catalogue not kept");
    }
}

/// The catalogue kept by [`keep`], to be read again at once.
pub(crate) fn restore(config: &mut Config) {
    let Ok(text) = std::fs::read_to_string(kept(config)) else { return };
    let Ok(mut data) = serde_json::from_str::<Value>(&text) else { return };
    if config.jobs.catalogue.is_none() && data["region"] == config.jobs.region.as_str() && data["list"].is_object() {
        config.jobs.catalogue = Some((0.0, data["list"].take()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_runtime::profile::load_profile;
    use serde_json::json;

    const GLM: &str = "model:\n  provider: custom\n  default: glm-5.3-flash\n  base_url: https://eurouter.test/v1\n  \
        key_env: CUSTOM_MODEL_API_KEY\n  supports_vision: true\nagent:\n  reasoning_effort: low\n";

    fn block(id: &str, navigation: bool) -> Value {
        let mut block = json!({"id": id, "vision": true, "input_eur_per_mtok": 0.1, "output_eur_per_mtok": 0.3});
        if navigation {
            block["navigation_model"] = json!({"id": "mistral-5-flash", "input_eur_per_mtok": 0.2, "output_eur_per_mtok": 0.6});
        }
        json!({"offer_model": block})
    }

    /// A place of the offer on `list`, its hub and its agent « bip » on `yaml`.
    fn place(dir: &tempfile::TempDir, yaml: &str, list: Value) -> (Config, AgentConfig) {
        let mut config = Config::with_key("k");
        config.hermes.home = dir.path().to_string_lossy().into_owned();
        config.hermes.rust_agent = true;
        config.outbox.db_path = dir.path().join("bridge.db").to_string_lossy().into_owned();
        config.jobs.catalogue = Some((1.0, list));
        std::fs::create_dir_all(dir.path().join("profiles/bip")).unwrap();
        std::fs::write(dir.path().join("config.yaml"), GLM).unwrap();
        std::fs::write(dir.path().join(".env"), "CUSTOM_MODEL_API_KEY=key\n").unwrap();
        std::fs::write(dir.path().join("profiles/bip/config.yaml"), yaml).unwrap();
        (config, AgentConfig { name: "bip".into(), ..Default::default() })
    }

    /// The model of its turns, of the bridge's small calls and of the apps' screens: the same one.
    fn model(config: &Config, agent: &AgentConfig) -> String {
        let turn = load_profile(config, agent).model;
        assert_eq!(crate::health::model_of(config, agent).as_ref(), Some(&turn.model));
        if let Ok(small) = crate::mail_scan::model_of(config, agent) {
            assert_eq!((&small["model"], &small["key"]), (&turn.model, &turn.api_key));
        }
        if let Some(shown) = crate::agents_admin::read_model(config, agent) {
            assert_eq!(shown, json!({"name": turn.model, "vision": turn.supports_vision}));
        }
        turn.model
    }

    #[test]
    fn what_has_a_model_of_its_own_stays_on_it() {
        let dir = tempfile::tempdir().unwrap();
        let (config, bip) = place(&dir, GLM, block("mistral-5-nano", true));
        let folder = dir.path().join("profiles/bip");
        assert_eq!(model(&config, &bip), "mistral-5-nano");
        assert_eq!(load_profile(&config, &bip).navigation_model.as_deref(), Some("mistral-5-flash"));
        let stays = |config: &Config, agent: &AgentConfig, why: &str| {
            let turn = load_profile(config, agent);
            assert_eq!((turn.model.model.as_str(), turn.navigation_model), ("glm-5.3-flash", None), "{why}");
        };
        let path = dir.path().to_string_lossy().into_owned();
        stays(&config, &AgentConfig { isolated: true, ..bip.clone() }, "isolated");
        stays(&config, &AgentConfig { space: Some(path), ..bip.clone() }, "its own space");
        let home = folder.to_string_lossy().into_owned();
        stays(&config, &AgentConfig { host_home: Some(home), ..bip.clone() }, "set up by hand");
        let mut other = config.clone();
        other.jobs.catalogue = None;
        stays(&other, &bip, "at home");
        if std::env::var("BIPAGENTS_RUST_AGENT").is_err() {
            other = config.clone();
            other.hermes.rust_agent = false;
            stays(&other, &bip, "on Hermes");
        }
        let choice = folder.join(crate::model_choice::CHOICE_FILE);
        std::fs::write(&choice, r#"{"provider":"custom","model":"mine"}"#).unwrap();
        stays(&config, &bip, "chosen in the app");
        std::fs::remove_file(choice).unwrap();
        for (file, text) in [
            ("family-agent.json", json!({"agents": ["bip"]})),
            ("project-agents.json", json!({"projects": {"bip": {"title": "Shop"}}})),
        ] {
            std::fs::write(dir.path().join(file), text.to_string()).unwrap();
            stays(&config, &bip, file);
            std::fs::remove_file(dir.path().join(file)).unwrap();
        }
        for (yaml, name) in [
            (GLM.replace("glm-5.3-flash", "deepseek/deepseek-v4.1-flash"), "deepseek/deepseek-v4.1-flash"),
            (GLM.replace("https://eurouter.test/v1", "http://127.0.0.1:8080/v1"), "glm-5.3-flash"),
            (GLM.replace("https://eurouter.test/v1", "https://other.eurouter.test/v1"), "glm-5.3-flash"),
            (GLM.replace("provider: custom", "provider: openrouter"), "glm-5.3-flash"),
        ] {
            std::fs::write(folder.join("config.yaml"), &yaml).unwrap();
            assert_eq!(model(&config, &bip), name, "{yaml}");
            assert_eq!(load_profile(&config, &bip).navigation_model, None, "{yaml}");
        }
    }

    #[test]
    fn the_same_model_changes_nothing_of_a_turn() {
        for name in ["glm-5.3-flash", "deepseek-v4.1-flash"] {
            let dir = tempfile::tempdir().unwrap();
            let yaml = GLM.replace("glm-5.3-flash", name);
            let (mut config, bip) = place(&dir, &yaml, block("glm-5.3-flash", false));
            let told = load_profile(&config, &bip);
            config.jobs.catalogue = None;
            let before = load_profile(&config, &bip);
            assert_eq!(format!("{:?}", told.model), format!("{:?}", before.model));
            assert_eq!(told.navigation_model, None);
        }
    }

    #[test]
    fn health_goes_to_neither_model_unless_both_run_in_the_union() {
        let dir = tempfile::tempdir().unwrap();
        let (mut config, bip) = place(&dir, GLM, block("mistral-5-nano", true));
        let mut refused = |open: Value| {
            config.jobs.catalogue.as_mut().unwrap().1["health_models"] = open;
            assert_eq!(crate::health::eu_refusal_on(false, &config, &bip), None, "at home");
            crate::health::eu_refusal_on(true, &config, &bip).unwrap_or_default()
        };
        for none in [Value::Null, json!([]), json!("mistral-5-nano"), json!(["glm-5.3-flash"])] {
            assert!(refused(none).contains("(mistral-5-nano)"), "the model it follows, not its profile's");
        }
        assert!(refused(json!(["mistral-5-nano"])).contains("(mistral-5-flash)"));
        assert_eq!(refused(json!(["Mistral-5-Nano", "mistral-5-flash"])), "");
        assert!(refused(json!([])).contains("(mistral-5-nano)"), "closed again");
        config.jobs.catalogue = None;
        assert!(crate::health::eu_refusal_on(true, &config, &bip).is_some(), "the guichet never read");
    }

    /// « Santé » on, on the offer: no turn through Entrim, its fallbacks included; off or at home, the request of before.
    #[test]
    fn an_agent_with_health_never_goes_through_entrim() {
        let dir = tempfile::tempdir().unwrap();
        let order = Config::with_key("k").model_provider_order;
        let routed = crate::model_route::with_routing(&pyyaml::load(GLM).unwrap(), &order, None).unwrap();
        let (mut config, bip) = place(&dir, &pyyaml::dump(&routed), block("glm-5.3-flash", true));
        let health = |config: &Config, on: bool| crate::health::set_enabled(config, "bip", on).unwrap();
        let sent = |config: &Config| load_profile(config, &bip).model.extra_body["provider"].to_string();
        let before = sent(&config);
        assert!(before.contains(r#"["entrim","greenpt","inceptron"]"#) && !before.contains("ignore"), "{before}");
        health(&config, true);
        let without: Value = serde_json::from_str(&sent(&config)).unwrap();
        assert_eq!(without, json!({"order": ["greenpt", "inceptron"], "allow_fallbacks": true, "ignore": ["entrim"],
            "data_collection": "deny", "max_retention_days": 0}));
        assert_eq!(crate::model_route::order_of(&config, "other"), order, "another agent of the place");
        let list = config.jobs.catalogue.take();
        assert_eq!(sent(&config), before, "at home");
        config.jobs.catalogue = list;
        health(&config, false);
        assert_eq!(sent(&config), before, "off again");
    }

    #[test]
    fn the_thinking_levels_follow_the_model() {
        use crate::agents_admin::{auto_thinking, task_turn_options};
        let dir = tempfile::tempdir().unwrap();
        let (mut config, bip) = place(&dir, GLM, block("glm-5.3-flash", false));
        assert!(auto_thinking(&config, &bip).unwrap().glm && task_turn_options(&config, &bip).is_some());
        config.jobs.catalogue = Some((1.0, block("mistral-5-nano", false)));
        assert!(!auto_thinking(&config, &bip).unwrap().glm);
    }
}
