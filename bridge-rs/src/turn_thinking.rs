//! Automatic thinking (Alex, 9/11, 30/12): where the model can answer without it, a turn whose person waits (a
//! conversation) doesn't think, however hard the message, and one the agent works alone (a routine, a trigger, a task, a
//! sub-agent) thinks at « medium » ([`level`]). Measured on Alex's Sparks with Mistral 5 Flash, 30/12: a hard message
//! 80 s against 5 minutes, one point of 5 lost; a routine marked 4.3 against 3.3, nobody waiting. A level always goes:
//! told nothing, a home server thinks at its own, « high » at every step.
//!
//! Only for an agent whose level the person never chose (agents_admin::chosen_thinking): a chosen level stays the
//! level of every turn. Outside navigation GLM through EUrouter stays on its floor « low » (agents_admin::
//! keeps_thinking_on: « none » makes it answer nothing). Sent as the run's `model_options` (Hermes
//! `_request_reasoning_config`).
//!
//! Never an empty turn: Hermes' empty-answer ladder (patch 0010) asks again without thinking, then without tools, in
//! the same turn; and when a thinking turn still ends without an answer (`record_no_reply`, runs.rs), the agent's
//! next turns don't think for [`NO_REPLY_PAUSE`]. The reasoning text never becomes the reply (Hermes keeps it apart:
//! « Détail du travail »).
//!
//! Bench 2026-11-09 (GLM-5.3 Flash, DeepSeek V4.1 Flash, Alex's Spark): internal/notes/reply-no-selfcorrect.md.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use regex::Regex;
use serde_json::{json, Value};

use crate::config::{AgentConfig, Config};

/// After a thinking turn that ended without an answer, the agent's next turns answer without thinking this long.
pub const NO_REPLY_PAUSE: Duration = Duration::from_secs(30 * 60);

/// Rollback switch for the GLM navigation experiment. The non-browser floor stays low.
pub const GLM_HIGH_NAVIGATION: bool = true;

/// The level of a thinking turn (Hermes' own default for a custom server).
pub const THINKING_TURN: &str = crate::agents_admin::DEFAULT_THINKING;

/// The agents whose last thinking turn ended without an answer, and when.
static NO_REPLY: LazyLock<Mutex<HashMap<String, Instant>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// A turn of `agent` that thought ended without an answer (runs.rs): its next turns answer without thinking for
/// [`NO_REPLY_PAUSE`].
pub fn record_no_reply(agent: &str) {
    NO_REPLY.lock().unwrap_or_else(|e| e.into_inner()).insert(agent.to_string(), Instant::now());
}

/// The runs started as thinking turns that haven't ended yet (bounded: a run whose end never came is dropped first).
static THINKING_RUNS: LazyLock<Mutex<Vec<String>>> = LazyLock::new(|| Mutex::new(Vec::new()));
const THINKING_RUNS_MAX: usize = 256;

/// Run `run_id` was started as a thinking turn (threads/send.rs, msg_queue.rs).
pub fn thinking_run(run_id: &str) {
    let mut runs = THINKING_RUNS.lock().unwrap_or_else(|e| e.into_inner());
    if runs.iter().any(|id| id == run_id) { return; }
    if runs.len() >= THINKING_RUNS_MAX {
        runs.remove(0);
    }
    runs.push(run_id.to_string());
}

/// Whether run `run_id` was started as a thinking turn and goes on (a turn started again for new words thinks too).
pub fn is_thinking_run(run_id: &str) -> bool {
    THINKING_RUNS.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|r| r == run_id)
}

/// Run `run_id` of `agent` ended (runs.rs, its `run.completed`), `answered` whether it said something: a thinking
/// turn without an answer starts the agent's pause without thinking ([`record_no_reply`]).
pub fn run_ended(agent: &str, run_id: &str, answered: bool) {
    let was_thinking = {
        let mut runs = THINKING_RUNS.lock().unwrap_or_else(|e| e.into_inner());
        let at = runs.iter().position(|r| r == run_id);
        at.map(|i| runs.remove(i)).is_some()
    };
    if was_thinking && !answered {
        tracing::warn!(agent, run_id, "thinking turn without an answer: next turns without thinking");
        record_no_reply(agent);
    }
}

/// Whether `agent`'s turns are in their pause without thinking ([`record_no_reply`]).
pub fn paused(agent: &str) -> bool {
    let mut map = NO_REPLY.lock().unwrap_or_else(|e| e.into_inner());
    match map.get(agent) {
        Some(at) if at.elapsed() < NO_REPLY_PAUSE => true,
        Some(_) => {
            map.remove(agent);
            false
        }
        None => false,
    }
}

/// The `model_options` of a thinking turn and of a turn without, for a model with GLM's floor or not (always its
/// floor: see the module's doc).
pub fn options(think: bool, floor: bool) -> Value {
    match (think, floor) {
        (_, true) => json!({"reasoning": {"enabled": true, "effort": crate::agents_admin::GLM_THINKING}}),
        (true, false) => json!({"reasoning": {"enabled": true, "effort": THINKING_TURN}}),
        (false, false) => json!({"reasoning": {"enabled": false}}),
    }
}

/// Explicit navigation, or a request to find/book an offer before any URL is known.
/// Do not count boilerplate appended to background instructions.
pub(crate) fn browser_request(words: &str) -> bool {
    static INTENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(concat!(
        r"(?i)\b(?:ouvre|ouvrir|va sur|navigue|visite|consulte|trouve|cherche|recherche|réserve|reserve|réserver|achète|acheter|propose|choisis|choisir|utilise le navigateur|",
        r"open|visit|browse|go to|find|search|book|buy|suggest|choose|use the browser|suche|öffne|buche|busca|abre|reserva|cerca|apri|prenota|zoek|boek)\b"
    )).unwrap());
    static OFFER: LazyLock<Regex> = LazyLock::new(|| Regex::new(
        r"(?i)\b(?:bus|train|vol|flight|ticket|billet|hôtel|hotel|room|chambre|logement|zimmer|flug|vuelo|habitacion|camera|kamer|trajet)\b"
    ).unwrap());
    // The runtime stamps the request before building its tool catalogue.
    // Drop that first line only, then ignore instructions appended to tasks.
    let words = words.trim_start();
    let words = words.strip_prefix(crate::dates::now::OPEN)
        .and_then(|line| line.split_once("-->")).map_or(words, |(_, request)| request);
    let request = words.split("<!--bip:task-rules").next().unwrap_or_default();
    INTENT.is_match(request) && (crate::browsers::wants_browser(request) || OFFER.is_match(request))
}

/// Absent when the person chose a level. The runtime latches this override on the
/// first browser step, independently of catalogue size and intermediate tools.
pub(crate) fn browser_reasoning(agent: &str, auto: Option<crate::agents_admin::AutoThinking>) -> Option<Value> {
    let auto = auto?;
    let floor = auto.floor;
    if (auto.glm && !GLM_HIGH_NAVIGATION) || paused(agent) {
        return Some(options(false, floor)["reasoning"].clone());
    }
    // (at home « medium »: Mistral 5 Flash, 30/12, finds as well as at « high », in fewer steps)
    Some(json!({"enabled":true, "effort": if floor { "high" } else { THINKING_TURN }}))
}

/// The run's `model_options` for a turn of `agent` whose person wrote `words` (`phone`: the phone's decision), or
/// None: the agent's own level (the person chose one, or its model is not one the bridge sets: an agent set up by
/// hand, a provider of its own).
pub fn turn_options(config: &Config, agent: &AgentConfig, words: &str, phone: Option<bool>) -> Option<Value> {
    let auto = crate::agents_admin::auto_thinking(config, agent)?;
    let mut result = options(false, auto.floor);
    if phone.is_none() {
        if let Some(level) = browser_reasoning(&agent.name, Some(auto)) {
            if crate::agent_runtime::is_enabled(Some(config), &agent.name) {
                // (the page opens in a task: the turn that starts it keeps its own level)
                result["browser_reasoning"] = level;
            } else if browser_request(words) {
                result["reasoning"] = level;
            }
        }
    }
    Some(result)
}

/// The level of a turn the bridge starts, `alone` or not, where the model can answer without thinking (None: a level the
/// person chose, a model with a floor).
pub(crate) fn level(config: &Config, agent: &AgentConfig, alone: bool) -> Option<Value> {
    crate::agents_admin::auto_thinking(config, agent).filter(|auto| !auto.floor).map(|_| options(alone, false)["reasoning"].clone())
}

/// Whether a run's `model_options` asked for thinking above GLM's floor (a thinking turn of [`options`]).
pub fn thought(options: Option<&Value>) -> bool {
    options
        .and_then(|o| o.get("reasoning"))
        .is_some_and(|r| r.get("enabled") != Some(&json!(false)) && matches!(r["effort"].as_str(), Some(THINKING_TURN | "high")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigation_uses_high_and_flash_chat_stays_low() {
        let data = crate::agents_admin::pyyaml::load("model:\n  provider: custom\n  default: deepseek-v4.1-flash-1214\n  base_url: https://api.eurouter.ai/api/v1\n").unwrap();
        let auto = crate::agents_admin::auto_thinking_of(&data, None).unwrap();
        assert!(auto.floor && !auto.glm);
        assert!(browser_request("Trouve-moi un bus Grenoble–Lyon demain"));
        assert!(browser_request("Open the browser"));
        assert!(browser_request("<!--bip:now 10:00, Europe/Paris (UTC+01:00)-->\nOpen the browser"));
        assert!(browser_request("Choisis une chambre pour un adulte"));
        assert!(!browser_request("<!--bip:now 10:00-->\nMerci\n<!--bip:task-rules open the browser -->"));
        assert!(!browser_request("Merci <!--bip:task-rules use the browser -->"));
        assert_eq!(options(false, auto.floor)["reasoning"]["effort"], "low");
        for text in ["Merci pour le lien https://example.com", "C’est quoi ce site ?", "Tu connais example.org ?"] {
            assert!(!browser_request(text), "{text}");
        }
        assert_eq!(browser_reasoning("travel", Some(auto)).unwrap()["effort"], "high");
        assert!(thought(Some(&json!({"reasoning":{"effort":"high"}}))));
    }

    #[test]
    fn navigation_preserves_the_floor_and_explicit_levels() {
        let glm = Some(crate::agents_admin::AutoThinking { floor: true, glm: true });
        assert_eq!(browser_reasoning("glm", glm).unwrap()["effort"], if GLM_HIGH_NAVIGATION { "high" } else { "low" });
        record_no_reply("glm-paused");
        assert_eq!(browser_reasoning("glm-paused", glm).unwrap()["effort"], "low");
        assert_eq!(options(false, true)["reasoning"]["effort"], "low");
        assert_eq!(browser_reasoning("chosen", None), None);
        let home = Some(crate::agents_admin::AutoThinking { floor: false, glm: false });
        assert_eq!(browser_reasoning("home", home).unwrap()["effort"], "medium");
    }

    #[test]
    fn empty_navigation_turn_pauses_high_reasoning() {
        thinking_run("unanswered-nav");
        run_ended("nav-empty", "unanswered-nav", false);
        let auto = crate::agents_admin::AutoThinking {floor:false, glm:false};
        assert_eq!(browser_reasoning("nav-empty", Some(auto)).unwrap()["enabled"], false);
    }

    #[test]
    fn the_options_of_each_kind_of_turn() {
        assert_eq!(options(true, false), json!({"reasoning": {"enabled": true, "effort": "medium"}}));
        // GLM through EUrouter: its floor on every turn (« none » makes it answer nothing, « medium » slower only)
        assert_eq!(options(true, true), json!({"reasoning": {"enabled": true, "effort": "low"}}));
        assert_eq!(options(false, false), json!({"reasoning": {"enabled": false}}));
        assert_eq!(options(false, true), json!({"reasoning": {"enabled": true, "effort": "low"}}));
        assert!(thought(Some(&options(true, false))));
        assert!(!thought(Some(&options(true, true))));
        assert!(!thought(Some(&options(false, true))));
        assert!(!thought(Some(&options(false, false))));
        assert!(!thought(None));
    }

    #[test]
    fn automatic_only_when_the_person_never_chose_a_level() {
        use crate::agents_admin::{auto_thinking_of, pyyaml, AutoThinking};
        let eu = "model:\n  provider: custom\n  default: glm-5.3-flash\n  base_url: https://api.eurouter.ai/api/v1\n";
        let spark = "model:\n  provider: custom\n  default: GLM-5.3-Flash-EXL3\n  base_url: http://sparks:8888/v1\n";
        let load = |s: &str| pyyaml::load(s).unwrap();
        assert_eq!(auto_thinking_of(&load(eu), None), Some(AutoThinking { floor: true, glm: true }));
        // Local GLM keeps its own automatic policy.
        assert_eq!(auto_thinking_of(&load(spark), None), Some(AutoThinking { floor: false, glm: true }));
        // nor does DeepSeek think on a simple message there (Alex, 25/12)
        let deepseek = spark.replace("GLM-5.3-Flash-EXL3", "DeepSeek-V4.1-Flash-1214");
        assert_eq!(auto_thinking_of(&load(&deepseek), None), Some(AutoThinking { floor: false, glm: false }));
        // Hermes' template « medium » and GLM's floor are not the person's
        let medium = format!("{spark}agent:\n  reasoning_effort: medium\n");
        assert_eq!(auto_thinking_of(&load(&medium), None), Some(AutoThinking { floor: false, glm: true }));
        let low = format!("{eu}agent:\n  reasoning_effort: low\n");
        assert_eq!(auto_thinking_of(&load(&low), None), Some(AutoThinking { floor: true, glm: true }));
        // a chosen level stays every turn's
        assert_eq!(auto_thinking_of(&load(spark), Some("none")), None);
        assert_eq!(auto_thinking_of(&load(eu), Some("medium")), None);
        // a level only a person writes, from before the record
        let high = format!("{spark}agent:\n  reasoning_effort: high\n");
        assert_eq!(auto_thinking_of(&load(&high), None), None);
        let none = format!(
            "{spark}agent:\n  reasoning_effort: none\nproviders:\n  bipagents-thinking:\n    api: http://sparks:8888/v1\n"
        );
        assert_eq!(auto_thinking_of(&load(&none), None), None);
        // a model the bridge doesn't set
        assert_eq!(auto_thinking_of(&load("model:\n  provider: openrouter\n  default: x\n"), None), None);
    }

    #[test]
    fn a_thinking_run_that_ends_without_an_answer_pauses_its_agent() {
        thinking_run("run-a");
        run_ended("t-ended", "run-a", true);
        assert!(!paused("t-ended"), "answered");
        run_ended("t-ended", "run-b", false);
        assert!(!paused("t-ended"), "not a thinking turn");
        thinking_run("run-c");
        run_ended("t-ended", "run-c", false);
        assert!(paused("t-ended"));
        assert!(!THINKING_RUNS.lock().unwrap().iter().any(|r| r == "run-a" || r == "run-c"));
    }

    #[test]
    fn a_thinking_turn_without_an_answer_pauses_thinking() {
        record_no_reply("t-pause");
        assert!(paused("t-pause") && !paused("t-other"));
        // the pause ends
        NO_REPLY.lock().unwrap().insert("t-pause".into(), Instant::now() - NO_REPLY_PAUSE - Duration::from_secs(1));
        assert!(!paused("t-pause"));
    }
}
