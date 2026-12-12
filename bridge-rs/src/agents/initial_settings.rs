//! Manual form only. The profile is private until one config rewrite publishes
//! its appearance and receipt. There is no work for a phone or a restart to replay.
use super::*;

pub(super) struct Settings {
    pub client_id: String,
    category: String,
    color: Option<String>,
}

pub(super) fn request(config: &Config, body: &NewAgent) -> ApiResult<Option<Settings>> {
    let Some(value) = &body.initial_settings else { return Ok(None) };
    if !crate::threads::lab::enabled()
        || !config.host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
        || config.lan.enabled
        || !config.hermes.rust_agent
        || !crate::agent_runtime::is_enabled(Some(config), "")
        || crate::profile_files::hands_off_home(config).is_some()
    {
        return Ok(None);
    }
    let invalid = || HttpError::new(400, "invalid initial settings");
    // No tool switches, rights, credentials or arbitrary profile fields on this wire.
    if !value.as_object().is_some_and(|o| o.keys().all(|k| matches!(k.as_str(), "category" | "color"))) {
        return Err(invalid());
    }
    let look = web::from_value::<crate::voices::AgentAppearance>(value.clone()).map_err(|_| invalid())?;
    if !crate::souls::CATEGORIES.contains(&look.category.as_str())
        || body.custom.as_ref().is_some_and(|c| c.category != look.category)
    {
        return Err(invalid());
    }
    let client_id = body.client_id.clone().ok_or_else(invalid)?;
    Ok(Some(Settings { client_id, category: look.category, color: look.color.map(|c| c.to_ascii_uppercase()) }))
}

fn conflict() -> HttpError {
    HttpError::new(409, "creation no longer available")
}

fn source(config: &Config) -> anyhow::Result<&str> {
    config.source_path.as_deref().ok_or_else(|| anyhow::anyhow!("creation requires a persistent configuration"))
}

/// The index survives deletion. Its matching marker belongs to this agent section
/// alone, so a recreated profile of the same name cannot inherit the receipt.
pub(super) fn previous(config: &Config, id: &str) -> ApiResult<Option<AgentConfig>> {
    let text = std::fs::read_to_string(source(config)?).map_err(anyhow::Error::from)?;
    let doc = text.parse::<toml::Table>().map_err(|_| conflict())?;
    let Some(entry) = doc.get("lab_manual").and_then(|v| v.get(id)) else { return Ok(None) };
    let name = entry.get("agent").and_then(|v| v.as_str()).ok_or_else(conflict)?;
    let marker = doc.get("agents").and_then(|v| v.get(name)).and_then(|v| v.get("lab_form_id"));
    if marker.and_then(|v| v.as_str()) != Some(id) {
        return Err(conflict());
    }
    let agent = config.agents.get(name).ok_or_else(conflict)?;
    if !intact(config, agent) {
        return Err(conflict());
    }
    Ok(Some(agent.clone()))
}

// A restored or replaced profile directory must not inherit an old receipt.
fn intact(config: &Config, agent: &AgentConfig) -> bool {
    let dir = profile_folder(config, agent);
    dir.join("config.yaml").is_file()
        && dir.join("SOUL.md").is_file()
        && profile_key(&dir).as_deref() == Some(agent.hermes_key.as_str())
}

pub(super) fn answer(config: &Config, id: &str, cached: &Value) -> ApiResult<Value> {
    let agent = previous(config, id)?.ok_or_else(conflict)?;
    if cached["id"] != agent.name {
        return Err(conflict());
    }
    let mut answer = created(config, &agent);
    answer["category"] = json!(agent.category);
    answer["color"] = json!(agent.color);
    answer["initial_settings_state"] = json!("applied");
    Ok(answer)
}

fn missing(category: &str, tiles: &[Value]) -> Vec<String> {
    use crate::guide_team::{recommended, ON_AT_CREATION};
    recommended(category)
        .iter()
        .copied()
        // Weather and routines are bridge services, never Hermes toolsets.
        .filter(|t| ON_AT_CREATION.contains(t) && !matches!(*t, "weather" | "notebook" | "cronjob"))
        .filter(|t| tiles.iter().any(|v| v["name"] == *t && v["configured"] == true && v["enabled"] == false))
        .map(str::to_owned)
        .collect()
}

fn apply(config: &Config, agent: &AgentConfig, category: &str) -> anyhow::Result<()> {
    use crate::agent_runtime::profile::load_profile;
    let profile = load_profile(config, agent);
    let mut enable = missing(category, &rust_tiles(config, agent, &profile));
    // Explicit policy wins even if a model supports the tool.
    enable.retain(|name| !profile.disabled_toolsets.contains(name));
    if !enable.is_empty() {
        crate::profile_files::set_toolsets_for(config, &agent.name, &profile_folder(config, agent), &enable, &[])?;
        let tiles = rust_tiles(config, agent, &load_profile(config, agent));
        anyhow::ensure!(
            enable.iter().all(|t| tiles.iter().any(|v| v["name"] == t.as_str() && v["enabled"] == true)),
            "profile did not retain its initial tools"
        );
    }
    if crate::guide_team::recommended(category).contains(&"weather") {
        // Since the common base, publication itself enables weather (weather::enabled).
        anyhow::ensure!(crate::weather::enabled(config, &agent.name), "weather unavailable");
    }
    Ok(())
}

/// Called under agents_admin::LOCK, after checking the persistent receipt.
pub(super) async fn create(
    shared: &SharedConfig,
    body: &NewAgent,
    settings: &Settings,
    run: &Run,
) -> anyhow::Result<AgentConfig> {
    let config = shared.get();
    check_room(&config)?;
    let plan = plan_agent(&config, body)?;
    let id = &plan.profile;
    anyhow::ensure!(crate::agent_runtime::is_enabled(Some(&config), id), "native profile required");
    let _making = Making::hold(std::slice::from_ref(id));
    let mut agent = hub_agent(&config, id, &plan.name, &crate::py::token_urlsafe(32));
    agent.category = Some(settings.category.clone());
    agent.color = settings.color.clone();
    let roleless = body.custom.as_ref().is_some_and(|c| c.role.trim().is_empty());
    if roleless {
        crate::guide::mark_roleless(&config, id)?;
    }
    crate::notebook::news::start(&config, id, crate::py::time_time());
    let result = async {
        prepare_profile(shared, &plan, &agent, run, false).await?;
        ensure_rust_served(&config, &agent, true)?;
        let agent = with_browser(&config, agent, run).await;
        let agent = mount_uploads(shared, &agent, run, false).await?;
        // Only this snapshot sees the new agent until the profile is ready.
        let mut next = Config::clone(&shared.get());
        next.agents.insert(id.clone(), agent.clone());
        crate::agent_tools::register(&next, &agent, run).await?;
        crate::profile_files::reconcile(&next, &agent)?;
        apply(&next, &agent, &settings.category)?;
        anyhow::ensure!(intact(&next, &agent), "incomplete profile");
        if let Some(group) = body.group.as_deref().filter(|g| !g.trim().is_empty()) {
            crate::agent_groups::set_group(&next, id, group)?;
        }
        let mut kept = vec![
            format!("category = {}", q(&settings.category)),
            format!("lab_form_id = {}", q(&settings.client_id)),
        ];
        if let Some(color) = &settings.color {
            kept.push(format!("color = {}", q(color)));
        }
        crate::config::update_source(source(&next)?, |text| {
            let mut out = with_agent(text, &agent, &kept);
            out.push_str(&format!("\n[lab_manual.{}]\nagent = {}\n", q(&settings.client_id), q(id)));
            Ok(out)
        })?;
        shared.put_agent(agent.clone());
        Ok::<_, anyhow::Error>(agent)
    }
    .await;
    if result.is_err() {
        if roleless {
            crate::guide::forget(&config, id);
        }
        crate::notebook::news::forget(&config, id);
        discard_unfinished(&shared.get(), id, run).await;
    }
    let agent = result?;
    let _ = std::fs::remove_file(profile_folder(&config, &agent).join(MAKING_MARK));
    crate::guide::refresh(&shared.get());
    let before = crate::rules_live::offered_now(&config);
    crate::rules_live::agents_changed(&shared.get(), run, &before).await;
    Ok(agent)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_recommended_configured_safe_tiles_and_never_a_weather_toolset() {
        let mut tiles: Vec<Value> = crate::guide_team::TILES.iter()
            .map(|name| json!({"name": name, "configured": true, "enabled": false}))
            .collect();
        tiles.push(json!({"name":"terminal", "configured":true, "enabled":false}));
        assert_eq!(missing("daily", &tiles), ["web", "memory"]);
        assert_eq!(missing("work", &tiles), ["web"]);
        assert_eq!(missing("wellness", &tiles), ["memory"]);
        for v in &mut tiles {
            if v["name"] == "image_gen" { v["configured"] = json!(false) }
            if v["name"] == "web" { v["enabled"] = json!(true) }
        }
        assert_eq!(missing("creative", &tiles), ["vision"]);
    }

    fn fixture(root: &Path) -> AppState {
        let path = root.join("bridge.toml");
        let hub = root.join("hub");
        std::fs::create_dir_all(hub.join("profiles")).unwrap();
        std::fs::write(hub.join("config.yaml"),
            "model:\n  provider: lmstudio\n  default: local\n  supports_vision: true\nplatform_toolsets:\n  api_server: [clarify]\n").unwrap();
        std::fs::write(&path, format!(
            "bridge_key = '{}'\ndata_dir = '{}'\n[sandbox]\nisolate = 'off'\n[hermes]\nhome = '{}'\nrust_agent = true\nhub_url = 'http://127.0.0.1:1'\npublic_hub_url = 'http://127.0.0.1:1'\n",
            "x".repeat(40), root.join("data").display(), hub.display())).unwrap();
        let config = crate::config::load_config(path.to_str()).unwrap();
        AppState(Arc::new(crate::app::Services::new(config).unwrap()))
    }

    fn form() -> NewAgent {
        web::from_value(json!({
            "name":"Iris", "lang":"fr", "client_id":"manual-lab-iris",
            "custom":{"category":"creative","role":"Mon atelier de gravure"},
            "initial_settings":{"category":"creative","color":"#12ab34"}
        })).unwrap()
    }

    async fn post(state: &AppState, body: NewAgent) -> (u16, Value) {
        let response = new_agent(State(state.clone()), Json(body)).await.unwrap();
        let status = response.status().as_u16();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    #[tokio::test]
    #[ignore = "isolated BIPAGENTS_LAB_REFONTE=1 process"]
    async fn delayed_form_survives_phone_exit_and_retries_keep_other_devices_choices() {
        let dir = tempfile::tempdir().unwrap();
        let state = fixture(dir.path());
        let body = form();
        let settings = request(&state.config(), &body).unwrap().unwrap();
        let lock = LOCK.lock().await;
        state.config.update(|cfg| cfg.guide.answer_wait_seconds = 0);
        let (status, pending) = post(&state, body.clone()).await;
        assert_eq!(status, 202);
        assert_eq!(pending["creating"], true);
        assert!(pending.get("initial_settings_state").is_none());
        assert!(!state.config().agents.contains_key("iris"));
        drop(lock);
        // No follow-up request while the original phone is gone.
        tokio::time::timeout(Duration::from_secs(10), async {
            while crate::agent_making::running("form:manual-lab-iris") {
                tokio::task::yield_now().await;
            }
        }).await.unwrap();
        let cfg = state.config();
        let iris = &cfg.agents["iris"];
        let loaded = crate::agent_runtime::profile::load_profile(&cfg, iris);
        assert_eq!(crate::tool_diet::kind_of(&cfg, iris, &loaded.soul), "creative");
        assert!(loaded.soul.contains("Mon atelier de gravure"));
        assert!(crate::weather::enabled(&cfg, "iris"));
        for tool in ["web", "vision"] {
            assert!(crate::agent_runtime::builtin_tools::is_toolset_allowed(&loaded, tool));
        }
        for tool in ["image_gen", "browser", "file", "terminal", "weather", "cronjob"] {
            assert!(!crate::agent_runtime::builtin_tools::is_toolset_allowed(&loaded, tool), "{tool}");
        }
        state.config.update(|cfg| cfg.guide.answer_wait_seconds = 10);
        let (status, first) = post(&state, body.clone()).await;
        assert_eq!(status, 201);
        assert_eq!(first["initial_settings_state"], "applied");
        assert_eq!(first["color"], "#12AB34");
        let saved = crate::config::load_config(cfg.source_path.as_deref()).unwrap();
        assert_eq!(saved.agents["iris"].category.as_deref(), Some("creative"));
        assert_eq!(saved.agents["iris"].color.as_deref(), Some("#12AB34"));

        // The second device changes the category, clears the color and disables vision.
        crate::voices::keep_appearance(&state, iris.clone(), "home", None, None, None).await.unwrap();
        let patch = web::from_value::<AgentSettings>(json!({"toolsets":{"vision":false}})).unwrap();
        write_settings(&state.config, &state.config().agents["iris"], &patch, &default_run()).await.unwrap();
        let (_, cached) = post(&state, body.clone()).await;
        assert_eq!(cached["category"], "home");
        assert!(cached["color"].is_null());
        // Reload the durable configuration and bypass the 15 minute in-memory answer.
        let saved = crate::config::load_config(cfg.source_path.as_deref()).unwrap();
        let restarted = AppState(Arc::new(crate::app::Services::new(saved).unwrap()));
        let (_, replay) = form_agent(&restarted, &body, Some(&settings)).await.unwrap();
        let cfg = restarted.config();
        assert_eq!(answer(&cfg, &settings.client_id, &replay).unwrap(), cached);
        assert_eq!(cfg.agents.len(), 1);
        let loaded = crate::agent_runtime::profile::load_profile(&cfg, &cfg.agents["iris"]);
        assert!(!crate::agent_runtime::builtin_tools::is_toolset_allowed(&loaded, "vision"));
        let env = profile_folder(&cfg, iris).join(".env");
        let kept = std::fs::read(&env).unwrap();
        std::fs::write(&env, "API_SERVER_KEY=replaced\n").unwrap();
        assert!(answer(&cfg, &settings.client_id, &replay).is_err());
        std::fs::write(&env, kept).unwrap();
        remove_agent_section(source(&cfg).unwrap(), "iris").unwrap();
        append_agent(source(&cfg).unwrap(), iris, &[]).unwrap();
        assert!(previous(&cfg, &settings.client_id).is_err());
    }

    #[tokio::test]
    #[ignore = "isolated BIPAGENTS_LAB_REFONTE=1 process"]
    async fn rejects_invalid_or_sensitive_input_and_never_acknowledges_a_failed_write() {
        let dir = tempfile::tempdir().unwrap();
        let state = fixture(dir.path());
        let mut body = form();
        for bad in [
            json!({"category":"creative","color":"red"}), json!({"category":"wrong"}),
            json!({"category":"work"}), json!({"category":"creative","toolsets":{"browser":true}}),
            json!({"category":"creative","recommended_tools":["health","mail","file","terminal"]}),
        ] {
            body.initial_settings = Some(bad);
            assert!(request(&state.config(), &body).is_err());
        }
        let mut body = form();
        body.client_id = Some("failed-creation".into());
        let mut off = Config::clone(&state.config());
        off.host = "0.0.0.0".into();
        assert!(request(&off, &body).unwrap().is_none());
        let mut old = body.clone();
        old.initial_settings = None;
        old.custom = None;
        old.kind = Some("daily".into());
        old.name = "Lina".into();
        old.client_id = Some("old-client-lina".into());
        let (status, legacy) = post(&state, old).await;
        assert_eq!(status, 201);
        assert!(legacy.get("initial_settings_state").is_none());
        assert!(state.config().agents["lina"].category.is_none());
        // A pre-existing invalid section prevents the atomic config replacement.
        let path = state.config().source_path.clone().unwrap();
        let mut text = std::fs::read_to_string(&path).unwrap();
        text.push_str("\n[agents.iris]\nhermes_url = 'http://127.0.0.1:1'\n");
        std::fs::write(path, text).unwrap();
        assert!(new_agent(State(state.clone()), Json(body)).await.is_err());
        assert!(!state.config().agents.contains_key("iris"));
    }
}
