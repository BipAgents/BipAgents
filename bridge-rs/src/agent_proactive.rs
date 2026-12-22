//! « Initiative » (proactive agents, part 2; passation-pro briefs/design-agents-proactifs.md §2, Alex 22/11): three
//! levels, « Éteinte · Basique · Intelligente ». Since 1.2 (Alex 28/11: retired from the agent's page, « toujours sur
//! intelligent »), every agent of the person's own works at « Intelligente » ([`DEFAULT`]): any offer it can really do
//! here, checked by the bridge (offer_ideas.rs), its day's passes under the place's cap (`[proactive] passes_cap`,
//! 0.10 € a month). The 1.1 levels are dropped once at start ([`forget_levels`]); the levels stay in the code for the
//! agents other people talk to (always off) and the tests.
//!
//! An agent other people talk to (the family's agent, a project agent, an agent shared with a relative or linked with
//! another household's agents: vault.rs `others_facing`) never suggests anything on its own.
//!
//! Gone with 1.2: `PUT /v1/agents/{agent_id}/proactive` and the agent's « arrête de me proposer des choses »
//! (`proactive_off`). `GET /v1/agents/{agent_id}/settings` still gives `proactive: {level, smart_ok}` (« smart »).
//!
//! What follows the level: the tools that propose without being asked (`PROPOSING_TOOLS`: `plan_propose`,
//! `offer_act`) are listed only while it is not off (agent_tools.rs `own_tools`), and kept in view then (tool_diet.rs);
//! its personality gets the level's rule (`with_block`, agents_admin.rs `soul_text`).
//!
//! No Python counterpart.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::config::{AgentConfig, Config};
use crate::py;

/// An agent's « Initiative ».
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Off,
    Basic,
    Smart,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Level::Off => "off",
            Level::Basic => "basic",
            Level::Smart => "smart",
        }
    }

    fn parse(text: &str) -> Option<Level> {
        match text {
            "off" => Some(Level::Off),
            "basic" => Some(Level::Basic),
            "smart" => Some(Level::Smart),
            _ => None,
        }
    }
}

/// Every agent of the person's own: « Intelligente », fixed since 1.2 (Alex 28/11: « Initiative » retired from the
/// agent's page, « toujours sur intelligent »). Its day's passes stay under the place's cap (offer_ideas.rs
/// `[proactive] passes_cap`, 0.10 € a month).
pub const DEFAULT: Level = Level::Smart;

/// The tools that propose without being asked: a plan (plans.rs) and an offer to act (the offers). Not listed for an
/// agent that is off or that other people talk to.
pub const PROPOSING_TOOLS: [&str; 2] = ["plan_propose", "offer_act"];

/// The models whose smart offers passed the bench (§3b.8, the bench 10b): their agents' `smart_ok`. None yet.
pub const SMART_BENCHED: [&str; 0] = [];

/// What the 409 says (the apps show their own words: « Cet agent parle à d'autres personnes… »).
pub const OTHERS_FACING: &str = "others_facing";

static LOCK: Mutex<()> = Mutex::new(());

/// The personality's block while « Éteinte » (« Il ne propose rien de lui-même. Il fait ce que tu lui demandes. »):
/// the bridge's rules that let it propose of its own idea (souls.rs LONG_WORK_RULE « the idea comes from you »,
/// FAMILY_RULE, PROJECT_RULE, the compact rules' « your own idea: ask first », the guide's suggest_switch and
/// propose_profile) held back; what the person asks, as usual. Alex 22/11 (« Oui, les 4 »): a follow-up tied to what
/// they just asked stays (« Je l'envoie ? »), only unrelated offers go; a routine they wrote to get ideas is their
/// request; the app's feature suggestions (feature_tips.rs) are the app's, passed on. Review 2: it never holds back
/// PLAIN_RULE's « what you propose instead » nor CARE_RULE. In English, the same words each time (the prompt cache).
pub const BLOCK_START: &str = "<!-- bipagents:initiative -->";
pub const BLOCK_END: &str = "<!-- /bipagents:initiative -->";
pub const OFF_RULE: &str = "Your person turned your « Initiative » off: you suggest nothing on your own. Only when they \
ask for it, never as your own idea: a background task (start_task), a message for their family (tell_family), a \
project agent, another agent to continue with (suggest_switch), a role for yourself (propose_profile), or anything \
unrelated to what they asked. Everything they ask, you still do as usual, and you may still ask a follow-up question \
tied to it (« Je l'envoie ? », « Je le mets aussi dans ton agenda ? »). Their own requests count, a routine they \
wrote to get ideas from you included. This holds back none of your other rules: when something can't be done you \
still say what you propose instead, and someone in danger still gets your care and their crisis line. The app's own \
suggestions the bridge hands you in a note are not yours: pass them on as the note says.";

/// The personality's block while « Basique » or « Intelligente » (bench 1.1, Alex's A of 24/11): the same advice as
/// the tools' descriptions, where the models never followed it alone (3 cards in 48 useful cases; DeepSeek asked in
/// words « Tu veux que je te mette un rappel ? » 11 times of 16). Short (115 to 120 tokens measured, 35 more when
/// smart: a call is about 19 000), in English, the same words each time (the prompt cache).
pub const BASIC_RULE: &str = "Your « Initiative » is on. When your person speaks of something to come in their own \
life (an appointment, a trip, a habit), end with the card, not a question in words (« Tu veux que je te mette un \
rappel ? »): plan_propose for its reminders, offer_act for one reminder or event. Not for the past, a « maybe », \
someone else's life, or what they just declined. Add to their calendar only when asked; else offer it.";
/// What « Intelligente » adds to `BASIC_RULE`.
pub const SMART_RULE: &str = "Also end with one offer_act for a clear next step you can really do here (a page, a \
draft, a routine), when it clearly helps; the weather or a search: look it up and say it.";

/// The personality without the block.
pub fn split_block(soul: &str) -> (String, bool) {
    let (Some(start), Some(end)) = (soul.find(BLOCK_START), soul.find(BLOCK_END)) else {
        return (soul.to_string(), false);
    };
    if end < start {
        return (soul.to_string(), false);
    }
    (format!("{}{}", soul[..start].trim_end(), &soul[end + BLOCK_END.len()..]), true)
}

/// The personality with its level's block (agents_admin.rs `soul_text`): `OFF_RULE` while off, `BASIC_RULE` (and
/// `SMART_RULE`) while it proposes; none for an agent other people talk to.
pub fn with_block(config: &Config, agent: &str, soul: &str) -> String {
    let (body, _) = split_block(soul);
    if !has_setting(config, agent) {
        return body;
    }
    let rule = match level(config, agent) {
        Level::Off => OFF_RULE.to_string(),
        Level::Basic => BASIC_RULE.to_string(),
        Level::Smart => format!("{BASIC_RULE} {SMART_RULE}"),
    };
    let preferences = if rule == OFF_RULE { "" } else {
        "\nIf they dislike daily ideas, however phrased, silently call daily_ideas_settings with offer_stop. No preamble. It asks Yes/No. Only a global switch exists. Use resume for an explicit restart. Skip if already saved."
    };
    format!("{}\n\n{BLOCK_START}\n{rule}{preferences}\n{BLOCK_END}\n", body.trim_end())
}

/// The level changed: its personality follows (the block in or out) and its ongoing conversations take it from their
/// next turn; its tools' list too, when it changed (`tools_before`: the list before), so its Hermes fetches it again.
pub async fn after_change(config: std::sync::Arc<Config>, agent: &str, tools_before: Option<Vec<Value>>) {
    let Some(agent) = config.agent(Some(agent)).cloned() else { return };
    match crate::agents_admin::render_soul(&config, &agent) {
        Ok(true) => crate::agents_admin::refresh_prompts_soon(
            config.clone(),
            agent.clone(),
            crate::agents_admin::default_run(),
        ),
        Ok(false) => {}
        Err(exc) => tracing::warn!(target: "bipbridge::agents", agent = %agent.name, error = %format!("{exc:#}"), "personality not rendered"),
    }
    if tools_before.as_ref() != Some(&crate::agent_tools::tools_for(&config, &agent)) {
        if let Err(exc) = crate::agent_tools::register(&config, &agent, &crate::agents_admin::default_run()).await {
            tracing::warn!(target: "bipbridge::agents", agent = %agent.name, error = %exc, "agent tools not registered");
        }
    }
}

fn path(config: &Config) -> PathBuf {
    PathBuf::from(config.data_dir()).join("agent_proactive.json")
}

/// A deleted agent's level goes with it (erase.rs).
pub(crate) fn erase(config: &Config, gone: &crate::erase::Gone) -> std::io::Result<()> {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    crate::erase::book(&path(config), gone, &[], &["levels"])
}

/// The levels the person changed, by agent (« basic » is never kept: it is the default).
fn read(config: &Config) -> BTreeMap<String, Level> {
    let text = std::fs::read_to_string(path(config)).unwrap_or_default();
    let levels = serde_json::from_str::<Value>(&text).ok().and_then(|v| v.get("levels").cloned());
    match levels {
        Some(Value::Object(map)) => map
            .into_iter()
            .filter_map(|(agent, level)| Some((agent, Level::parse(level.as_str()?)?)))
            .filter(|(_, level)| *level != DEFAULT)
            .collect(),
        _ => BTreeMap::new(),
    }
}

/// Whether `agent` has the setting: not an agent other people talk to.
pub fn has_setting(config: &Config, agent: &str) -> bool {
    !crate::vault::others_facing(config, agent)
}

/// The level `agent` works at now: an agent other people talk to never suggests anything on its own (off).
pub fn level(config: &Config, agent: &str) -> Level {
    if !has_setting(config, agent) {
        return Level::Off;
    }
    read(config).get(agent).copied().unwrap_or(DEFAULT)
}

/// Whether `agent` may suggest anything on its own (plans, offers, its own ideas of background tasks).
pub fn proposes(config: &Config, agent: &str) -> bool {
    level(config, agent) != Level::Off
}

/// Keeps `agent`'s level: the one it had before.
pub fn set_level(config: &Config, agent: &str, level: Level) -> std::io::Result<Level> {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut levels = read(config);
    let before = levels.get(agent).copied().unwrap_or(DEFAULT);
    if before == level {
        return Ok(before);
    }
    if level == DEFAULT {
        levels.remove(agent);
    } else {
        levels.insert(agent.to_string(), level);
    }
    let file = path(config);
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let shown: serde_json::Map<String, Value> =
        levels.iter().map(|(agent, level)| (agent.clone(), json!(level.as_str()))).collect();
    let temporary = file.with_extension("tmp");
    py::write_with_mode(&temporary.to_string_lossy(), py::dumps(&json!({"levels": shown})).as_bytes(), 0o600)?;
    std::fs::rename(&temporary, &file)?;
    // the only line of the log: no words of the person's
    tracing::info!(target: "bipbridge::agents", "proactive {} → {} · agent {agent}", before.as_str(), level.as_str());
    Ok(before)
}

/// Whether `agent`'s model passed the smart offers' bench (`SMART_BENCHED`).
pub fn smart_ok(config: &Config, agent: &AgentConfig) -> bool {
    let model = crate::agents_admin::read_model(config, agent);
    let name = model.as_ref().and_then(|m| m.get("name")).and_then(Value::as_str).unwrap_or("");
    !name.is_empty() && SMART_BENCHED.contains(&name)
}

/// `proactive` in the agent's settings (agents_admin.rs `read_settings`); None for an agent other people talk to.
pub fn view(config: &Config, agent: &AgentConfig) -> Option<Value> {
    has_setting(config, &agent.name)
        .then(|| json!({"level": level(config, &agent.name).as_str(), "smart_ok": smart_ok(config, agent)}))
}

/// `tools` as `agent` has them at its level (agent_tools.rs `own_tools`): the proposing ones out while other people
/// talk to it (1.2: no « arrête de me proposer des choses » any more, its « Initiative » is fixed).
pub fn keep_tools(config: &Config, agent: &str, tools: &mut Vec<Value>) {
    if !proposes(config, agent) {
        tools.retain(|t| !t.get("name").and_then(Value::as_str).is_some_and(|n| PROPOSING_TOOLS.contains(&n)));
    }
}

/// The 1.1 levels, dropped once at start (tool_access.rs `at_start`): every agent « Intelligente ». Whether there were
/// any.
pub fn forget_levels(config: &Config) -> bool {
    let file = path(config);
    let had = file.exists();
    if had {
        let _ = std::fs::remove_file(&file);
        tracing::info!(target: "bipbridge::agents", "proactive: every agent smart (1.2)");
    }
    had
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config_in(dir: &std::path::Path) -> Config {
        let mut config = Config::with_key("k");
        config.outbox.db_path = dir.join("bridge.db").to_string_lossy().into_owned();
        for name in ["vie", "budget"] {
            config.agents.insert(name.into(), AgentConfig { name: name.into(), ..Default::default() });
        }
        config
    }

    fn names(tools: &[Value]) -> Vec<&str> {
        tools.iter().filter_map(|t| t["name"].as_str()).collect()
    }

    /// A project agent (project_agent.rs): one other people talk to.
    fn make_project(config: &Config, agent: &str) {
        let file = PathBuf::from(config.data_dir()).join("project-agents.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(
            &file,
            json!({"projects": {agent: {"name": "Lisbonne", "ends": 1.0e10, "archived": null}}}).to_string(),
        )
        .unwrap();
        assert!(crate::project_agent::is_project(config, agent), "the test's project file is not the bridge's");
    }

    #[test]
    fn the_default_level_is_smart_everywhere() {
        let dir = tempfile::tempdir().unwrap();
        let config = config_in(dir.path());
        assert_eq!(level(&config, "vie"), Level::Smart);
        assert_eq!(level(&config, "an-agent-made-before-this-setting"), Level::Smart);
        assert!(proposes(&config, "vie"));
        assert_eq!(view(&config, &config.agents["vie"]).unwrap(), json!({"level": "smart", "smart_ok": false}));
        assert!(!path(&config).exists(), "nothing written");
    }

    #[test]
    fn absent_for_agents_others_use() {
        let dir = tempfile::tempdir().unwrap();
        let config = config_in(dir.path());
        set_level(&config, "budget", Level::Smart).unwrap();
        make_project(&config, "budget");
        assert!(!has_setting(&config, "budget"));
        assert_eq!(view(&config, &config.agents["budget"]), None);
        // whatever was kept, it never suggests anything on its own
        assert_eq!(level(&config, "budget"), Level::Off);
        assert!(!proposes(&config, "budget"));
        let mut tools = vec![json!({"name": "plan_propose"}), json!({"name": "create_page"})];
        keep_tools(&config, "budget", &mut tools);
        assert_eq!(names(&tools), ["create_page"], "no proposing tool");
    }

    /// 1.2 (red before: « Basique » by default, an « arrête de me proposer » tool): every agent of the person's own
    /// « Intelligente », no tool to turn it off, the 1.1 levels dropped once.
    #[test]
    fn every_agent_is_smart_and_the_old_levels_go() {
        let dir = tempfile::tempdir().unwrap();
        let config = config_in(dir.path());
        assert_eq!((level(&config, "vie"), level(&config, "budget")), (Level::Smart, Level::Smart));
        let mut tools = vec![json!({"name": "plan_propose"}), json!({"name": "create_page"}), json!({"name": "offer_act"})];
        keep_tools(&config, "vie", &mut tools);
        assert_eq!(names(&tools), ["plan_propose", "create_page", "offer_act"]);
        set_level(&config, "vie", Level::Off).unwrap();
        assert!(forget_levels(&config) && !path(&config).exists());
        assert_eq!(level(&config, "vie"), Level::Smart);
        assert!(!forget_levels(&config));
    }

    /// Review 1 (B2): « Éteinte » holds back what the bridge's rules let it propose of its own idea today: its
    /// personality gets the block; basic, smart or an agent others talk to: none; the person's own words untouched.
    #[test]
    fn off_holds_back_its_own_ideas_in_its_personality() {
        let dir = tempfile::tempdir().unwrap();
        let config = config_in(dir.path());
        let soul = "Tu es Vie.\n\n<!-- bipagents:language -->\nWrite in French.\n<!-- /bipagents:language -->\n";
        // basic and smart: their own block since bench 1.1 (`its_level_s_rule_says_when_to_make_the_card`)
        assert!(with_block(&config, "vie", soul).contains(BASIC_RULE));
        set_level(&config, "vie", Level::Off).unwrap();
        let off = with_block(&config, "vie", soul);
        assert!(off.starts_with(soul.trim_end()) && off.ends_with(&format!("{BLOCK_START}\n{OFF_RULE}\n{BLOCK_END}\n")));
        assert_eq!(with_block(&config, "vie", &off), off, "once");
        for own_idea in ["start_task", "tell_family", "project agent", "Only when they", "never as your own idea"] {
            assert!(OFF_RULE.contains(own_idea), "{own_idea}");
        }
        assert!(OFF_RULE.contains("Everything they ask, you still do"));
        // back on: the off rule out, the basic one in; the personality the person edits never shows either
        set_level(&config, "vie", Level::Basic).unwrap();
        let on = with_block(&config, "vie", &off);
        assert!(!on.contains(OFF_RULE) && on.contains(BASIC_RULE));
        assert_eq!(split_block(&off), (soul.to_string(), true));
        assert_eq!(split_block(&on), (soul.to_string(), true));
        // an agent others talk to: no setting, no block (its own rules close it: family_agent.rs, project_agent.rs)
        set_level(&config, "budget", Level::Off).unwrap();
        make_project(&config, "budget");
        assert_eq!(with_block(&config, "budget", soul), soul);
    }

    /// Bench 1.1 (24/11, problem 2, Alex's A): the models never made the card on their own with the advice only in the
    /// tools' descriptions (GLM 2 of 16 useful cases, DeepSeek 0, the Spark 1; DeepSeek asked in words 11 times). Its
    /// level's rule is in its personality: off nothing of it; basic the plans and reminders, and the card instead of
    /// the question; smart the offers too. Short: about 150 tokens at most for both (a call is about 19 000).
    #[test]
    fn its_level_s_rule_says_when_to_make_the_card() {
        let dir = tempfile::tempdir().unwrap();
        let config = config_in(dir.path());
        let soul = "Tu es Vie.\n";
        set_level(&config, "vie", Level::Basic).unwrap(); // (a stored level of before: 1.2 is « Intelligente »)
        let basic = with_block(&config, "vie", soul);
        assert!(basic.contains(BASIC_RULE) && !basic.contains(SMART_RULE) && !basic.contains(OFF_RULE));
        for words in ["plan_propose", "offer_act", "not a question in words", "« Tu veux que je te mette un rappel ? »",
                      "Not for the past", "Add to their calendar only when asked"] {
            assert!(BASIC_RULE.contains(words), "{words}");
        }
        set_level(&config, "vie", Level::Smart).unwrap();
        let smart = with_block(&config, "vie", soul);
        assert!(smart.contains(BASIC_RULE) && smart.contains(SMART_RULE));
        assert!(SMART_RULE.contains("offer_act"));
        set_level(&config, "vie", Level::Off).unwrap();
        let off = with_block(&config, "vie", soul);
        assert!(!off.contains("plan_propose") && !off.contains(SMART_RULE));
        // about 4 characters a token in English: ~150 tokens for both at most
        assert!(BASIC_RULE.len() + SMART_RULE.len() < 4 * 150, "{}", BASIC_RULE.len() + SMART_RULE.len());
        // an agent other people talk to: none
        set_level(&config, "budget", Level::Basic).unwrap();
        make_project(&config, "budget");
        assert_eq!(with_block(&config, "budget", soul), soul);
    }

    /// Alex 22/11 (« Oui, les 4 »), what « Éteinte » holds back and what it doesn't, each case in the block's words.
    #[test]
    fn off_alex_s_four_answers_in_the_block() {
        // 1. the app's own feature suggestions stay in every state: not the agent's idea, it passes them on
        assert!(OFF_RULE.contains("The app's own suggestions the bridge hands you in a note are not yours: pass them on"));
        // 2. the guide's switch to another agent and a role it would give itself: withheld
        assert!(OFF_RULE.contains("another agent to continue with (suggest_switch)"));
        assert!(OFF_RULE.contains("a role for yourself (propose_profile)"));
        // 3. a follow-up tied to what they asked stays (« Je l'envoie ? »); an offer unrelated to it goes
        assert!(OFF_RULE.contains("a follow-up question tied to it"));
        assert!(OFF_RULE.contains("« Je l'envoie ? »") && OFF_RULE.contains("« Je le mets aussi dans ton agenda ? »"));
        assert!(OFF_RULE.contains("anything unrelated to what they asked"));
        // 4. a routine they wrote to get ideas from them is their request
        assert!(OFF_RULE.contains("a routine they wrote to get ideas from you included"));
        // review 2: never over the other rules: what it proposes instead when a request can't be done (PLAIN_RULE),
        // its care for someone in danger (CARE_RULE)
        assert!(OFF_RULE.contains("This holds back none of your other rules"));
        assert!(OFF_RULE.contains("you still say what you propose instead"));
        assert!(crate::souls::PLAIN_RULE.contains("what you propose instead"));
        assert!(OFF_RULE.contains("someone in danger still gets your care and their crisis line"));
        assert!(crate::souls::CARE_RULE.contains("crisis line"));
        assert!(!OFF_RULE.contains("whatever your other rules say") && !OFF_RULE.contains("don't offer what else"));
    }

    #[test]
    fn smart_ok_only_for_a_benched_model() {
        let dir = tempfile::tempdir().unwrap();
        let config = config_in(dir.path());
        // no model has passed the bench yet (§3b.8): « Intelligente » stays possible, with the apps' grey line
        assert!(!smart_ok(&config, &config.agents["vie"]));
    }

    #[test]
    fn the_contract_s_levels_and_texts_are_these() {
        let text = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../contracts/proactive/cases.json"),
        )
        .unwrap();
        let cases: Value = serde_json::from_str(&text).unwrap();
        let levels: Vec<&str> = cases["levels"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
        assert_eq!(levels, [Level::Off.as_str(), Level::Basic.as_str(), Level::Smart.as_str()]);
        // (1.1's contract says « basic » by default: 1.2 is « smart », fixed, and the apps no longer read it)
        for case in cases["put"].as_array().unwrap() {
            if case["status"] == json!(409) {
                assert_eq!(case["answer"], json!({"detail": OTHERS_FACING}));
            }
        }
        for case in cases["settings"].as_array().unwrap() {
            if let Some(level) = case["proactive"]["level"].as_str() {
                assert!(Level::parse(level).is_some(), "{case}");
                assert_eq!(case["proactive"]["smart_ok"], json!(false), "no model benched yet: {case}");
            }
        }
    }
}
