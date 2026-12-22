//! Token diet, phase 2 (2026-10-26, « ranger, pas retirer »): what each agent's Hermes shows the model on every call,
//! by kind of agent. Nothing is taken away: a tool the kind rarely needs goes behind Hermes' tool search
//! (`tool_search` → `tool_describe` → `tool_call`) instead of costing its whole schema on each call, and the bridge
//! tools the kind uses often come out of it, so the agent stops spending a discovery round-trip (a full call each)
//! before using them. Measured on 2026-10-24 (scripts/token-lab): ≈ 19.3k input tokens per call, 11.8k of them the
//! schemas of 22 Hermes core tools, and 40 of 126 tool calls were discovery.
//!
//! Written in each agent's profile (`config.yaml`):
//! - `tools.tool_search.defer`: Hermes' own default list (an explicit list replaces it), the core tools the kind
//!   defers, and `!mcp__bipagents__<tool>` for the bridge tools kept direct (Hermes patch 0009; without it those
//!   entries match nothing and the bridge tools simply stay behind the search, as before). `!bipagents` marks the
//!   list as this bridge's: a list the person wrote is left alone.
//! - `skills.compact_categories`: Hermes' bundled skill categories the kind rarely needs, listed by name only in the
//!   system prompt (patch 0009); they still load with `skill_view`.
//! - the visible browser's MCP server without its resource and prompt helpers (4 entries of the search's catalog the
//!   agents never use).
//! - `agent.instructions_as_note`: a run's `instructions` come in a note on its message, not at the end of the
//!   system prompt (Hermes patch 0023; prompt cache audit 2026-11-03, #3).
//! - `clarify` in `platform_toolsets.api_server` (`with_clarify`): the app's question card needs it, Hermes 0.22.5's
//!   API toolset leaves it out; with it, an hour for a question's answer (`agent.clarify_timeout` and the legacy
//!   `clarify.timeout`: Hermes 0.23 waits 90 s and its config migration v53 lowers an hour to that).
//!
//! - `tools.order_first` ([`COMMON_FIRST`]): the tools every agent has, first in the model's tool list, in one fixed
//!   order (Hermes patch 0022), then the agent's own sorted. The list is fixed per kind of agent: nothing in it
//!   follows the person's history (cache audit 2026-11-03, #1: each agent's first call read nothing from the cache,
//!   its list differing from the others' at the 2nd tool, and from another person's by what their model called lately).
//!
//! The kind: the guide, else the kind whose starting personality the agent's SOUL.md still has, else the category of
//! its Bip in the apps, else « custom ». Applied whenever the bridge gives an agent its tools (`agent_tools::register`:
//! at start for every agent — the migration of existing ones — and when a tool is shared or turned on), and when the
//! vault's items change (its tools come out of the search only for an agent that holds one).

use std::path::PathBuf;

use serde_json::Value;

use crate::agents_admin::pyyaml::Yaml;
use crate::config::{AgentConfig, Config};

/// Hermes 0.23.5's `tools.tool_search.defer` default (hermes_cli/config_defaults.py): kept, since an explicit list
/// replaces it wholesale. Its `browser_vault` is a `VAULT_TOOLS` entry here, its `text_to_speech` an
/// `ALWAYS_DEFERRED` one.
pub const HERMES_DEFAULT_DEFERRED: [&str; 19] = [
    "computer_use",
    "session_search",
    "image_generate",
    "todo_list",
    "process_manage",
    "cronjob_manage",
    // behind the search by default since Hermes 0.23.5 (was in view, second of `COMMON_FIRST`); never there for the
    // bridge's agents anyway: their profiles turn Hermes' connectors off (`with_diet`)
    "manage_connections",
    "drive_preview",
    "gui_tour",
    "desktop_preview",
    "annotate_preview",
    "manage_catalog",
    "show_tip",
    "desktop_project",
    "close_terminal",
    "set_theme",
    "read_terminal",
    "read_window_below",
    "focus_pane",
];

/// Hermes' default-deferred tools kept in view for every kind: `todo_list`, the task list the apps show as the turn's
/// « Étapes » card (steps.rs, `souls::STEPS_RULE`): behind the search, each turn that keeps one spent a discovery
/// round-trip first (6/11).
pub const KEPT_IN_VIEW: [&str; 1] = ["todo_list"];

/// Marks a defer list as written by this bridge (a `!name` that is no tool).
pub const MARK: &str = "!bipagents";

/// Deferred for every kind: sub-agents (the bridge's background tasks do long work: `start_task`), Hermes' own
/// speech (the bridge's `create_audio` speaks with the agent's voice).
pub const ALWAYS_DEFERRED: [&str; 2] = ["delegate_task", "text_to_speech"];

/// Hermes' vault tool (one `browser_vault` with an `action`, patch 0007): direct only for an agent that holds an item
/// of the vault.
pub const VAULT_TOOLS: [&str; 1] = ["browser_vault"];

/// Writing skills: direct only for an agent that has written some (it keeps doing so).
pub const SKILL_WRITING: &str = "skill_manage";

/// At most this many bridge tools out of the search.
pub const MAX_DIRECT: usize = 12;

/// The kind's frequent bridge tools in view. First measure (2026-10-26, eight cheap ones in view): the model (GLM-5.3
/// Flash via EUrouter, tool names constrained to the request's) also called the deferred ones directly, each call
/// landing on the in-view tool sharing the longest prefix with the other tool's arguments (the Carnet's write →
/// `notebook_read`, `map_image` → `mail_search`): 14 misrouted calls in 22 tasks. Since then the frequent tools are all
/// in view (fewer deferred ones to mistake) and the bridge runs the tool a call's arguments fit (`reroute`).
pub const DIRECT_BRIDGE_TOOLS: bool = true;

/// The bridge's tools as Hermes names them.
pub const BRIDGE_PREFIX: &str = "mcp__bipagents__";

/// The visible browser's MCP entry (browsers.rs).
pub const BROWSER_SERVER: &str = "stealth";

/// The visible browser's tools kept out of the search for an agent that has it (its MCP server in the profile). Behind
/// the search, a fresh agent asked to open a page had no browser tool in view: on 2026-10-27 (token lab, GLM-5.3 Flash,
/// names constrained to the request's tools) its call ended on `calendar_add`, and the turn went round in circles on
/// the calendar (loop_brake.rs). Its other tools (tabs, scripts, closing…) stay behind the search.
///
/// `select_option`, a drop-down list's choice: behind the search, 13/11 (fix-signup-hold's bench, a copy of a shop's
/// sign-up page with the birth date in three `<select>`s, GLM-5.3 Flash and DeepSeek V4.1 Flash, 29 runs): it was
/// looked for with `tool_describe` or `tool_search` in 10 runs, called as `get_page_content` with {selector, value} in
/// 13 (a name constrained to the request's tools ends on an in-view one) and typed into with `type_text` in 7; GLM got
/// 2 accounts accepted out of 9. Its schema costs ≈ 230 tokens on each call of a browsing agent. Not hunted there,
/// left behind the search: `scroll_page` (clicks and typing bring their element into view), `file_upload` (paths of
/// the browser's own container only), `press_key`; a box or a radio button is a `click_element`.
/// Navigation opens Chrome on demand. Explicit spawning stays available through tool search.
pub const BROWSER_DIRECT: [&str; 7] =
    ["navigate", "get_page_content", "get_page_links", "click_element", "type_text", "select_option", "take_screenshot"];

/// Keep the live controls and the tools that can ask for help or consent in view. Other
/// capabilities stay in tool_search, with their full definitions available through tool_describe.
pub(crate) fn direct_while_browsing(name: &str, normally_direct: bool) -> bool {
    // During navigation, expose browser gestures, links and approval tools even on older profiles.
    // These are still only schemas actually offered by the agent's servers.
    (normally_direct && name.starts_with("mcp__stealth__"))
        || matches!(
            name,
            "mcp__stealth__get_page_links"
                | "mcp__stealth__query_elements"
                | "mcp__stealth__wait_for_element"
                | "mcp__stealth__get_element_state"
                | "mcp__stealth__list_tabs"
                | "mcp__stealth__execute_script"
                | "mcp__stealth__take_screenshot"
                | "mcp__stealth__press_key"
                | "mcp__stealth__scroll_page"
        )
        || name == "mcp__bipagents_connectors__ask_secret"
        || name.starts_with("mcp__bipagents_vault__")
        || name.starts_with("mcp__bipagents_pay__")
        || name.starts_with("mcp__bipagents_checkout__")
        || name.starts_with("mcp__bipagents_link__")
        || matches!(
            crate::loop_brake::bare(name),
            "clarify"
                | "browser_vault"
                | "todo_list"
                | "hand_over_payment"
                | "ask_secret"
                | "ask_phone_exit"
                | "start_task"
                | "tell_task"
                | "stop_task"
                | "tell_person"
                | "skill_view"
                | "vision_analyze"
                | "tool_search"
                | "tool_describe"
                | "tool_call"
        )
}

/// A bridge tool kept direct brings the one it leads to (first, then), when the agent has it. Behind the search,
/// `mail_read` cost the real-day bench's loops (2026-10-29, GLM-5.3 Flash): after `tool_describe` on it the model
/// called `mail_search` again with the same arguments 14 to 17 times, never `tool_call`, until the brake refused.
pub const DIRECT_PAIRS: [(&str, &str); 1] = [("mail_search", "mail_read")];

/// Asking the person for an access, in view for an agent offered the connectors
/// (connectors.rs `offered`; an entry its profile lacks matches nothing). Behind the search, 5/11 (Alex, a connector
/// to install; token lab, GLM-5.3 Flash): the call meant for them ended on the in-view `propose_task` sharing their
/// `mcp__bipagents` prefix, with {"prompt": "No"}; tasks « x » proposed, the turn stopped going round in circles
/// before any card. Short schemas (≈ 400 tokens both); `connector_register` stays behind the search.
pub const CREDENTIALS_DIRECT: [&str; 1] = ["!mcp__bipagents_connectors__ask_secret"];

/// Creating an account and the person's « Coordonnées » (vault_logins.rs, vault_contacts.rs), in view for an agent with
/// its browser that may keep logins (vault_logins.rs `offered`). Behind the search, 13/11 (Vie on aibox: no « Créer un
/// compte » card, a password typed by the agent itself, a phone made up; then the lab, GLM-5.3 Flash and DeepSeek V4.1
/// Flash, 20 sign-ups on a fake shop): `vault_create_login` was called in 10, the agent otherwise looking for the
/// person's details in the Carnet until the brake stopped it, asking `ask_secret` or `browser_vault` to keep a password,
/// typing one of its own, or asking the person to type it.
pub const VAULT_DIRECT: [&str; 8] = [
    "!mcp__bipagents_vault__vault_create_login",
    "!mcp__bipagents_vault__vault_confirm_login",
    "!mcp__bipagents_vault__vault_contact_details",
    "!mcp__bipagents_vault__vault_save_contact_details",
    "!mcp__bipagents_vault__accept_terms",
    // logging in with a saved login (16/11): identifier and password typed by the vault
    "!mcp__bipagents_vault__vault_login",
    // the person's details to a new site: its card (owner 10/12, contact_sites.rs), named in the browser's refusal
    "!mcp__bipagents_vault__vault_give_contact_details",
    // a booking the page doesn't clearly call free: its card (booking_ok.rs), named in the browser's refusal
    "!mcp__bipagents_vault__confirm_booking",
];

/// Paying with the person's card (card_pay.rs), in view for an agent its person lets pay, with its browser (a card for
/// it, payments on, an « open » agent: `card_pay::shopping` is `Card`, as the payments block of its SOUL.md says; never
/// the family's agent nor a project agent). Behind the search, 14/11 (the cards
/// lab, GLM-5.3 Flash, a watcher's restock): at the payment page the agent read pay_with_card with tool_describe, then
/// called it by name; the call ended on the in-view create_page (pages « paiement-de-la-… »), then propose_task again
/// and again until the brake, at both restocks of the run: no payment asked, the ticket not bought.
pub const PAY_DIRECT: [&str; 3] = [
    "!mcp__bipagents_pay__pay_with_card",
    "!mcp__bipagents_pay__confirm_payment",
    "!mcp__bipagents_pay__cancel_payment",
];

/// Reading one mail (mailbox.rs).
const MAIL_READ: &str = "mail_read";

/// The mail tools in view for an agent the person gave a mailbox (mailbox.rs `of_agent`), whatever its kind and beyond
/// `MAX_DIRECT`. Behind the search, 5/11 (Alex's new « Admin Kerfy », a custom agent with his Proton box; token lab,
/// GLM-5.3 Flash, tool names constrained to the request's): after `tool_describe` on them the model still called the
/// in-view `map_image` (`{"id": "<box>|INBOX|12"}`, `{"center": "Paris"}`: maps made), `knowledge_search` with
/// mail_search's `sender`, then waited out the brake with `sleep`; the background task's triage never reached the box.
/// `mail_attachment` stays behind the search.
pub const MAIL_DIRECT: [&str; 5] = ["mail_overview", "mail_search", "mail_read", "mail_bulk", "mail_draft"];

/// `defer` with the mail tools the agent has in view (`MAIL_DIRECT`), for an agent with a mailbox.
pub fn with_mail_direct(defer: &mut Vec<String>, bridge_tools: &[String]) {
    for name in MAIL_DIRECT.iter().filter(|name| bridge_tools.iter().any(|t| t == *name)) {
        let entry = format!("!{BRIDGE_PREFIX}{name}");
        if !defer.contains(&entry) {
            defer.push(entry);
        }
    }
}

/// The guide's own tools in view, besides its daily regime (beyond `MAX_DIRECT`). Its earlier regime of its own (these
/// and `notebook_search` only, mail, notes, calendar, reminders, pages and tasks behind the search) cost the real-day
/// bench of 2026-10-30 (GLM-5.3 Flash, the offer's first agent made the guide): 11/16 and two loops on
/// `notebook_search`, against 13/16 for the same agent on the daily regime.
pub const GUIDE_DIRECT: [&str; 3] = ["propose_agent", "propose_team", "suggest_switch"];

/// Hermes' switch for phone numbers in replies (`security.redact_phone_numbers`, 0.23.5; true by default: masked).
pub const REDACT_PHONES: &str = "redact_phone_numbers";

/// Hermes' iteration cap (`agent.max_turns`) written in a profile that has none: model calls in one turn.
pub const MAX_TURNS: u32 = 150;

/// The tools every agent has (24 measured identical on the four agents of the real-day bench, ≈ 9.1k tokens),
/// first in each agent's tool list in this order (Hermes' sorted order of their names), so that any agent's first call
/// reads them from the cache another agent left (`tools.order_first`, Hermes patch 0022). Those of the bridge are in
/// view for every kind ([`diet`]); a tool an agent lacks is skipped (the prefix stops being common there).
/// (`manage_connections` left the list on 8/12: Nous' hosted connectors are off on every agent, no_nous.rs.)
pub const COMMON_FIRST: [&str; 30] = [
    "clarify",
    // in view for a voice call's turns, where what it notes can't be made (live_calls.rs, 4/11)
    "mcp__bipagents__after_call",
    // the app's help (app_help.rs, 07/12): in view for every kind, so a question about the app is answered from it, not
    // made up (an agent told a tester to delete their account to start over); ≈ 150 tokens, in the cache
    "mcp__bipagents__app_help",
    "mcp__bipagents__create_page",
    // in view for every kind (10/11, the upgrade journey's routine, GLM-5.3 Flash): behind the search, after
    // tool_describe on it (and often a first tool_call), the model called it directly and its call ended on the
    // in-view create_page (the longest common prefix): pages « x », « placeholder », « final1…35 », the same page asked
    // again, 3 routines of 10 stopped by the brake with no report. Its reasoning: « I meant create_podcast but typed
    // create_page ».
    "mcp__bipagents__create_podcast",
    "mcp__bipagents__give_file",
    "mcp__bipagents__map_image",
    "mcp__bipagents__notebook_search",
    "mcp__bipagents__start_task",
    // the person's words to the right task and a task's key comments (jobs.rs, key_comments.rs, 09/12): in view for
    // every kind — behind the search a call by name ends on the in-view tool of the longest common prefix
    // (`start_task`, `tell_family`), the words never reaching the task (review of 09/12)
    "mcp__bipagents__stop_task",
    "mcp__bipagents__tell_person",
    "mcp__bipagents__tell_task",
    "mcp__stealth__click_element",
    "mcp__stealth__get_page_content",
    "mcp__stealth__get_page_links",
    "mcp__stealth__navigate",
    // in view for every agent with its browser (13/11, a drop-down list's choice: `BROWSER_DIRECT`)
    "mcp__stealth__select_option",
    "mcp__stealth__take_screenshot",
    "mcp__stealth__type_text",
    "memory",
    "read_file",
    "skill_view",
    "skills_list",
    "terminal",
    "todo_list",
    "tool_call",
    "tool_describe",
    "vision_analyze",
    "web_extract",
    "web_search",
];

/// What a kind of agent keeps in view.
#[derive(Debug, Clone, PartialEq)]
pub struct KindDiet {
    /// Core tools behind the search for this kind (besides `ALWAYS_DEFERRED`, the vault's and `skill_manage`).
    pub deferred: &'static [&'static str],
    /// Bridge tools out of the search, most used first (those the agent has, up to `MAX_DIRECT`).
    pub direct: &'static [&'static str],
    /// Hermes' bundled skill categories listed by name only.
    pub compact_skills: &'static [&'static str],
}

const CODE_AND_EDITS: &[&str] = &["execute_code", "patch", "search_files"];
const NO_FILE_WRITES: &[&str] = &["execute_code", "write_file", "patch", "search_files"];
const NOT_CODING: &[&str] = &["autonomous-ai-agents", "software-development", "social-media"];

/// The kinds (souls::CATEGORIES), the guide and « custom ».
pub fn kind_diet(kind: &str) -> KindDiet {
    match kind {
        // the guide is also its person's everyday agent (the offer's first agent, « Bip »): the daily regime, plus
        // its own cards in view (`GUIDE_DIRECT`, in `diet`)
        "daily" | "guide" => KindDiet {
            deferred: CODE_AND_EDITS,
            direct: &[
                "calendar_list",
                "reminders_list",
                "weather",
                "reminders_add",
                "calendar_add",
                "start_task",
                "create_page",
                "map_image",
                "tell_family",
                "mail_search",
            ],
            compact_skills: &[
                "autonomous-ai-agents",
                "software-development",
                "social-media",
                "creative",
                "media",
                "research",
            ],
        },
        "wellness" => KindDiet {
            deferred: NO_FILE_WRITES,
            direct: &[
                "health",
                "reminders_add",
                "weather",
                "start_task",
                "create_page",
                "tell_family",
            ],
            compact_skills: &[
                "autonomous-ai-agents",
                "software-development",
                "social-media",
                "creative",
                "media",
                "email",
                "productivity",
            ],
        },
        // the Carnet's tools: `notebook_direct`
        "finance" => KindDiet {
            deferred: &["patch", "search_files"],
            direct: &[
                "archive_search",
                "create_page",
                "start_task",
                "mail_search",
                "tell_family",
            ],
            compact_skills: &["autonomous-ai-agents", "software-development", "social-media", "creative", "media"],
        },
        "home" => KindDiet {
            deferred: NO_FILE_WRITES,
            direct: &[
                "reminders_add",
                "reminders_list",
                "calendar_list",
                "calendar_add",
                "weather",
                "start_task",
                "create_page",
                "tell_family",
            ],
            compact_skills: &[
                "autonomous-ai-agents",
                "software-development",
                "social-media",
                "creative",
                "media",
                "research",
                "email",
            ],
        },
        "work" => KindDiet {
            deferred: &[],
            direct: &[
                "calendar_list",
                "calendar_add",
                "mail_search",
                "mail_read",
                "mail_attachment",
                "mail_draft",
                "start_task",
                "create_page",
                "reminders_add",
            ],
            compact_skills: &["autonomous-ai-agents", "social-media", "creative", "media"],
        },
        "learning" => KindDiet {
            deferred: CODE_AND_EDITS,
            direct: &[
                "create_podcast",
                "create_audio",
                "list_voices",
                "knowledge_search",
                "create_page",
                "start_task",
            ],
            compact_skills: &["autonomous-ai-agents", "software-development", "social-media", "email"],
        },
        "creative" => KindDiet {
            deferred: CODE_AND_EDITS,
            direct: &[
                "create_page",
                "create_audio",
                "create_podcast",
                "list_voices",
                "start_task",
            ],
            compact_skills: &["autonomous-ai-agents", "software-development", "social-media", "email"],
        },
        "tech" => KindDiet {
            deferred: &[],
            direct: &[
                "start_task",
                "create_page",
                "archive_search",
                "knowledge_search",
            ],
            compact_skills: &["social-media", "creative", "media"],
        },
        _ => KindDiet {
            deferred: CODE_AND_EDITS,
            direct: &[
                "start_task",
                "reminders_add",
                "calendar_list",
                "weather",
                "create_page",
            ],
            compact_skills: NOT_CODING,
        },
    }
}

/// The Carnet's tools in view, by kind, beyond `MAX_DIRECT` (Carnet v2, contract.md §2: read and write in view for
/// every agent, so no lookup round-trip to read or correct; tasks for the everyday kinds, records where money is kept:
/// behind the search, the carnet review's lab of 2026-11-03 filed seven subscriptions as notes on « person » pages).
/// `notebook_fill` stays behind the search (rare). `notebook_search` is also in `COMMON_FIRST`.
pub fn notebook_direct(kind: &str) -> &'static [&'static str] {
    match kind {
        "finance" => &["notebook_search", "notebook_read", "notebook_write", "notebook_record"],
        "wellness" => &["notebook_search", "notebook_read", "notebook_write"],
        _ => &["notebook_search", "notebook_read", "notebook_write", "notebook_task"],
    }
}

/// The kind whose starting personality `soul` holds (the words right after the agent's name, in any language of the
/// templates).
pub fn kind_of_soul(soul: &str) -> Option<String> {
    for lang in crate::souls::LANGUAGES {
        for template in crate::souls::templates(Some(lang)) {
            let Some(kind) = template.get("category").and_then(Value::as_str) else { continue };
            let text = template.get("soul").map(crate::py::py_str).unwrap_or_default();
            let Some((_, after)) = text.split_once("{name}") else { continue };
            // « , l'agent du quotidien de ton utilisateur » — enough to tell the kinds apart, short enough to survive
            // the person's later edits further on.
            let words: String = after.chars().take(40).collect();
            let words = words.trim();
            if words.chars().count() >= 15 && soul.contains(words) {
                return Some(kind.to_string());
            }
        }
    }
    None
}

/// The agent's kind for the diet: « guide », a kind of souls::CATEGORIES, or « custom ».
pub fn kind_of(config: &Config, agent: &AgentConfig, soul: &str) -> String {
    if crate::guide::is_guide(config, &agent.name) {
        return "guide".into();
    }
    if let Some(kind) = kind_of_soul(soul).filter(|k| crate::souls::CATEGORIES.contains(&k.as_str())) {
        return kind;
    }
    match agent.category.as_deref() {
        Some(c) if crate::souls::CATEGORIES.contains(&c) => c.to_string(),
        _ => "custom".into(),
    }
}

/// What the agent's Hermes is told.
#[derive(Debug, Clone, PartialEq)]
pub struct Diet {
    pub kind: String,
    /// `tools.tool_search.defer`.
    pub defer: Vec<String>,
    /// `skills.compact_categories`.
    pub compact_skills: Vec<String>,
}

/// The diet of an agent of `kind` that has `bridge_tools`, its visible browser or not, holds a vault item or not, has
/// written skills or not. Nothing of the person's history: the same for every agent of a kind with the same tools.
pub fn diet(kind: &str, bridge_tools: &[String], browser: bool, holds_vault_item: bool, writes_skills: bool) -> Diet {
    let plan = kind_diet(kind);
    let mut defer: Vec<String> = vec![MARK.to_string()];
    let mut add = |name: &str| {
        if !defer.iter().any(|d| d == name) {
            defer.push(name.to_string());
        }
    };
    HERMES_DEFAULT_DEFERRED.iter().filter(|n| !KEPT_IN_VIEW.contains(n)).for_each(|n| add(n));
    ALWAYS_DEFERRED.iter().for_each(|n| add(n));
    plan.deferred.iter().for_each(|n| add(n));
    if !holds_vault_item {
        VAULT_TOOLS.iter().for_each(|n| add(n));
    }
    if !writes_skills {
        add(SKILL_WRITING);
    }
    if DIRECT_BRIDGE_TOOLS {
        plan.direct
            .iter()
            .filter(|name| bridge_tools.iter().any(|t| t == *name))
            .take(MAX_DIRECT)
            .for_each(|name| add(&format!("!{BRIDGE_PREFIX}{name}")));
        notebook_direct(kind)
            .iter()
            .filter(|name| bridge_tools.iter().any(|t| t == *name))
            .for_each(|name| add(&format!("!{BRIDGE_PREFIX}{name}")));
        // asking another agent (agent_messages.rs), whatever the kind: behind the search, the real-day bench's agent
        // hunted for it with 9 tool searches
        if bridge_tools.iter().any(|t| t == crate::agent_messages::TOOL_NAME) {
            add(&format!("!{BRIDGE_PREFIX}{}", crate::agent_messages::TOOL_NAME));
        }
        // and giving it files (agent_files.rs), offered along: behind the search, GLM-5.3 Flash stopped at
        // tool_describe on it and wrote its own path to the other agent with message_agent, four times (token lab of
        // 2026-11-07); the file never left
        if bridge_tools.iter().any(|t| t == crate::agent_files::TOOL_NAME) {
            add(&format!("!{BRIDGE_PREFIX}{}", crate::agent_files::TOOL_NAME));
        }
        // asking the person for a tool it has off (tool_asks.rs), whatever the kind: listed only while it lacks one,
        // and asked for the person's own request (D1 A, 16/11): behind the search it would cost a discovery round-trip
        // for a tool it doesn't know it may ask for
        if bridge_tools.iter().any(|t| t == crate::tool_asks::TOOL_NAME) {
            add(&format!("!{BRIDGE_PREFIX}{}", crate::tool_asks::TOOL_NAME));
        }
        // giving the person a file it made (give_file.rs), whatever the kind: behind the search, GLM often stopped at
        // tool_describe and made a page instead, or looped (release bench of 31/10: 2/5 files given, 4/4 before)
        if bridge_tools.iter().any(|t| t == crate::give_file::TOOL_NAME) {
            add(&format!("!{BRIDGE_PREFIX}{}", crate::give_file::TOOL_NAME));
        }
        // a plan or an offer to act it may suggest on its own (agent_proactive.rs `PROPOSING_TOOLS`), whatever the
        // kind, listed only while its « Initiative » is not off: behind the search, what it was never asked for would
        // never be suggested
        let proposing: Vec<&&str> =
            crate::agent_proactive::PROPOSING_TOOLS.iter().filter(|n| bridge_tools.iter().any(|t| t == *n)).collect();
        for name in &proposing {
            add(&format!("!{BRIDGE_PREFIX}{name}"));
        }
        // maps (maps.rs), whatever the kind: behind the search, asked for « une carte », the agent made a picture or a
        // page with coordinates of its own, which fell in the sea (2026-10-31)
        if bridge_tools.iter().any(|t| t == crate::maps::TOOL_NAME) {
            add(&format!("!{BRIDGE_PREFIX}{}", crate::maps::TOOL_NAME));
        }
        // asking the person for their phone's connection when a site refuses servers (phone_exit/agent.rs), whatever
        // the kind, wherever the place offers it: behind the search, Bip (Alex's place, 01/12) said before Vinted's
        // « Access Denied » that it had no such tool. About 250 tokens, in the cache
        if bridge_tools.iter().any(|t| t == crate::phone_exit::agent::TOOL_NAME) {
            add(&format!("!{BRIDGE_PREFIX}{}", crate::phone_exit::agent::TOOL_NAME));
        }
        if kind == "guide" {
            GUIDE_DIRECT
                .iter()
                .filter(|name| bridge_tools.iter().any(|t| t == *name))
                .for_each(|name| add(&format!("!{BRIDGE_PREFIX}{name}")));
        }
    }
    if browser {
        BROWSER_DIRECT.iter().for_each(|name| add(&format!("!mcp__{BROWSER_SERVER}__{name}")));
    }
    // The common tools of the bridge, whatever the kind (`COMMON_FIRST`).
    for name in COMMON_FIRST.iter().filter_map(|n| n.strip_prefix(BRIDGE_PREFIX)) {
        if bridge_tools.iter().any(|t| t == name) {
            add(&format!("!{BRIDGE_PREFIX}{name}"));
        }
    }
    // Their companions next to them, beyond MAX_DIRECT (`DIRECT_PAIRS`).
    for (first, then) in DIRECT_PAIRS {
        let first = format!("!{BRIDGE_PREFIX}{first}");
        let then_entry = format!("!{BRIDGE_PREFIX}{then}");
        if defer.contains(&first) && bridge_tools.iter().any(|t| t == then) && !defer.contains(&then_entry) {
            defer.push(then_entry);
        }
    }
    Diet { kind: kind.to_string(), defer, compact_skills: plan.compact_skills.iter().map(|c| c.to_string()).collect() }
}

/// Whether `arguments` fit `tool`'s schema: no argument it doesn't know, none of its required ones missing.
pub fn fits(tool: &Value, arguments: &crate::Dict) -> bool {
    let schema = tool.get("inputSchema");
    let known = schema.and_then(|s| s.get("properties")).and_then(Value::as_object);
    let required = schema.and_then(|s| s.get("required")).and_then(Value::as_array);
    let all_known = arguments.keys().all(|k| known.is_some_and(|p| p.contains_key(k)));
    let none_missing = required.is_none_or(|r| r.iter().filter_map(Value::as_str).all(|k| arguments.contains_key(k)));
    all_known && none_missing
}

/// Tools that act or propose a card for the person: a call with another tool's arguments is never run as that other
/// tool when either is one of these (2026-10-30 bench, DeepSeek: a task proposal written with `propose_agent`'s
/// arguments made an agent card). The call then fails on its own tool's arguments and the model calls the right one.
pub const NEVER_REROUTED: [&str; 12] = [
    "propose_agent",
    "propose_team",
    "propose_room",
    "propose_profile",
    "suggest_switch",
    "create_project_agent",
    "rename_yourself",
    "start_task",
    "tell_family",
    // a plan's card (plans.rs)
    crate::plans::TOOL_NAME,
    // an offer's card (plans/offers.rs)
    crate::plans::offers::TOOL_NAME,
    // the phone exit's card (phone_exit/agent.rs)
    crate::phone_exit::agent::TOOL_NAME,
];

/// The tool a call was meant for, among `tools`: `name` when its arguments fit it (or fit nothing better), else the
/// only other tool they fit. With some bridge tools in view and the others behind the search, a model whose tool names
/// are constrained to the request's ends a deferred tool's name on the in-view one sharing its longest prefix
/// (the Carnet's write → `notebook_read`), its arguments still the deferred tool's: measured on 2026-10-26.
pub fn meant<'a>(tools: &'a [Value], name: &'a str, arguments: &crate::Dict) -> &'a str {
    let called = tools.iter().find(|t| t.get("name").and_then(Value::as_str) == Some(name));
    if arguments.is_empty() || called.is_none_or(|t| fits(t, arguments)) {
        return name;
    }
    // a mail's id as mail_search gives it (`<box>|<folder>|<uid>`) and nothing else: reading that mail, though its id
    // alone also fits mail_attachment, read_page… (5/11: `map_image {"id": "fff95795|INBOX|12"}` five times)
    if arguments.len() == 1 && arguments.get("id").and_then(Value::as_str).is_some_and(crate::mailbox::is_mail_id) {
        if let Some(read) = tools.iter().filter_map(|t| t.get("name").and_then(Value::as_str)).find(|n| *n == MAIL_READ) {
            return read;
        }
    }
    let mut others = tools.iter().filter(|t| t.get("name").and_then(Value::as_str) != Some(name) && fits(t, arguments));
    match (others.next(), others.next()) {
        (Some(only), None) => match only.get("name").and_then(Value::as_str) {
            Some(other) if !NEVER_REROUTED.contains(&other) && !NEVER_REROUTED.contains(&name) => other,
            _ => name,
        },
        _ => name,
    }
}

/// `meant` for a call the bridge received from `agent`'s Hermes, logged when it changes the tool.
pub fn reroute(config: &Config, agent: &AgentConfig, name: &str, arguments: &crate::Dict) -> String {
    let tools = crate::agent_tools::tools_for(config, agent);
    let found = meant(&tools, name, arguments).to_string();
    if found != name {
        tracing::info!(target: "bipbridge::agents", agent = %agent.name, called = %name, meant = %found,
                       "a call's arguments were another tool's: that tool run");
    }
    found
}

/// Whether `agent` holds an item of the vault Hermes fills from (a card is paid through the bridge instead; an item
/// kept by the bridge only, handle `bridge`, is not in its Hermes vault: « Coordonnées » of an agent without its
/// browser, vault.rs `give`).
pub fn holds_vault_item(config: &Config, agent: &AgentConfig) -> bool {
    let vault = crate::vault::Vault::new(&crate::py::join(&config.data_dir(), "vault"));
    vault.items().iter().any(|item| {
        item.kind != crate::cards::KIND
            && item.kind != crate::secrets::VAULT_KIND
            && item.agents.get(&agent.name).is_some_and(|handle| handle != crate::vault::CARD_HANDLE)
    })
}

fn profile_folder(config: &Config, agent: &AgentConfig) -> Option<PathBuf> {
    crate::shares::profile_dir(config, agent).filter(|f| f.join("config.yaml").is_file())
}

/// The diet of `agent` as things are now (None: an agent whose profile this bridge doesn't reach).
pub fn current(config: &Config, agent: &AgentConfig) -> Option<Diet> {
    if crate::sealed_keys::closed(config) {
        // the vault's keys sealed and not reopened yet: what it holds and the mailboxes unknown, the diet left as it
        // is (sealed_keys::start brings it up to date once open)
        return None;
    }
    let folder = profile_folder(config, agent)?;
    let soul = std::fs::read_to_string(folder.join("SOUL.md")).unwrap_or_default();
    let kind = kind_of(config, agent, &soul);
    let tools: Vec<String> = crate::agent_tools::tools_for(config, agent)
        .iter()
        .filter_map(|t| t.get("name").and_then(Value::as_str).map(str::to_string))
        .collect();
    // skills it wrote itself: a copy another agent's library gave doesn't count (skill_library.rs)
    let writes_skills = crate::skill_library::annotate(config, &agent.name, crate::own_skills::listing(&folder))
        .iter()
        .any(|s| s.get("library").and_then(|l| l.get("made_by")).and_then(Value::as_str).is_none_or(|m| m == agent.name));
    let browser = crate::agents_admin::load_or_empty(&folder.join("config.yaml"))
        .ok()
        .is_some_and(|data| data.get("mcp_servers").and_then(|s| s.get(BROWSER_SERVER)).is_some_and(Yaml::is_map));
    let mut out = diet(&kind, &tools, browser, holds_vault_item(config, agent), writes_skills);
    if crate::mailbox::of(config).of_agent(&agent.name).is_ok_and(|boxes| !boxes.is_empty()) {
        with_mail_direct(&mut out.defer, &tools);
    }
    if crate::connectors::offered(config, agent) {
        for entry in CREDENTIALS_DIRECT {
            if !out.defer.iter().any(|d| d == entry) {
                out.defer.push(entry.to_string());
            }
        }
    }
    if browser && crate::vault_logins::offered(config, agent) {
        for entry in VAULT_DIRECT {
            if !out.defer.iter().any(|d| d == entry) {
                out.defer.push(entry.to_string());
            }
        }
    }
    if browser && matches!(crate::card_pay::shopping(config, agent), crate::souls::Shopping::Card(_)) {
        for entry in PAY_DIRECT {
            if !out.defer.iter().any(|d| d == entry) {
                out.defer.push(entry.to_string());
            }
        }
    }
    // its routines' tool while it has one (routines.rs `in_view`): behind the search, a model whose tool names are held
    // to the request's changed a routine through give_file (27/11). ≈ 520 tokens (measured), in the cache
    if tools.iter().any(|t| t == crate::routines::TOOL_NAME) && crate::routines::in_view(config, &agent.name) {
        let entry = format!("!{BRIDGE_PREFIX}{}", crate::routines::TOOL_NAME);
        if !out.defer.contains(&entry) {
            out.defer.push(entry);
        }
    }
    // the phone exit's tool wherever it is offered, its « Autoriser » off for now or not (phone_exit/agent.rs `listed`):
    // in view again as soon as the person allows it, without waiting for the next registration
    let phone_exit = format!("!{BRIDGE_PREFIX}{}", crate::phone_exit::agent::TOOL_NAME);
    if crate::phone_exit::agent::offered(config, &agent.name) && !out.defer.contains(&phone_exit) {
        out.defer.push(phone_exit);
    }
    // the connectors the person approved are called like any tool (connectors.rs)
    for entry in crate::connectors::direct_entries(config, agent) {
        if !out.defer.contains(&entry) {
            out.defer.push(entry);
        }
    }
    Some(out)
}

fn strings(items: &[String]) -> Yaml {
    Yaml::Seq(items.iter().map(|s| Yaml::str(s.clone())).collect())
}

/// While the vault's keys are sealed and closed (sealed_keys.rs; [`current`] None: the diet left as it is), Hermes'
/// `browser_vault` behind the search in a defer list this bridge wrote: its copy in memory is not there to read
/// (hermes_copies.rs), and it would answer « No saved logins » (v0.23.1 `browser_vault_tool.py`: the folder's error
/// caught, an empty list); the bridge's `vault_login` says the vault is closed for a while (review of 17/11, R3). The
/// diet brings it back once open. Whether it changed.
pub fn vault_out_of_view(data: &mut Yaml) -> bool {
    let Some(Yaml::Seq(items)) =
        data.get_mut("tools").and_then(|t| t.get_mut("tool_search")).and_then(|s| s.get_mut("defer"))
    else {
        return false;
    };
    if !items.iter().any(|i| i.as_str() == Some(MARK)) {
        return false; // the person's own list
    }
    let mut changed = false;
    for name in VAULT_TOOLS {
        if !items.iter().any(|i| i.as_str() == Some(name)) {
            items.push(Yaml::str(name));
            changed = true;
        }
    }
    changed
}

/// `data` with the diet in it; None when nothing changes, or when the person wrote their own defer list.
pub fn with_diet(data: &Yaml, diet: &Diet) -> Option<Yaml> {
    let mut data = if data.is_map() { data.clone() } else { Yaml::map() };
    let before = data.clone();
    let tools = data.section("tools")?;
    let search = tools.section("tool_search")?;
    let theirs = match search.get("defer") {
        Some(Yaml::Seq(items)) => !items.iter().any(|i| i.as_str() == Some(MARK)),
        Some(Yaml::Null) | None => false,
        Some(_) => true,
    };
    if !theirs {
        search.insert("defer", strings(&diet.defer));
    }
    tools.insert("order_first", Yaml::Seq(COMMON_FIRST.iter().map(|n| Yaml::str(*n)).collect()));
    // Hermes' connectors (`manage_connections`, the Nous portal's apps) off: never offered, not even behind the
    // search; the agents reach Notion and the others through the bridge's own (connections.rs). Alex, 01/12. A value
    // of the profile's own is kept.
    let connectors = tools.section("connectors")?;
    if connectors.get("enabled").is_none_or(|v| *v == Yaml::Null) {
        connectors.insert("enabled", Yaml::Bool(false));
    }
    let skills = data.section("skills")?;
    skills.insert("compact_categories", strings(&diet.compact_skills));
    // Hermes has no iteration cap by default (`agent.max_turns` unset: unlimited, 267 model calls in one turn on
    // 2026-10-27): one, unless the profile has its own. The bridge's brake (loop_brake.rs) stops loops much earlier;
    // this is for the runs it doesn't follow (routines).
    let agent = data.section("agent")?;
    if agent.get("max_turns").is_none_or(|v| *v == Yaml::Null) {
        agent.insert("max_turns", Yaml::Int(MAX_TURNS as i128));
    }
    // a run's instructions (a room's rules, a read-only share's) in a note on its message, not in the system prompt
    // (Hermes patch 0023): the same prompt for all the agent's conversations, so the model's prefix cache holds
    agent.insert("instructions_as_note", Yaml::Bool(true));
    // routines are the bridge's (routines.rs `routine_schedule`): Hermes' own cron tool off, so none is made there
    match agent.get_mut("disabled_toolsets") {
        Some(Yaml::Seq(items)) => {
            if !items.iter().any(|i| i.as_str() == Some(CRON_TOOLSET)) {
                items.push(Yaml::str(CRON_TOOLSET));
            }
        }
        _ => agent.insert("disabled_toolsets", strings(&[CRON_TOOLSET.to_string()])),
    }
    with_clarify(&mut data);
    // phone numbers shown in the agent's replies (« donne-moi le numéro du plombier »): Hermes 0.23.5 masks them unless
    // the profile says `security.redact_phone_numbers: false` (agent/redact_phone_policy.py: only that pass of the
    // reply's scrub, every other secret still masked; Alex, 01/12). A value of the profile's own is kept.
    let security = data.section("security")?;
    if security.get(REDACT_PHONES).is_none_or(|v| *v == Yaml::Null) {
        security.insert(REDACT_PHONES, Yaml::Bool(false));
    }
    if let Some(Yaml::Map(_)) = data.get("mcp_servers").and_then(|s| s.get(BROWSER_SERVER)) {
        let entry = data.get_mut("mcp_servers").and_then(|s| s.get_mut(BROWSER_SERVER))?;
        let filter = entry.section("tools")?;
        filter.insert("resources", Yaml::Bool(false));
        filter.insert("prompts", Yaml::Bool(false));
    }
    if data == before {
        None
    } else {
        Some(data)
    }
}

/// The app's question card (`clarify.request`, QuestionCard.swift / ChatModel.kt) needs Hermes' `clarify` tool, and
/// Hermes 0.22.5's `hermes-api-server` toolset leaves it out (« no interactive UI tools like clarify »): an agent
/// without it says it cannot ask. The apps never show that switch (AgentTools.swift `hidden`), so it is always on:
/// `platform_toolsets.api_server` gets `clarify` added to the list it has (a list `hermes tools enable/disable`
/// saved keeps every other choice), or, with none saved, the platform default plus it (`[hermes-api-server,
/// clarify]`: Hermes reads a mixed list as the composite's toolsets and the named one). Hermes reads it again for
/// each run; an existing conversation gets the new tool appended to its pinned tools[] (tools/mcp_tool_agent.py
/// `restore_agent_tool_prefix`) and a Bot Chat rebuilds its prompt once (its capability epoch covers
/// `platform_toolsets`).
///
/// A question waits an hour for its answer (Alex, 10/11: on a phone one rarely answers within 90 s). Hermes 0.22.5
/// waits 3600 s by default; v0.23.x waits 90 s (#150916), and its config migration v53 rewrites an
/// `agent.clarify_timeout` still at 3600 to 90. That step runs once per profile, at the first `hermes` start of the
/// profile on the new code (hermes_cli/boot_bootstrap.py: the hub at the gateway's start, an agent at the first
/// `hermes -p <agent> …` the bridge runs), so at any time after this bridge started. Hence two keys:
/// `agent.clarify_timeout`, the one Hermes documents (put back here if v53 lowered it), and the legacy
/// `clarify.timeout`, which `resolve_clarify_timeout` (tools/clarify_gateway.py) reads first in 0.22.5 as in 0.23.1
/// and no migration of theirs touches: an agent waits an hour whatever v53 did in between.
pub fn with_clarify(data: &mut Yaml) {
    let Some(platforms) = data.section("platform_toolsets") else { return };
    match platforms.get_mut(API_PLATFORM) {
        Some(Yaml::Seq(items)) => {
            if !items.iter().any(|i| i.as_str() == Some(CLARIFY)) {
                items.push(Yaml::str(CLARIFY));
            }
        }
        _ => platforms.insert(API_PLATFORM, strings(&[API_DEFAULT_TOOLSET.to_string(), CLARIFY.to_string()])),
    }
    for (section, key) in CLARIFY_TIMEOUT_KEYS {
        if let Some(section) = data.section(section) {
            section.insert(key, Yaml::Int(CLARIFY_TIMEOUT_SECONDS));
        }
    }
}

/// Hermes' platform of the apps' agents, its default toolset (hermes_cli/platforms.py), the question tool.
pub const API_PLATFORM: &str = "api_server";
pub const API_DEFAULT_TOOLSET: &str = "hermes-api-server";
pub const CLARIFY: &str = "clarify";
/// How long a question waits for the person's answer, and where Hermes reads it ([`with_clarify`]).
pub const CLARIFY_TIMEOUT_SECONDS: i128 = 3600;
pub const CLARIFY_TIMEOUT_KEYS: [(&str, &str); 2] = [("agent", "clarify_timeout"), ("clarify", "timeout")];
/// Hermes' cron toolset (`cronjob`): the bridge keeps the routines.
pub const CRON_TOOLSET: &str = "cronjob";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn while_closed_the_vault_tool_goes_behind_the_search_in_the_bridge_s_list_only() {
        let ours = format!("tools:\n  tool_search:\n    defer:\n    - '{MARK}'\n    - delegate_task\n");
        let mut data = crate::agents_admin::pyyaml::load(&ours).unwrap();
        assert!(vault_out_of_view(&mut data));
        let defer = data.get("tools").and_then(|t| t.get("tool_search")).and_then(|s| s.get("defer")).unwrap();
        assert!(matches!(defer, Yaml::Seq(items) if items.iter().any(|i| i.as_str() == Some("browser_vault"))));
        assert!(!vault_out_of_view(&mut data), "once");
        let mut theirs = crate::agents_admin::pyyaml::load("tools:\n  tool_search:\n    defer:\n    - web\n").unwrap();
        assert!(!vault_out_of_view(&mut theirs));
        let mut none = crate::agents_admin::pyyaml::load("model:\n  default: x\n").unwrap();
        assert!(!vault_out_of_view(&mut none));
    }
    use crate::agents_admin::pyyaml;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn the_proposing_tools_are_in_view_while_listed() {
        let with = diet("custom", &names(&["plan_propose", "offer_act", "create_page"]), false, false, false);
        for name in crate::agent_proactive::PROPOSING_TOOLS {
            assert!(with.defer.contains(&format!("!{BRIDGE_PREFIX}{name}")), "{name} behind the search");
        }
        // not listed (an agent other people talk to: agent_proactive.rs `keep_tools`): nothing of them in view
        let off = diet("custom", &names(&["create_page"]), false, false, false);
        assert!(!off.defer.iter().any(|d| d.contains("plan_propose") || d.contains("offer_act")));
    }

    #[test]
    fn every_kind_and_the_guide_have_a_diet() {
        for kind in crate::souls::CATEGORIES.iter().chain(["guide", "custom"].iter()) {
            let d = kind_diet(kind);
            assert!(!d.direct.is_empty(), "{kind}");
            assert!(d.direct.len() <= MAX_DIRECT + 2, "{kind}");
        }
    }

    #[test]
    fn asking_an_access_and_its_sites_are_named_as_hermes_names_them() {
        // 5/11: behind the search, the call meant for them ended on propose_task
        let entry = |server: &str, tool: &str| format!("!mcp__{server}__{tool}");
        assert_eq!(CREDENTIALS_DIRECT[0], entry(crate::connectors::SERVER_NAME, crate::connectors::ASK_SECRET));
        assert!(crate::connectors::tools().iter().any(|t| t["name"] == crate::connectors::ASK_SECRET));
    }

    #[test]
    fn creating_an_account_and_the_persons_details_are_named_as_hermes_names_them() {
        // 13/11: behind the search, no « Créer un compte » card and a password typed by the agent itself
        let entry = |tool: &str| format!("!mcp__{}__{tool}", crate::vault_logins::SERVER_NAME);
        assert_eq!(VAULT_DIRECT[0], entry(crate::vault_logins::CREATE));
        assert_eq!(VAULT_DIRECT[1], entry(crate::vault_logins::CONFIRM));
        assert_eq!(VAULT_DIRECT[2], entry(crate::vault_contacts::READ));
        assert_eq!(VAULT_DIRECT[3], entry(crate::vault_contacts::SAVE));
        assert_eq!(VAULT_DIRECT[4], entry(crate::terms_consent::TOOL));
        assert_eq!(VAULT_DIRECT[5], entry(crate::vault_logins::LOGIN));
        assert_eq!(VAULT_DIRECT[6], entry(crate::contact_sites::TOOL));
        assert_eq!(VAULT_DIRECT[7], entry(crate::booking_ok::TOOL));
        let tools: Vec<String> =
            crate::vault_logins::tools().iter().filter_map(|t| t["name"].as_str().map(str::to_string)).collect();
        for name in VAULT_DIRECT {
            assert!(tools.iter().any(|t| name.ends_with(&format!("__{t}"))), "{name}");
        }
    }

    #[test]
    fn paying_is_named_as_hermes_names_it() {
        // 14/11: behind the search, the call meant for pay_with_card ended on create_page
        let entry = |tool: &str| format!("!mcp__{}__{tool}", crate::card_pay::SERVER_NAME);
        assert_eq!(PAY_DIRECT, [entry(crate::card_pay::PAY), entry(crate::card_pay::CONFIRM), entry(crate::card_pay::CANCEL)]);
        let tools: Vec<String> =
            crate::card_pay::tools().iter().filter_map(|t| t["name"].as_str().map(str::to_string)).collect();
        for name in PAY_DIRECT {
            assert!(tools.iter().any(|t| name.ends_with(&format!("__{t}"))), "{name}");
        }
    }

    #[test]
    fn the_templates_souls_tell_their_kind() {
        for lang in crate::souls::LANGUAGES {
            for kind in crate::souls::CATEGORIES {
                let soul = crate::souls::soul_for("Camille", kind, Some(lang)).unwrap();
                assert_eq!(kind_of_soul(&soul).as_deref(), Some(kind), "{kind} {lang}");
            }
        }
        assert_eq!(kind_of_soul("Tu es Léo, un agent personnel de ton utilisateur."), None);
    }

    #[test]
    fn deferred_not_removed_and_bridge_tools_out_of_the_search() {
        let tools = names(&["notebook_search", "calendar_list", "create_audio", "create_podcast", "weather"]);
        let d = diet("daily", &tools, false, false, false);
        assert_eq!(d.defer[0], MARK);
        for name in HERMES_DEFAULT_DEFERRED.iter().chain(ALWAYS_DEFERRED.iter()).chain(VAULT_TOOLS.iter()) {
            assert_eq!(d.defer.contains(&name.to_string()), !KEPT_IN_VIEW.contains(name), "{name}");
        }
        assert!(!d.defer.contains(&"todo_list".to_string()), "the « Étapes » card's tool stays in view");
        assert!(d.defer.contains(&"skill_manage".to_string()));
        assert!(d.defer.contains(&"execute_code".to_string()));
        assert!(!d.defer.contains(&"terminal".to_string()));
        assert!(!d.defer.contains(&"memory".to_string()));
        assert_eq!(d.defer.contains(&"!mcp__bipagents__notebook_search".to_string()), DIRECT_BRIDGE_TOOLS);
        assert_eq!(d.defer.contains(&"!mcp__bipagents__weather".to_string()), DIRECT_BRIDGE_TOOLS);
        // a tool it doesn't have, or one its kind doesn't use much, stays behind the search
        assert!(!d.defer.iter().any(|n| n.ends_with("reminders_add") || n.ends_with("create_audio")));
        // but the podcast is in view for every kind (10/11: its direct call ended on create_page)
        assert!(d.defer.contains(&"!mcp__bipagents__create_podcast".to_string()));
        // an agent holding a vault item, or writing skills, keeps those tools
        let d = diet("daily", &tools, false, true, true);
        assert!(!d.defer.iter().any(|n| n.starts_with("browser_vault") || n == "skill_manage"));
        // Hermes 0.22.5's own deferred ones kept, its vault tool among them for an agent holding nothing
        let d = diet("daily", &tools, false, false, false);
        assert!(["set_theme", "browser_vault"].iter().all(|n| d.defer.contains(&n.to_string())));
        assert!(!d.defer.iter().any(|n| n == "apply_layout" || n.starts_with("browser_vault_")));
    }

    #[test]
    fn the_map_tool_is_in_view_for_every_kind() {
        // 2026-10-31: asked for « une carte », an agent with map_image behind the search made a picture, then a page
        // with its own coordinates (in the sea)
        let tools = names(&["notebook_search", "create_page", "map_image"]);
        for kind in crate::souls::CATEGORIES.iter().chain(["guide", "custom"].iter()) {
            let d = diet(kind, &tools, false, false, false);
            assert!(d.defer.contains(&"!mcp__bipagents__map_image".to_string()), "{kind}");
        }
        let without = diet("finance", &names(&["create_page"]), false, false, false);
        assert!(!without.defer.iter().any(|n| n.ends_with("map_image")));
        // the records in view where money is kept (carnet review, 2026-11-03); reading and writing for every kind
        let tools = names(&["notebook_search", "notebook_read", "notebook_write", "notebook_task", "notebook_record", "notebook_fill"]);
        let in_view = |kind: &str| -> Vec<String> {
            let d = diet(kind, &tools, false, false, false);
            let mut v: Vec<String> = tools.iter().filter(|t| d.defer.contains(&format!("!{BRIDGE_PREFIX}{t}"))).cloned().collect();
            v.sort();
            v
        };
        assert_eq!(in_view("finance"), ["notebook_read", "notebook_record", "notebook_search", "notebook_write"]);
        assert_eq!(in_view("wellness"), ["notebook_read", "notebook_search", "notebook_write"]);
        for kind in ["daily", "guide", "home", "work", "learning", "creative", "tech", "custom"] {
            assert_eq!(in_view(kind), ["notebook_read", "notebook_search", "notebook_task", "notebook_write"], "{kind}");
        }
    }

    #[test]
    fn the_phone_exit_tool_is_in_view_wherever_it_is_offered() {
        // 01/12, Alex's place (pre-test): before Vinted's « Access Denied », Bip said it had no ask_phone_exit; offered,
        // it sat behind Hermes' tool search
        let tools = names(&["notebook_search", "create_page", crate::phone_exit::agent::TOOL_NAME]);
        for kind in crate::souls::CATEGORIES.iter().chain(["guide", "custom"].iter()) {
            for browser in [true, false] {
                let d = diet(kind, &tools, browser, false, false);
                assert!(d.defer.contains(&"!mcp__bipagents__ask_phone_exit".to_string()), "{kind}");
            }
        }
        // not offered (the place doesn't have it, a shared or family agent): nothing about it
        let without = diet("daily", &names(&["notebook_search", "create_page"]), true, false, false);
        assert!(!without.defer.iter().any(|n| n.ends_with("ask_phone_exit")));
        // it makes a card for the person: never run in place of another tool, nor another tool in its place
        assert!(NEVER_REROUTED.contains(&crate::phone_exit::agent::TOOL_NAME));
    }

    #[test]
    fn the_guide_keeps_the_daily_regime_plus_its_cards() {
        // 2026-10-30: the offer's first agent made the guide lost mail, notes, calendar… (real day 11/16)
        let mut tools: Vec<String> = kind_diet("daily").direct.iter().map(|s| s.to_string()).collect();
        tools.retain(|t| t != "tell_family"); // an install without family: the daily kind's twelve
        tools.push("mail_read".into());
        let daily = diet("daily", &tools, false, false, false);
        tools.extend(names(&["propose_agent", "propose_team", "suggest_switch", "propose_room", "propose_profile"]));
        let guide = diet("guide", &tools, false, false, false);
        assert_eq!(guide.compact_skills, daily.compact_skills);
        let extra: Vec<&String> = guide.defer.iter().filter(|d| !daily.defer.contains(d)).collect();
        let expected: Vec<String> = GUIDE_DIRECT.iter().map(|n| format!("!{BRIDGE_PREFIX}{n}")).collect();
        assert_eq!(extra, expected.iter().collect::<Vec<_>>(), "only its cards on top of the daily regime");
        assert!(daily.defer.iter().all(|d| guide.defer.contains(d)));
        for name in ["mail_search", "mail_read", "calendar_list", "reminders_add", "create_page", "start_task"] {
            assert!(guide.defer.contains(&format!("!{BRIDGE_PREFIX}{name}")), "{name}");
        }
        // the rare ones stay behind the search
        assert!(!guide.defer.iter().any(|d| d.ends_with("propose_room") || d.ends_with("propose_profile")));
        // another agent with the same tools doesn't get the cards in view
        assert!(!diet("daily", &tools, false, false, false).defer.iter().any(|d| d.ends_with("propose_agent")));
    }

    #[test]
    fn browsing_exposes_gestures_and_links_even_with_an_older_profile() {
        for name in ["get_page_links", "press_key", "scroll_page", "take_screenshot", "execute_script",
                     "query_elements", "wait_for_element", "get_element_state", "list_tabs"] {
            assert!(direct_while_browsing(&format!("mcp__stealth__{name}"), false), "{name}");
        }
        assert!(!direct_while_browsing("mcp__stealth__file_upload", false));
        assert!(!direct_while_browsing("mcp__bipagents__mail_search", true));
    }

    #[test]
    fn the_visible_browser_in_view_for_an_agent_that_has_it() {
        // 2026-10-27: « open this page in your browser », no browser tool in view, a call ending on calendar_add
        let tools = names(&["calendar_add", "calendar_list"]);
        let with = diet("daily", &tools, true, false, false);
        for name in BROWSER_DIRECT {
            assert!(with.defer.contains(&format!("!mcp__stealth__{name}")), "{name}");
        }
        let without = diet("daily", &tools, false, false, false);
        assert!(!without.defer.iter().any(|n| n.contains("stealth")));
    }

    #[test]
    fn a_drop_down_list_is_picked_without_looking_for_its_tool() {
        // 13/11 (sign-up bench on a copy of a shop's page, birth date in three <select>s): select_option behind the
        // search, the agents typed into the lists or called get_page_content with {selector, value}; GLM-5.3 Flash
        // got 2 accounts accepted out of 9
        let tools = names(&["calendar_add", "create_page"]);
        for kind in crate::souls::CATEGORIES.iter().chain(["guide", "custom"].iter()) {
            let with = diet(kind, &tools, true, false, false);
            assert!(with.defer.contains(&"!mcp__stealth__select_option".to_string()), "{kind}");
            let without = diet(kind, &tools, false, false, false);
            assert!(!without.defer.iter().any(|n| n.ends_with("select_option")), "{kind}");
        }
        // among the common tools at its sorted place, so every browsing agent's tool list starts the same
        let at = COMMON_FIRST.iter().position(|n| *n == "mcp__stealth__select_option");
        assert!(at.is_some_and(|i| COMMON_FIRST[i - 1] < COMMON_FIRST[i] && COMMON_FIRST[i] < COMMON_FIRST[i + 1]));
    }

    /// Review of 09/12: the tools that route the person's words to a task and a task's key comments are in view for
    /// every kind: behind the search a call by name lands on `start_task` or `tell_family` (the longest common prefix).
    #[test]
    fn the_task_words_tools_are_in_view_for_every_kind() {
        let tools = names(&["start_task", "tell_task", "stop_task", "tell_person", "tell_family"]);
        for kind in crate::souls::CATEGORIES.iter().chain(["guide", "custom"].iter()) {
            let d = diet(kind, &tools, false, false, false);
            for tool in ["tell_task", "stop_task", "tell_person"] {
                assert!(d.defer.contains(&format!("!{BRIDGE_PREFIX}{tool}")), "{kind}: {tool}");
            }
        }
    }

    #[test]
    fn mail_read_comes_with_mail_search() {
        // 2026-10-29 (real-day bench, GLM-5.3 Flash): mail_read behind the search, mail_search called again and again
        let mail = names(&["notebook_search", "mail_search", "mail_read", "mail_draft"]);
        let d = diet("daily", &mail, false, false, false);
        assert!(d.defer.contains(&"!mcp__bipagents__mail_search".to_string()));
        assert!(d.defer.contains(&"!mcp__bipagents__mail_read".to_string()));
        assert!(!d.defer.contains(&"!mcp__bipagents__mail_draft".to_string()), "the others stay behind the search");
        // no mail_search in view (a kind that doesn't use it): mail_read stays behind the search too
        let d = diet("wellness", &mail, false, false, false);
        assert!(!d.defer.iter().any(|n| n.contains("mail_")));
        // without the mail tools nothing comes
        let d = diet("daily", &names(&["mail_search"]), false, false, false);
        assert!(!d.defer.contains(&"!mcp__bipagents__mail_read".to_string()));
        // the work kind had it already: once
        let d = diet("work", &mail, false, false, false);
        assert_eq!(d.defer.iter().filter(|n| n.ends_with("mail_read")).count(), 1);
    }

    #[test]
    fn an_agent_with_a_mailbox_keeps_its_mail_tools_in_view() {
        // 5/11 (Alex's « Admin Kerfy », a custom agent with his Proton box): every mail tool behind the search, the
        // calls ended on map_image and knowledge_search, the task's triage never reached the box
        let tools = names(&[
            "notebook_search",
            "map_image",
            "mail_overview",
            "mail_search",
            "mail_read",
            "mail_bulk",
            "mail_draft",
            "mail_attachment",
        ]);
        for kind in crate::souls::CATEGORIES.iter().chain(["guide", "custom"].iter()) {
            let mut d = diet(kind, &tools, false, false, false);
            with_mail_direct(&mut d.defer, &tools);
            for name in MAIL_DIRECT {
                let entry = format!("!{BRIDGE_PREFIX}{name}");
                assert_eq!(d.defer.iter().filter(|n| **n == entry).count(), 1, "{kind} {name}");
            }
            assert!(!d.defer.iter().any(|n| n.ends_with("mail_attachment")) || *kind == "work", "{kind}");
        }
        // only the mail tools the agent has
        let mut defer = Vec::new();
        with_mail_direct(&mut defer, &names(&["mail_search"]));
        assert_eq!(defer, vec![format!("!{BRIDGE_PREFIX}mail_search")]);
        // the names are the bridge's own
        let listed: Vec<String> = crate::mailbox::mail_tools()
            .iter()
            .chain(crate::mail_tidy::tools().iter())
            .filter_map(|t| t["name"].as_str().map(str::to_string))
            .collect();
        assert!(MAIL_DIRECT.iter().all(|n| listed.iter().any(|l| l == n)), "{listed:?}");
    }

    #[test]
    fn a_call_runs_the_tool_its_arguments_fit() {
        let tool = |name: &str, props: &[&str], required: &[&str]| {
            let properties: serde_json::Map<String, Value> =
                props.iter().map(|p| (p.to_string(), serde_json::json!({"type": "string"}))).collect();
            serde_json::json!({"name": name, "inputSchema": {"type": "object", "properties": properties, "required": required}})
        };
        let tools = vec![
            tool("notebook_search", &["words", "kind"], &[]),
            tool("notebook_read", &["page"], &["page"]),
            tool("notebook_write", &["page", "facts", "section"], &["page"]),
            tool("mail_search", &["words", "days"], &[]),
            tool("map_image", &["markers", "title", "line", "color"], &["markers"]),
        ];
        let args =
            |pairs: &[&str]| -> crate::Dict { pairs.iter().map(|k| (k.to_string(), Value::from("x"))).collect() };
        // its own arguments: itself
        assert_eq!(meant(&tools, "notebook_read", &args(&["page"])), "notebook_read");
        // the 2026-10-26 lab's misroutes
        assert_eq!(meant(&tools, "notebook_read", &args(&["page", "facts", "section"])), "notebook_write");
        assert_eq!(meant(&tools, "mail_search", &args(&["markers", "line", "color"])), "map_image");
        // a page alone fits reading and writing: left as called
        assert_eq!(meant(&tools, "notebook_search", &args(&["page"])), "notebook_search");
        // nothing else fits, two others fit, no arguments, or an unknown tool: left as called
        assert_eq!(meant(&tools, "mail_search", &args(&["zzz"])), "mail_search");
        assert_eq!(meant(&tools, "map_image", &args(&["words"])), "map_image");
        assert_eq!(meant(&tools, "start_task", &crate::Dict::new()), "start_task");
        assert_eq!(meant(&tools, "other", &args(&["page"])), "other");
        // a card tool's arguments under another card tool's name: left as called, it fails on its own arguments
        let cards = vec![
            tool("start_task", &["title", "instructions"], &["title", "instructions"]),
            tool("propose_agent", &["kind", "name", "role", "handover"], &["kind", "name", "role"]),
            tool("notebook_read", &["page"], &["page"]),
        ];
        assert_eq!(meant(&cards, "start_task", &args(&["kind", "name", "role"])), "start_task");
        // review 1 of plans (R7): a plan's card is never run as another tool, nor another tool as it
        assert!(NEVER_REROUTED.contains(&crate::plans::TOOL_NAME));
        let plans = vec![
            tool("plan_propose", &["kind", "title", "moments", "zone"], &["kind", "title", "moments"]),
            tool("calendar_add", &["title", "start", "zone"], &["title", "start"]),
        ];
        assert_eq!(meant(&plans, "plan_propose", &args(&["title", "start"])), "plan_propose");
        assert_eq!(meant(&plans, "calendar_add", &args(&["kind", "title", "moments"])), "calendar_add");
        // 5/11: a mail's id under map_image's name, though the id alone also fits mail_attachment: reading that mail
        let mail = vec![
            tool("map_image", &["markers", "center"], &[]),
            tool("mail_read", &["id"], &["id"]),
            tool("mail_attachment", &["id", "attachment"], &["id"]),
            tool("read_page", &["id"], &["id"]),
        ];
        let id = |value: &str| -> crate::Dict { [("id".to_string(), Value::from(value))].into_iter().collect() };
        assert_eq!(meant(&mail, "map_image", &id("fff95795|INBOX|12")), "mail_read");
        assert_eq!(meant(&mail, "map_image", &id("fff95795|Factures/2026|7")), "mail_read");
        // its own tools keep it; an id of another shape stays ambiguous
        assert_eq!(meant(&mail, "mail_attachment", &id("fff95795|INBOX|12")), "mail_attachment");
        assert_eq!(meant(&mail, "read_page", &id("fff95795|INBOX|12")), "read_page");
        assert_eq!(meant(&mail, "map_image", &id("p-3")), "map_image");
        assert_eq!(meant(&mail, "map_image", &id("fff95795|INBOX|x")), "map_image");
        assert_eq!(meant(&cards, "notebook_read", &args(&["kind", "name", "role"])), "notebook_read");
    }

    /// 27/11, Alex's aibox: Vie's calls « routed to give_file » (its own words). The bridge never runs a call of
    /// routine_schedule as give_file for a routine's arguments (what it runs is the tool the arguments fit), and the
    /// hub pairs a refusal with its call by that call's own name (runs.rs `same_tool`): a give_file step is a call the
    /// model named give_file. The real tools' schemas.
    #[test]
    fn a_routines_call_is_never_run_as_give_file() {
        let tools = vec![crate::give_file::tool(), crate::routines::tool(), crate::triggers::tool()];
        let args = |v: Value| -> crate::Dict { serde_json::from_value(v).unwrap() };
        let change = args(serde_json::json!({"action": "update", "name": "Scan des mails", "prompt": "Trie mes mails."}));
        assert_eq!(meant(&tools, "routine_schedule", &change), "routine_schedule");
        let listed = args(serde_json::json!({"action": "list"}));
        assert_eq!(meant(&tools, "routine_schedule", &listed), "routine_schedule");
        // a give_file call with a path stays give_file (its own arguments): refused there, never run as a routine
        let path = args(serde_json::json!({"path": "/root/.hermes/routines/scan.md", "title": "Consigne"}));
        assert_eq!(meant(&tools, "give_file", &path), "give_file");
        assert_eq!(meant(&tools, "routine_schedule", &path), "give_file", "only give_file's own arguments, path given");
    }

    /// 27/11, Alex's aibox: routine_schedule behind the search, Vie on the Spark (tool names held to the request's)
    /// changed its nightly routine through give_file. An agent with a routine of its own keeps it in view, and its
    /// profile follows as soon as it gets one or loses its last (or « Routines » is switched off). Its cost measured.
    #[test]
    fn an_agent_with_a_routine_keeps_routine_schedule_in_view() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("k");
        config.outbox.db_path = dir.path().join("data/outbox.db").to_string_lossy().into_owned();
        config.hermes.bin = "/opt/hermes".into();
        config.hermes.hub_url = "http://127.0.0.1:8642".into();
        config.hermes.home = dir.path().join(".hermes").to_string_lossy().into_owned();
        let agent = AgentConfig { name: "vie".into(), hermes_url: "http://127.0.0.1:8642/p/vie".into(), ..AgentConfig::default() };
        config.agents.insert(agent.name.clone(), agent.clone());
        let profile = dir.path().join(".hermes/profiles/vie");
        std::fs::create_dir_all(&profile).unwrap();
        std::fs::write(profile.join("config.yaml"), "model:\n  default: x\n").unwrap();
        let entry = format!("!{BRIDGE_PREFIX}{}", crate::routines::TOOL_NAME);
        let in_view = |c: &Config| current(c, &agent).expect("its diet").defer.contains(&entry);
        let written = || std::fs::read_to_string(profile.join("config.yaml")).unwrap();
        assert!(!in_view(&config), "no routine: behind the search");
        let maker = crate::routines::Maker::Person { muted: false };
        let routine = crate::routines::create(&config, "vie", "Scan des mails", "every day at 3:00", "Trie mes mails.", None, maker)
            .expect("made");
        assert!(in_view(&config));
        assert!(written().contains(&entry[1..]), "the profile follows at once: {}", written());
        // (« Routines » is always there since 1.2: tool_access.rs)
        // its last routine deleted: behind the search again
        assert!(crate::routines::delete(&config, &routine.id));
        assert!(!in_view(&config) && !written().contains("routine_schedule"), "{}", written());
        // its cost, as Hermes hands it to the model (an OpenAI function), counted as the token lab does
        let tool = crate::routines::tool();
        let function = serde_json::json!({"type": "function", "function": {"name": "mcp_bipagents_routine_schedule",
            "description": tool["description"], "parameters": tool["inputSchema"]}});
        let chars = serde_json::to_string(&function).unwrap().chars().count();
        let tokens = (chars as f64 / 3.6).round() as usize;
        println!("routine_schedule in view: {chars} characters, about {tokens} tokens (characters / 3.6)");
        assert!(tokens < 650, "{tokens}");
    }

    #[test]
    fn at_most_eight_bridge_tools_direct() {
        let all: Vec<String> = kind_diet("daily").direct.iter().map(|s| s.to_string()).collect();
        let d = diet("daily", &all, false, false, false);
        let expected = if DIRECT_BRIDGE_TOOLS { all.len().min(MAX_DIRECT) } else { 0 };
        assert_eq!(d.defer.iter().filter(|n| n.starts_with("!mcp__")).count(), expected);
    }

    #[test]
    fn written_once_and_a_persons_own_list_kept() {
        let d = diet("wellness", &names(&["health"]), false, false, false);
        let data = pyyaml::load("model:\n  default: x\nmcp_servers:\n  stealth:\n    url: http://a\n").unwrap();
        let changed = with_diet(&data, &d).expect("changed");
        assert_eq!(
            changed
                .get("mcp_servers")
                .and_then(|s| s.get("stealth"))
                .and_then(|s| s.get("tools"))
                .and_then(|t| t.get("prompts")),
            Some(&Yaml::Bool(false))
        );
        let written = changed.get("tools").and_then(|t| t.get("tool_search")).and_then(|t| t.get("defer")).unwrap();
        assert!(matches!(written, Yaml::Seq(items) if items.len() == d.defer.len()));
        assert_eq!(changed.get("model").and_then(|m| m.get("default")).and_then(Yaml::as_str), Some("x"));
        assert!(with_diet(&changed, &d).is_none(), "the same again changes nothing");
        let cap = |data: &Yaml| data.get("agent").and_then(|a| a.get("max_turns")).cloned();
        assert_eq!(cap(&changed), Some(Yaml::Int(MAX_TURNS as i128)));
        let own = pyyaml::load("agent:
  max_turns: 40
").unwrap();
        assert_eq!(cap(&with_diet(&own, &d).unwrap()), Some(Yaml::Int(40)), "its own cap kept");
        // Hermes' cron tool off (routines.rs keeps the routines), next to what the profile turned off itself
        let off = |data: &Yaml| data.get("agent").and_then(|a| a.get("disabled_toolsets")).cloned();
        assert_eq!(off(&changed), Some(Yaml::Seq(vec![Yaml::str(CRON_TOOLSET)])));
        let theirs = pyyaml::load("agent:\n  disabled_toolsets: [browser]\n").unwrap();
        assert_eq!(off(&with_diet(&theirs, &d).unwrap()), Some(Yaml::Seq(vec![Yaml::str("browser"), Yaml::str(CRON_TOOLSET)])));
        // the person's own list
        let theirs = pyyaml::load("tools:\n  tool_search:\n    defer: [todo_list]\n").unwrap();
        let kept = with_diet(&theirs, &d).expect("skills still written");
        let defer = kept.get("tools").and_then(|t| t.get("tool_search")).and_then(|t| t.get("defer")).unwrap();
        assert_eq!(defer, &Yaml::Seq(vec![Yaml::str("todo_list")]));
    }

    /// Alex, 01/12: the agents show phone numbers in their replies (Hermes 0.23.5 masks « +33 6… » unless the
    /// profile turns `security.redact_phone_numbers` off; the other secrets stay masked). Written once; a value the
    /// profile has is kept.
    #[test]
    fn phone_numbers_shown_unless_the_profile_says_otherwise() {
        let d = diet("daily", &[], false, false, false);
        let phones = |data: &Yaml| data.get("security").and_then(|s| s.get(REDACT_PHONES)).cloned();
        let fresh = with_diet(&pyyaml::load("model:\n  default: x\n").unwrap(), &d).unwrap();
        assert_eq!(phones(&fresh), Some(Yaml::Bool(false)));
        assert!(with_diet(&fresh, &d).is_none(), "the same again changes nothing");
        let theirs = pyyaml::load("security:\n  redact_phone_numbers: true\n  redact_secrets: true\n").unwrap();
        let kept = with_diet(&theirs, &d).unwrap();
        assert_eq!(phones(&kept), Some(Yaml::Bool(true)), "the profile's own choice");
        assert_eq!(kept.get("security").and_then(|s| s.get("redact_secrets")), Some(&Yaml::Bool(true)));
    }

    /// Alex, 01/12: Hermes' connectors (`manage_connections`, the Nous portal's apps) are never offered to an agent,
    /// not even behind the tool search: BipAgents' agents reach Notion and the others through the bridge's own
    /// connectors (connections.rs). `tools.connectors.enabled: false` takes the tool out of the schema
    /// (tools/connectors/gateway/config.py `connectors_available`, its `check_fn`). Written once; a profile's own
    /// value is kept.
    #[test]
    fn hermes_connectors_are_off_so_manage_connections_is_never_offered() {
        let d = diet("daily", &[], false, false, false);
        let connectors = |data: &Yaml| {
            data.get("tools").and_then(|t| t.get("connectors")).and_then(|c| c.get("enabled")).cloned()
        };
        let fresh = with_diet(&pyyaml::load("model:\n  default: x\n").unwrap(), &d).unwrap();
        assert_eq!(connectors(&fresh), Some(Yaml::Bool(false)));
        assert!(with_diet(&fresh, &d).is_none(), "the same again changes nothing");
        let theirs = pyyaml::load("tools:\n  connectors:\n    enabled: true\n").unwrap();
        assert_eq!(connectors(&with_diet(&theirs, &d).unwrap()), Some(Yaml::Bool(true)), "the profile's own choice");
    }

    fn api_list(data: &Yaml) -> Option<Vec<String>> {
        match data.get("platform_toolsets").and_then(|p| p.get(API_PLATFORM)) {
            Some(Yaml::Seq(items)) => Some(items.iter().filter_map(|i| i.as_str().map(str::to_string)).collect()),
            _ => None,
        }
    }

    #[test]
    fn clarify_always_in_the_api_toolsets() {
        let d = diet("daily", &[], false, false, false);
        // none saved (a new profile): the platform default plus clarify
        let fresh = with_diet(&pyyaml::load("model:\n  default: x\n").unwrap(), &d).unwrap();
        assert_eq!(api_list(&fresh), Some(names(&["hermes-api-server", "clarify"])));
        assert_eq!(fresh.get("agent").and_then(|a| a.get("instructions_as_note")), Some(&Yaml::Bool(true)));
        // a list `hermes tools enable/disable` saved (Hermes 0.22.5 leaves clarify out): kept, clarify added
        let saved = "platform_toolsets:\n  api_server: [file, memory, web]\n  cli: [web]\n";
        let changed = with_diet(&pyyaml::load(saved).unwrap(), &d).unwrap();
        assert_eq!(api_list(&changed), Some(names(&["file", "memory", "web", "clarify"])));
        assert_eq!(
            changed.get("platform_toolsets").and_then(|p| p.get("cli")),
            Some(&Yaml::Seq(vec![Yaml::str("web")])),
            "other platforms untouched"
        );
        // idempotent: the same again changes nothing, and a list that has it is left as it is
        assert!(with_diet(&changed, &d).is_none());
        let has = pyyaml::load("platform_toolsets:\n  api_server: [clarify, web]\n").unwrap();
        assert_eq!(api_list(&with_diet(&has, &d).unwrap()), Some(names(&["clarify", "web"])));
        // a value that is no list (Hermes falls back to the default for it): the default plus clarify
        let odd = pyyaml::load("platform_toolsets:\n  api_server: null\n").unwrap();
        assert_eq!(api_list(&with_diet(&odd, &d).unwrap()), Some(names(&["hermes-api-server", "clarify"])));
    }

    fn waits(data: &Yaml) -> (Option<&Yaml>, Option<&Yaml>) {
        (
            data.get("agent").and_then(|a| a.get("clarify_timeout")),
            data.get("clarify").and_then(|c| c.get("timeout")),
        )
    }

    #[test]
    fn a_question_waits_an_hour_whatever_hermes_0_23_migrated() {
        let d = diet("daily", &[], false, false, false);
        let an_hour = Yaml::Int(3600);
        let hour = Some(&an_hour);
        // a new profile: both keys (Hermes 0.23's own default would be 90 s)
        let fresh = with_diet(&pyyaml::load("model:\n  default: x\n").unwrap(), &d).unwrap();
        assert_eq!(waits(&fresh), (hour, hour));
        // what Hermes 0.23.1's config migration v53 leaves (3600 → 90 in agent.clarify_timeout): put back, the
        // agent's other settings and the stamp kept
        let mut migrated = fresh.clone();
        migrated.insert("_config_version", Yaml::Int(53));
        let agent = migrated.section("agent").unwrap();
        agent.insert("clarify_timeout", Yaml::Int(90));
        agent.insert("max_turns", Yaml::Int(40));
        let back = with_diet(&migrated, &d).unwrap();
        assert_eq!(waits(&back), (hour, hour));
        assert_eq!(back.get("agent").and_then(|a| a.get("max_turns")), Some(&Yaml::Int(40)));
        assert_eq!(back.get("_config_version"), Some(&Yaml::Int(53)));
        // idempotent: written once, the same again changes nothing
        assert!(with_diet(&back, &d).is_none());
    }
}
