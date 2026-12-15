//! « Navigateur rapide » (Alex 3/12): on a Hermes the person brought (« J'ai déjà Hermes », installer/bipinstall/
//! existing.py), the bridge writes nothing in their profiles but its own tools' entry (profile_files.rs `hands_off`).
//! Their agents then browse without our browser and its speed: no `navigate` that answers with the page's text, no
//! preheat, no bounded calls against the 12-minute hangs, no watch (passation note of 2/12, navigateur-lenteur.md).
//! This setting, per install and off by default, gives each of their agents the browser the offer's places have.
//!
//! On, for each agent of theirs this bridge serves (its profile under their Hermes home, with the bridge's tools'
//! entry `mcp_servers.bipagents`):
//!
//! - its browser made ready in the bridge's own folders (browsers.rs `prepare_with`: container unit, ports, secret,
//!   bip-browser-mcp's settings with its bounds, preheat and watch: nothing of theirs);
//! - in their `config.yaml`, the browser's entry `mcp_servers.stealth` as the offer writes it (browsers.rs
//!   `mcp_server`: bip-browser-mcp, its timeouts, `call_context`, no resources nor prompts), added as lines of their file under the profile's
//!   lock (profile_files.rs `edit_in_place`, G8: never their file written flat, its comments and order kept);
//! - `browser.vault_only: true` in their `browser:` section (hermes/patches 0007): Hermes' own browser tools but the
//!   vault's out of the agent's way, as on the offer (lab of 3/12: with both, the agent kept browsing with Hermes');
//!   not when they set it themselves, nor without a `browser:` section;
//! - `tools.tool_search.defer` with `!mcp__stealth__<tool>` for the browser's main tools (hermes/patches 0009), as
//!   the offer's tool diet keeps them in view (lab of 3/12: 4 `tool_search` and a `tool_describe` before the first
//!   page): only in a `tools:` section of theirs with no `tool_search` (a list of theirs is left as it is, noted);
//! - its skill `skills/visible-browser/SKILL.md` (how to browse fast: navigate opens and reads);
//! - its « Bureau » (the bridge's own config: `desktop_vnc`), when it had none.
//!
//! What it added is written down (`fast-browser.json` in the bridge's data folder). Off takes away exactly that, and
//! nothing else: the entry's lines (their file comes back byte for byte when they changed nothing else), the skill as it
//! was (or none), the Bureau; its browser is stopped, its folder (logins) kept for a next time. Not written: Hermes'
//! `browser.cdp_url` and `tools enable browser` (their own browser tool's settings stay as they are).
//!
//! An agent that already has a `stealth` entry: when it is the bridge's own browser (its bip-browser-mcp, or its
//! container `bipagents-browser-<agent>`: one an earlier bridge wrote, Vie's on Alex's aibox, or the installer's
//! `browser add --all`), it is the same browser (its container, its Bureau), never a second one: the setting takes it
//! over, writes the offer's entry in its place and keeps the old one written down, put back as it was when turned off
//! (« adopted »). Any other `stealth` entry (the person's own server of that name) is kept as it is, « kept ». While
//! on, the bridge may write the entry it added (its program after an update, on/off from Bureau: profile_files.rs
//! `own_browser`), nothing else of theirs.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use axum::body::Bytes;
use axum::extract::State;
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::agents_admin::pyyaml::{self, Yaml};
use crate::agents_admin::Run;
use crate::app::AppState;
use crate::browsers::{self, Host};
use crate::config::{AgentConfig, Config, SharedConfig};
use crate::web::{self, ApiResult, HttpError};

/// The record of what the setting added, in the bridge's data folder.
pub const RECORD: &str = "fast-browser.json";
/// The skill's folder in a profile's `skills/`.
pub const SKILL: &str = "visible-browser";

/// The key the setting writes for the browser's tools in view (only it, never a reconcile).
const TOOL_SEARCH: &str = "tools.tool_search";

/// `tools.tool_search` as the setting writes it: the browser's main tools kept direct (tool_diet.rs `BROWSER_DIRECT`).
fn tool_search_entry() -> Yaml {
    let names: Vec<Value> = crate::tool_diet::BROWSER_DIRECT
        .iter()
        .map(|t| json!(format!("!mcp__{}__{t}", crate::tool_diet::BROWSER_SERVER)))
        .collect();
    pyyaml::from_json(&json!({"defer": names}))
}

/// The setting's `defer` written in `tools.tool_search`, every other key there kept as the person or Hermes wrote it
/// (8/12: their `enabled: off`, set for a strict local model, was lost when an « on » again wrote the whole entry).
fn with_defer(tools: &mut Yaml) {
    let defer = tool_search_entry().get("defer").cloned().unwrap_or(Yaml::Null);
    match tools.get_mut("tool_search").filter(|s| s.is_map()) {
        Some(search) => search.insert("defer", defer),
        None => tools.insert("tool_search", tool_search_entry()),
    }
}

/// The setting's `defer` taken out of `tools.tool_search`; the entry itself only when nothing else is left in it.
fn without_defer(tools: &mut Yaml) {
    let Some(search) = tools.get_mut("tool_search") else { return };
    if search.is_map() {
        search.remove("defer");
        if matches!(search, Yaml::Map(pairs) if !pairs.is_empty()) {
            return;
        }
    }
    tools.remove("tool_search");
}

/// One change at a time (the app's switch, the start's follow-up).
static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// What the setting holds: on or off, and what it added to each agent.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Record {
    #[serde(default)]
    pub on: bool,
    #[serde(default)]
    pub agents: BTreeMap<String, Added>,
    /// The person answered the offer (or set the switch themselves): never offered again (the switch stays in
    /// Réglages › Avancé).
    #[serde(default)]
    pub answered: bool,
}

/// What the setting added to one agent's profile (and the bridge's config).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Added {
    /// Its Hermes profile folder.
    pub profile: PathBuf,
    /// The browser's entry is the setting's (it added it); false: the agent had one, kept as it is.
    #[serde(default)]
    pub entry: bool,
    /// The bridge's browser entry the agent had before (its exact lines), taken over and put back when turned off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry_before: Option<String>,
    /// It wrote `tools.tool_search` (the browser's main tools kept in view, `!mcp__stealth__<tool>` in its `defer`, as
    /// the offer's tool diet has them; hermes/patches 0009). Only where they had no `tool_search` of their own.
    #[serde(default)]
    pub tool_search: bool,
    /// It wrote the `tools:` section itself (Hermes' own config has none: lab of 4/12), taken away with it.
    #[serde(default)]
    pub tools_section: bool,
    /// They had a `tools.tool_search` of their own: left as it is, nothing added to their list (to decide later).
    #[serde(default)]
    pub tool_search_theirs: bool,
    /// It wrote `browser.vault_only: true` (Hermes' own browser tools but the vault's off, as on the offer).
    #[serde(default)]
    pub vault_only: bool,
    /// The skill it wrote (None: the skill left as it was).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill: Option<String>,
    /// The skill before it (None: no file), when it wrote one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_before: Option<String>,
    /// The folders it made for the skill, the outer one first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub made: Vec<PathBuf>,
    /// It gave the agent its Bureau in the bridge's config.
    #[serde(default)]
    pub desktop: bool,
}

fn record_path(config: &Config) -> PathBuf {
    PathBuf::from(config.data_dir()).join(RECORD)
}

/// The record (empty when none).
pub fn record(config: &Config) -> Record {
    std::fs::read_to_string(record_path(config)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn save(config: &Config, record: &Record) -> anyhow::Result<()> {
    let mut text = serde_json::to_string_pretty(record)?;
    text.push('\n');
    crate::profile_files::write_atomic_with(&record_path(config), text.as_bytes(), 0o600)?;
    Ok(())
}

/// Whether this install shows the setting: a Hermes the person brought, and a browser to give.
pub fn shown(config: &Config) -> bool {
    crate::agent_restart::existing_hermes(config) && browsers::available(config)
}

/// The agents it concerns, with their profile folder: those of the person's own Hermes (hands off) whose profile has
/// the bridge's tools' entry (the shown ones; never the main profile, which has none).
pub fn concerned(config: &Config) -> Vec<(AgentConfig, PathBuf)> {
    config
        .agents
        .values()
        .filter_map(|agent| {
            let folder = crate::agents_admin::profile_folder(config, agent);
            if !crate::profile_files::hands_off(&folder) {
                return None;
            }
            let data = crate::profile_files::load(&folder.join("config.yaml")).ok()?;
            data.get("mcp_servers")?.get(crate::agent_tools::SERVER_NAME)?;
            Some((agent.clone(), folder))
        })
        .collect()
}

/// At the bridge's start, before anything reconciles the profiles: the entries the setting added are the bridge's to
/// keep up to date (profile_files.rs `own_browser`).
/// Also the skill it wrote, when this bridge's text changed since (an update) and the person didn't touch it: written
/// anew with its record, so « off » still knows it as ours (review of 4/12: browsers.rs `vault_only_all` rewrote it,
/// the record kept the old text, and « off » left it in their Hermes as if the person had changed it).
pub fn at_start(config: &Config) {
    let mut record = record(config);
    for added in record.agents.values().filter(|a| a.entry) {
        crate::profile_files::own_browser(&added.profile, true);
    }
    let mut changed = false;
    for (name, added) in record.agents.iter_mut().filter(|(_, a)| a.skill.is_some()) {
        match refresh_skill(added, browsers::skill()) {
            Ok(true) => changed = true,
            Ok(false) => {}
            Err(exc) => tracing::warn!(target: "bipbridge::agents", agent = %name, error = %format!("{exc:#}"), "fast browser skill not updated"),
        }
    }
    if changed {
        if let Err(exc) = save(config, &record) {
            tracing::warn!(target: "bipbridge::agents", error = %format!("{exc:#}"), "fast browser record not saved");
        }
    }
}

/// The skill `added` wrote brought to `skill` (this bridge's text), when the file is still the one it wrote; its record
/// with it. Whether it changed. Under the profile's lock.
pub fn refresh_skill(added: &mut Added, skill: &str) -> anyhow::Result<bool> {
    let Some(written) = added.skill.clone() else { return Ok(false) };
    if written == skill {
        return Ok(false);
    }
    let _lock = crate::profile_files::lock(&added.profile)?;
    let path = skill_path(&added.profile);
    if std::fs::read_to_string(&path).ok().as_deref() != Some(written.as_str()) {
        return Ok(false); // changed by the person since (or gone): theirs, left as it is
    }
    crate::profile_files::write_atomic(&path, skill.as_bytes())?;
    added.skill = Some(skill.to_string());
    Ok(true)
}

// -- one profile ----------------------------------------------------------------------------------------------------

fn browser_entry(data: &Yaml) -> Option<&Yaml> {
    data.get("mcp_servers").and_then(|s| s.get(crate::tool_diet::BROWSER_SERVER))
}

/// Whether a `stealth` entry is the bridge's own browser for `agent`: its bip-browser-mcp, or its container.
pub fn bridges_entry(entry: &Yaml, agent: &str) -> bool {
    let command = entry.get("command").and_then(Yaml::as_str).unwrap_or_default();
    let args = pyyaml::to_json(entry.get("args").unwrap_or(&Yaml::Null));
    command.ends_with(browsers::PROXY_BINARY)
        || args.as_array().is_some_and(|a| a.iter().any(|x| x.as_str() == Some(browsers::container(agent).as_str())))
}

/// The browser's `entry` and `skill` added to the profile in `folder` (`before`: what an earlier pass added, kept on
/// top). An entry already there: the bridge's own taken over (`entry_before`), any other kept as it is, and its skill
/// too (`entry` false). Again with the same: nothing written.
pub fn add(folder: &Path, entry: &Yaml, skill: &str, before: Option<&Added>) -> anyhow::Result<Added> {
    let mut added = before.cloned().unwrap_or_default();
    added.profile = folder.to_path_buf();
    let path = folder.join("config.yaml");
    let agent = folder.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if !added.entry {
        if let Some(had) = browser_entry(&crate::profile_files::load(&path)?) {
            if !bridges_entry(had, &agent) {
                added.entry = false;
                return Ok(added);
            }
            let text = std::fs::read_to_string(&path)?;
            let Some(lines) = crate::profile_files::server_text(&text, crate::tool_diet::BROWSER_SERVER) else {
                anyhow::bail!("{}: its browser entry is not a shape taken over line by line, left as it is", path.display());
            };
            added.entry_before = Some(lines);
        }
    }
    crate::profile_files::own_browser(folder, true);
    let mut vault_only = added.vault_only;
    let (mut tool_search, mut tool_search_theirs) = (added.tool_search, false);
    let mut tools_section = added.tools_section;
    let written = crate::profile_files::edit_in_place_with(&path, &[TOOL_SEARCH], |data| {
        // the browser's tools in view, not behind Hermes' tool search (lab of 3/12: 4 `tool_search` and a
        // `tool_describe` before its first page): in a `tools:` section of theirs without a `tool_search`, or in one
        // it adds (Hermes' own config.yaml has no `tools:` section: lab of 4/12, the old installer's state)
        if data.get("tools").is_none() {
            data.insert("tools", Yaml::map());
            tools_section = true;
        }
        if let Some(tools) = data.get_mut("tools").filter(|t| t.is_map()) {
            if tools.get("tool_search").is_none() || tool_search {
                with_defer(tools);
                tool_search = true;
            } else {
                tool_search_theirs = true;
            }
        }
        crate::profile_files::set_key(data, &format!("mcp_servers.{}", crate::tool_diet::BROWSER_SERVER), entry.clone());
        // Hermes' own browser tools out of the agent's way (hermes/patches 0007), as on the offer: without it the
        // agent kept browsing with them (lab of 3/12); only in a `browser:` section of theirs, never one they set
        let browser = data.get_mut("browser").filter(|b| b.is_map());
        if let Some(browser) = browser.filter(|b| b.get("vault_only").is_none() || vault_only) {
            browser.insert("vault_only", Yaml::Bool(true));
            vault_only = true;
        }
        Ok(())
    });
    if let Err(exc) = written {
        if !added.entry {
            crate::profile_files::own_browser(folder, false);
            added.entry_before = None;
        }
        return Err(exc);
    }
    added.entry = true;
    added.vault_only = vault_only;
    added.tool_search = tool_search;
    added.tool_search_theirs = tool_search_theirs;
    added.tools_section = tools_section && tool_search;
    add_skill(folder, skill, &mut added)?;
    Ok(added)
}

fn skill_path(folder: &Path) -> PathBuf {
    folder.join("skills").join(SKILL).join("SKILL.md")
}

fn add_skill(folder: &Path, skill: &str, added: &mut Added) -> anyhow::Result<()> {
    let _lock = crate::profile_files::lock(folder)?;
    let path = skill_path(folder);
    let now = std::fs::read_to_string(&path).ok();
    if now.as_deref() == Some(skill) {
        return Ok(());
    }
    if added.skill.is_some() && now != added.skill {
        // changed by the person since: theirs now
        added.skill = None;
        added.skill_before = None;
        return Ok(());
    }
    if added.skill.is_none() {
        added.skill_before = now;
        for dir in [folder.join("skills"), folder.join("skills").join(SKILL)] {
            if !dir.exists() {
                std::fs::create_dir(&dir)?;
                added.made.push(dir);
            }
        }
    }
    crate::profile_files::write_atomic(&path, skill.as_bytes())?;
    added.skill = Some(skill.to_string());
    Ok(())
}

/// What `added` added taken away from its profile, nothing else: the browser's entry (when the setting's), the skill
/// put back as it was (when the person didn't change it since), the folders made for it (when empty).
pub fn remove(added: &Added) -> anyhow::Result<()> {
    let folder = &added.profile;
    if added.entry {
        crate::profile_files::own_browser(folder, true); // its lines may go
        let path = folder.join("config.yaml");
        if path.is_file() {
            match &added.entry_before {
                // the bridge's entry it had, its very lines, under the profile's lock
                Some(lines) => {
                    let _lock = crate::profile_files::lock(folder)?;
                    let text = std::fs::read_to_string(&path)?;
                    if let Some(back) = crate::profile_files::with_server_text(&text, crate::tool_diet::BROWSER_SERVER, lines) {
                        let reads = pyyaml::load(&back).is_ok_and(|d| browser_entry(&d).is_some());
                        if !reads {
                            anyhow::bail!("{}: its earlier browser entry doesn't read back, left as it is", path.display());
                        }
                        if back != text {
                            crate::profile_files::write_atomic(&path, back.as_bytes())?;
                        }
                    }
                }
                None => {
                    crate::profile_files::edit_in_place(&path, |data| {
                        crate::profile_files::set_server(data, crate::tool_diet::BROWSER_SERVER, None);
                        Ok(())
                    })?;
                }
            }
            if added.vault_only || added.tool_search {
                crate::profile_files::edit_in_place_with(&path, &[TOOL_SEARCH], |data| {
                    if let Some(browser) = data.get_mut("browser").filter(|b| b.is_map() && added.vault_only) {
                        browser.remove("vault_only");
                    }
                    if let Some(tools) = data.get_mut("tools").filter(|t| t.is_map() && added.tool_search) {
                        without_defer(tools);
                    }
                    Ok(())
                })?;
            }
            if added.tools_section {
                drop_empty_tools(folder, &path)?;
            }
        }
        crate::profile_files::own_browser(folder, false);
    }
    if let Some(skill) = &added.skill {
        let _lock = crate::profile_files::lock(folder)?;
        let path = skill_path(folder);
        if std::fs::read_to_string(&path).ok().as_deref() == Some(skill.as_str()) {
            match &added.skill_before {
                Some(before) => crate::profile_files::write_atomic(&path, before.as_bytes())?,
                None => std::fs::remove_file(&path)?,
            }
        }
        for dir in added.made.iter().rev() {
            let _ = std::fs::remove_dir(dir); // only when empty
        }
    }
    Ok(())
}

/// The `tools:` section the setting added, left empty (`tools: {}`) once its `tool_search` went: its line taken away,
/// so their file comes back as it was. Only that exact line, and only when the section is empty.
fn drop_empty_tools(folder: &Path, path: &Path) -> anyhow::Result<()> {
    let _lock = crate::profile_files::lock(folder)?;
    let text = std::fs::read_to_string(path)?;
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let Some(at) = lines.iter().rposition(|l| l.trim_end_matches(['\n', '\r']) == "tools: {}") else { return Ok(()) };
    let back = format!("{}{}", lines[..at].concat(), lines[at + 1..].concat());
    let reads = pyyaml::load(&back).is_ok_and(|d| d.get("tools").is_none());
    if reads {
        crate::profile_files::write_atomic(path, back.as_bytes())?;
    }
    Ok(())
}

// -- the install ----------------------------------------------------------------------------------------------------

/// Whether the bridge offers the setting once (Alex 4/12, « on allume chez moi et propose aux autres »): shown here, not
/// on yet, never answered, and agents of theirs to give it to. Also after an update, for people already connected:
/// the record of an older bridge has no answer.
pub fn offered(config: &Config) -> bool {
    let record = record(config);
    !record.on && !record.answered && shown(config) && !concerned(config).is_empty()
}

/// The offer's words (one short line, « Oui » first, « Pas maintenant »), in `lang` (fr, en, de, es, nl; else en).
pub fn offer_words(lang: &str) -> Value {
    let (line, yes, no) = match crate::schedule_words::lang(lang) {
        "fr" => ("Tes agents ouvrent les sites plus vite, et tu les vois faire. On allume ?", "Oui", "Pas maintenant"),
        "de" => ("Deine Agenten öffnen Websites schneller, und du siehst ihnen zu. Einschalten?", "Ja", "Nicht jetzt"),
        "es" => ("Tus agentes abren las webs más rápido, y los ves hacerlo. ¿Lo activamos?", "Sí", "Ahora no"),
        "nl" => ("Je agents openen websites sneller, en je kijkt mee. Aanzetten?", "Ja", "Niet nu"),
        _ => ("Your agents open websites faster, and you can watch them. Turn it on?", "Yes", "Not now"),
    };
    json!({"line": line, "yes": yes, "no": no})
}

/// The line under the switch when some agents didn't get it (each tried again at the next « on »), in `lang`.
pub fn failed_words(lang: &str) -> &'static str {
    match crate::schedule_words::lang(lang) {
        "fr" => "Certains agents ne l'ont pas encore : rallume plus tard pour réessayer.",
        "de" => "Einige Agenten haben ihn noch nicht: schalte ihn später noch mal ein.",
        "es" => "Algunos agentes aún no lo tienen: vuelve a activarlo más tarde.",
        "nl" => "Sommige agents hebben het nog niet: zet het later opnieuw aan.",
        _ => "Some agents don't have it yet: turn it on again later.",
    }
}

/// The setting as the app reads it: shown or not, on or not, and each agent's state (`on`, `kept`: its own visible
/// browser kept, `failed`: not given this time; `adopted`: the bridge's browser it had, taken over); `offer`: the
/// card to show once (its words in `lang`), absent when not offered.
pub fn view(config: &Config, failed: &[String], lang: &str) -> Value {
    let record = record(config);
    let agents: Vec<Value> = if record.on {
        concerned(config)
            .iter()
            .map(|(agent, _)| {
                let state = match record.agents.get(&agent.name) {
                    _ if failed.contains(&agent.name) => "failed",
                    Some(added) if added.entry && added.entry_before.is_some() => "adopted",
                    Some(added) if added.entry => "on",
                    Some(_) => "kept",
                    None => "failed",
                };
                json!({"id": agent.name, "state": state})
            })
            .collect()
    } else {
        Vec::new()
    };
    let missing = agents.iter().any(|a| a["state"] == "failed");
    let mut out = json!({"shown": shown(config), "on": record.on, "agents": agents});
    if missing {
        out["note"] = json!(failed_words(lang)); // never « on » in silence while an agent was left out
    }
    if offered(config) {
        out["offer"] = offer_words(lang);
    }
    out
}

/// The person answered (the offer, or the switch): kept, never offered again. Under the setting's lock, so a change
/// going on (the start's `follow`) never saves its older record over it.
pub async fn answer(config: &Config) -> anyhow::Result<()> {
    let _one = ONE.lock().await;
    let mut record = record(config);
    if !record.answered {
        record.answered = true;
        save(config, &record)?;
    }
    Ok(())
}

/// The setting turned on or off for this install (`host`: this machine). On: the agents not given it yet get it (an
/// agent that fails is left out, said in the answer, and tried again next time). Off: what it added taken away. The
/// agents whose failure kept them out.
pub async fn set(shared: &SharedConfig, on: bool, run: &Run, host: &Host) -> anyhow::Result<Vec<String>> {
    let _one = ONE.lock().await;
    let config = shared.get();
    let mut record = record(&config);
    let mut failed = Vec::new();
    if on {
        record.on = true;
        save(&config, &record)?;
        for (agent, folder) in concerned(&config) {
            match give(shared, &agent, &folder, record.agents.get(&agent.name), run, host).await {
                Ok(added) => {
                    record.agents.insert(agent.name.clone(), added);
                    save(&config, &record)?;
                }
                Err(exc) => {
                    tracing::warn!(target: "bipbridge::agents", agent = %agent.name, error = %format!("{exc:#}"), "fast browser not given");
                    failed.push(agent.name.clone());
                }
            }
        }
        tracing::info!(target: "bipbridge::agents", agents = record.agents.len(), "fast browser on");
    } else {
        for (name, added) in std::mem::take(&mut record.agents) {
            if let Err(exc) = take_back(shared, &name, &added, run).await {
                tracing::warn!(target: "bipbridge::agents", agent = %name, error = %format!("{exc:#}"), "fast browser not taken back");
                failed.push(name.clone());
                record.agents.insert(name, added); // tried again at the next « off »
            }
            save(&config, &record)?;
        }
        record.on = false;
        save(&config, &record)?;
        tracing::info!(target: "bipbridge::agents", "fast browser off");
    }
    Ok(failed)
}

/// One agent given the fast browser: its browser made ready (unless it keeps its own), the entry and skill added, its
/// Bureau, its tools reloaded by its gateway.
async fn give(
    shared: &SharedConfig,
    agent: &AgentConfig,
    folder: &Path,
    before: Option<&Added>,
    run: &Run,
    host: &Host,
) -> anyhow::Result<Added> {
    let config = shared.get();
    let data = crate::profile_files::load(&folder.join("config.yaml"))?;
    let theirs = browser_entry(&data).is_some_and(|had| !bridges_entry(had, &agent.name));
    if theirs && !before.is_some_and(|b| b.entry) {
        return Ok(Added { profile: folder.to_path_buf(), ..Added::default() }); // a server of theirs by that name, kept
    }
    let prepared = browsers::prepare_with(host, &config, agent, run).await?;
    let mut server = browsers::mcp_server(&prepared.engine, &agent.name, prepared.proxy.as_deref());
    // as the offer's tool diet has it (tool_diet.rs `with_diet`): no resources nor prompts listed for the browser
    server["tools"]["resources"] = json!(false);
    server["tools"]["prompts"] = json!(false);
    let entry = pyyaml::from_json(&server);
    let (folder2, skill) = (folder.to_path_buf(), browsers::skill());
    let before2 = before.cloned();
    let mut added =
        tokio::task::spawn_blocking(move || add(&folder2, &entry, skill, before2.as_ref())).await??;
    if agent.desktop_vnc.as_deref().is_none_or(str::is_empty) && !added.desktop {
        let mut with = agent.clone();
        let vnc = prepared.ports.get("vnc").copied().unwrap_or(0);
        with.desktop_vnc = Some(format!("tcp://127.0.0.1:{vnc}"));
        with.desktop_vnc_password_file = Some(prepared.password.to_string_lossy().into_owned());
        crate::agents_admin::save_agent(shared, &with)?;
        added.desktop = true;
    }
    crate::hermes_control::reload_mcp(&config, agent).await;
    Ok(added)
}

/// What [`give`] added to one agent taken back; its browser stopped (its folder kept).
async fn take_back(shared: &SharedConfig, name: &str, added: &Added, run: &Run) -> anyhow::Result<()> {
    let one = added.clone();
    tokio::task::spawn_blocking(move || remove(&one)).await??;
    let config = shared.get();
    let agent = config.agent(Some(name)).cloned();
    if let (true, Some(agent)) = (added.desktop, agent.as_ref()) {
        let mut without = agent.clone();
        without.desktop_vnc = None;
        without.desktop_vnc_password_file = None;
        crate::agents_admin::save_agent(shared, &without)?;
    }
    if added.entry {
        let unit = browsers::container(name);
        let _ = run(vec!["systemctl".into(), "--user".into(), "stop".into(), unit], BTreeMap::new()).await;
        if let Some(agent) = agent.as_ref() {
            crate::hermes_control::reload_mcp(&config, agent).await;
        }
    }
    Ok(())
}

/// At start, once the bridge serves: with the setting on, an agent of theirs shown since gets it too.
pub async fn follow(shared: SharedConfig) {
    let config = shared.get();
    let record = record(&config);
    if !record.on || !shown(&config) {
        return;
    }
    if concerned(&config).iter().all(|(agent, _)| record.agents.contains_key(&agent.name)) {
        return;
    }
    let run = crate::agents_admin::default_run();
    if let Err(exc) = set(&shared, true, &run, &Host::real(&config)).await {
        tracing::warn!(target: "bipbridge::agents", error = %format!("{exc:#}"), "fast browser not given to new agents");
    }
}

// -- the routes -----------------------------------------------------------------------------------------------------

fn lang_of(q: &web::QueryMap) -> String {
    web::query_str(q, "lang", false, Some(16)).ok().flatten().unwrap_or_else(|| "fr".into())
}

async fn get_view(State(state): State<AppState>, q: web::QueryMap) -> ApiResult<Response> {
    Ok(web::ok(view(&state.config(), &[], &lang_of(&q))))
}

/// Not for this install (the offer's places, a Hermes installed with BipAgents): refused, nothing written. Only an
/// « off » with something left to take away still goes through.
fn refused(config: &Config, on: bool) -> Option<HttpError> {
    let record = record(config);
    let left = record.on || !record.agents.is_empty();
    (!shown(config) && (on || !left)).then(|| HttpError::new(409, "only for a Hermes of one's own, with a browser to give"))
}

async fn turn(state: &AppState, on: bool, lang: &str) -> ApiResult<Response> {
    let config = state.config();
    if let Some(no) = refused(&config, on) {
        return Err(no);
    }
    answer(&config).await.map_err(|e| HttpError::new(500, format!("{e:#}")))?;
    let run = crate::agents_admin::default_run();
    let failed = set(&state.config, on, &run, &Host::real(&config))
        .await
        .map_err(|e| HttpError::new(500, format!("{e:#}")))?;
    Ok(web::ok(view(&state.config(), &failed, lang)))
}

/// The switch (Réglages › Avancé): `{on}`. Counts as an answer to the offer.
async fn put_view(State(state): State<AppState>, q: web::QueryMap, body: Bytes) -> ApiResult<Response> {
    let body: Value = serde_json::from_slice(&body).map_err(|_| HttpError::new(422, "on: true or false"))?;
    let on = body.get("on").and_then(Value::as_bool).ok_or_else(|| HttpError::new(422, "on: true or false"))?;
    turn(&state, on, &lang_of(&q)).await
}

/// The offer's card answered: `{answer: "yes"}` turns it on, `{answer: "no"}` (« Pas maintenant ») only keeps the
/// answer. Either way never offered again.
async fn post_offer(State(state): State<AppState>, q: web::QueryMap, body: Bytes) -> ApiResult<Response> {
    let body: Value = serde_json::from_slice(&body).map_err(|_| HttpError::new(422, "answer: yes or no"))?;
    match body.get("answer").and_then(Value::as_str) {
        Some("yes") => turn(&state, true, &lang_of(&q)).await,
        Some("no") => {
            let config = state.config();
            if let Some(no) = refused(&config, true) {
                return Err(no);
            }
            answer(&config).await.map_err(|e| HttpError::new(500, format!("{e:#}")))?;
            Ok(web::ok(view(&config, &[], &lang_of(&q))))
        }
        _ => Err(HttpError::new(422, "answer: yes or no")),
    }
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/fast-browser", get(get_view).put(put_view))
        .route("/fast-browser/offer", axum::routing::post(post_offer))
}

#[cfg(test)]
mod tests {
    use super::*;

    const THEIRS: &str = "# Hermes Agent configuration\nbrowser:\n  inactivity_timeout: 120  # mine\nmodel:\n  default: glm  # mine\n  provider: custom\n\n# MCP servers\nmcp_servers:\n  bipagents:\n    url: http://127.0.0.1:8650/mcp\n  # my own\n  notion:\n    command: npx\n    args:\n    - notion-mcp\n\n# Skills\nskills:\n  disabled: []\ntools:\n  order_first: []  # mine\n";

    fn entry() -> Yaml {
        pyyaml::from_json(&json!({"command": "/opt/bip/bip-browser-mcp", "args": ["/data/browsers/vie/mcp.json"],
            "connect_timeout": 90, "timeout": 300, "tools": {"exclude": ["get_instance_state"]}, "call_context": true}))
    }

    fn profile(dir: &Path, text: &str) -> PathBuf {
        let home = dir.join(".hermes");
        let folder = home.join("profiles").join("vie");
        std::fs::create_dir_all(folder.join("skills")).unwrap();
        std::fs::write(folder.join("config.yaml"), text).unwrap();
        crate::profile_files::set_hands_off(Some(home));
        folder
    }

    #[test]
    fn added_then_taken_away_their_file_comes_back_byte_for_byte() {
        let dir = tempfile::tempdir().unwrap();
        let folder = profile(dir.path(), THEIRS);
        let added = add(&folder, &entry(), "skill v1\n", None).unwrap();
        assert!(added.entry && added.skill.as_deref() == Some("skill v1\n") && added.skill_before.is_none());
        let text = std::fs::read_to_string(folder.join("config.yaml")).unwrap();
        // their comments and order kept, the entry's lines at the end of their mcp_servers block
        assert!(text.starts_with("# Hermes Agent configuration\nbrowser:\n  inactivity_timeout: 120  # mine\n  vault_only: true\nmodel:\n  default: glm  # mine\n"), "{text}");
        assert!(added.vault_only);
        assert!(text.contains("  # my own\n  notion:\n") && text.contains("\n# Skills\nskills:\n  disabled: []\ntools:\n  order_first: []  # mine\n  tool_search:\n    defer:\n    - '!mcp__stealth__navigate'\n"), "{text}");
        assert!(added.tool_search && !added.tool_search_theirs);
        let data = pyyaml::load(&text).unwrap();
        assert_eq!(browser_entry(&data), Some(&entry()));
        assert_eq!(std::fs::read_to_string(skill_path(&folder)).unwrap(), "skill v1\n");
        // again: nothing written
        let modified = std::fs::metadata(folder.join("config.yaml")).unwrap().modified().unwrap();
        let again = add(&folder, &entry(), "skill v1\n", Some(&added)).unwrap();
        assert_eq!(again, added);
        assert_eq!(std::fs::metadata(folder.join("config.yaml")).unwrap().modified().unwrap(), modified);
        remove(&added).unwrap();
        assert_eq!(std::fs::read_to_string(folder.join("config.yaml")).unwrap(), THEIRS);
        assert!(!folder.join("skills").join(SKILL).exists() && folder.join("skills").is_dir());
        assert!(!crate::profile_files::owns_browser(&folder));
        // and again: nothing to take away
        remove(&added).unwrap();
        assert_eq!(std::fs::read_to_string(folder.join("config.yaml")).unwrap(), THEIRS);
    }

    #[test]
    fn a_visible_browser_already_there_is_kept_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let text = THEIRS.replace("  # my own\n", "  stealth:\n    command: podman\n  # my own\n");
        let folder = profile(dir.path(), &text);
        std::fs::create_dir_all(folder.join("skills").join(SKILL)).unwrap();
        std::fs::write(skill_path(&folder), "their skill\n").unwrap();
        let added = add(&folder, &entry(), "skill v1\n", None).unwrap();
        assert!(!added.entry && added.skill.is_none());
        assert_eq!(std::fs::read_to_string(folder.join("config.yaml")).unwrap(), text);
        assert_eq!(std::fs::read_to_string(skill_path(&folder)).unwrap(), "their skill\n");
        remove(&added).unwrap();
        assert_eq!(std::fs::read_to_string(folder.join("config.yaml")).unwrap(), text);
        assert_eq!(std::fs::read_to_string(skill_path(&folder)).unwrap(), "their skill\n");
    }

    #[test]
    fn the_bridges_own_entry_is_taken_over_and_put_back_line_for_line() {
        let dir = tempfile::tempdir().unwrap();
        let text = THEIRS.replace(
            "  # my own\n",
            "  stealth:\n    command: podman\n    args: [exec, -i, bipagents-browser-vie, /opt/stealth/mcp.sh]\n  # my own\n",
        );
        let folder = profile(dir.path(), &text);
        let added = add(&folder, &entry(), "skill v1\n", None).unwrap();
        assert!(added.entry);
        assert_eq!(
            added.entry_before.as_deref(),
            Some("  stealth:\n    command: podman\n    args: [exec, -i, bipagents-browser-vie, /opt/stealth/mcp.sh]\n")
        );
        let on = std::fs::read_to_string(folder.join("config.yaml")).unwrap();
        assert_eq!(browser_entry(&pyyaml::load(&on).unwrap()), Some(&entry()));
        assert!(on.contains("  # my own\n  notion:\n") && on.starts_with("# Hermes Agent configuration\n"), "{on}");
        // again: nothing changes, the old entry still the one written down
        assert_eq!(add(&folder, &entry(), "skill v1\n", Some(&added)).unwrap(), added);
        remove(&added).unwrap();
        assert_eq!(std::fs::read_to_string(folder.join("config.yaml")).unwrap(), text);
        assert!(!crate::profile_files::owns_browser(&folder));
    }

    #[test]
    fn a_tool_search_of_theirs_is_left_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let text = THEIRS.replace("  order_first: []  # mine\n", "  tool_search:\n    defer: [web_search]\n");
        let folder = profile(dir.path(), &text);
        let added = add(&folder, &entry(), "s\n", None).unwrap();
        assert!(!added.tool_search && added.tool_search_theirs);
        assert!(std::fs::read_to_string(folder.join("config.yaml")).unwrap().contains("  tool_search:\n    defer: [web_search]\n"));
        remove(&added).unwrap();
        assert_eq!(std::fs::read_to_string(folder.join("config.yaml")).unwrap(), text);
    }

    #[test]
    fn their_own_keys_in_the_tool_search_it_wrote_are_kept_on_again_and_off() {
        // 8/12, Alex's Wellness on a strict local server: `tools.tool_search.enabled: off` added by hand to the entry the
        // setting wrote; an « on » again (or « off ») wrote or took the whole entry, and their key went with it
        let dir = tempfile::tempdir().unwrap();
        let folder = profile(dir.path(), THEIRS);
        let added = add(&folder, &entry(), "s\n", None).unwrap();
        assert!(added.tool_search);
        let path = folder.join("config.yaml");
        let on = std::fs::read_to_string(&path).unwrap();
        let theirs = on.replace("  tool_search:\n", "  tool_search:\n    enabled: 'off'  # strict server\n    threshold_pct: 3\n");
        std::fs::write(&path, &theirs).unwrap();
        let again = add(&folder, &entry(), "s\n", Some(&added)).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), theirs, "nothing of theirs rewritten");
        let search = |text: &str| pyyaml::load(text).unwrap().get("tools").and_then(|t| t.get("tool_search")).cloned();
        // their defer list changed back to ours by hand elsewhere: written again, their keys kept
        let edited = theirs.replace("    - '!mcp__stealth__navigate'\n", "");
        assert_ne!(edited, theirs);
        std::fs::write(&path, &edited).unwrap();
        add(&folder, &entry(), "s\n", Some(&again)).unwrap();
        let s = search(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(s.get("enabled"), Some(&Yaml::str("off")));
        assert_eq!(s.get("threshold_pct"), Some(&Yaml::Int(3)));
        assert_eq!(s.get("defer"), tool_search_entry().get("defer"));
        // off: only the defer goes, their keys stay
        remove(&again).unwrap();
        let s = search(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(s.get("enabled"), Some(&Yaml::str("off")));
        assert_eq!(s.get("threshold_pct"), Some(&Yaml::Int(3)));
        assert!(s.get("defer").is_none());
    }

    #[test]
    fn an_older_skill_is_put_back_and_one_the_person_changed_stays() {
        let dir = tempfile::tempdir().unwrap();
        let folder = profile(dir.path(), THEIRS);
        std::fs::create_dir_all(folder.join("skills").join(SKILL)).unwrap();
        std::fs::write(skill_path(&folder), "skill v0\n").unwrap();
        let added = add(&folder, &entry(), "skill v1\n", None).unwrap();
        assert_eq!(added.skill_before.as_deref(), Some("skill v0\n"));
        assert!(added.made.is_empty());
        remove(&added).unwrap();
        assert_eq!(std::fs::read_to_string(skill_path(&folder)).unwrap(), "skill v0\n");
        let added = add(&folder, &entry(), "skill v1\n", None).unwrap();
        std::fs::write(skill_path(&folder), "mine now\n").unwrap();
        remove(&added).unwrap();
        assert_eq!(std::fs::read_to_string(skill_path(&folder)).unwrap(), "mine now\n");
        assert_eq!(std::fs::read_to_string(folder.join("config.yaml")).unwrap(), THEIRS);
    }

    #[test]
    fn while_it_is_theirs_only_the_entry_may_change_and_never_flat() {
        let dir = tempfile::tempdir().unwrap();
        let folder = profile(dir.path(), THEIRS);
        let added = add(&folder, &entry(), "s\n", None).unwrap();
        // a reconcile's change: the program after an update passes, anything else of theirs is dropped
        crate::profile_files::edit(&folder.join("config.yaml"), |data| {
            data.insert("agent", Yaml::str("x"));
            let server = data.get_mut("mcp_servers").and_then(|s| s.get_mut("stealth")).unwrap();
            server.insert("command", Yaml::str("/opt/bip-2/bip-browser-mcp"));
        })
        .unwrap();
        let text = std::fs::read_to_string(folder.join("config.yaml")).unwrap();
        assert!(text.contains("command: /opt/bip-2/bip-browser-mcp") && !text.contains("agent: x"), "{text}");
        assert!(text.starts_with("# Hermes Agent configuration\n"));
        remove(&added).unwrap();
        assert_eq!(std::fs::read_to_string(folder.join("config.yaml")).unwrap(), THEIRS);
        // not the setting's any more: the entry can't come back through a reconcile
        crate::profile_files::edit(&folder.join("config.yaml"), |data| {
            crate::profile_files::set_key(data, "mcp_servers.stealth", entry());
        })
        .unwrap();
        assert_eq!(std::fs::read_to_string(folder.join("config.yaml")).unwrap(), THEIRS);
        // a shape not edited line by line (an inline mapping): refused, their file untouched
        let inline = "mcp_servers: {bipagents: {url: x}}\n";
        std::fs::write(folder.join("config.yaml"), inline).unwrap();
        assert!(add(&folder, &entry(), "s\n", None).is_err());
        assert_eq!(std::fs::read_to_string(folder.join("config.yaml")).unwrap(), inline);
        assert!(!crate::profile_files::owns_browser(&folder));
    }

    #[test]
    fn the_writes_wait_for_the_profile_lock() {
        let dir = tempfile::tempdir().unwrap();
        let folder = profile(dir.path(), THEIRS);
        let held = crate::profile_files::lock(&folder).unwrap();
        let other = folder.clone();
        let started = std::time::Instant::now();
        let writer = std::thread::spawn(move || add(&other, &entry(), "s\n", None).map(|_| std::time::Instant::now()));
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert_eq!(std::fs::read_to_string(folder.join("config.yaml")).unwrap(), THEIRS, "written under another's lock");
        drop(held);
        let done = writer.join().unwrap().unwrap();
        assert!(done.duration_since(started) >= std::time::Duration::from_millis(300));
        assert!(std::fs::read_to_string(folder.join("config.yaml")).unwrap().contains("stealth:"));
    }
}
