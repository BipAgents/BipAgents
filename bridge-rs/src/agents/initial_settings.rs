//! Manual form only. The profile and receipt share one config rewrite.
//! Only the guide can need finishing. Never reapply settings on a retry.
use super::*;
use hmac::{Hmac, Mac};
use sha2::Sha256;

#[derive(Clone)]
pub(super) struct Settings {
    client_id: String,
    category: String,
    color: Option<String>,
    group: Option<String>,
    choices: String,
    waiting: crate::welcome::Waiting,
}

fn enabled(config: &Config) -> bool {
    crate::threads::lab::enabled()
        && config.host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
        && !config.lan.enabled
        && config.hermes.enabled()
        && config.hermes.rust_agent
        && crate::agent_runtime::is_enabled(Some(config), "")
        && crate::profile_files::hands_off_home(config).is_none()
}

// Bind both the cache and the receipt to this place. Never keep a second
// copy of the role, rules, tone, name or credentials in the receipt.
fn tag(config: &Config, data: impl Serialize) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(config.bridge_key.as_bytes()).expect("HMAC takes any key");
    let bytes = serde_json::to_vec(&("manual-v1", &config.outbox.db_path, &config.source_path, install_home(config), data))
        .expect("form fields are strings");
    mac.update(&bytes);
    hex::encode(mac.finalize().into_bytes())
}

pub(super) fn key(config: &Config, id: &str) -> String {
    if enabled(config) {
        format!("form:{}:{id}", tag(config, "account"))
    } else {
        format!("form:{id}")
    }
}

pub(super) fn request(config: &Config, body: &NewAgent) -> ApiResult<Option<Settings>> {
    let Some(value) = &body.initial_settings else { return Ok(None) };
    if !enabled(config) {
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
    let color = look.color.map(|c| c.to_ascii_uppercase());
    let choices = tag(config, ("choices", &client_id, body.name.trim(), &body.kind, &body.lang,
        &body.custom, &body.role, &body.tone, &body.group, &look.category, &color));
    let (kind, lang, role) = form_words(config, body);
    Ok(Some(Settings {
        client_id, category: look.category, color, choices,
        group: body.group.clone().filter(|g| !g.trim().is_empty()),
        waiting: crate::welcome::waiting_for_role(kind, &lang, role),
    }))
}

fn conflict() -> HttpError {
    HttpError::new(409, "creation no longer available")
}

fn source(config: &Config) -> anyhow::Result<&str> {
    config.source_path.as_deref().ok_or_else(|| anyhow::anyhow!("creation requires a persistent configuration"))
}

fn unavailable() -> HttpError {
    HttpError::new(503, "creation could not be verified")
}

fn document(config: &Config) -> ApiResult<toml::Table> {
    let text = std::fs::read_to_string(source(config).map_err(|_| unavailable())?).map_err(|_| unavailable())?;
    checked_document(config, &text)
}

fn checked_document(config: &Config, text: &str) -> ApiResult<toml::Table> {
    let doc = text.parse::<toml::Table>().map_err(|_| unavailable())?;
    let disk = crate::config::parse_config(&crate::config::toml_to_json(toml::Value::Table(doc.clone())),
        config.source_path.as_deref()).map_err(|_| unavailable())?;
    if !enabled(&disk) || tag(&disk, "account") != tag(config, "account") {
        return Err(conflict());
    }
    if doc.get("lab_manual").is_some_and(|v| !v.is_table()) {
        return Err(unavailable());
    }
    Ok(doc)
}

fn proof(config: &Config, id: &str, agent: &AgentConfig, choices: &str) -> String {
    tag(config, ("profile", id, &agent.name, &agent.hermes_key, profile_folder(config, agent), choices))
}

fn welcome_tag(config: &Config, id: &str, agent: &str, seal: &str, waiting: &crate::welcome::Waiting) -> String {
    tag(config, ("welcome", id, agent, seal, waiting))
}

// An old client cannot turn a known manual id into another creation after cache expiry.
pub(super) fn check_legacy(config: &Config, id: Option<&str>) -> ApiResult<()> {
    if let Some(id) = id.filter(|_| enabled(config) && config.source_path.is_some()) {
        if document(config)?.get("lab_manual").and_then(|v| v.get(id)).is_some() {
            return Err(conflict());
        }
    }
    Ok(())
}

/// The index survives deletion. Check the original choices, the live agent,
/// its section and the actual profile, including when both keys were replaced.
fn receipt(config: &Config, id: &str, expected: Option<&str>) -> ApiResult<Option<(AgentConfig, String)>> {
    receipt_in(config, &document(config)?, id, expected)
}

fn receipt_in(config: &Config, doc: &toml::Table, id: &str, expected: Option<&str>) -> ApiResult<Option<(AgentConfig, String)>> {
    let Some(entry) = doc.get("lab_manual").and_then(|v| v.get(id)) else {
        if doc.get("agents").and_then(|v| v.as_table()).is_some_and(|agents| {
            agents.values().any(|a| a.get("lab_form_id").and_then(|v| v.as_str()) == Some(id))
        }) {
            return Err(conflict());
        }
        return Ok(None);
    };
    let name = entry.get("agent").and_then(|v| v.as_str()).ok_or_else(conflict)?;
    let choices = entry.get("choices").and_then(|v| v.as_str()).ok_or_else(conflict)?;
    let section = doc.get("agents").and_then(|v| v.get(name)).ok_or_else(conflict)?;
    let agent = config.agents.get(name).ok_or_else(conflict)?;
    let seal = proof(config, id, agent, choices);
    if !enabled(config) || !crate::agent_runtime::is_enabled(Some(config), name)
        || expected.is_some_and(|want| want != choices)
        || entry.get("proof").and_then(|v| v.as_str()) != Some(seal.as_str())
        || section.get("lab_form_id").and_then(|v| v.as_str()) != Some(id)
        || section.get("hermes_key").and_then(|v| v.as_str()) != Some(agent.hermes_key.as_str())
        || !intact(config, agent)
    {
        return Err(conflict());
    }
    Ok(Some((agent.clone(), seal)))
}

/// A listing may retire a local form, never finish one. Verify the same snapshot once
/// for all rows, with the current owner key only. Never return the id or the storage seal.
pub(crate) fn listed_receipts(
    config: &Config,
    guide: &crate::guide::GuideState,
    headers: &axum::http::HeaderMap,
) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    if guide.requested.is_empty() || !enabled(config)
        || !crate::auth::key_matches(&config.bridge_key, crate::auth::bearer_of(headers).as_deref())
    {
        return found;
    }
    let Ok(doc) = document(config) else { return found };
    let Some(agents) = doc.get("agents") else { return found };
    for name in guide.requested.keys() {
        let Some(id) = agents.get(name.as_str()).and_then(|a| a.get("lab_form_id")).and_then(|v| v.as_str()) else {
            continue;
        };
        if guide.lab_form.as_ref().is_some_and(|p| p.id == id || &p.agent == name) {
            continue;
        }
        let Ok(Some((agent, _))) = receipt_in(config, &doc, id, None) else { continue };
        if &agent.name != name || agent.public_url.is_none() {
            continue;
        }
        let mut mac = Hmac::<Sha256>::new_from_slice(config.bridge_key.as_bytes()).expect("HMAC takes any key");
        mac.update(format!("lab-form-v1\n{id}\n{name}").as_bytes());
        found.insert(name.clone(), hex::encode(mac.finalize().into_bytes()));
    }
    found
}

pub(super) fn previous(config: &Config, settings: &Settings) -> ApiResult<Option<AgentConfig>> {
    let found = receipt(config, &settings.client_id, Some(&settings.choices))?;
    resume(config, Some((&settings.client_id, found.is_some()))).map_err(|_| unavailable())?;
    Ok(found.map(|(agent, _)| agent))
}

/// At startup before serving, or under the creation lock. Only an unconsumed
/// welcome is actionable. A missing welcome by itself is never evidence.
fn resume(config: &Config, request: Option<(&str, bool)>) -> anyhow::Result<()> {
    resume_with(config, request, lab_profile::finish_published)
}

fn resume_with(
    config: &Config,
    request: Option<(&str, bool)>,
    finish_profile: impl FnOnce(&Config, &AgentConfig) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    crate::guide::edit_form(config, !matches!(request, Some((_, true))), |s| {
        let Some(pending) = s.lab_form.take() else { return Ok(false) };
        anyhow::ensure!(pending.signature == welcome_tag(config, &pending.id, &pending.agent, &pending.proof, &pending.waiting),
            "invalid pending welcome");
        if let Some((id, committed)) = request {
            if pending.id != id {
                anyhow::ensure!(committed, "another form is unfinished");
                return Ok(false);
            }
        }
        let found = receipt(config, &pending.id, None).map_err(|_| anyhow::anyhow!("invalid receipt"))?;
        let Some((agent, seal)) = found else {
            // Stopped before config publication. No request or welcome for a future namesake.
            anyhow::ensure!(!config.agents.contains_key(&pending.agent), "agent replaced");
            if Path::new(&install_home(config)).join("profiles").join(&pending.agent).join(MAKING_MARK).is_file() {
                s.roleless.retain(|name| name != &pending.agent);
            }
            return Ok(true);
        };
        anyhow::ensure!(agent.name == pending.agent && seal == pending.proof, "profile replaced");
        finish_profile(config, &agent)?;
        crate::guide::record_request(s, &agent.name, crate::guide::now());
        s.welcome.entry(agent.name).or_insert(pending.waiting);
        Ok(true)
    })
}

pub(crate) fn at_start(config: &Config) {
    if enabled(config) && resume(config, None).is_err() {
        tracing::warn!(target: "bipbridge::agents", "manual creation could not be verified at startup");
    }
}

// A restored or replaced profile directory must not inherit an old receipt.
fn intact(config: &Config, agent: &AgentConfig) -> bool {
    let dir = profile_folder(config, agent);
    crate::agent_runtime::profile::resolve_profile_dir(config, agent).0 == dir
        && dir.join("state.db").is_file()
        && dir.join("config.yaml").is_file()
        && dir.join("SOUL.md").is_file()
        && profile_key(&dir).as_deref() == Some(agent.hermes_key.as_str())
}

pub(super) fn answer(config: &Config, settings: &Settings, cached: &Value) -> ApiResult<Value> {
    let (agent, _) = receipt(config, &settings.client_id, Some(&settings.choices))?.ok_or_else(conflict)?;
    if cached["id"] != agent.name {
        return Err(conflict());
    }
    // A cached result cannot acknowledge a still-pending or unreadable guide.
    crate::guide::edit_form(config, false, |s| {
        anyhow::ensure!(!s.lab_form.as_ref().is_some_and(|p| p.id == settings.client_id), "unfinished form");
        Ok(false)
    }).map_err(|_| unavailable())?;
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

impl Settings {
    pub(super) fn finish(&self, config: &Config) -> ApiResult<()> {
        resume(config, Some((&self.client_id, true))).map_err(|_| unavailable())
    }

    pub(super) fn appearance(&self, agent: &mut AgentConfig) {
        agent.category = Some(self.category.clone());
        agent.color = self.color.clone();
    }

    pub(super) fn apply_to(&self, next: &Config, agent: &AgentConfig) -> anyhow::Result<()> {
        crate::profile_files::reconcile(next, agent)?;
        apply(next, agent, &self.category)
    }

    pub(super) fn publish(&self, shared: &SharedConfig, next: &Config, agent: &AgentConfig) -> anyhow::Result<()> {
        let config = shared.get();
        let id = &agent.name;
        // The migrated creator provisions state.db only at its publication gate.
        anyhow::ensure!(intact(next, agent), "incomplete profile");
        anyhow::ensure!(!config.agents.contains_key(id), "profile already published");
        let mut kept = vec![
            format!("category = {}", q(&self.category)),
            format!("lab_form_id = {}", q(&self.client_id)),
        ];
        if let Some(color) = &self.color {
            kept.push(format!("color = {}", q(color)));
        }
        let path = source(&config)?;
        let seal = proof(&config, &self.client_id, agent, &self.choices);
        crate::guide::edit_form(&config, true, |s| {
            anyhow::ensure!(s.lab_form.is_none(), "unfinished form");
            s.lab_form = Some(crate::guide::FormWelcome {
                id: self.client_id.clone(), agent: id.clone(),
                signature: welcome_tag(&config, &self.client_id, id, &seal, &self.waiting),
                proof: seal.clone(), waiting: self.waiting.clone(),
            });
            Ok(true)
        })?;
        #[cfg(test)]
        interrupt("before");
        let mut previous_group = None;
        let published = crate::config::update_source(path, |text| {
            let doc = checked_document(&config, text).map_err(|_| std::io::ErrorKind::InvalidData)?;
            if doc.get("agents").and_then(|v| v.get(id.as_str())).is_some()
                || doc.get("lab_manual").and_then(|v| v.get(self.client_id.as_str())).is_some() {
                return Err(std::io::ErrorKind::AlreadyExists.into());
            }
            if let Some(group) = &self.group {
                let old = crate::agent_groups::group_of(next, id);
                crate::agent_groups::set_group(next, id, group)?;
                previous_group = Some(old);
            }
            let mut out = with_agent(text, agent, &kept);
            out.push_str(&format!("\n[lab_manual.{}]\nagent = {}\nchoices = {}\nproof = {}\n",
                q(&self.client_id), q(id), q(&self.choices), q(&seal)));
            Ok(out)
        });
        if let Err(error) = published {
            // Nothing published. Keep the original error even if cleanup has to wait for startup.
            if let Some(old) = previous_group {
                let _ = crate::agent_groups::set_group(next, id, &old);
            }
            let _ = resume(&config, Some((&self.client_id, false)));
            return Err(error.into());
        }
        #[cfg(test)]
        interrupt("after");
        // The first turn can start the moment the live snapshot changes. Finish
        // the guide first. A failed write is checked again after sync_native.
        // Creation::publish still holds the gates. Never reacquire them here.
        let _ = std::fs::remove_file(profile_folder(next, agent).join(MAKING_MARK));
        if resume_with(next, Some((&self.client_id, true)), |_, _| Ok(())).is_err() {
            tracing::warn!(target: "bipbridge::agents", "manual welcome still pending");
        }
        shared.put_agent(agent.clone());
        Ok(())
    }
}

#[cfg(test)]
fn interrupt(point: &str) {
    if std::env::var("BIP_TEST_FORM_CUT").as_deref() == Ok(point) {
        std::process::exit(86);
    }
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
    async fn listing_recognizes_only_the_published_form_without_replaying_it() {
        if crate::test_process::lab() {
            return;
        }
        use axum::body::Body;
        use tower::ServiceExt;
        async fn fetch(state: &AppState, key: &str) -> Response {
            let req = axum::http::Request::builder().uri("/agents")
                .header("authorization", format!("Bearer {key}")).body(Body::empty()).unwrap();
            let auth = axum::middleware::from_fn_with_state(state.clone(), crate::auth::require_bridge_key);
            crate::app::build_router().route_layer(auth).with_state(state.clone()).oneshot(req).await.unwrap()
        }
        async fn list(state: &AppState, key: &str) -> Value {
            let response = fetch(state, key).await;
            assert_eq!(response.status(), 200);
            let (parts, body) = response.into_parts();
            let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap();
            let value: Value = serde_json::from_slice(&bytes).unwrap();
            if value["agents"][0].get("lab_form_receipt").is_some() {
                assert_eq!(parts.headers["cache-control"], "no-store");
            }
            value
        }
        let dir = tempfile::tempdir().unwrap();
        let state = fixture(dir.path());
        assert_eq!(post(&state, form()).await.0, 201); // discard the response
        let state = restart(dir.path());
        let config = state.config();
        let key = &config.bridge_key;
        let path = source(&config).unwrap();
        let guide = dir.path().join("data/guide.json");
        let before = (std::fs::read(path).unwrap(), std::fs::read(&guide).unwrap());
        let listed = list(&state, key).await;
        let rows = listed["agents"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert!(rows[0]["requested"].is_number() && rows[0]["url"].is_string());
        assert_eq!(rows[0]["lab_form_receipt"], "fe522786d886364fd9f369371aba9427f64b12352c5cb1f924bcd22f24897660");
        for private in ["manual-lab-iris", key.as_str(), &config.agents["iris"].hermes_key, "Mon atelier"] {
            assert!(!listed.to_string().contains(private));
        }
        // Even a device allowed through the outer middleware cannot read the owner's marker.
        let mut ordinary = listed.clone();
        ordinary["agents"][0].as_object_mut().unwrap().remove("lab_form_receipt");
        let devices = crate::device_keys::of(&config);
        let (device, token) = devices.mint("second", None).unwrap();
        assert_eq!(list(&state, &token).await, ordinary);
        devices.remove(&device).unwrap();
        assert_eq!(fetch(&state, &token).await.status(), 401);
        assert_eq!((std::fs::read(path).unwrap(), std::fs::read(&guide).unwrap()), before);
        let env = profile_folder(&config, &config.agents["iris"]).join(".env");
        let kept = std::fs::read(&env).unwrap();
        std::fs::write(&env, "API_SERVER_KEY=replaced\n").unwrap();
        assert_eq!(list(&state, key).await, ordinary);
        std::fs::write(&env, kept).unwrap();
        remove_agent_section(path, "iris").unwrap();
        assert_eq!(list(&state, key).await, ordinary);
        assert!(list(&restart(dir.path()), key).await["agents"].as_array().unwrap().is_empty());
    }

    #[tokio::test]
    async fn delayed_form_survives_phone_exit_and_retries_keep_other_devices_choices() {
        if crate::test_process::lab() {
            return;
        }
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
            while crate::agent_making::running(&key(&state.config(), "manual-lab-iris")) {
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
        assert_eq!(answer(&cfg, &settings, &replay).unwrap(), cached);
        assert_eq!(cfg.agents.len(), 1);
        let loaded = crate::agent_runtime::profile::load_profile(&cfg, &cfg.agents["iris"]);
        assert!(!crate::agent_runtime::builtin_tools::is_toolset_allowed(&loaded, "vision"));
        let env = profile_folder(&cfg, iris).join(".env");
        let kept = std::fs::read(&env).unwrap();
        std::fs::write(&env, "API_SERVER_KEY=replaced\n").unwrap();
        assert!(answer(&cfg, &settings, &replay).is_err());
        std::fs::write(&env, kept).unwrap();
        remove_agent_section(source(&cfg).unwrap(), "iris").unwrap();
        append_agent(source(&cfg).unwrap(), iris, &[]).unwrap();
        assert!(previous(&cfg, &settings).is_err());
    }

    #[tokio::test]
    async fn rejects_invalid_or_sensitive_input_and_never_acknowledges_a_failed_write() {
        if crate::test_process::lab() {
            return;
        }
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

    fn cut_form() -> NewAgent {
        NewAgent { group: Some("Atelier".into()), ..form() }
    }

    fn reload(root: &Path) -> Config {
        crate::config::load_config(root.join("bridge.toml").to_str()).unwrap()
    }

    fn restart(root: &Path) -> AppState {
        AppState(Arc::new(crate::app::Services::new(reload(root)).unwrap()))
    }

    // Only the child has a cut point. It exits from the real config publication
    // path without unwinding the creation task or running any cleanup.
    #[tokio::test]
    #[ignore = "child of the isolated manual form tests"]
    async fn manual_form_child() {
        let Some(root) = std::env::var_os("BIP_TEST_FORM_ROOT") else { return };
        let state = fixture(Path::new(&root));
        if std::env::var("BIP_TEST_FORM_MIGRATED").as_deref() == Ok("1") {
            lab_profile::migrate_form_fixture(&state.config());
        }
        let _ = post(&state, cut_form()).await;
        panic!("creation did not reach the requested interruption");
    }

    fn cut(root: &Path, point: &str) -> Config {
        cut_at(root, point, false)
    }

    fn cut_at(root: &Path, point: &str, migrated: bool) -> Config {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "agents_admin::initial_settings::tests::manual_form_child"])
            .env("BIP_TEST_FORM_MIGRATED", if migrated { "1" } else { "0" })
            .env("BIP_TEST_FORM_ROOT", root)
            .env("BIP_TEST_FORM_CUT", point)
            .status().unwrap();
        assert_eq!(status.code(), Some(86));
        let cfg = reload(root);
        let guide = crate::guide::load(&cfg);
        assert!(guide.lab_form.is_some());
        assert!(guide.requested.is_empty() && guide.welcome.is_empty());
        assert_eq!(cfg.agents.contains_key("iris"), point == "after");
        assert_eq!(crate::agent_groups::group_of(&cfg, "iris"), if point == "after" { "Atelier" } else { "" });
        assert!(root.join("hub/profiles/iris").join(MAKING_MARK).is_file());
        assert!(!std::fs::read_to_string(source(&cfg).unwrap()).unwrap().contains("atelier de gravure"));
        cfg
    }

    async fn refused(state: &AppState, body: NewAgent, status: u16) {
        let err = new_agent(State(state.clone()), Json(body)).await.expect_err("expected refusal");
        assert_eq!(err.status.as_u16(), status);
        let detail = err.detail.to_string();
        assert!(!detail.contains("atelier") && !detail.contains("guide.json") && !detail.contains("iris"));
    }

    #[tokio::test]
    async fn migrated_cut_keeps_registration_and_finishes_only_the_published_form() {
        if crate::test_process::lab() {
            return;
        }
        for point in ["before", "after"] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let cfg = cut_at(root, point, true);
            let folder = root.join("hub/profiles/iris");
            let yaml = std::fs::read(folder.join("config.yaml")).unwrap();
            let path = source(&cfg).unwrap();
            let toml = std::fs::read(path).unwrap();
            let bridge = rusqlite::Connection::open(&cfg.outbox.db_path).unwrap();
            let db = rusqlite::Connection::open(folder.join("state.db")).unwrap();
            let origin: String = bridge.query_row(
                "SELECT origin FROM lab_native_profiles WHERE agent='iris' AND born=7", [], |r| r.get(0)).unwrap();
            let proof = || {
                assert_eq!(db.query_row("SELECT origin FROM lab_profile_origin WHERE agent='iris' AND born=7",
                    [], |r| r.get::<_, String>(0)).unwrap(), origin);
                assert_eq!(db.query_row("SELECT count(*) FROM sessions s JOIN lab_repair_keys k
                    ON k.name='sessions' AND k.pk=json_array(s.id) WHERE title='Bot Chat'",
                    [], |r| r.get::<_, i64>(0)).unwrap(), 1);
                assert_eq!(db.query_row("SELECT count(*) FROM messages", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
                assert_eq!(std::fs::read(folder.join("config.yaml")).unwrap(), yaml);
                assert_eq!(std::fs::read(path).unwrap(), toml);
            };
            proof();
            if point == "before" {
                let state = restart(root);
                discard_all_unfinished(state.config.clone(), default_run()).await;
                assert!(!state.config().agents.contains_key("iris"));
                assert!(folder.join(MAKING_MARK).is_file());
                let guide = crate::guide::load(&cfg);
                assert!(guide.lab_form.is_none() && guide.requested.is_empty() && guide.welcome.is_empty());
                proof();
                continue;
            }

            // The child exited after the TOML rename, before releasing either gate.
            let guide_path = root.join("data/guide.json");
            let pending = std::fs::read(&guide_path).unwrap();
            for (connection, sql, undo) in [
                (&bridge, "UPDATE lab_migration SET phase='maintenance'", "UPDATE lab_migration SET phase='active'"),
                (&db, "UPDATE lab_migration SET phase='maintenance'", "UPDATE lab_migration SET phase='active'"),
                (&db, "UPDATE lab_migration SET generation=8", "UPDATE lab_migration SET generation=7"),
                (&db, "UPDATE lab_profile_origin SET origin='other'", ""),
            ] {
                connection.execute_batch(sql).unwrap();
                let state = restart(root);
                refused(&state, cut_form(), 503).await;
                discard_all_unfinished(state.config.clone(), default_run()).await;
                assert!(folder.join(MAKING_MARK).is_file());
                assert_eq!(std::fs::read(&guide_path).unwrap(), pending);
                if undo.is_empty() {
                    db.execute("UPDATE lab_profile_origin SET origin=?", [&origin]).unwrap();
                } else {
                    connection.execute_batch(undo).unwrap();
                }
                proof();
            }
            let blocked = guide_path.with_extension("tmp");
            std::fs::create_dir(&blocked).unwrap();
            let state = restart(root);
            refused(&state, cut_form(), 503).await;
            discard_all_unfinished(state.config.clone(), default_run()).await;
            assert_eq!(std::fs::read(&guide_path).unwrap(), pending);
            proof();
            std::fs::remove_dir(blocked).unwrap();
            let (status, made) = post(&state, cut_form()).await;
            assert_eq!(status, 201);
            assert_eq!(made["initial_settings_state"], "applied");
            assert_eq!(made["color"], "#12AB34");
            let finished = crate::guide::load(&cfg);
            assert!(finished.lab_form.is_none() && !folder.join(MAKING_MARK).exists());
            assert_eq!(finished.requested.len(), 1);
            assert_eq!(finished.welcome.len(), 1);
            let state = restart(root);
            assert_eq!(post(&state, cut_form()).await.1, made);
            assert_eq!(crate::guide::load(&cfg).requested, finished.requested);
            assert_eq!(reload(root).agents.len(), 1);
            proof();
        }
    }

    #[tokio::test]
    async fn published_cut_finishes_once_before_listing_and_never_resurrects_a_welcome() {
        if crate::test_process::lab() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let cfg = cut(root, "after");
        let profile = profile_folder(&cfg, &cfg.agents["iris"]);
        let unchanged = std::fs::read(profile.join("config.yaml")).unwrap();
        let state = restart(root);
        let guide = crate::guide::load(&cfg);
        assert!(guide.lab_form.is_none());
        assert_eq!(guide.requested.len(), 1);
        assert_eq!(guide.welcome.len(), 1);
        assert_eq!(guide.welcome["iris"].role.as_deref(), Some("Mon atelier de gravure"));
        assert!(!profile.join(MAKING_MARK).exists());
        assert_eq!(post(&state, cut_form()).await.0, 201);
        crate::welcome::done(&cfg, "iris", Some("first-session"));
        let state = restart(root);
        assert_eq!(post(&state, cut_form()).await.0, 201);
        let again = crate::guide::load(&cfg);
        assert_eq!(again.requested, guide.requested);
        assert_eq!(again.welcome["iris"].session.as_deref(), Some("first-session"));
        crate::guide::change(&cfg, |s| {
            s.welcome.remove("iris");
            s.requested.remove("iris");
        }).unwrap();
        let state = restart(root);
        let settings = request(&cfg, &cut_form()).unwrap().unwrap();
        assert_eq!(form_agent(&state, &cut_form(), Some(&settings)).await.unwrap().0, 201);
        let final_state = crate::guide::load(&cfg);
        assert!(final_state.welcome.is_empty() && final_state.requested.is_empty());
        assert_eq!(std::fs::read(profile.join("config.yaml")).unwrap(), unchanged);
        assert_eq!(reload(root).agents.len(), 1);
        let db = rusqlite::Connection::open_with_flags(profile.join("state.db"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        for (sql, count) in [
            ("SELECT count(*) FROM sessions WHERE title='Bot Chat' AND archived=0", 1),
            ("SELECT count(*) FROM messages", 0),
        ] {
            assert_eq!(db.query_row(sql, [], |row| row.get::<_, i64>(0)).unwrap(), count);
        }
    }

    #[tokio::test]
    async fn cut_before_publication_and_foreign_or_replaced_profiles_never_finish() {
        if crate::test_process::lab() {
            return;
        }
        let before = tempfile::tempdir().unwrap();
        let cfg = cut(before.path(), "before");
        let state = restart(before.path());
        assert!(document(&cfg).unwrap().get("lab_manual").is_none());
        let guide = crate::guide::load(&cfg);
        assert!(guide.lab_form.is_none() && guide.welcome.is_empty() && guide.requested.is_empty());
        discard_all_unfinished(state.config.clone(), default_run()).await;
        assert!(!before.path().join("hub/profiles/iris").exists());
        assert_eq!(post(&state, cut_form()).await.1["id"], "iris");

        let after = tempfile::tempdir().unwrap();
        let root = after.path();
        let cfg = cut(root, "after");
        let path = source(&cfg).unwrap();
        let original = std::fs::read_to_string(path).unwrap();
        let guide_path = root.join("data/guide.json");
        let pending = std::fs::read(&guide_path).unwrap();
        let profile = profile_folder(&cfg, &cfg.agents["iris"]);
        let env = profile.join(".env");
        let env_bytes = std::fs::read(&env).unwrap();
        let key = cfg.agents["iris"].hermes_key.as_str();
        for change in ["account", "keys", "namesake"] {
            std::fs::write(path, &original).unwrap();
            std::fs::write(&env, &env_bytes).unwrap();
            match change {
                "account" => std::fs::write(path, original.replace(&cfg.bridge_key, &"y".repeat(40))).unwrap(),
                "keys" => {
                    std::fs::write(path, original.replace(key, "replacement")).unwrap();
                    std::fs::write(&env, "API_SERVER_KEY=replacement\n").unwrap();
                }
                _ => {
                    remove_agent_section(path, "iris").unwrap();
                    append_agent(path, &cfg.agents["iris"], &[]).unwrap();
                }
            }
            let unchanged = std::fs::read(path).unwrap();
            let state = restart(root);
            refused(&state, cut_form(), 409).await;
            assert_eq!(std::fs::read(&guide_path).unwrap(), pending);
            assert_eq!(std::fs::read(path).unwrap(), unchanged);
            assert!(profile.join(MAKING_MARK).exists());
        }
    }

    #[tokio::test]
    async fn same_id_recovers_write_failure_but_rejects_changed_choices_cold_and_cached() {
        if crate::test_process::lab() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let cfg = cut(root, "after");
        let path = root.join("data/guide.json");
        let pending = std::fs::read(&path).unwrap();
        let blocked = path.with_extension("tmp");
        std::fs::create_dir(&blocked).unwrap();
        let state = restart(root);
        refused(&state, cut_form(), 503).await;
        assert_eq!(std::fs::read(&path).unwrap(), pending);
        std::fs::remove_dir(blocked).unwrap();
        std::fs::write(&path, b"{").unwrap();
        refused(&state, cut_form(), 503).await;
        assert_eq!(std::fs::read(&path).unwrap(), b"{");
        let mut tampered: Value = serde_json::from_slice(&pending).unwrap();
        tampered["lab_form"]["waiting"]["role"] = json!("Changed");
        std::fs::write(&path, tampered.to_string()).unwrap();
        refused(&state, cut_form(), 503).await;
        std::fs::write(&path, &pending).unwrap();

        // A second device has already changed the profile before the original phone retries.
        let iris = &cfg.agents["iris"];
        crate::voices::keep_appearance(&state, iris.clone(), "home", None, None, None).await.unwrap();
        let patch = web::from_value::<AgentSettings>(json!({"toolsets":{"vision":false}})).unwrap();
        write_settings(&state.config, &state.config().agents["iris"], &patch, &default_run()).await.unwrap();
        crate::agent_groups::set_group(&cfg, "iris", "Pro").unwrap();
        let yaml = profile_folder(&cfg, iris).join("config.yaml");
        let other_choices = std::fs::read(&yaml).unwrap();
        let mut variants = vec![cut_form(); 7];
        variants[0].name = "Rose".into();
        variants[1].custom.as_mut().unwrap().role = "Other role".into();
        variants[2].initial_settings = Some(json!({"category":"creative","color":"#000000"}));
        variants[3].group = Some("Team".into());
        variants[4].lang = Some("en".into());
        variants[5].initial_settings = None;
        variants[6].custom.as_mut().unwrap().category = "work".into();
        variants[6].initial_settings = Some(json!({"category":"work","color":"#12ab34"}));
        for other in &variants {
            refused(&state, other.clone(), 409).await;
        }
        assert_eq!(std::fs::read(&path).unwrap(), pending);
        let (status, made) = post(&state, cut_form()).await;
        assert_eq!(status, 201);
        assert_eq!(made["category"], "home");
        assert!(made["color"].is_null());
        assert_eq!(made["group"], "Pro");
        let finished = crate::guide::load(&cfg);
        assert!(finished.lab_form.is_none());
        assert_eq!(finished.requested.len(), 1);
        assert_eq!(finished.welcome.len(), 1);
        for other in variants {
            refused(&state, other, 409).await;
        }
        let mut same = cut_form();
        same.initial_settings = Some(json!({"color":"#12AB34","category":"creative"}));
        assert_eq!(post(&state, same).await.1, made);
        assert_eq!(std::fs::read(yaml).unwrap(), other_choices);
        assert_eq!(reload(root).agents.len(), 1);
        assert_eq!(crate::guide::load(&cfg).requested, finished.requested);
        std::fs::write(&path, b"{").unwrap();
        refused(&state, cut_form(), 503).await;
        assert_eq!(std::fs::read(path).unwrap(), b"{");
    }
}
