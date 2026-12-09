//! Google's « Limited Use » (Google API Services User Data Policy; OAuth verification refused 30/11 because DeepSeek's
//! API terms let it train on what it receives): **what comes from Google's APIs goes only to an API whose provider
//! commits not to train on it, or to the person's own model** (Alex 09/12: an allow list, was a deny list of DeepSeek
//! and OpenRouter since 30/11; narrowed the same day after a check of the providers' terms), whatever « Isoler » says
//! (taken out of isolation included).
//!
//! - **Google's data**: Google Calendar (google_calendar.rs) and Google Drive (drives.rs, `Provider::Google`), the only
//!   services signed in with our Google OAuth client. The phone's calendar and contacts (the OS's copy) and Health
//!   Connect are not read through Google's APIs.
//! - **The models it goes to** (outside_model::endpoint_trainer, every model of the profile: the main one, fallbacks,
//!   helpers, delegation; one outside the list is enough):
//!   - EUrouter (every call says `data_collection: deny`, `max_retention_days: 0`: model_route::privacy);
//!   - the APIs of OpenAI (`openai-api`, api.openai.com), Anthropic (`anthropic` with an API key in the profile,
//!     api.anthropic.com) and xAI (`xai`, api.x.ai), which keep what they receive 30 days at most, for safety
//!     (outside_model::GOOGLE_SAFE_PROVIDERS by Hermes' name, GOOGLE_SAFE_HOSTS by address);
//!   - the person's own machine or network: loopback, private ranges, link-local, Tailscale (100.64.0.0/10,
//!     `*.ts.net`), `*.local`, `*.internal`, a host name without a dot, Ollama / LM Studio / llama.cpp / vLLM without
//!     an address (not an Ollama cloud model).
//!
//!   **Everything else is kept from it**: a personal account's sign-in (ChatGPT/Codex, Claude, Gemini's « solstice »,
//!   xAI's, Qwen's, MiniMax's: they train by default), Gemini (its free tier trains outside the EEA/CH/UK, and free
//!   and paid can't be told apart), Mistral (its default unclear), DeepSeek's API, OpenRouter (`custom` without an
//!   address included: Hermes goes there), every other router or provider (Nous, Groq, Together, Bedrock, Vertex,
//!   Azure…), a custom server at a
//!   public address, Hermes' `openai` without OpenAI's address (its old name for OpenRouter), anything the bridge
//!   cannot tell. Such an agent also never leaves « Isoler » once Google's data is on the place ([`google_on`]:
//!   Google Calendar or a Google Drive connection, now or before; Alex 09/12: without any, nothing to protect):
//!   agent_shared_memory::locked. Google connected later, the look locks it and isolates it again within 15 s, its
//!   conversations in a new session; disconnected, the lock stays (what was drawn from Google may remain in the Carnet
//!   and the shared memory).
//! - **Every door asks [`kept`]**, read from the profile at each call (a model changed by SSH counts at once):
//!   `google_calendar::offered` (the tools' list, `calendar_list`, its writes, plans' and offers' sources, routines),
//!   `drives::folders_for` (the drive tools), the routes choosing agents (409 [`CODE`]), tool_access.rs (« pour tous »,
//!   « limité » lists, never given back while it lasts). The shared memory's look ([`needs_cut`], every 15 s) and every
//!   model change take such an agent out of the lists for good, and its conversations go on in a new session
//!   (agent_shared_memory `fresh_later`: Hermes replays a conversation's history); an update to the allow list does the
//!   same for an agent allowed before. A profile and an install with no model readable at all are refused at the
//!   doors but never cut nor locked for that ([`kept_for_good`]: a file rewritten a moment).
//!
//! No Python counterpart.

use serde_json::json;

use crate::config::{AgentConfig, Config};
use crate::web::HttpError;

/// What a 409 says: one of the agent's models is not known to keep nothing of what it receives, so Google's data never
/// goes to it.
pub const CODE: &str = "google_limited_use";

/// Whether a tool_access.rs key is one of Google's (its data comes from Google's APIs).
pub fn is_google_key(key: &str) -> bool {
    key == "google_calendar" || key.starts_with("drive:google_drive:")
}

/// The first of `agent`'s models kept from Google's data (outside_model::trainer): `(provider id, name)`.
pub fn trainer(config: &Config, agent: &AgentConfig) -> Option<(String, String)> {
    crate::outside_model::trainer(config, agent)
}

/// Whether `agent` is kept from Google's data now: one of its models is not on the allow list.
pub fn kept(config: &Config, agent: &str) -> bool {
    config.agent(Some(agent)).is_some_and(|found| trainer(config, found).is_some())
}

/// Whether `agent` is kept from Google's data for good: [`kept`], for one of its models the bridge can read (not a
/// profile and an install with no model readable at all, a file being rewritten a moment: the doors refuse it
/// meanwhile, but no list is cut and its isolation is not locked for that). What the look cuts ([`needs_cut`],
/// tool_access::sync) and what locks « Isoler » (agent_shared_memory::locked) ask.
pub fn kept_for_good(config: &Config, agent: &str) -> bool {
    config.agent(Some(agent)).and_then(|found| trainer(config, found)).is_some_and(|t| t.0 != crate::outside_model::UNKNOWN)
}

/// Whether a Google service is connected on this place now: Google Calendar or a Google Drive connection, in any
/// state (an expired one still holds what was read). Err: the store can't be read.
pub fn google_connected(config: &Config) -> anyhow::Result<bool> {
    let stored = crate::connections::store_of(config).read()?;
    Ok(stored.google_calendar.is_some()
        || stored.drives.keys().any(|id| crate::drives::Provider::of(id) == Some(crate::drives::Provider::Google)))
}

/// Whether Google's data is, or was, on this place (Alex 09/12): what locks « Isoler » for an agent [`kept_for_good`]
/// (agent_shared_memory::locked). Connected now, noted once (agent_shared_memory `google_seen`); disconnected later,
/// it stays so: facts drawn from Google may remain in the Carnet and the shared memory. A store that can't be read
/// counts as connected, without noting it (in doubt, it protects). Google's doors refuse such an agent whatever this
/// says.
pub fn google_on(config: &Config) -> bool {
    match google_connected(config) {
        Err(_) => true,
        Ok(true) => {
            crate::agent_shared_memory::note_google_seen(config);
            true
        }
        Ok(false) => crate::agent_shared_memory::read(config).google_seen.is_some(),
    }
}

/// The line said before Google is connected (Alex 09/12: the person is told at a clear step), in `lang`, naming the
/// agents that will stay isolated: very short, plain words.
pub fn stays_isolated_text(lang: &str, names: &[String]) -> String {
    let list = names.join(", ");
    let one = names.len() == 1;
    match (crate::schedule_words::lang(lang), one) {
        ("fr", false) => format!("Ces agents resteront isolés, même si tu déconnectes Google : {list}."),
        ("fr", true) => format!("Cet agent restera isolé, même si tu déconnectes Google : {list}."),
        ("de", false) => format!("Diese Agenten bleiben isoliert, auch wenn du Google trennst: {list}."),
        ("de", true) => format!("Dieser Agent bleibt isoliert, auch wenn du Google trennst: {list}."),
        ("es", false) => format!("Estos agentes seguirán aislados, aunque desconectes Google: {list}."),
        ("es", true) => format!("Este agente seguirá aislado, aunque desconectes Google: {list}."),
        ("nl", false) => format!("Deze agents blijven geïsoleerd, ook als je Google loskoppelt: {list}."),
        ("nl", true) => format!("Deze agent blijft geïsoleerd, ook als je Google loskoppelt: {list}."),
        (_, false) => format!("These agents will stay isolated, even if you disconnect Google: {list}."),
        (_, true) => format!("This agent will stay isolated, even if you disconnect Google: {list}."),
    }
}

/// The line under a locked « Isoler » (agent_shared_memory `view`'s `locked_line`), in `lang`.
pub fn locked_text(lang: &str) -> &'static str {
    match crate::schedule_words::lang(lang) {
        "fr" => "Son modèle peut garder ce qu’il reçoit, et Google a été connecté ici : il reste isolé.",
        "de" => "Sein Modell kann behalten, was es erhält, und Google war hier verbunden: Er bleibt isoliert.",
        "es" => "Su modelo puede guardar lo que recibe y Google se conectó aquí: sigue aislado.",
        "nl" => "Zijn model kan bewaren wat het ontvangt en Google was hier verbonden: hij blijft geïsoleerd.",
        _ => "Its model may keep what it receives, and Google was connected here: it stays isolated.",
    }
}

/// What a Google service's screen says before it is connected (google_calendar `view`, drives `listing`): the agents
/// that will stay isolated once it is (they have « Isoler » and are [`kept_for_good`]), by their shown names, sorted;
/// None when there are none.
pub fn stays_isolated(config: &Config) -> Option<String> {
    let mut names: Vec<String> = config
        .agents
        .values()
        .filter(|a| crate::agent_shared_memory::can_isolate(config, &a.name) && kept_for_good(config, &a.name))
        .map(|a| if a.display_name.trim().is_empty() { a.name.clone() } else { a.display_name.clone() })
        .collect();
    names.sort_by_key(|n| n.to_lowercase());
    (!names.is_empty()).then(|| stays_isolated_text(&crate::notebook::language(config), &names))
}

/// The line under a locked « Isoler », in the person's language.
pub fn locked_line(config: &Config) -> String {
    locked_text(&crate::notebook::language(config)).to_string()
}

/// What the refusal says (for the apps' log; the apps show their own line): only what is true, no provider named.
pub fn message(_config: &Config, agent: &str) -> String {
    format!("{agent}: this model may keep what it receives, so no Google data")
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
    calendar.chain(drive).any(|a| kept_for_good(config, a))
}

#[cfg(test)]
#[path = "limited_use_tests.rs"]
mod tests;
