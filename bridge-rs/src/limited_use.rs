//! Google's « Limited Use » (Google API Services User Data Policy; OAuth verification refused 30/11 because DeepSeek's
//! API terms let it train on what it receives; Alex 30/11, option 2): **what comes from Google's APIs never goes to a
//! model provider that may train on it**, whatever « Isoler » says (taken out of isolation included).
//!
//! - **Google's data**: Google Calendar (google_calendar.rs) and Google Drive (drives.rs, `Provider::Google`), the only
//!   services signed in with our Google OAuth client. The phone's calendar and contacts (the OS's copy) and Health
//!   Connect are not read through Google's APIs.
//! - **The providers it never goes to** (outside_model::TRAINERS, every model of the profile, one is enough; Alex
//!   30/11, « le problème est DeepSeek »): DeepSeek's own API (`provider: deepseek` or an address at api.deepseek.com:
//!   its policy lists training among the uses of prompts) and OpenRouter (`provider: openrouter`, openrouter.ai, or
//!   `custom` without an address, which Hermes sends there: it routes to providers that train unless the account
//!   says no). Every other model receives it as before: the person's own machine, EUrouter (every call says
//!   `data_collection: deny`, `max_retention_days: 0`: model_route::privacy), OpenAI, Anthropic, xAI, Gemini,
//!   Mistral, ChatGPT's sign-in, a custom server, a model the bridge cannot tell. Such an agent also never leaves
//!   « Isoler » (agent_shared_memory::locked).
//! - **Every door asks [`kept`]**, read from the profile at each call (a model changed by SSH counts at once):
//!   `google_calendar::offered` (the tools' list, `calendar_list`, its writes, plans' and offers' sources, routines),
//!   `drives::folders_for` (the drive tools), the routes choosing agents (409 [`CODE`]), tool_access.rs (« pour tous »,
//!   « limité » lists, never given back while it lasts). The shared memory's look ([`needs_cut`], every 15 s) and every
//!   model change take such an agent out of the lists for good, and its conversations go on in a new session
//!   (agent_shared_memory `fresh_later`: Hermes replays a conversation's history).
//!
//! No Python counterpart.

use serde_json::json;

use crate::config::{AgentConfig, Config};
use crate::web::HttpError;

/// What a 409 says: the agent's model may train on what it receives, so Google's data never goes to it.
pub const CODE: &str = "google_limited_use";

/// Whether a tool_access.rs key is one of Google's (its data comes from Google's APIs).
pub fn is_google_key(key: &str) -> bool {
    key == "google_calendar" || key.starts_with("drive:google_drive:")
}

/// The provider that may train among `agent`'s models (outside_model::trainer).
pub fn trainer(config: &Config, agent: &AgentConfig) -> Option<(String, String)> {
    crate::outside_model::trainer(config, agent)
}

/// Whether `agent` is kept from Google's data now: one of its models may train on what it receives.
pub fn kept(config: &Config, agent: &str) -> bool {
    config.agent(Some(agent)).is_some_and(|found| trainer(config, found).is_some())
}

/// What the refusal says (for the apps' log; the apps show their own line).
pub fn message(config: &Config, agent: &str) -> String {
    let label = config.agent(Some(agent)).and_then(|a| trainer(config, a)).map(|t| t.1).unwrap_or_default();
    format!("{agent} uses {label}, which may train on what it receives: Google data never goes there")
}

/// `409 google_limited_use`, as drives.rs and google_calendar.rs say their errors (`{"code", "message"}`).
pub fn refusal(config: &Config, agent: &str) -> HttpError {
    HttpError::json(409, json!({"code": CODE, "message": message(config, agent)}))
}

/// `409 google_limited_use`, as tool_access.rs says its refusals (`{"code", "detail"}`).
pub fn refusal_detail(config: &Config, agent: &str) -> HttpError {
    HttpError::json(409, json!({"code": CODE, "detail": message(config, agent)}))
}

/// Whether a Google list still names an agent [`kept`] from it (the look takes it out: tool_access::sync).
pub fn needs_cut(config: &Config) -> bool {
    let Ok(stored) = crate::connections::store_of(config).read() else { return false };
    let calendar = stored.google_calendar.iter().flat_map(|l| l.agents.iter());
    let drive = stored
        .drives
        .iter()
        .filter(|(id, _)| crate::drives::Provider::of(id) == Some(crate::drives::Provider::Google))
        .flat_map(|(_, l)| l.folders.iter().flat_map(|f| f.agents.iter()));
    calendar.chain(drive).any(|a| kept(config, a))
}

#[cfg(test)]
#[path = "limited_use_tests.rs"]
mod tests;
